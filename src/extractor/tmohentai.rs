use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://tmohentai.com";
const CDN_BASE: &str = "https://imgrojo.tmohentai.com/contents";

pub struct TmohentaiExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("tmohentai.com") | Some("www.tmohentai.com")
    )
}

fn parse_id(url: &Url) -> Option<String> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["contents", id] | ["reader", id, ..]
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            Some((*id).to_string())
        }
        _ => None,
    }
}

fn parse_gallery(id: &str, html: &str) -> Result<Vec<MediaItem>> {
    let title = unescape_html(between(html, "<h3>", "<").trim());
    let cnt = html.matches("class=\"lanzador").count();
    if cnt == 0 {
        return Err(anyhow!("tmohentai {id}: no pages found"));
    }
    let mut items = Vec::with_capacity(cnt);
    for i in 0..cnt {
        let num = i + 1;
        let url = format!("{CDN_BASE}/{id}/{i:03}.webp");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "tmohentai".into());
        fields.insert("id".into(), id.to_string());
        fields.insert("gallery_id".into(), id.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), cnt.to_string());
        fields.insert("filename".into(), format!("tmohentai_{id}_{num:03}"));
        fields.insert("extension".into(), "webp".into());
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/contents/{id}")),
        });
    }
    Ok(items)
}

#[async_trait]
impl Extractor for TmohentaiExtractor {
    fn name(&self) -> &'static str {
        "TMOHentai"
    }

    fn category(&self) -> &'static str {
        "tmohentai"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_id(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{title} ({gallery_id})"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let id = parse_id(&url).ok_or_else(|| anyhow!("unsupported tmohentai URL"))?;
        let html = ctx
            .client
            .get_text(&format!("{ROOT}/contents/{id}"), &[])
            .await?;
        Ok(Extraction {
            items: parse_gallery(&id, &html)?,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching_and_pages() {
        assert_eq!(
            parse_id(&Url::parse("https://tmohentai.com/contents/12345a67b89c0").unwrap()).as_deref(),
            Some("12345a67b89c0")
        );
        assert_eq!(
            parse_id(&Url::parse("https://tmohentai.com/reader/12345a67b89c0/cascade").unwrap()).as_deref(),
            Some("12345a67b89c0")
        );

        let html = r#"<h3>Demo Gallery</h3><a class="lanzador">0</a><a class="lanzador">1</a>"#;
        let items = parse_gallery("abc123", html).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://imgrojo.tmohentai.com/contents/abc123/000.webp"
        );
        assert_eq!(
            items[1].url,
            "https://imgrojo.tmohentai.com/contents/abc123/001.webp"
        );
    }
}
