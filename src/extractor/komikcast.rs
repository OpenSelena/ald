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
    Chapter { path: String },
    Manga { path: String },
}

pub struct KomikcastExtractor;

fn host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:www\.)?komikcast\d*\.(?:li|la|lol|com|cz|site|moe|me)$").unwrap()
    })
}

fn reader_img_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<img[^>]*\ssrc=["']([^"']+)["']"#).unwrap())
}

fn chap_item_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<a\s+class="chapter-link-item"\s+href="([^"]+)""#).unwrap()
    })
}

fn site_root(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    host_re().is_match(&host).then(|| format!("https://{host}"))
}

fn is_reserved(seg: &str) -> bool {
    matches!(
        seg,
        "chapter" | "daftar-komik" | "project" | "search" | "genre" | "page" | "wp-json"
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    site_root(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["chapter", slug, ..] if !slug.is_empty() => Some(Mode::Chapter {
            path: format!("/chapter/{slug}/"),
        }),
        ["komik", slug, ..] if !slug.is_empty() => Some(Mode::Manga {
            path: format!("/komik/{slug}/"),
        }),
        [slug] if !is_reserved(slug) => Some(Mode::Manga {
            path: format!("/{slug}/"),
        }),
        _ => None,
    }
}

fn parse_chapter_images(root: &str, path: &str, html: &str) -> Vec<MediaItem> {
    let title = unescape_html(between(html, "<title>", " - Komikcast<").trim());
    let readerarea = between(html, "<div class=\"main-reading-area", "</div");
    let urls: Vec<String> = reader_img_re()
        .captures_iter(readerarea)
        .map(|c| unescape_html(c[1].trim()))
        .filter(|u| !u.is_empty())
        .map(|u| join_url(root, &u))
        .collect();
    let slug = path.trim_matches('/').rsplit('/').next().unwrap_or("chapter");
    let (manga_name, chapter_rest) = title
        .rsplit_once(" Chapter ")
        .map(|(m, r)| (m.trim().to_string(), r.trim()))
        .unwrap_or((slug.to_string(), title.as_str()));
    let (chapter_part, chapter_title) = chapter_rest
        .split_once(" - ")
        .map(|(c, t)| (c.trim(), t.trim()))
        .unwrap_or((chapter_rest.trim(), ""));
    let (chapter_major, chapter_minor) = match chapter_part.split_once('.') {
        Some((major, minor)) => (
            major.trim_start_matches('0').to_string(),
            format!(".{minor}"),
        ),
        None => (
            chapter_part.trim_start_matches('0').to_string(),
            String::new(),
        ),
    };
    let chapter_title = if chapter_title.to_ascii_lowercase().starts_with("bahasa indonesia") {
        ""
    } else {
        chapter_title
    };
    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "komikcast".into());
        fields.insert("id".into(), slug.to_string());
        fields.insert("manga".into(), manga_name.clone());
        fields.insert("chapter".into(), chapter_major.clone());
        fields.insert("chapter_minor".into(), chapter_minor.clone());
        fields.insert("volume".into(), "0".into());
        fields.insert("title".into(), chapter_title.to_string());
        fields.insert("page".into(), num.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("komikcast_{slug}_{num:03}"));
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
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for caps in chap_item_re().captures_iter(html) {
        let u = join_url(root, &caps[1]);
        if seen.insert(u.clone()) {
            queue.push(u);
        }
    }
    queue
}

#[async_trait]
impl Extractor for KomikcastExtractor {
    fn name(&self) -> &'static str {
        "Komikcast"
    }

    fn category(&self) -> &'static str {
        "komikcast"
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
        let root = site_root(&url).ok_or_else(|| anyhow!("unsupported komikcast host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported komikcast URL"))?;
        match mode {
            Mode::Chapter { path } => {
                let html = ctx.client.get_text(&format!("{root}{path}"), &[]).await?;
                Ok(Extraction {
                    items: parse_chapter_images(&root, &path, &html),
                    queue: Vec::new(),
                })
            }
            Mode::Manga { path } => {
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
    fn route_matching() {
        for raw in [
            "https://komikcast.li/chapter/solo-leveling-chapter-10/",
            "https://komikcast02.com/komik/solo-leveling/",
            "https://komikcast.lol/solo-leveling/",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }
    }

    #[test]
    fn parses_reader_and_chapters() {
        let ch_html = r#"<title>Solo Leveling Chapter 10 Bahasa Indonesia - Komikcast</title><div class="main-reading-area"><img src="https://cdn.komik/01.jpg"><img src="https://cdn.komik/02.webp"></div>"#;
        let items = parse_chapter_images("https://komikcast.li", "/chapter/sl-10/", ch_html);
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].fields["extension"], "webp");

        let manga_html = r#"<a class="chapter-link-item" href="/chapter/sl-10/">Chapter 10</a>"#;
        assert_eq!(
            parse_manga_chapters("https://komikcast.li", manga_html),
            vec!["https://komikcast.li/chapter/sl-10/"]
        );
    }
}
