use anyhow::Result;
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://www.pixiv.net";

enum Mode {
    Artwork { id: String },
    User { id: String },
    Search { word: String },
    Ranking,
    ShortLink { code: String },
}

pub struct PixivExtractor;

fn is_pixiv_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("pixiv.net") | Some("www.pixiv.net") | Some("touch.pixiv.net")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host == "pixiv.me" {
        let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
        return segments.first().map(|code| Mode::ShortLink { code: (*code).to_string() });
    }
    if !is_pixiv_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    // strip a leading language segment like /en/
    let segments: Vec<&str> = match segments.first() {
        Some(lang) if lang.len() == 2 && lang.chars().all(|c| c.is_ascii_alphabetic()) => {
            segments[1..].to_vec()
        }
        _ => segments,
    };
    match segments.as_slice() {
        ["artworks", id] | ["artworks", "unlisted", id] => {
            Some(Mode::Artwork { id: (*id).to_string() })
        }
        ["users", id] | ["users", id, "artworks"] | ["users", id, "illustrations"] => {
            Some(Mode::User { id: (*id).to_string() })
        }
        ["search.php"] => url
            .query_pairs()
            .find(|(k, _)| k == "word")
            .map(|(_, v)| Mode::Search { word: v.into_owned() }),
        ["ranking.php"] | ["ranking"] => Some(Mode::Ranking),
        _ => None,
    }
}

fn extract_preload(html: &str) -> Option<Value> {
    let marker = "window[\"__PRELOAD__\"] = ";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find(";\n").or_else(|| rest.find(";</script>"))?;
    serde_json::from_str(&rest[..end]).ok()
}

fn artwork_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"/artworks/(\d+)"#).unwrap())
}

fn artwork_items(data: &Value, fallback_id: &str) -> Vec<MediaItem> {
    let artworks = data.get("artworks");
    let mut items = Vec::new();
    let entries: Vec<(&String, &Value)> = match artworks {
        Some(Value::Object(map)) => map.iter().collect(),
        _ => Vec::new(),
    };
    for (key, art) in entries {
        let id = art
            .get("illustId")
            .map(|v| v.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| key.clone());
        if id.is_empty() {
            continue;
        }
        let original = art
            .pointer("/urls/original")
            .and_then(Value::as_str)
            .unwrap_or("");
        if original.is_empty() {
            continue;
        }
        let page_count = art
            .get("pageCount")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        let tags: Vec<String> = art
            .pointer("/tags/tags")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|t| t.get("tag").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        for page in 0..page_count {
            let url = if page == 0 {
                original.to_string()
            } else {
                replace_page_index(original, page)
            };
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "pixiv".into());
            fields.insert("id".into(), id.clone());
            fields.insert("illust_id".into(), id.clone());
            fields.insert(
                "title".into(),
                art.get("illustTitle")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            );
            fields.insert(
                "user_id".into(),
                art.get("userId").map(|v| v.to_string()).unwrap_or_default(),
            );
            fields.insert(
                "user_name".into(),
                art.get("userName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            );
            let created = art
                .get("createDate")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            fields.insert("created_at".into(), created.clone());
            fields.insert("date".into(), created);
            fields.insert("tags".into(), tags.join(" "));
            fields.insert("page".into(), page.to_string());
            fields.insert("num".into(), page.to_string());
            fields.insert(
                "width".into(),
                art.get("width").map(|v| v.to_string()).unwrap_or_default(),
            );
            fields.insert(
                "height".into(),
                art.get("height").map(|v| v.to_string()).unwrap_or_default(),
            );
            let stem = url
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| id.clone());
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
            );
            let _ = fallback_id;
            items.push(MediaItem {
                url,
                fields,
                referer: Some(format!("{ROOT}/artworks/{id}")),
            });
        }
    }
    items
}

fn replace_page_index(url: &str, page: u64) -> String {
    // pixiv originals look like ..._p0.jpg / ..._p0_master1200.jpg
    if let Some(pos) = url.rfind("_p0") {
        let mut result = url.to_string();
        result.replace_range(pos..pos + 3, &format!("_p{page}"));
        result
    } else {
        url.to_string()
    }
}

