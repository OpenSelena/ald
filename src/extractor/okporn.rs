use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://ok.porn";

pub struct OkpornExtractor;

fn album_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/albums/(\d+)").unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("ok.porn") | Some("www.ok.porn")
    )
}

fn parse_gallery_id(url: &Url) -> Option<String> {
    if !is_host(url) {
        return None;
    }
    album_path_re()
        .captures(url.path())
        .map(|caps| caps[1].to_string())
}

fn extract_all_between<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    if begin.is_empty() || end.is_empty() {
        return Vec::new();
    }
    let mut results = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after_begin = &text[pos + begin.len()..];
        let Some(stop) = after_begin.find(end) else {
            break;
        };
        results.push(&after_begin[..stop]);
        text = &after_begin[stop + end.len()..];
    }
    results
}

fn parse_gallery_html(gallery_id: &str, html: &str, page_reverse: bool) -> Vec<MediaItem> {
    let page_url = format!("{ROOT}/albums/{gallery_id}/");
    let title = unescape_html(between(html, "h1 class=title>", "</h1>").trim());
    let description = unescape_html(between(html, "name=\"description\" content=\"", "\"").trim());
    let tags = between(html, "name=\"keywords\" content=\"", "\"")
        .split(", ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");

    let urls: Vec<String> = extract_all_between(html, "data-original=\"", "\"")
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(|raw| join_url(ROOT, raw))
        .collect();

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = if page_reverse { count - idx } else { idx + 1 };
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "okporn".into());
        fields.insert("gallery_id".into(), gallery_id.to_string());
        fields.insert("id".into(), format!("{gallery_id}_{num}"));
        fields.insert("title".into(), title.clone());
        fields.insert("description".into(), description.clone());
        fields.insert("tags".into(), tags.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("okporn_{gallery_id}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.clone()),
        });
    }
    items
}

#[async_trait]
impl Extractor for OkpornExtractor {
    fn name(&self) -> &'static str {
        "Okporn"
    }

    fn category(&self) -> &'static str {
        "okporn"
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
        let gallery_id =
            parse_gallery_id(&url).ok_or_else(|| anyhow!("unsupported okporn URL: {url}"))?;
        let page_url = format!("{ROOT}/albums/{gallery_id}/");
        let html = ctx.client.get_text(&page_url, &[]).await?;
        let page_reverse = ctx
            .config
            .extractor_value("okporn", "page-reverse")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let items = parse_gallery_html(&gallery_id, &html, page_reverse);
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
        assert_eq!(
            parse_gallery_id(&Url::parse("https://ok.porn/albums/12345/").unwrap()).as_deref(),
            Some("12345")
        );
        assert_eq!(
            parse_gallery_id(&Url::parse("http://www.ok.porn/albums/987/demo-album").unwrap())
                .as_deref(),
            Some("987")
        );
        assert!(parse_gallery_id(&Url::parse("https://ok.porn/videos/12345/").unwrap()).is_none());
        assert!(parse_gallery_id(&Url::parse("https://example.org/albums/12345/").unwrap()).is_none());
    }

    #[test]
    fn parses_gallery_html() {
        let html = r#"
            <meta name="description" content="Sample &amp; Desc">
            <meta name="keywords" content="tag one, tag two, tag three">
            <h1 class=title>Test &quot;Gallery&quot;</h1>
            <img data-original="https://cdn.ok.porn/1.jpg">
            <img data-original="/uploads/2.png">
        "#;
        let items = parse_gallery_html("12345", html, false);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.ok.porn/1.jpg");
        assert_eq!(items[0].fields["title"], "Test \"Gallery\"");
        assert_eq!(items[0].fields["description"], "Sample & Desc");
        assert_eq!(items[0].fields["tags"], "tag one, tag two, tag three");
        assert_eq!(items[0].fields["num"], "1");
        assert_eq!(items[1].url, "https://ok.porn/uploads/2.png");
        assert_eq!(items[1].fields["extension"], "png");
        assert_eq!(items[1].fields["num"], "2");

        let rev = parse_gallery_html("12345", html, true);
        assert_eq!(rev[0].fields["num"], "2");
        assert_eq!(rev[1].fields["num"], "1");
    }
}
