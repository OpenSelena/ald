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

const ROOT: &str = "https://pornstars.tube";

pub struct PornstarstubeExtractor;

fn album_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/albums/(\d+)(?:/([\w-]+))?").unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("pornstars.tube") | Some("www.pornstars.tube")
    )
}

fn parse_album(url: &Url) -> Option<(String, String)> {
    if !is_host(url) {
        return None;
    }
    let caps = album_path_re().captures(url.path())?;
    let gid = caps[1].to_string();
    let slug = caps
        .get(2)
        .map_or_else(String::new, |m| m.as_str().to_string());
    Some((gid, slug))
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

fn parse_gallery_html(
    gid: &str,
    slug: &str,
    page_url: &str,
    html: &str,
    page_reverse: bool,
) -> Vec<MediaItem> {
    let title = unescape_html(between(html, "<title>", " - PORNSTARS.TUBE</title>").trim());
    let description = unescape_html(between(html, "name=\"description\" content=\"", "\"").trim());
    let tags = between(html, "name=\"keywords\" content=\"", "\"")
        .split(", ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");

    let album = between(html, "class=\"block-album\"", "\n</div>");
    let urls: Vec<String> = extract_all_between(album, " href=\"", "\"")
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
        fields.insert("category".into(), "pornstarstube".into());
        fields.insert("gallery_id".into(), gid.to_string());
        fields.insert("id".into(), format!("{gid}_{num}"));
        fields.insert("slug".into(), slug.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("description".into(), description.clone());
        fields.insert("tags".into(), tags.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("pornstarstube_{gid}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

#[async_trait]
impl Extractor for PornstarstubeExtractor {
    fn name(&self) -> &'static str {
        "Pornstars.tube"
    }

    fn category(&self) -> &'static str {
        "pornstarstube"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_album(url).is_some()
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
        let (gid, slug) =
            parse_album(&url).ok_or_else(|| anyhow!("unsupported pornstarstube URL: {url}"))?;
        let slug_part = if slug.is_empty() { "a" } else { slug.as_str() };
        let page_url = format!("{ROOT}/albums/{gid}/{slug_part}/");
        let html = ctx.client.get_text(&page_url, &[]).await?;
        let page_reverse = ctx
            .config
            .extractor_value("pornstarstube", "page-reverse")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(Extraction {
            items: parse_gallery_html(&gid, &slug, &page_url, &html, page_reverse),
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
            parse_album(&Url::parse("https://pornstars.tube/albums/12345/SLUG/").unwrap()),
            Some(("12345".into(), "SLUG".into()))
        );
        assert_eq!(
            parse_album(&Url::parse("https://www.pornstars.tube/albums/12345").unwrap()),
            Some(("12345".into(), String::new()))
        );
        assert!(parse_album(&Url::parse("https://pornstars.tube/videos/123").unwrap()).is_none());
    }

    #[test]
    fn parses_gallery_html() {
        let html = "<title>Sample &amp; Set - PORNSTARS.TUBE</title>\n\
            <meta name=\"description\" content=\"Great photos\">\n\
            <meta name=\"keywords\" content=\"alpha, beta\">\n\
            <div class=\"block-album\">\n\
            <a href=\"https://pornstars.tube/contents/1.jpg\"><img src=\"t1.jpg\"></a>\n\
            <a href=\"/contents/2.png\"><img src=\"t2.png\"></a>\n\
            </div>";
        let items = parse_gallery_html(
            "12345",
            "SLUG",
            "https://pornstars.tube/albums/12345/SLUG/",
            html,
            false,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://pornstars.tube/contents/1.jpg");
        assert_eq!(items[0].fields["title"], "Sample & Set");
        assert_eq!(items[0].fields["tags"], "alpha, beta");
        assert_eq!(items[1].url, "https://pornstars.tube/contents/2.png");
        assert_eq!(items[1].fields["extension"], "png");
    }
}
