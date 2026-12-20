use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Chapter {
        root: String,
        slug: String,
        chapter_slug: String,
    },
    Manga {
        root: String,
        slug: String,
    },
}

pub struct RawkumaExtractor;

fn site_root(url: &Url) -> Option<&'static str> {
    match url.host_str()?.to_ascii_lowercase().as_str() {
        "rawkuma.net" | "www.rawkuma.net" => Some("https://rawkuma.net"),
        "rawkuma.com" | "www.rawkuma.com" => Some("https://rawkuma.com"),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let root = site_root(url)?.to_string();
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["manga", slug, ch] if !slug.is_empty() && ch.starts_with("chapter-") => {
            Some(Mode::Chapter {
                root,
                slug: (*slug).to_string(),
                chapter_slug: (*ch).to_string(),
            })
        }
        ["manga", slug] if !slug.is_empty() => Some(Mode::Manga {
            root,
            slug: (*slug).to_string(),
        }),
        _ => None,
    }
}

fn chapter_img_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<img[^>]+src=['"]([^'"]+)['"]"#).unwrap())
}

fn manga_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"manga_id=(\d+)"#).unwrap())
}

fn href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href=['"]([^'"]*/manga/[^'"]+/chapter-[^'"]+)['"]"#).unwrap())
}

fn parse_chapter_num(chapter_slug: &str) -> (String, String) {
    let raw = chapter_slug.strip_prefix("chapter-").unwrap_or(chapter_slug);
    let main_part = raw.split(['.', '-']).next().unwrap_or("");
    let num = if main_part.chars().all(|c| c.is_ascii_digit()) && !main_part.is_empty() {
        main_part.to_string()
    } else {
        raw.to_string()
    };
    (num, raw.to_string())
}

fn parse_chapter_images(html: &str, root: &str, slug: &str, ch_slug: &str, referer: &str) -> Vec<MediaItem> {
    let scope = if let Some(pos) = html.find("class=\"w-full") {
        &html[pos..]
    } else {
        html
    };
    let (ch_num, raw_ch) = parse_chapter_num(ch_slug);
    let (chapter_major, chapter_minor) = match raw_ch.split_once('.') {
        Some((major, minor)) => (major.to_string(), format!(".{minor}")),
        None => (ch_num.clone(), String::new()),
    };
    let chapter_id = raw_ch
        .rsplit_once('.')
        .map(|(_, id)| id.to_string())
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| ch_num.clone());

    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for caps in chapter_img_re().captures_iter(scope) {
        let Some(m) = caps.get(1) else {
            continue;
        };
        let raw_url = unescape_html(m.as_str()).trim().to_string();
        if raw_url.is_empty()
            || raw_url.starts_with("data:")
            || raw_url.ends_with(".svg")
            || raw_url.contains("avatar")
            || raw_url.contains("favicon")
        {
            continue;
        }
        let img_url = join_url(root, &raw_url);
        if !seen.insert(img_url.clone()) {
            continue;
        }
        let idx = items.len() + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "rawkuma".into());
        fields.insert("manga".into(), slug.to_string());
        fields.insert("title".into(), String::new());
        fields.insert("volume".into(), "0".into());
        fields.insert("chapter".into(), chapter_major.clone());
        fields.insert("chapter_minor".into(), chapter_minor.clone());
        fields.insert("chapter_id".into(), chapter_id.clone());
        fields.insert("page".into(), idx.to_string());
        fields.insert("filename".into(), format!("rawkuma_{slug}_c{ch_num}_{idx:03}"));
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

fn parse_chapter_links(fragment: &str, root: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for caps in href_re().captures_iter(fragment) {
        if let Some(m) = caps.get(1) {
            let link = join_url(root, &unescape_html(m.as_str()));
            if seen.insert(link.clone()) {
                links.push(link);
            }
        }
    }
    links.reverse();
    links
}

#[async_trait]
impl Extractor for RawkumaExtractor {
    fn name(&self) -> &'static str {
        "Rawkuma"
    }

    fn category(&self) -> &'static str {
        "rawkuma"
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
        "{chapter_id}_{page}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Rawkuma URL"))?;
        match mode {
            Mode::Chapter {
                root,
                slug,
                chapter_slug,
            } => {
                let page_url = format!("{root}/manga/{slug}/{chapter_slug}/");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_chapter_images(&html, &root, &slug, &chapter_slug, &page_url),
                    queue: Vec::new(),
                })
            }
            Mode::Manga { root, slug } => {
                let page_url = format!("{root}/manga/{slug}/");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let manga_id = manga_id_re()
                    .captures(&html)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_string())
                    .ok_or_else(|| anyhow!("rawkuma manga_id not found on {page_url}"))?;

                let ajax_url =
                    format!("{root}/wp-admin/admin-ajax.php?manga_id={manga_id}&page=1&action=chapter_list");
                let headers = [
                    ("HX-Request", "true"),
                    ("HX-Trigger", "chapter-list"),
                    ("HX-Target", "chapter-list"),
                    ("Referer", page_url.as_str()),
                ];
                let fragment = ctx.client.get_text(&ajax_url, &headers).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_chapter_links(&fragment, &root),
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
        for raw in [
            "https://rawkuma.net/manga/bocchi-the-rock/",
            "https://rawkuma.net/manga/bocchi-the-rock/chapter-10.12345/",
            "https://rawkuma.com/manga/one-piece/chapter-1100",
        ] {
            let url = Url::parse(raw).unwrap();
            assert!(RawkumaExtractor.matches(&url), "failed {raw}");
        }
    }

    #[test]
    fn extracts_images_and_chapters() {
        let html = r#"<div class="w-full"><img src='https://cdn.rawkuma.net/1.jpg'><img src='https://cdn.rawkuma.net/2.png'></div>"#;
        let items = parse_chapter_images(
            html,
            "https://rawkuma.net",
            "bocchi",
            "chapter-10.99",
            "https://rawkuma.net/manga/bocchi/chapter-10.99/",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields.get("chapter").map(String::as_str), Some("10"));

        let list = r#"<a href="/manga/bocchi/chapter-2.2/">ch2</a><a href="/manga/bocchi/chapter-1.1/">ch1</a>"#;
        assert_eq!(
            parse_chapter_links(list, "https://rawkuma.net"),
            vec![
                "https://rawkuma.net/manga/bocchi/chapter-1.1/",
                "https://rawkuma.net/manga/bocchi/chapter-2.2/",
            ]
        );
    }
}
