use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://lexica.art";

pub struct LexicaExtractor;

fn parse_query(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "lexica.art" && host != "www.lexica.art" {
        return None;
    }
    let path = url.path().trim_matches('/');
    if !path.is_empty() {
        return None;
    }
    url.query_pairs()
        .find(|(k, _)| k == "q")
        .map(|(_, v)| v.into_owned())
        .filter(|q| !q.is_empty())
}

fn extract_prompt_items(resp: &Value, search_query: &str) -> Vec<MediaItem> {
    let mut items = Vec::new();
    let Some(prompts) = resp.get("prompts").and_then(Value::as_array) else {
        return items;
    };
    for prompt in prompts {
        let prompt_id = prompt
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let prompt_text = prompt
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let width = prompt.get("width").and_then(Value::as_u64);
        let height = prompt.get("height").and_then(Value::as_u64);

        let Some(images) = prompt.get("images").and_then(Value::as_array) else {
            continue;
        };
        for image in images {
            let Some(img_id) = image.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "lexica".into());
            fields.insert("search_query".into(), search_query.to_string());
            fields.insert("search_tags".into(), search_query.to_string());
            fields.insert("id".into(), img_id.to_string());
            if !prompt_id.is_empty() {
                fields.insert("prompt_id".into(), prompt_id.clone());
            }
            if !prompt_text.is_empty() {
                fields.insert("prompt".into(), prompt_text.clone());
            }
            if let Some(w) = width {
                fields.insert("width".into(), w.to_string());
            }
            if let Some(h) = height {
                fields.insert("height".into(), h.to_string());
            }
            fields.insert("filename".into(), img_id.to_string());
            fields.insert("extension".into(), "jpg".into());

            items.push(MediaItem {
                url: format!("https://lexica-serve-encoded-images2.sharif.workers.dev/full_jpg/{img_id}"),
                fields,
                referer: Some(format!("{ROOT}/")),
            });
        }
    }
    items
}

#[async_trait]
impl Extractor for LexicaExtractor {
    fn name(&self) -> &'static str {
        "Lexica"
    }

    fn category(&self) -> &'static str {
        "lexica"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_query(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{search_tags}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let query = parse_query(&url).ok_or_else(|| anyhow!("unsupported Lexica URL"))?;
        let mut items = Vec::new();
        let mut cursor = json!(0);

        for _ in 0..100 {
            let body = json!({
                "text": query,
                "searchMode": "images",
                "source": "search",
                "cursor": cursor,
                "model": "lexica-aperture-v2",
            });
            let resp = ctx
                .client
                .post_json(&format!("{ROOT}/api/infinite-prompts"), &body, &[])
                .await?;
            items.extend(extract_prompt_items(&resp, &query));

            match resp.get("nextCursor") {
                Some(Value::Null) | None => break,
                Some(Value::String(s)) if s.is_empty() => break,
                Some(next) => cursor = next.clone(),
            }
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(LexicaExtractor.matches(&Url::parse("https://lexica.art/?q=cyberpunk+city").unwrap()));
        assert!(LexicaExtractor.matches(&Url::parse("https://lexica.art?q=portrait").unwrap()));
        assert!(!LexicaExtractor.matches(&Url::parse("https://lexica.art/").unwrap()));
    }

    #[test]
    fn parses_prompts_response() {
        let resp = json!({
            "prompts": [{
                "id": "p1",
                "prompt": "neon skyline",
                "width": 1024,
                "height": 768,
                "images": [{ "id": "img-999" }]
            }],
            "nextCursor": null
        });
        let items = extract_prompt_items(&resp, "neon");
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].url,
            "https://lexica-serve-encoded-images2.sharif.workers.dev/full_jpg/img-999"
        );
        assert_eq!(items[0].fields.get("prompt").map(String::as_str), Some("neon skyline"));
    }
}
