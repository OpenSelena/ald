use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://kaliscan.me";

#[derive(Debug, Clone)]
enum Mode {
    Chapter { slug: String, chapter_slug: String },
    Manga { slug: String },
}

pub struct KaliscanExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "kaliscan.me" && host != "www.kaliscan.me" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["manga", slug, ch] if !slug.is_empty() && ch.starts_with("chapter-") => {
            Some(Mode::Chapter {
                slug: (*slug).to_string(),
                chapter_slug: (*ch).to_string(),
            })
        }
        ["manga", slug] if !slug.is_empty() => Some(Mode::Manga {
            slug: (*slug).to_string(),
        }),
        _ => None,
    }
}

fn chap_images_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"var\s+chapImages\s*=\s*['"]([^'"]+)['"]"#).unwrap())
}

fn href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<li[^>]*>[\s\S]{0,400}?href=['"]([^'"]+)['"]"#).unwrap())
}

fn parse_chapter_images(
    html: &str,
    slug: &str,
    chapter_slug: &str,
    referer: &str,
) -> Vec<MediaItem> {
    let Some(list_str) = chap_images_re()
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
    else {
        return Vec::new();
    };
    let chapter_raw = chapter_slug
        .strip_prefix("chapter-")
        .unwrap_or(chapter_slug);
    let (chapter, chapter_minor) = match chapter_raw.split_once('.') {
        Some((major, minor)) => (
            major.trim_start_matches('0').to_string(),
            format!(".{minor}"),
        ),
        None => (chapter_raw.trim_start_matches('0').to_string(), String::new()),
    };

    let mut items = Vec::new();
    for raw in list_str.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let img_url = join_url(ROOT, &unescape_html(raw));
        let idx = items.len() + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "kaliscan".into());
        fields.insert("manga".into(), slug.to_string());
        fields.insert("volume".into(), "0".into());
        fields.insert("title".into(), String::new());
        fields.insert("chapter".into(), chapter.clone());
        fields.insert("chapter_minor".into(), chapter_minor.clone());
        fields.insert("page".into(), idx.to_string());
        fields.insert("filename".into(), format!("kaliscan_{slug}_c{chapter}_{idx:03}"));
        if let Some(ext) = extension_from_url(&img_url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }
    items
}

fn parse_chapter_links(html: &str) -> Vec<String> {
    let list_block = between(html, r#"id="chapter-list""#, "</ul>");
    let scope = if list_block.is_empty() { html } else { list_block };
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for caps in href_re().captures_iter(scope) {
        if let Some(m) = caps.get(1) {
            let link = join_url(ROOT, &unescape_html(m.as_str()));
            if seen.insert(link.clone()) {
                links.push(link);
            }
        }
    }
    links.reverse();
    links
}

#[async_trait]
impl Extractor for KaliscanExtractor {
    fn name(&self) -> &'static str {
        "Kaliscan"
    }

    fn category(&self) -> &'static str {
        "kaliscan"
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
        "{manga}_{chapter}{chapter_minor}_{page}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Kaliscan URL"))?;
        match mode {
            Mode::Chapter { slug, chapter_slug } => {
                let page_url = format!("{ROOT}/manga/{slug}/{chapter_slug}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_chapter_images(&html, &slug, &chapter_slug, &page_url),
                    queue: Vec::new(),
                })
            }
            Mode::Manga { slug } => {
                let page_url = format!("{ROOT}/manga/{slug}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_chapter_links(&html),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(KaliscanExtractor.matches(&Url::parse("https://kaliscan.me/manga/solo-leveling").unwrap()));
        assert!(KaliscanExtractor.matches(&Url::parse("https://kaliscan.me/manga/solo-leveling/chapter-10").unwrap()));
        assert!(!KaliscanExtractor.matches(&Url::parse("https://kaliscan.me/").unwrap()));
    }

    #[test]
    fn parses_chap_images_and_list() {
        let ch_html = r#"<script>var chapImages = "https://cdn.kali/1.jpg,https://cdn.kali/2.png";</script>"#;
        let items = parse_chapter_images(ch_html, "test", "chapter-5", "https://kaliscan.me/manga/test/chapter-5");
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].url, "https://cdn.kali/2.png");

        let list_html = r#"<ul id="chapter-list"><li><a href="/manga/test/chapter-2">2</a></li><li><a href="/manga/test/chapter-1">1</a></li></ul>"#;
        assert_eq!(
            parse_chapter_links(list_html),
            vec![
                "https://kaliscan.me/manga/test/chapter-1",
                "https://kaliscan.me/manga/test/chapter-2",
            ]
        );
    }
}
