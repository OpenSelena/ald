use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://sxypix.com";

pub struct SxypixExtractor;

fn entry_src_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"data-src=['"]//\.?([^'"]+)['"]"#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("sxypix.com") | Some("www.sxypix.com")
    )
}

fn parse_gallery_id(url: &Url) -> Option<String> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["w", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Some((*id).to_string())
        }
        _ => None,
    }
}

fn parse_gallery_json(id: &str, title: &str, json: &Value) -> Vec<MediaItem> {
    let entries = json
        .get("r")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let urls: Vec<String> = entries
        .iter()
        .filter_map(|v| v.as_str())
        .filter_map(|entry| entry_src_re().captures(entry).map(|c| format!("https://x.{}", &c[1])))
        .collect();

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "sxypix".into());
        fields.insert("id".into(), id.to_string());
        fields.insert("gallery_id".into(), id.to_string());
        fields.insert("title".into(), title.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("sxypix_{id}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/w/{id}")),
        });
    }
    items
}

#[async_trait]
impl Extractor for SxypixExtractor {
    fn name(&self) -> &'static str {
        "SxyPix"
    }

    fn category(&self) -> &'static str {
        "sxypix"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_gallery_id(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let id = parse_gallery_id(&url).ok_or_else(|| anyhow!("unsupported sxypix URL"))?;
        let page_url = format!("{ROOT}/w/{id}");
        let html = ctx.client.get_text(&page_url, &[]).await?;
        let title = unescape_html(
            between(&html, "<meta name=\"keywords\" content=\"", "\"").trim(),
        );
        let aid = between(&html, "data-aid='", "'");
        let ghash = between(&html, "data-ghash='", "'");
        if aid.is_empty() || ghash.is_empty() {
            return Err(anyhow!("sxypix {id}: missing aid or ghash token"));
        }
        let raw = ctx
            .client
            .post_form(
                &format!("{ROOT}/php/gall.php"),
                &[("aid", aid), ("ghash", ghash)],
                &[("Referer", &page_url)],
            )
            .await?;
        let json: Value = serde_json::from_slice(&raw)?;
        Ok(Extraction {
            items: parse_gallery_json(&id, &title, &json),
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_and_json_parsing() {
        assert_eq!(
            parse_gallery_id(&Url::parse("https://sxypix.com/w/2bbaf1b24a").unwrap()).as_deref(),
            Some("2bbaf1b24a")
        );

        let data = json!({
            "r": [
                "<img data-src='//.cdn.sxypix.com/img1.jpg'>",
                "<img data-src='//.cdn.sxypix.com/img2.png'>"
            ]
        });
        let items = parse_gallery_json("g1", "Demo", &data);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://x.cdn.sxypix.com/img1.jpg");
        assert_eq!(items[1].fields["extension"], "png");
    }
}
