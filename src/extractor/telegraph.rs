use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://telegra.ph";

pub struct TelegraphExtractor;

fn parse_slug(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "telegra.ph" && host != "www.telegra.ph" {
        return None;
    }
    let seg = url.path().trim_start_matches('/');
    if seg.is_empty() || seg.contains('/') {
        return None;
    }
    Some(seg.to_string())
}

fn parse_gallery_html(html: &str, url_slug: &str) -> Vec<MediaItem> {
    let title = unescape_html(between(html, r#"property="og:title" content=""#, "\""));
    let description = unescape_html(between(html, r#"property="og:description" content=""#, "\""));
    let date = unescape_html(between(html, r#"property="article:published_time" content=""#, "\""));
    let author = unescape_html(between(html, r#"property="article:author" content=""#, "\""));
    let canonical = unescape_html(between(html, r#"rel="canonical" href=""#, "\""));
    let slug = canonical
        .strip_prefix("https://telegra.ph/")
        .filter(|s| !s.is_empty())
        .unwrap_or(url_slug)
        .to_string();

    let mut raw_entries: Vec<(String, String)> = Vec::new();
    let figures: Vec<&str> = html
        .split("<figure>")
        .skip(1)
        .map(|s| s.split("</figure>").next().unwrap_or(s))
        .collect();

    if !figures.is_empty() {
        for fig in figures {
            let src = unescape_html(between(fig, r#"src=""#, "\""));
            if src.is_empty() || src.starts_with("/embed/") {
                continue;
            }
            let caption = unescape_html(between(fig, "<figcaption>", "<"));
            raw_entries.push((join_url(ROOT, &src), caption));
        }
    } else {
        for tag in html
            .split("<img")
            .skip(1)
            .map(|s| s.split('>').next().unwrap_or(s))
        {
            let src = unescape_html(between(tag, r#"src=""#, "\""));
            if src.is_empty() || src.starts_with("/embed/") {
                continue;
            }
            raw_entries.push((join_url(ROOT, &src), String::new()));
        }
    }

    let pad = raw_entries.len().to_string().len().max(1);
    let count = raw_entries.len();
    let mut items = Vec::new();
    for (idx, (media_url, caption)) in raw_entries.into_iter().enumerate() {
        let num = idx + 1;
        let num_fmt = format!("{num:0pad$}");
        let orig_stem = media_url
            .rsplit('/')
            .next()
            .and_then(|seg| seg.rsplit_once('.').map(|(s, _)| s))
            .unwrap_or("image");

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "telegraph".into());
        fields.insert("slug".into(), slug.clone());
        if !title.is_empty() {
            fields.insert("title".into(), title.clone());
        }
        if !description.is_empty() {
            fields.insert("description".into(), description.clone());
        }
        if !date.is_empty() {
            fields.insert("date".into(), date.clone());
        }
        if !author.is_empty() {
            fields.insert("author".into(), author.clone());
        }
        if !caption.is_empty() {
            fields.insert("caption".into(), caption);
        }
        fields.insert("post_url".into(), format!("{ROOT}/{slug}"));
        fields.insert("count".into(), count.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("num_formatted".into(), num_fmt);
        fields.insert("filename".into(), orig_stem.to_string());
        if let Some(ext) = extension_from_url(&media_url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/{slug}")),
        });
    }
    items
}

#[async_trait]
impl Extractor for TelegraphExtractor {
    fn name(&self) -> &'static str {
        "Telegraph"
    }

    fn category(&self) -> &'static str {
        "telegraph"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_slug(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let slug = parse_slug(&url).ok_or_else(|| anyhow!("unsupported Telegraph URL"))?;
        let html = ctx.client.get_text(&format!("{ROOT}/{slug}"), &[]).await?;
        Ok(Extraction {
            items: parse_gallery_html(&html, &slug),
            queue: Vec::new(),
        })
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{slug}"
    }

    fn filename_format(&self) -> &'static str {
        "{num_formatted}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{slug}_{num}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching_and_figures() {
        assert!(TelegraphExtractor.matches(&Url::parse("https://telegra.ph/My-Gallery-01-01").unwrap()));
        assert!(!TelegraphExtractor.matches(&Url::parse("https://telegra.ph/").unwrap()));

        let html = r#"
            <meta property="og:title" content="Sample Title">
            <link rel="canonical" href="https://telegra.ph/My-Gallery-01-01">
            <figure><img src="/file/abc123.png"><figcaption>Cap 1</figcaption></figure>
            <figure><iframe src="/embed/youtube"></iframe></figure>
        "#;
        let items = parse_gallery_html(html, "My-Gallery-01-01");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://telegra.ph/file/abc123.png");
        assert_eq!(items[0].fields.get("caption").map(String::as_str), Some("Cap 1"));
    }
}
