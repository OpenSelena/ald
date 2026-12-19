use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://comick.io";

enum Mode {
    Manga { slug: String },
    Chapter { slug: String, chapter_string: String },
    Covers { slug: String },
}

pub struct ComickExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("comick.io") | Some("www.comick.io")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["comic", slug] => Some(Mode::Manga { slug: (*slug).into() }),
        ["comic", slug, "cover"] => Some(Mode::Covers { slug: (*slug).into() }),
        ["comic", slug, chapter_string] => Some(Mode::Chapter {
            slug: (*slug).into(),
            chapter_string: (*chapter_string).into(),
        }),
        _ => None,
    }
}

fn extract_next_data(html: &str) -> Option<Value> {
    let marker = "<script id=\"__NEXT_DATA__\" type=\"application/json\">";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find("</script>")?;
    serde_json::from_str(&rest[..end]).ok()
}

struct MangaInfo {
    title: String,
    build_id: String,
}

async fn manga_info(ctx: &Ctx<'_>, slug: &str) -> Result<MangaInfo> {
    let html = ctx
        .client
        .get_text(&format!("{ROOT}/comic/{slug}"), &[])
        .await?;
    let data = extract_next_data(&html)
        .ok_or_else(|| anyhow::anyhow!("__NEXT_DATA__ not found for {slug}"))?;
    let build_id = data
        .get("buildId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let comic = data.pointer("/props/pageProps/comic");
    let title = comic
        .and_then(|c| c.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(MangaInfo { title, build_id })
}

fn chapter_queue_url(slug: &str, ch: &Value) -> Option<String> {
    let hid = ch.get("hid").and_then(Value::as_str)?;
    let lang = ch.get("lang").and_then(Value::as_str).unwrap_or("en");
    let chap = ch.get("chap").and_then(Value::as_str).unwrap_or("");
    let vol = ch.get("vol").and_then(Value::as_str).unwrap_or("");
    if !chap.is_empty() {
        Some(format!("{ROOT}/comic/{slug}/{hid}-chapter-{chap}-{lang}"))
    } else if !vol.is_empty() {
        Some(format!("{ROOT}/comic/{slug}/{hid}-volume-{vol}-{lang}"))
    } else {
        Some(format!("{ROOT}/comic/{slug}/{hid}"))
    }
}

async fn chapter_items(
    ctx: &Ctx<'_>,
    slug: &str,
    chapter_string: &str,
) -> Result<Vec<MediaItem>> {
    let info = manga_info(ctx, slug).await?;
    let endpoint = format!(
        "{ROOT}/_next/data/{}/comic/{slug}/{chapter_string}.json?slug={slug}&chapter={chapter_string}",
        info.build_id
    );
    let data = ctx.client.get_json(&endpoint, &[]).await?;
    let props = data
        .get("pageProps")
        .ok_or_else(|| anyhow::anyhow!("missing pageProps in comick chapter response"))?;
    if props.get("__N_REDIRECT").is_some() {
        anyhow::bail!("comick chapter redirect not followed for {chapter_string}");
    }
    let chapter = props
        .get("chapter")
        .ok_or_else(|| anyhow::anyhow!("missing chapter in comick response"))?;
    let images: Vec<Value> = chapter
        .get("md_images")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let chap_str = chapter.get("chap").and_then(Value::as_str).unwrap_or("");
    let (chapter_no, chapter_minor) = match chap_str.split_once('.') {
        Some((major, minor)) => (major.to_string(), format!(".{minor}")),
        None => (chap_str.to_string(), String::new()),
    };

    let mut items = Vec::new();
    for (index, image) in images.iter().enumerate() {
        let Some(b2key) = image.get("b2key").and_then(Value::as_str) else {
            continue;
        };
        if b2key.is_empty() {
            continue;
        }
        let url = format!("https://meo.comick.pictures/{b2key}");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "comick".into());
        fields.insert("manga".into(), info.title.clone());
        fields.insert("manga_slug".into(), slug.to_string());
        fields.insert(
            "title".into(),
            props.get("chapTitle").and_then(Value::as_str).unwrap_or("").to_string(),
        );
        fields.insert(
            "volume".into(),
            chapter.get("vol").and_then(Value::as_str).unwrap_or("").to_string(),
        );
        fields.insert("chapter".into(), chapter_no.clone());
        fields.insert("chapter_minor".into(), chapter_minor.clone());
        fields.insert(
            "chapter_human".into(),
            chapter
                .get("created_at")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        );
        fields.insert(
            "date".into(),
            chapter
                .get("created_at")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(19)
                .collect(),
        );
        fields.insert(
            "lang".into(),
            chapter.get("lang").and_then(Value::as_str).unwrap_or("").to_string(),
        );
        fields.insert(
            "chapter_id".into(),
            chapter.get("id").map(|v| v.to_string()).unwrap_or_default(),
        );
        fields.insert(
            "chapter_hid".into(),
            chapter.get("hid").and_then(Value::as_str).unwrap_or("").to_string(),
        );
        fields.insert("page".into(), (index + 1).to_string());
        fields.insert("num".into(), (index + 1).to_string());
        fields.insert(
            "width".into(),
            image.get("w").map(|v| v.to_string()).unwrap_or_default(),
        );
        fields.insert(
            "height".into(),
            image.get("h").map(|v| v.to_string()).unwrap_or_default(),
        );
        let stem = b2key
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| (index + 1).to_string());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
        );
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/comic/{slug}/{chapter_string}")),
        });
    }
    Ok(items)
}

