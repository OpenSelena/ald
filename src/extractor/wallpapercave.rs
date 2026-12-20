use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://wallpapercave.com";

pub struct WallpapercaveExtractor;

fn is_valid_url(url: &Url) -> bool {
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    (host == "wallpapercave.com" || host == "www.wallpapercave.com")
        && !url.path().trim_matches('/').is_empty()
}

fn make_item(raw_path: &str, page_url: &str) -> MediaItem {
    let url = join_url(ROOT, raw_path);
    let tail = url.rsplit('/').next().unwrap_or("wallpaper");
    let stem = tail.rsplit_once('.').map(|(s, _)| s).unwrap_or(tail);
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "wallpapercave".into());
    fields.insert("filename".into(), stem.to_string());
    if let Some(ext) = extension_from_url(&url) {
        fields.insert("extension".into(), ext);
    }
    MediaItem {
        url,
        fields,
        referer: Some(page_url.to_string()),
    }
}

fn parse_wallpapers(html: &str, page_url: &str) -> Vec<MediaItem> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();

    for chunk in html.split(r#"class="download" href=""#).skip(1) {
        let path = unescape_html(chunk.split('"').next().unwrap_or(""));
        if !path.is_empty() && seen.insert(path.clone()) {
            items.push(make_item(&path, page_url));
        }
    }
    if !items.is_empty() {
        return items;
    }

    if let Some(tpos) = html.find(r#"id="tdownload""#) {
        let prefix = &html[..tpos];
        if let Some((_, tail)) = prefix.rsplit_once(r#"href=""#) {
            let path = unescape_html(tail.split('"').next().unwrap_or(""));
            if !path.is_empty() {
                return vec![make_item(&path, page_url)];
            }
        }
    }

    let mut rest = html;
    while let Some(pos) = rest.find(r#"class="wallpaper" id="wp"#) {
        rest = &rest[pos + 1..];
        let block = between(rest, "", "</picture>");
        let scope = if block.is_empty() { rest } else { block };
        if let Some((_, src_tail)) = scope.rsplit_once(r#" src=""#) {
            let path = unescape_html(src_tail.split('"').next().unwrap_or(""));
            if !path.is_empty() && seen.insert(path.clone()) {
                items.push(make_item(&path, page_url));
            }
        }
    }

    items
}

#[async_trait]
impl Extractor for WallpapercaveExtractor {
    fn name(&self) -> &'static str {
        "WallpaperCave"
    }

    fn category(&self) -> &'static str {
        "wallpapercave"
    }

    fn matches(&self, url: &Url) -> bool {
        is_valid_url(url)
    }

    fn archive_format(&self) -> &'static str {
        ""
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        if !is_valid_url(&url) {
            return Err(anyhow!("unsupported WallpaperCave URL"));
        }
        let target = url.to_string();
        let html = ctx.client.get_text(&target, &[]).await?;
        Ok(Extraction {
            items: parse_wallpapers(&html, &target),
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching_and_html_fallbacks() {
        assert!(WallpapercaveExtractor.matches(&Url::parse("https://wallpapercave.com/w/wp12345").unwrap()));
        assert!(!WallpapercaveExtractor.matches(&Url::parse("https://wallpapercave.com/").unwrap()));

        let dl_html = r#"<a class="download" href="/download/wp1.jpg">dl</a>"#;
        let items = parse_wallpapers(dl_html, "https://wallpapercave.com/w/wp1");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://wallpapercave.com/download/wp1.jpg");

        let wp_html = r#"<picture class="wallpaper" id="wp99"><img src="/wp/99.png"></picture>"#;
        let items2 = parse_wallpapers(wp_html, "https://wallpapercave.com/sample");
        assert_eq!(items2[0].url, "https://wallpapercave.com/wp/99.png");
    }
}
