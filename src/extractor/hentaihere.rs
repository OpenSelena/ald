use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://hentaihere.com";
const IMG_CDN: &str = "https://hentaicdn.com/hentai";

enum Mode {
    Chapter { manga_id: String, chapter: String },
    Manga { manga_id: String },
}

pub struct HentaihereExtractor;

fn title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"Page 1 \| (.+) \(([^)]+)\) - Chapter \d+: (.+) by (.+) at ").unwrap()
    })
}

fn sub_chp_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<li class="sub-chp clearfix">[\s\S]*?<a href="([^"]+)""#).unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("hentaihere.com") | Some("www.hentaihere.com")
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
        ["m", series] => series
            .strip_prefix('S')
            .filter(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
            .map(|id| Mode::Manga {
                manga_id: id.to_string(),
            }),
        ["m", series, ch, ..] => series
            .strip_prefix('S')
            .filter(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
            .map(|id| Mode::Chapter {
                manga_id: id.to_string(),
                chapter: (*ch).to_string(),
            }),
        _ => None,
    }
}

fn parse_chapter_images(manga_id: &str, ch: &str, html: &str) -> Result<Vec<MediaItem>> {
    let title_tag = unescape_html(between(html, "<title>", "</title>").trim());
    let chapter_id = between(html, "report/C", "\"").to_string();
    let (manga, ch_title, author) = if let Some(caps) = title_re().captures(&title_tag) {
        (
            caps[1].to_string(),
            caps[3].to_string(),
            caps[4].to_string(),
        )
    } else {
        (String::new(), String::new(), String::new())
    };

    let raw_arr = between(html, "var rff_imageList = ", ";");
    let parts: Vec<String> = serde_json::from_str(raw_arr.trim())
        .map_err(|e| anyhow!("hentaihere S{manga_id}/{ch}: invalid imageList: {e}"))?;

    let count = parts.len();
    let mut items = Vec::with_capacity(count);
    for (idx, part) in parts.into_iter().enumerate() {
        let num = idx + 1;
        let url = format!("{IMG_CDN}{part}");
        let ext = extension_from_url(&url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "hentaihere".into());
        let (chapter_major, chapter_minor) = match ch.split_once('.') {
            Some((major, minor)) => (major.to_string(), format!(".{minor}")),
            None => (ch.to_string(), String::new()),
        };
        fields.insert("id".into(), chapter_id.clone());
        fields.insert("chapter_id".into(), chapter_id.clone());
        fields.insert("manga_id".into(), manga_id.to_string());
        fields.insert("manga".into(), manga.clone());
        fields.insert("title".into(), ch_title.clone());
        fields.insert("author".into(), author.clone());
        fields.insert("chapter".into(), chapter_major);
        fields.insert("chapter_minor".into(), chapter_minor);
        fields.insert("volume".into(), "0".into());
        fields.insert("page".into(), num.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert(
            "filename".into(),
            format!("hentaihere_S{manga_id}_{ch}_{num:03}"),
        );
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/m/S{manga_id}/{ch}/1")),
        });
    }
    Ok(items)
}

fn parse_manga_chapters(html: &str) -> Vec<String> {
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for caps in sub_chp_href_re().captures_iter(html) {
        let u = join_url(ROOT, &caps[1]);
        if seen.insert(u.clone()) {
            queue.push(u);
        }
    }
    queue
}

#[async_trait]
impl Extractor for HentaihereExtractor {
    fn name(&self) -> &'static str {
        "HentaiHere"
    }

    fn category(&self) -> &'static str {
        "hentaihere"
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
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported hentaihere URL"))?;
        match mode {
            Mode::Chapter { manga_id, chapter } => {
                let page_url = format!("{ROOT}/m/S{manga_id}/{chapter}/1");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_chapter_images(&manga_id, &chapter, &html)?,
                    queue: Vec::new(),
                })
            }
            Mode::Manga { manga_id } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/m/S{manga_id}"), &[])
                    .await?;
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
            parse_mode(&Url::parse("https://hentaihere.com/m/S12345/1/1/").unwrap()),
            Some(Mode::Chapter { manga_id, chapter }) if manga_id == "12345" && chapter == "1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://hentaihere.com/m/S12345").unwrap()),
            Some(Mode::Manga { manga_id }) if manga_id == "12345"
        ));
    }

    #[test]
    fn parses_chapter_and_manga() {
        let html = r#"
            <title>Page 1 | Title Here (Manga) - Chapter 1: Pilot by Author at HentaiHere</title>
            <a href="/report/C999">r</a>
            <script>var rff_imageList = ["/12/34/01.jpg","/12/34/02.png"];</script>
        "#;
        let items = parse_chapter_images("12345", "1", html).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://hentaicdn.com/hentai/12/34/01.jpg");
        assert_eq!(items[0].fields["manga"], "Title Here");
        assert_eq!(items[0].fields["author"], "Author");

        let manga_html = r#"<li class="sub-chp clearfix"><a href="https://hentaihere.com/m/S12345/1/1">Ch 1</a></li>"#;
        assert_eq!(
            parse_manga_chapters(manga_html),
            vec!["https://hentaihere.com/m/S12345/1/1"]
        );
    }
}
