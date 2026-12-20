use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://weebdex.org";
const API_ROOT: &str = "https://api.weebdex.org";

enum Mode {
    Chapter { id: String },
    Manga { id: String, lang_override: Option<String> },
}

pub struct WeebdexExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("weebdex.org") | Some("www.weebdex.org")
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
        ["chapter", id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Some(Mode::Chapter {
                id: (*id).to_string(),
            })
        }
        ["title", id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
            let lang_override = url
                .query_pairs()
                .find(|(k, _)| k == "tlang")
                .map(|(_, v)| v.into_owned())
                .filter(|s| !s.is_empty());
            Some(Mode::Manga {
                id: (*id).to_string(),
                lang_override,
            })
        }
        _ => None,
    }
}

fn api_headers() -> [(&'static str, &'static str); 2] {
    [("Referer", "https://weebdex.org/"), ("Origin", ROOT)]
}

fn parse_chapter_json(cid: &str, ch: &Value, manga_title: &str, data_saver: bool) -> Result<Vec<MediaItem>> {
    let node = ch
        .get("node")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("weebdex {cid}: missing image node"))?;
    let real_id = ch.get("id").and_then(Value::as_str).unwrap_or(cid);
    let base = format!("{}/data/{real_id}/", node.trim_end_matches('/'));
    let pages = if data_saver {
        ch.get("data_optimized").or_else(|| ch.get("data"))
    } else {
        ch.get("data")
    }
    .and_then(Value::as_array)
    .ok_or_else(|| anyhow!("weebdex {cid}: missing pages"))?;

    let chap_num = ch
        .get("chapter")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let (chapter_major, chapter_minor) = match chap_num.split_once('.') {
        Some((major, minor)) => (major.trim_start_matches('0').to_string(), format!(".{minor}")),
        None => (chap_num.trim_start_matches('0').to_string(), String::new()),
    };
    let chapter_id = ch
        .get("chapter_id")
        .and_then(Value::as_str)
        .unwrap_or(cid)
        .to_string();
    let version = ch.get("version").map(|v| v.to_string()).unwrap_or_else(|| "0".to_string());
    let volume = ch.get("volume").map(|v| v.to_string()).unwrap_or_else(|| "0".to_string());
    let chapter_title = ch
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let count = pages.len();
    let mut items = Vec::with_capacity(count);
    for (idx, p) in pages.iter().enumerate() {
        let Some(name) = p.get("name").and_then(Value::as_str) else {
            continue;
        };
        let num = idx + 1;
        let url = format!("{base}{name}");
        let ext = extension_from_url(&url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "weebdex".into());
        fields.insert("id".into(), cid.to_string());
        fields.insert("manga".into(), manga_title.to_string());
        fields.insert("chapter".into(), chapter_major.clone());
        fields.insert("chapter_minor".into(), chapter_minor.clone());
        fields.insert("volume".into(), volume.clone());
        fields.insert("title".into(), chapter_title.clone());
        fields.insert("chapter_id".into(), chapter_id.clone());
        fields.insert("version".into(), version.clone());
        fields.insert("page".into(), num.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("weebdex_{cid}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/")),
        });
    }
    Ok(items)
}

#[async_trait]
impl Extractor for WeebdexExtractor {
    fn name(&self) -> &'static str {
        "WeebDex"
    }

    fn category(&self) -> &'static str {
        "weebdex"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}"
    }

    fn filename_format(&self) -> &'static str {
        "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{chapter_id}_{version}_{page}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported weebdex URL"))?;
        let headers = api_headers();
        match mode {
            Mode::Chapter { id } => {
                let data_saver = ctx
                    .config
                    .extractor_value("weebdex", "data-saver")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let ch = ctx
                    .client
                    .get_json(&format!("{API_ROOT}/chapter/{id}"), &headers)
                    .await?;
                let manga_title = if let Some(mid) = ch.pointer("/relationships/manga/id").and_then(Value::as_str) {
                    ctx.client
                        .get_json(&format!("{API_ROOT}/manga/{mid}"), &headers)
                        .await
                        .ok()
                        .and_then(|m| m.get("title").and_then(Value::as_str).map(str::to_string))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                Ok(Extraction {
                    items: parse_chapter_json(&id, &ch, &manga_title, data_saver)?,
                    queue: Vec::new(),
                })
            }
            Mode::Manga { id, lang_override } => {
                let lang = lang_override
                    .or_else(|| {
                        ctx.config
                            .extractor_value("weebdex", "lang")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "en".to_string());
                let mut queue = Vec::new();
                for page in 1..=100 {
                    let api_url = format!(
                        "{API_ROOT}/manga/{id}/chapters?limit=100&order=asc&tlang={lang}&page={page}"
                    );
                    let resp = ctx.client.get_json(&api_url, &headers).await?;
                    let arr = resp
                        .get("data")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if arr.is_empty() {
                        break;
                    }
                    for ch in arr {
                        if let Some(cid) = ch.get("id").and_then(Value::as_str) {
                            queue.push(format!("{ROOT}/chapter/{cid}"));
                        }
                    }
                    let total = resp.get("total").and_then(Value::as_u64).unwrap_or(0);
                    let cur = resp.get("page").and_then(Value::as_u64).unwrap_or(page);
                    if total <= cur * 100 {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_and_chapter_parsing() {
        assert!(parse_mode(&Url::parse("https://weebdex.org/chapter/abc123/1").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://weebdex.org/title/m456/demo").unwrap()).is_some());

        let ch = json!({
            "id": "abc123",
            "chapter": "12.5",
            "node": "https://cdn.weebdex.org",
            "data": [{ "name": "01.png", "dimensions": [1000, 1400] }],
            "data_optimized": [{ "name": "01.webp", "dimensions": [800, 1120] }]
        });
        let orig = parse_chapter_json("abc123", &ch, "Demo", false).unwrap();
        assert_eq!(orig[0].url, "https://cdn.weebdex.org/data/abc123/01.png");
        let saver = parse_chapter_json("abc123", &ch, "Demo", true).unwrap();
        assert_eq!(saver[0].url, "https://cdn.weebdex.org/data/abc123/01.webp");
    }
}
