use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

enum Mode {
    Chapter { root: String, path: String },
    Manga { root: String, path: String },
}

pub struct TcbscansExtractor;

fn page_img_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<img\s+class="fixed-ratio-content"\s+src="([^"]+)""#).unwrap()
    })
}

fn chap_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="([^"]+)""#).unwrap())
}

fn site_root(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    match host.as_str() {
        "tcbscans.com" | "tcbscans.me" | "tcbonepiecechapters.com" => {
            Some("https://tcbonepiecechapters.com".to_string())
        }
        "onepiecechapters.com"
        | "onepiecechapters.me"
        | "tcb-backup.bihar-mirchi.com"
        | "tcb-backup.bihar-mirchi.me" => Some(format!("https://{host}")),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let root = site_root(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["chapters", id, slug, ..] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Chapter {
                root,
                path: format!("/chapters/{id}/{slug}"),
            })
        }
        ["mangas", id, slug, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Manga {
            root,
            path: format!("/mangas/{id}/{slug}"),
        }),
        _ => None,
    }
}

fn parse_chapter_html(root: &str, path: &str, html: &str) -> Vec<MediaItem> {
    let h1 = unescape_html(between(html, "font-bold mt-8\">", "</h1>").trim());
    let (manga, chapter) = h1
        .rsplit_once(" - Chapter ")
        .map(|(m, c)| (m.trim().to_string(), c.trim().to_string()))
        .unwrap_or_else(|| (h1.clone(), String::new()));

    let urls: Vec<String> = page_img_re()
        .captures_iter(html)
        .map(|c| join_url(root, &c[1]))
        .collect();
    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        let (chapter_major, chapter_minor) = match chapter.split_once('.') {
            Some((major, minor)) => (major.to_string(), format!(".{minor}")),
            None => (chapter.clone(), String::new()),
        };
        fields.insert("category".into(), "tcbscans".into());
        fields.insert("manga".into(), manga.clone());
        fields.insert("chapter".into(), chapter_major);
        fields.insert("chapter_minor".into(), chapter_minor);
        fields.insert("volume".into(), "0".into());
        fields.insert("title".into(), String::new());
        fields.insert("page".into(), num.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("tcbscans_{chapter}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{root}{path}")),
        });
    }
    items
}

fn parse_manga_chapters(root: &str, html: &str) -> Vec<String> {
    let scope = between(html, "class=\"col-span-2\"", "class=\"order-1");
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for block in scope.split("<a").skip(1) {
        if let Some(caps) = chap_href_re().captures(block) {
            let u = join_url(root, &caps[1]);
            if u.contains("/chapters/") && seen.insert(u.clone()) {
                queue.push(u);
            }
        }
    }
    queue
}

#[async_trait]
impl Extractor for TcbscansExtractor {
    fn name(&self) -> &'static str {
        "TCBScans"
    }

    fn category(&self) -> &'static str {
        "tcbscans"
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
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported tcbscans URL"))?;
        match mode {
            Mode::Chapter { root, path } => {
                let html = ctx.client.get_text(&format!("{root}{path}"), &[]).await?;
                Ok(Extraction {
                    items: parse_chapter_html(&root, &path, &html),
                    queue: Vec::new(),
                })
            }
            Mode::Manga { root, path } => {
                let html = ctx.client.get_text(&format!("{root}{path}"), &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_manga_chapters(&root, &html),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_html_parsing() {
        assert!(parse_mode(&Url::parse("https://tcbscans.me/chapters/77/one-piece-ch-1100").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://tcbonepiecechapters.com/chapters/77/one-piece-ch-1100").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://tcb-backup.bihar-mirchi.com/mangas/5/one-piece").unwrap()).is_some());

        let ch_html = r#"<h1 class="font-bold mt-8">One Piece - Chapter 1100</h1><img class="fixed-ratio-content" src="https://cdn.tcb/01.png">"#;
        let items = parse_chapter_html("https://tcbscans.me", "/chapters/77/op", ch_html);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].fields["manga"], "One Piece");
        assert_eq!(items[0].fields["chapter"], "1100");

        let m_html = r#"<div class="col-span-2"><a href="/chapters/77/op">Ch 1100</a></div><div class="order-1"></div>"#;
        assert_eq!(
            parse_manga_chapters("https://tcbscans.me", m_html),
            vec!["https://tcbscans.me/chapters/77/op"]
        );
    }
}