#[async_trait]
impl Extractor for PixivExtractor {
    fn name(&self) -> &'static str {
        "Pixiv"
    }

    fn category(&self) -> &'static str {
        "pixiv"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported pixiv URL"))?;
        let mut items = Vec::new();
        let mut queue = Vec::new();

        match mode {
            Mode::ShortLink { code } => {
                let (_text, final_url) = ctx
                    .client
                    .get_text_final(&format!("https://pixiv.me/{code}"), &[])
                    .await?;
                queue.push(final_url.to_string());
            }
            Mode::Artwork { id } => {
                let page_url = format!("{ROOT}/artworks/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                if let Some(data) = extract_preload(&html) {
                    let mut found = artwork_items(&data, &id);
                    for item in found.iter_mut() {
                        let is_zip = item
                            .fields
                            .get("extension")
                            .map(|e| e == "zip")
                            .unwrap_or(false);
                        if is_zip {
                            let meta_url =
                                format!("https://www.pixiv.net/ajax/illust/{id}/ugoira_meta");
                            if let Ok(meta) = ctx.client.get_json(&meta_url, &[]).await {
                                if let Some(frames) =
                                    meta.pointer("/body/frames").and_then(Value::as_array)
                                {
                                    let spec = frames
                                        .iter()
                                        .filter_map(|frame| {
                                            let file = frame.get("file")?.as_str()?;
                                            let delay = frame.get("delay")?.as_u64()?;
                                            Some(format!("{file}:{delay}"))
                                        })
                                        .collect::<Vec<_>>()
                                        .join(",");
                                    if !spec.is_empty() {
                                        item.fields.insert("ugoira_frames".into(), spec);
                                        item.fields.insert("ugoira".into(), "true".into());
                                    }
                                }
                            }
                        }
                    }
                    items.extend(found);
                }
            }
            Mode::User { id } => {
                let page_url = format!("{ROOT}/users/{id}/artworks");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut seen = HashSet::new();
                for cap in artwork_id_re().captures_iter(&html) {
                    let art_id = cap[1].to_string();
                    if seen.insert(art_id.clone()) {
                        queue.push(format!("{ROOT}/artworks/{art_id}"));
                    }
                }
                if queue.is_empty() {
                    if let Some(data) = extract_preload(&html) {
                        if let Some(map) = data.get("artworks").and_then(Value::as_object) {
                            for key in map.keys() {
                                if seen.insert(key.clone()) {
                                    queue.push(format!("{ROOT}/artworks/{key}"));
                                }
                            }
                        }
                    }
                }
            }
            Mode::Search { word } => {
                let encoded = url::form_urlencoded::byte_serialize(word.as_bytes()).collect::<String>();
                let page_url = format!("{ROOT}/search.php?word={encoded}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut seen = HashSet::new();
                for cap in artwork_id_re().captures_iter(&html) {
                    let art_id = cap[1].to_string();
                    if seen.insert(art_id) {
                        queue.push(format!("{ROOT}/artworks/{}", &cap[1]));
                    }
                }
            }
            Mode::Ranking => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/ranking.php?mode=daily"), &[])
                    .await?;
                let mut seen = HashSet::new();
                for cap in artwork_id_re().captures_iter(&html) {
                    let art_id = cap[1].to_string();
                    if seen.insert(art_id.clone()) {
                        queue.push(format!("{ROOT}/artworks/{art_id}"));
                    }
                }
            }
        }
        Ok(Extraction { items, queue })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user_id} {user_name}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_p{page}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}_{page}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/artworks/12345").unwrap()),
            Some(Mode::Artwork { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/en/users/678/artworks").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://pixiv.me/abc123").unwrap()),
            Some(Mode::ShortLink { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/search.php?word=wolf").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/artworks/1").unwrap()).is_none());
    }

    #[test]
    fn parses_preload_artwork() {
        let data = json!({
            "artworks": {
                "100": {
                    "illustId": "100",
                    "illustTitle": "Wolf",
                    "userId": "55",
                    "userName": "artist",
                    "createDate": "2026-12-16T00:00:00+09:00",
                    "pageCount": 2,
                    "width": 800,
                    "height": 600,
                    "urls": {"original": "https://i.pximg.net/img-original/img/2026/01/01/00/00/00/100_p0.jpg"},
                    "tags": {"tags": [{"tag": "wolf"}, {"tag": "animal"}]}
                }
            }
        });
        let items = artwork_items(&data, "100");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://i.pximg.net/img-original/img/2026/01/01/00/00/00/100_p0.jpg");
        assert_eq!(items[1].url, "https://i.pximg.net/img-original/img/2026/01/01/00/00/00/100_p1.jpg");
        assert_eq!(items[0].fields.get("tags").map(String::as_str), Some("wolf animal"));
        assert_eq!(items[1].fields.get("page").map(String::as_str), Some("1"));
    }

    #[test]
    fn extracts_preload_json() {
        let html = "x window[\"__PRELOAD__\"] = {\"artworks\": {}};\n rest";
        let data = extract_preload(html).unwrap();
        assert!(data.get("artworks").is_some());
    }
}
