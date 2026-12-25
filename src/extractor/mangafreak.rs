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
    Chapter {
        slug: String,
        ch_str: String,
    },
    Manga {
        slug: String,
    },
}

pub struct MangafreakExtractor;

fn host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:ww[\dw]\.)?mangafreak\.me$").unwrap())
}

fn chap_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^Read1_([^/?#]+)_(\d+[a-z]?)$").unwrap())
}

fn img_cdn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"src="(https://images\.mangafreak\.me/mangas/[^"]+)""#).unwrap())
}

fn row_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<tr[\s\S]*?<a\s+href="([^"]+)""#).unwrap())
}

fn chapter_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="(/Read1_[^"?#]+)""#).unwrap())
}

fn site_root(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    host_re().is_match(&host).then(|| format!("https://{host}"))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    site_root(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["Manga", slug] if !slug.is_empty() => Some(Mode::Manga {
            slug: (*slug).to_string(),
        }),
        [seg, ..] => chap_path_re().captures(seg).map(|caps| Mode::Chapter {
            slug: caps[1].to_string(),
            ch_str: caps[2].to_string(),
        }),
        _ => None,
    }
}

fn parse_chapter_html(root: &str, slug: &str, ch_str: &str, html: &str) -> Vec<MediaItem> {
    let manga = unescape_html(between(html, "<title>Read ", " Chapter ").trim());
    let raw_title = unescape_html(between(html, "selected=\"selected\">", "<"));
    let title = raw_title
        .split_once(": ")
        .map(|(_, t)| t.to_string())
        .unwrap_or_default();
    let digit_len = ch_str.chars().take_while(|c| c.is_ascii_digit()).count();
    let (chapter_no, chapter_minor) = ch_str.split_at(digit_len);
    let urls: Vec<String> = img_cdn_re()
        .captures_iter(html)
        .map(|c| c[1].to_string())
        .collect();
    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "mangafreak".into());
        fields.insert("id".into(), format!("{slug}_{ch_str}"));
        fields.insert("manga".into(), manga.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("chapter".into(), chapter_no.to_string());
        fields.insert("chapter_minor".into(), chapter_minor.to_string());
        fields.insert("page".into(), num.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert(
            "filename".into(),
            format!("mangafreak_{slug}_{ch_str}_{num:03}"),
        );
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{root}/Read1_{slug}_{ch_str}")),
        });
    }
    items
}

fn parse_manga_chapters(root: &str, html: &str) -> Vec<String> {
    let table = between(html, "<table>", "</table>");
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for caps in row_href_re().captures_iter(table) {
        let u = join_url(root, &caps[1]);
        if seen.insert(u.clone()) {
            queue.push(u);
        }
    }
    if !queue.is_empty() {
        return queue;
    }
    // 2026 layout: no chapter table any more, just a list of
    // `<a class="chapter-link" href="/Read1_<slug>_<chapter>">` entries.
    for caps in chapter_href_re().captures_iter(html) {
        let u = join_url(root, &caps[1]);
        if seen.insert(u.clone()) {
            queue.push(u);
        }
    }
    queue
}

#[async_trait]
impl Extractor for MangafreakExtractor {
    fn name(&self) -> &'static str {
        "MangaFreak"
    }

    fn category(&self) -> &'static str {
        "mangafreak"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let root = site_root(&url).ok_or_else(|| anyhow!("unsupported mangafreak host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported mangafreak URL"))?;
        match mode {
            Mode::Chapter { slug, ch_str } => {
                let page_url = format!("{root}/Read1_{slug}_{ch_str}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_chapter_html(&root, &slug, &ch_str, &html),
                    queue: Vec::new(),
                })
            }
            Mode::Manga { slug } => {
                let html = ctx
                    .client
                    .get_text(&format!("{root}/Manga/{slug}"), &[])
                    .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_manga_chapters(&root, &html),
                })
            }
        }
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

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_html_parsing() {
        assert!(matches!(
            parse_mode(&Url::parse("https://ww2.mangafreak.me/Read1_Onepunch_Man_1").unwrap()),
            Some(Mode::Chapter { slug, ch_str }) if slug == "Onepunch_Man" && ch_str == "1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://ww2.mangafreak.me/Manga/Onepunch_Man").unwrap()),
            Some(Mode::Manga { slug }) if slug == "Onepunch_Man"
        ));

        let ch_html = r#"<title>Read Onepunch Man Chapter 1</title><img src="https://images.mangafreak.me/mangas/opm/1/01.jpg">"#;
        let items = parse_chapter_html("https://ww2.mangafreak.me", "opm", "1", ch_html);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].fields["manga"], "Onepunch Man");

        let m_html = r#"<table><tr><td><a href="/Read1_Onepunch_Man_1">Ch 1</a></td></tr></table>"#;
        assert_eq!(
            parse_manga_chapters("https://ww2.mangafreak.me", m_html),
            vec!["https://ww2.mangafreak.me/Read1_Onepunch_Man_1"]
        );

        // 2026 layout has no chapter table
        let grid = r#"<div><a class="chapter-link" href="/Read1_Onepunch_Man_246">246</a>
            <a class="chapter-link" href="/Read1_Onepunch_Man_245">245</a></div>"#;
        assert_eq!(
            parse_manga_chapters("https://ww2.mangafreak.me", grid),
            vec![
                "https://ww2.mangafreak.me/Read1_Onepunch_Man_246",
                "https://ww2.mangafreak.me/Read1_Onepunch_Man_245",
            ]
        );
    }
}