#[async_trait]
impl Extractor for ComickExtractor {
    fn name(&self) -> &'static str {
        "Comick"
    }

    fn category(&self) -> &'static str {
        "comick"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported comick URL"))?;
        match mode {
            Mode::Chapter { slug, chapter_string } => {
                let items = chapter_items(ctx, &slug, &chapter_string).await?;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Covers { slug } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/comic/{slug}/cover"), &[])
                    .await?;
                let data = extract_next_data(&html)
                    .ok_or_else(|| anyhow::anyhow!("__NEXT_DATA__ not found for {slug}/cover"))?;
                let items = parse_cover_items(&data, &slug);
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Manga { slug } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/comic/{slug}"), &[])
                    .await?;
                let mut queue = Vec::new();
                if let Some(data) = extract_next_data(&html) {
                    if let Some(chapters) = data
                        .pointer("/props/pageProps/chapters")
                        .and_then(Value::as_array)
                    {
                        for ch in chapters {
                            if let Some(u) = chapter_queue_url(&slug, ch) {
                                queue.push(u);
                            }
                        }
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}"
    }

    fn filename_format(&self) -> &'static str {
        "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{chapter_hid}_{page}"
    }
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn parse_cover_items(data: &Value, slug: &str) -> Vec<MediaItem> {
    let comic = data.pointer("/props/pageProps/comic");
    let manga_title = comic
        .and_then(|c| c.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let manga_slug = comic
        .and_then(|c| c.get("slug"))
        .and_then(Value::as_str)
        .unwrap_or(slug)
        .to_string();
    let mut covers = comic
        .and_then(|c| c.get("md_covers"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    covers.reverse();

    let mut items = Vec::new();
    for (index, cover) in covers.iter().enumerate() {
        let Some(b2key) = cover.get("b2key").and_then(Value::as_str) else {
            continue;
        };
        if b2key.is_empty() {
            continue;
        }
        let url = format!("https://meo.comick.pictures/{b2key}");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "comick".into());
        fields.insert("manga".into(), manga_title.clone());
        fields.insert("manga_slug".into(), manga_slug.clone());
        fields.insert("chapter".into(), "Covers".into());
        fields.insert("chapter_hid".into(), format!("c_{}", str_val(cover.get("id"))));
        fields.insert("id".into(), str_val(cover.get("id")));
        fields.insert("volume".into(), str_val(cover.get("vol")));
        fields.insert("lang".into(), str_val(cover.get("locale")));
        fields.insert("_directory_format".into(), "{category}/{manga}/Covers".into());
        fields.insert("_filename_format".into(), "{volume:>02}_{lang}.{extension}".into());
        fields.insert("_archive_format".into(), "c_{id}".into());
        fields.insert("size".into(), str_val(cover.get("s")));
        fields.insert("width".into(), str_val(cover.get("w")));
        fields.insert("height".into(), str_val(cover.get("h")));
        fields.insert("page".into(), (index + 1).to_string());
        fields.insert("num".into(), (index + 1).to_string());
        let stem = b2key
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(s, _)| s.to_string())
            .unwrap_or_else(|| (index + 1).to_string());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
        );
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/comic/{manga_slug}/cover")),
        });
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://comick.io/comic/one-piece").unwrap()),
            Some(Mode::Manga { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://comick.io/comic/one-piece/abc123-chapter-1-en").unwrap()),
            Some(Mode::Chapter { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://comick.io/comic/one-piece/cover").unwrap()),
            Some(Mode::Covers { slug }) if slug == "one-piece"
        ));
        assert!(parse_mode(&Url::parse("https://example.org/comic/x").unwrap()).is_none());
    }

    #[test]
    fn parses_cover_next_data() {
        let data = json!({
            "props": {
                "pageProps": {
                    "comic": {
                        "title": "One Piece",
                        "slug": "one-piece",
                        "md_covers": [
                            {"id": 2, "b2key": "v2.jpg", "vol": "2", "locale": "en", "w": 800, "h": 1200, "s": 5000},
                            {"id": 1, "b2key": "v1.png", "vol": "1", "locale": "ja", "w": 700, "h": 1100, "s": 4000}
                        ]
                    }
                }
            }
        });
        let items = parse_cover_items(&data, "one-piece");
        assert_eq!(items.len(), 2);
        // Covers are reversed like upstream ComickCoversExtractor.
        assert_eq!(items[0].url, "https://meo.comick.pictures/v1.png");
        assert_eq!(items[0].fields.get("volume").map(String::as_str), Some("1"));
        assert_eq!(items[0].fields.get("lang").map(String::as_str), Some("ja"));
    }

    #[test]
    fn builds_chapter_queue_urls() {
        let ch = json!({"hid": "xyz", "chap": "12.5", "vol": "3", "lang": "en"});
        assert_eq!(
            chapter_queue_url("one-piece", &ch).as_deref(),
            Some("https://comick.io/comic/one-piece/xyz-chapter-12.5-en")
        );
        let vol_only = json!({"hid": "xyz", "chap": "", "vol": "3", "lang": "en"});
        assert_eq!(
            chapter_queue_url("one-piece", &vol_only).as_deref(),
            Some("https://comick.io/comic/one-piece/xyz-volume-3-en")
        );
    }

    #[test]
    fn extracts_next_data() {
        let html = "<script id=\"__NEXT_DATA__\" type=\"application/json\">{\"buildId\":\"b1\"}</script>";
        let data = extract_next_data(html).unwrap();
        assert_eq!(data.get("buildId").and_then(Value::as_str), Some("b1"));
    }
}
