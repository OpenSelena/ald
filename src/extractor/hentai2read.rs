use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://hentai2read.com";
const IMG_CDN: &str = "https://hentaicdn.com/hentai";

enum Mode {
    Chapter { slug: String, chapter: String },
    Manga { slug: String },
}

pub struct Hentai2readExtractor;

fn title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"Reading (.+) \(([^)]+)\) Hentai(?: by (.*))? - ([^:]+): (.+) \. Page \d+")
            .unwrap()
    })
}

fn chap_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href=["'](https?://(?:www\.)?hentai2read\.com/[^"']+|/[^"']+)["']"#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("hentai2read.com") | Some("www.hentai2read.com")
    )
}

fn is_reserved(seg: &str) -> bool {
    matches!(
        seg,
        "hentai-list"
            | "search"
            | "browse"
            | "login"
            | "register"
            | "newest"
            | "most-popular"
            | "top-rated"
            | "contact"
            | "privacy"
            | "dmca"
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
    match segments.as_slice() {
        [slug, ch, ..] if !is_reserved(slug) && ch.chars().next().is_some_and(|c| c.is_ascii_digit()) => {
            Some(Mode::Chapter {
                slug: (*slug).to_string(),
                chapter: (*ch).to_string(),
            })
        }
        [slug] if !is_reserved(slug) => Some(Mode::Manga {
            slug: (*slug).to_string(),
        }),
        _ => None,
    }
}

fn parse_chapter_images(slug: &str, ch: &str, html: &str) -> Result<Vec<MediaItem>> {
    let title_tag = unescape_html(between(html, "<title>", "</title>").trim());
    let manga_id = between(html, "data-mid=\"", "\"").to_string();
    let chapter_id = between(html, "data-cid=\"", "\"").to_string();
    let (manga, author, ch_title) = if let Some(caps) = title_re().captures(&title_tag) {
        (
            caps[1].to_string(),
            caps.get(3).map(|m| m.as_str().to_string()).unwrap_or_default(),
            caps[5].to_string(),
        )
    } else {
        (slug.to_string(), String::new(), String::new())
    };

    let raw_arr = {
        let s = between(html, "'images' : ", ",\n");
        if s.is_empty() {
            between(html, "\"images\" : ", ",\n")
        } else {
            s
        }
    };
    let parts: Vec<String> = serde_json::from_str(raw_arr.trim())
        .map_err(|e| anyhow!("hentai2read {slug}/{ch}: invalid images array: {e}"))?;

    let count = parts.len();
    let mut items = Vec::with_capacity(count);
    for (idx, part) in parts.into_iter().enumerate() {
        let num = idx + 1;
        let url = format!("{IMG_CDN}{part}");
        let ext = extension_from_url(&url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        let (chapter_major, chapter_minor) = match ch.split_once('.') {
            Some((major, minor)) => (major.to_string(), format!(".{minor}")),
            None => (ch.to_string(), String::new()),
        };
        fields.insert("category".into(), "hentai2read".into());
        fields.insert("id".into(), chapter_id.clone());
        fields.insert("chapter_id".into(), chapter_id.clone());
        fields.insert("manga_id".into(), manga_id.clone());
        fields.insert("manga".into(), manga.clone());
        fields.insert("author".into(), author.clone());
        fields.insert("title".into(), ch_title.clone());
        fields.insert("chapter".into(), chapter_major);
        fields.insert("chapter_minor".into(), chapter_minor);
        fields.insert("volume".into(), "0".into());
        fields.insert("page".into(), num.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("hentai2read_{slug}_{ch}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/{slug}/{ch}/")),
        });
    }
    Ok(items)
}

fn parse_manga_chapters(html: &str) -> Vec<String> {
    let scope = html
        .find("itemscope itemtype=\"http://schema.org/Book")
        .map(|pos| &html[pos..])
        .unwrap_or(html);
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for block in scope.split(" data-cid=\"").skip(1) {
        let mut matches = chap_re().captures_iter(block);
        let _first = matches.next();
        if let Some(second) = matches.next() {
            let u = join_url(ROOT, &second[1]);
            if seen.insert(u.clone()) {
                queue.push(u);
            }
        }
    }
    queue
}

#[async_trait]
impl Extractor for Hentai2readExtractor {
    fn name(&self) -> &'static str {
        "Hentai2Read"
    }

    fn category(&self) -> &'static str {
        "hentai2read"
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
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported hentai2read URL"))?;
        match mode {
            Mode::Chapter { slug, chapter } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/{slug}/{chapter}/"), &[])
                    .await?;
                Ok(Extraction {
                    items: parse_chapter_images(&slug, &chapter, &html)?,
                    queue: Vec::new(),
                })
            }
            Mode::Manga { slug } => {
                let html = ctx.client.get_text(&format!("{ROOT}/{slug}/"), &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_manga_chapters(&html),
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
        assert!(matches!(
            parse_mode(&Url::parse("https://hentai2read.com/test_title/1/").unwrap()),
            Some(Mode::Chapter { slug, chapter }) if slug == "test_title" && chapter == "1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://hentai2read.com/test_title/").unwrap()),
            Some(Mode::Manga { slug }) if slug == "test_title"
        ));
        assert!(parse_mode(&Url::parse("https://hentai2read.com/hentai-list").unwrap()).is_none());
    }

    #[test]
    fn parses_chapter_and_manga() {
        let ch_html = r#"
            <title>Reading My Book (Manga) Hentai by Artist - Chapter 1: First . Page 1 </title>
            <div data-mid="100" data-cid="200"></div>
            <script>'images' : ["/100/200/001.jpg","/100/200/002.png"],
            </script>
        "#;
        let items = parse_chapter_images("my_book", "1", ch_html).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://hentaicdn.com/hentai/100/200/001.jpg");
        assert_eq!(items[0].fields["manga"], "My Book");
        assert_eq!(items[0].fields["author"], "Artist");

        let manga_html = r#"
            <div itemscope itemtype="http://schema.org/Book">
                <li data-cid="201"><a href="/other">o</a><a href="https://hentai2read.com/my_book/2/">2 - Two</a></li>
                <li data-cid="200"><a href="/other">o</a><a href="https://hentai2read.com/my_book/1/">1 - One</a></li>
            </div>
        "#;
        assert_eq!(
            parse_manga_chapters(manga_html),
            vec![
                "https://hentai2read.com/my_book/2/",
                "https://hentai2read.com/my_book/1/",
            ]
        );
    }
}
