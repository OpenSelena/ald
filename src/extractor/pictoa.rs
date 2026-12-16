use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://pictoa.com";

pub struct PictoaExtractor;

enum Mode {
    Image { album_id: String, image_id: String },
    Album { album_id: String },
}

fn host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\w+\.)?pictoa\.com(\.de)?$").unwrap())
}

fn image_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/albums/(?:[\w-]+-)?(\d+)/(\d+)").unwrap())
}

fn album_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/albums/(?:[\w-]+-)?(\d+)\.html$").unwrap())
}

fn is_host(url: &Url) -> bool {
    url.host_str()
        .map(|h| h.to_ascii_lowercase())
        .is_some_and(|h| host_re().is_match(&h))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if let Some(caps) = image_path_re().captures(path) {
        return Some(Mode::Image {
            album_id: caps[1].to_string(),
            image_id: caps[2].to_string(),
        });
    }
    if let Some(caps) = album_path_re().captures(path) {
        return Some(Mode::Album {
            album_id: caps[1].to_string(),
        });
    }
    None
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

fn nameext_from_url(raw_url: &str, default_ext: &str) -> (String, String) {
    let without_frag = raw_url.split('#').next().unwrap_or(raw_url);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let last_seg = without_query.rsplit('/').next().unwrap_or("");
    let cleaned_seg = last_seg.split(':').next().unwrap_or(last_seg);
    let decoded = percent_decode_str(cleaned_seg).decode_utf8_lossy();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    (decoded.into_owned(), default_ext.to_string())
}

fn parse_image_html(album_id: &str, image_id: &str, html: &str) -> Result<MediaItem> {
    let page_url = format!("{ROOT}/albums/{album_id}/{image_id}.html");
    let og_title = between(html, "property=\"og:title\" content=\"", "\"");
    let album_title = unescape_html(
        og_title
            .rsplit_once(" #")
            .map_or(og_title, |(head, _)| head)
            .trim(),
    );
    let raw_image_url = between(html, "property=\"og:image\" content=\"", "\"");
    if raw_image_url.is_empty() {
        return Err(anyhow!("pictoa {album_id}/{image_id}: missing og:image URL"));
    }
    let image_url = join_url(ROOT, &unescape_html(raw_image_url));
    let (stem, ext) = nameext_from_url(&image_url, "jpg");

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "pictoa".into());
    fields.insert("album_id".into(), album_id.to_string());
    fields.insert("album_title".into(), album_title);
    fields.insert("id".into(), image_id.to_string());
    fields.insert("url".into(), image_url.clone());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);

    Ok(MediaItem {
        url: image_url,
        fields,
        referer: Some(page_url),
    })
}

fn parse_album_page(html: &str) -> (Vec<String>, Option<String>) {
    let container = {
        let primary = between(html, "<main>", "<span id=\"flag\" >");
        if primary.is_empty() {
            between(html, "<main>", "<span id=\"flag\"")
        } else {
            primary
        }
    };
    let urls = extract_all_between(container, "<a rel=\"nofollow\" href=\"", "\"")
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(|raw| join_url(ROOT, &unescape_html(raw)))
        .collect();
    let next_raw = between(html, "<link rel=\"next\" href=\"", "\"");
    let next = if next_raw.is_empty() {
        None
    } else {
        Some(join_url(ROOT, &unescape_html(next_raw)))
    };
    (urls, next)
}

#[async_trait]
impl Extractor for PictoaExtractor {
    fn name(&self) -> &'static str {
        "Pictoa"
    }

    fn category(&self) -> &'static str {
        "pictoa"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{album_id} {album_title}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported pictoa URL: {url}"))?;
        match mode {
            Mode::Image { album_id, image_id } => {
                let page_url = format!("{ROOT}/albums/{album_id}/{image_id}.html");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: vec![parse_image_html(&album_id, &image_id, &html)?],
                    queue: Vec::new(),
                })
            }
            Mode::Album { album_id } => {
                let mut cur = format!("{ROOT}/albums/{album_id}.html");
                let mut seen_pages = HashSet::new();
                let mut seen_urls = HashSet::new();
                let mut queue = Vec::new();

                for _ in 0..500 {
                    if !seen_pages.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[]).await?;
                    let (urls, next) = parse_album_page(&html);
                    for u in urls {
                        if seen_urls.insert(u.clone()) {
                            queue.push(u);
                        }
                    }
                    let Some(next_url) = next else {
                        break;
                    };
                    cur = next_url;
                }

                Ok(Extraction {
                    items: Vec::new(),
                    queue,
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
            parse_mode(&Url::parse("https://www.pictoa.com/albums/NAME-12345/67890.html").unwrap()),
            Some(Mode::Image { album_id, image_id }) if album_id == "12345" && image_id == "67890"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://de.pictoa.com.de/albums/12345.html").unwrap()),
            Some(Mode::Album { album_id }) if album_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pictoa.com/albums/NAME-12345.html").unwrap()),
            Some(Mode::Album { album_id }) if album_id == "12345"
        ));
        assert!(parse_mode(&Url::parse("https://pictoa.com/categories/test").unwrap()).is_none());
    }

    #[test]
    fn parses_image_and_album_html() {
        let img_html = r#"
            <meta property="og:title" content="Summer &amp; Sun #4">
            <meta property="og:image" content="https://img.pictoa.com/media/12/34/67890.jpg">
        "#;
        let item = parse_image_html("12345", "67890", img_html).unwrap();
        assert_eq!(item.url, "https://img.pictoa.com/media/12/34/67890.jpg");
        assert_eq!(item.fields["album_title"], "Summer & Sun");
        assert_eq!(item.fields["id"], "67890");
        assert_eq!(item.fields["extension"], "jpg");

        let album_html = r#"
            <h1>Summer &amp; Sun</h1>
            <main>
                <a rel="nofollow" href="/albums/12345/111.html">1</a>
                <a rel="nofollow" href="https://www.pictoa.com/albums/12345/222.html">2</a>
            <span id="flag" ></span>
            </main>
            <link rel="next" href="/albums/12345.html?page=2">
        "#;
        let (urls, next) = parse_album_page(album_html);
        assert_eq!(
            urls,
            vec![
                "https://pictoa.com/albums/12345/111.html",
                "https://www.pictoa.com/albums/12345/222.html"
            ]
        );
        assert_eq!(
            next.as_deref(),
            Some("https://pictoa.com/albums/12345.html?page=2")
        );
    }
}
