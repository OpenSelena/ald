use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://comics.8muses.com";

pub struct EightmusesExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("8muses.com") | Some("www.8muses.com") | Some("comics.8muses.com")
    )
}

fn parse_album_path(url: &Url) -> Option<(String, String)> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if !path.starts_with("/comics/album/") || path.len() <= "/comics/album/".len() {
        return None;
    }
    let query = url
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    Some((path.to_string(), query))
}

fn unobfuscate(raw: &str) -> Result<Value> {
    let trimmed = raw.trim_matches(|c: char| matches!(c, '\t' | '\n' | '\r' | ' ' | '!'));
    let unescaped = unescape_html(trimmed);
    let mut decoded = String::with_capacity(unescaped.len());
    for ch in unescaped.chars() {
        if ('!'..='~').contains(&ch) {
            let shifted = 33 + ((ch as u32 + 14) % 94);
            if let Some(c) = char::from_u32(shifted) {
                decoded.push(c);
            }
        } else {
            decoded.push(ch);
        }
    }
    serde_json::from_str(&decoded).map_err(|e| anyhow!("8muses: invalid ractive JSON: {e}"))
}

fn collect_page_data(data: &Value, items: &mut Vec<MediaItem>, queue: &mut Vec<String>, seen_q: &mut HashSet<String>) {
    let album_title = data
        .pointer("/album/name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let album_path = data
        .pointer("/album/path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let album_obj = {
        let mut obj = data
            .get("album")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let segments: Vec<Value> = album_path
            .split('/')
            .filter(|seg| !seg.is_empty())
            .map(|seg| Value::String(seg.to_string()))
            .collect();
        obj.insert("path".into(), Value::Array(segments));
        obj.insert("name".into(), Value::String(album_title.clone()));
        Value::Object(obj).to_string()
    };

    if let Some(images) = data.get("pictures").and_then(Value::as_array) {
        let count = images.len();
        for (idx, image) in images.iter().enumerate() {
            let Some(hash) = image.get("publicUri").and_then(Value::as_str) else {
                continue;
            };
            let num = idx + 1;
            let url = format!("{ROOT}/image/fl/{hash}");
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "8muses".into());
            fields.insert("id".into(), hash.to_string());
            fields.insert("hash".into(), hash.to_string());
            fields.insert("page".into(), num.to_string());
            fields.insert("album".into(), album_obj.clone());
            fields.insert("album_path".into(), album_path.clone());
            fields.insert("num".into(), num.to_string());
            fields.insert("count".into(), count.to_string());
            fields.insert("filename".into(), format!("8muses_{num:03}"));
            fields.insert("extension".into(), "jpg".into());
            items.push(MediaItem {
                url,
                fields,
                referer: Some(ROOT.to_string()),
            });
        }
    }

    if let Some(albums) = data.get("albums").and_then(Value::as_array) {
        for sub in albums {
            if let Some(permalink) = sub.get("permalink").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let u = format!("{ROOT}/comics/album/{permalink}");
                if seen_q.insert(u.clone()) {
                    queue.push(u);
                }
            }
        }
    }
}

#[async_trait]
impl Extractor for EightmusesExtractor {
    fn name(&self) -> &'static str {
        "8muses"
    }

    fn category(&self) -> &'static str {
        "8muses"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_album_path(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{album[path]:I}"
    }

    fn filename_format(&self) -> &'static str {
        "{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{hash}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (path, params) = parse_album_path(&url).ok_or_else(|| anyhow!("unsupported 8muses URL"))?;
        let mut page_url = format!("{ROOT}{path}{params}");
        let mut items = Vec::new();
        let mut queue = Vec::new();
        let mut seen_q = HashSet::new();
        let trimmed = path.trim_end_matches('/');
        let base_path = match trimmed.rsplit_once('/') {
            Some((prefix, last)) if last.chars().all(|c| c.is_ascii_digit()) => prefix,
            _ => trimmed,
        };

        for _ in 0..100 {
            let html = ctx.client.get_text(&page_url, &[]).await?;
            let raw = between(&html, "id=\"ractive-public\" type=\"text/plain\">", "</script>");
            if raw.is_empty() {
                break;
            }
            let data = unobfuscate(raw)?;
            collect_page_data(&data, &mut items, &mut queue, &mut seen_q);

            let page = data.get("page").and_then(Value::as_u64).unwrap_or(1);
            let pages = data.get("pages").and_then(Value::as_u64).unwrap_or(1);
            if page >= pages {
                break;
            }
            page_url = format!("{ROOT}{base_path}/{}{params}", page + 1);
        }

        Ok(Extraction { items, queue })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_unobfuscate() {
        assert!(parse_album_path(
            &Url::parse("https://comics.8muses.com/comics/album/Comics/Author/Book").unwrap()
        )
        .is_some());
        assert!(parse_album_path(&Url::parse("https://comics.8muses.com/").unwrap()).is_none());

        // Encode sample JSON with ROT47 (+14 mod 94 + 33, involutive)
        let plain = r#"{"page":1,"pages":1,"album":{"name":"Test","path":"Test"},"pictures":[{"publicUri":"abc123"}],"albums":[]}"#;
        let obf: String = plain
            .chars()
            .map(|c| {
                if ('!'..='~').contains(&c) {
                    char::from_u32(33 + ((c as u32 + 14) % 94)).unwrap()
                } else {
                    c
                }
            })
            .collect();
        let val = unobfuscate(&format!("!{obf} ")).unwrap();
        let mut items = Vec::new();
        let mut queue = Vec::new();
        let mut seen = HashSet::new();
        collect_page_data(&val, &mut items, &mut queue, &mut seen);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://comics.8muses.com/image/fl/abc123");
        assert_eq!(items[0].fields["album_path"], "Test");
        assert!(items[0].fields["album"].contains("\"Test\""));
    }
}
