use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://dandadan.net";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Chapter { path: String },
    Manga,
}

pub struct DandadanExtractor;

fn chapter_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/manga/dandadan-chapter-[^/?#]+/?$").unwrap())
}

fn is_host(url: &Url) -> bool {
    match url.host_str() {
        Some(host) => {
            let host = host.to_ascii_lowercase();
            host == "dandadan.net" || host.ends_with(".dandadan.net")
        }
        None => false,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if chapter_re().is_match(path) {
        return Some(Mode::Chapter {
            path: path.to_string(),
        });
    }
    if path == "/" || path.is_empty() {
        return Some(Mode::Manga);
    }
    None
}

fn extract_iter<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after = &text[pos + begin.len()..];
        let Some(stop) = after.find(end) else {
            break;
        };
        out.push(&after[..stop]);
        text = &after[stop + end.len()..];
    }
    out
}

fn parse_chapter_html(html: &str, referer: &str, page_reverse: bool) -> Vec<MediaItem> {
    let raw_ch = between(html, "hapter ", " - ");
    let (ch_part, minor_part) = raw_ch.split_once('.').unwrap_or((raw_ch, ""));
    let chapter = ch_part
        .trim()
        .parse::<i64>()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "0".to_string());
    let chapter_minor = if minor_part.trim().is_empty() {
        String::new()
    } else {
        format!(".{}", minor_part.trim())
    };

    let mut urls: Vec<String> = extract_iter(html, "<figure", "</figure>")
        .into_iter()
        .map(|fig| unescape_html(between(fig, "src=\"", "\"")).trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| join_url(ROOT, &s))
        .collect();

    if urls.is_empty() {
        urls = extract_iter(
            html,
            "<img decoding=\"async\" class=\"aligncenter\" src=\"",
            "\"",
        )
        .into_iter()
        .map(|s| unescape_html(s).trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| join_url(ROOT, &s))
        .collect();
    }

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let page_num = if page_reverse { count - idx } else { idx + 1 };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "dandadan".into());
        fields.insert("manga".into(), "Dandadan".into());
        fields.insert("chapter".into(), chapter.clone());
        fields.insert("chapter_minor".into(), chapter_minor.clone());
        fields.insert("volume".into(), "0".into());
        fields.insert("title".into(), String::new());
        fields.insert("lang".into(), "en".into());
        fields.insert("page".into(), page_num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert(
            "filename".into(),
            format!("Dandadan_c{chapter:0>3}{chapter_minor}_{page_num:03}"),
        );
        fields.insert(
            "extension".into(),
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string()),
        );
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }
    items
}

fn parse_manga_chapters(html: &str, chapter_reverse: bool) -> Vec<String> {
    let mut chapters = Vec::new();
    let mut seen = HashSet::new();
    for post in extract_iter(html, "<li id=\"su-post", "</li>") {
        let href = unescape_html(between(post, "href=\"", "\"")).trim().to_string();
        if href.is_empty() {
            continue;
        }
        let full = join_url(ROOT, &href);
        if seen.insert(full.clone()) {
            chapters.push(full);
        }
    }
    if !chapter_reverse {
        chapters.reverse();
    }
    chapters
}

#[async_trait]
impl Extractor for DandadanExtractor {
    fn name(&self) -> &'static str {
        "Dandadan"
    }

    fn category(&self) -> &'static str {
        "dandadan"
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
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Dandadan URL"))?;
        match mode {
            Mode::Chapter { path } => {
                let host = url.host_str().unwrap_or("dandadan.net");
                let page_url = format!("{}://{host}{path}", url.scheme());
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let page_reverse = ctx
                    .config
                    .extractor_value("dandadan", "page-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(Extraction {
                    items: parse_chapter_html(&html, &page_url, page_reverse),
                    queue: Vec::new(),
                })
            }
            Mode::Manga => {
                let page_url = format!("{ROOT}/");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let chapter_reverse = ctx
                    .config
                    .extractor_value("dandadan", "chapter-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_manga_chapters(&html, chapter_reverse),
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
        assert_eq!(
            parse_mode(&Url::parse("https://dandadan.net/manga/dandadan-chapter-123/").unwrap()),
            Some(Mode::Chapter {
                path: "/manga/dandadan-chapter-123/".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://www.dandadan.net/").unwrap()),
            Some(Mode::Manga)
        );
        assert_eq!(
            parse_mode(&Url::parse("https://w6.dandadan.net/manga/dandadan-chapter-1/").unwrap()),
            Some(Mode::Chapter {
                path: "/manga/dandadan-chapter-1/".into(),
            })
        );
        assert!(parse_mode(&Url::parse("https://dandadan.net/other/").unwrap()).is_none());
    }

    #[test]
    fn parses_chapter_and_manga_html() {
        let ch_fig = r#"
            <h1>Dandadan Chapter 123.5 - Title</h1>
            <figure><img src="https://cdn.dandadan/1.jpg" /></figure>
            <figure><img src="/imgs/2.png" /></figure>
        "#;
        let items = parse_chapter_html(ch_fig, "https://dandadan.net/manga/dandadan-chapter-123-5/", false);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["chapter"], "123");
        assert_eq!(items[0].fields["chapter_minor"], ".5");
        assert_eq!(items[1].url, "https://dandadan.net/imgs/2.png");

        let ch_fallback = r#"
            <h1>Chapter 5 - Extra</h1>
            <img decoding="async" class="aligncenter" src="https://cdn.dandadan/a.webp">
        "#;
        let items2 = parse_chapter_html(ch_fallback, "https://dandadan.net/manga/dandadan-chapter-5/", false);
        assert_eq!(items2.len(), 1);
        assert_eq!(items2[0].url, "https://cdn.dandadan/a.webp");

        let manga_html = r#"
            <li id="su-post-2"><a href="/manga/dandadan-chapter-2/">2</a></li>
            <li id="su-post-1"><a href="/manga/dandadan-chapter-1/">1</a></li>
        "#;
        assert_eq!(
            parse_manga_chapters(manga_html, false),
            vec![
                "https://dandadan.net/manga/dandadan-chapter-1/",
                "https://dandadan.net/manga/dandadan-chapter-2/",
            ]
        );
    }
}
