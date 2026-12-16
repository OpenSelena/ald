use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.zerochan.net";
const STATIC_BASE: &str = "https://static.zerochan.net/.full.";

enum Mode {
    Image { id: String },
    Tag { tag: String, params: Vec<(String, String)> },
}

pub struct ZerochanExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("zerochan.net") | Some("www.zerochan.net")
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
    let [first] = segments.as_slice() else {
        return None;
    };
    if first.chars().all(|c| c.is_ascii_digit()) {
        Some(Mode::Image {
            id: (*first).to_string(),
        })
    } else {
        Some(Mode::Tag {
            tag: (*first).to_string(),
            params: url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        })
    }
}

fn extract_jsonld_content_url(html: &str) -> Option<(String, String)> {
    let marker = "<script type=\"application/ld+json\">";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find("</script>")?;
    let json: Value = serde_json::from_str(&rest[..end]).ok()?;
    let url = json.get("contentUrl")?.as_str()?.to_string();
    let author = json
        .pointer("/author/name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Some((url, author))
}

fn item_from_api_entry(entry: &Value, id_fallback: &str, search_tag: &str) -> Option<MediaItem> {
    let id = entry
        .get("id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_else(|| id_fallback.to_string());
    let file_url = entry
        .get("full")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{STATIC_BASE}{id}.jpg"));
    let width = entry
        .get("width")
        .and_then(Value::as_u64)
        .map(|n| n.to_string())
        .unwrap_or_default();
    let height = entry
        .get("height")
        .and_then(Value::as_u64)
        .map(|n| n.to_string())
        .unwrap_or_default();
    let name = entry
        .get("primary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "zerochan".into());
    fields.insert("id".into(), id.clone());
    fields.insert("width".into(), width);
    fields.insert("height".into(), height);
    fields.insert("name".into(), name);
    fields.insert("search_tags".into(), search_tag.to_string());
    fields.insert("filename".into(), id);
    fields.insert(
        "extension".into(),
        extension_from_url(&file_url).unwrap_or_else(|| "jpg".into()),
    );
    Some(MediaItem {
        url: file_url,
        fields,
        referer: Some(format!("{ROOT}/")),
    })
}

#[async_trait]
impl Extractor for ZerochanExtractor {
    fn name(&self) -> &'static str {
        "Zerochan"
    }

    fn category(&self) -> &'static str {
        "zerochan"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported zerochan URL"))?;
        match mode {
            Mode::Image { id } => {
                if let Ok(json) = ctx.client.get_json(&format!("{ROOT}/{id}?json"), &[]).await {
                    if let Some(item) = item_from_api_entry(&json, &id, "") {
                        return Ok(Extraction {
                            items: vec![item],
                            queue: Vec::new(),
                        });
                    }
                }
                let html = ctx.client.get_text(&format!("{ROOT}/{id}"), &[]).await?;
                let (file_url, author) = extract_jsonld_content_url(&html)
                    .ok_or_else(|| anyhow!("zerochan {id}: unable to locate full image URL"))?;
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "zerochan".into());
                fields.insert("id".into(), id.clone());
                fields.insert("author".into(), author);
                fields.insert("filename".into(), id);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&file_url).unwrap_or_else(|| "jpg".into()),
                );
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: file_url,
                        fields,
                        referer: Some(format!("{ROOT}/")),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::Tag { tag, params } => {
                let start_page: u32 = params
                    .iter()
                    .find(|(k, _)| k == "p")
                    .and_then(|(_, v)| v.parse().ok())
                    .unwrap_or(1);
                let fetch_meta = ctx
                    .config
                    .extractor_value("zerochan", "metadata")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let clean_tag = tag.replace('+', " ");
                let mut items = Vec::new();
                let mut queue = Vec::new();

                for page in (start_page..).take(100) {
                    let mut api_url = Url::parse(&format!("{ROOT}/{tag}"))?;
                    {
                        let mut qp = api_url.query_pairs_mut();
                        for (k, v) in &params {
                            if k != "p" && k != "json" && k != "l" {
                                qp.append_pair(k, v);
                            }
                        }
                        qp.append_pair("p", &page.to_string());
                        qp.append_pair("l", "200");
                        qp.append_pair("json", "1");
                    }
                    let resp = ctx.client.get_json(api_url.as_str(), &[]).await?;
                    let Some(arr) = resp.get("items").and_then(Value::as_array) else {
                        break;
                    };
                    if arr.is_empty() {
                        break;
                    }
                    for entry in arr {
                        let id = entry
                            .get("id")
                            .and_then(Value::as_u64)
                            .map(|n| n.to_string())
                            .unwrap_or_default();
                        if id.is_empty() {
                            continue;
                        }
                        if fetch_meta {
                            queue.push(format!("{ROOT}/{id}"));
                        } else if let Some(item) = item_from_api_entry(entry, &id, &clean_tag) {
                            items.push(item);
                        }
                    }
                    let has_next = resp.get("next").is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
                    if !has_next {
                        break;
                    }
                }
                Ok(Extraction { items, queue })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{search_tags}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_zerochan_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.zerochan.net/123456").unwrap()),
            Some(Mode::Image { id }) if id == "123456"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.zerochan.net/Hatsune+Miku?p=2").unwrap()),
            Some(Mode::Tag { tag, .. }) if tag == "Hatsune+Miku"
        ));
    }

    #[test]
    fn builds_item_from_api_json() {
        let entry = json!({
            "id": 4242,
            "full": "https://static.zerochan.net/.full.4242.png",
            "width": 1200,
            "height": 900,
            "primary": "Hatsune Miku"
        });
        let item = item_from_api_entry(&entry, "4242", "Hatsune Miku").unwrap();
        assert_eq!(item.url, "https://static.zerochan.net/.full.4242.png");
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("png"));
    }
}
