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
    /// Current layout: `/original/<bookid>-<slug>` (series page) and
    /// `/reader/<bookid>-<slug>/<chapterid>/page-N` (reader page).
    New { path: String },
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
        // current layout, e.g. /original/13812-amazon-elixir and
        // /reader/13812-amazon-elixir/20902/page-1
        [first @ ("original" | "reader"), rest @ ..] if !rest.is_empty() => {
            let mut path = String::from("/");
            path.push_str(first);
            for seg in rest {
                path.push('/');
                path.push_str(seg);
            }
            Some(Mode::New { path })
        }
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

/// The 2026 site is an Inertia app: every page ships its data as a
/// `<script type="application/json">` block holding
/// `{"component": ..., "props": {...}}`. Return the first such block.
fn inertia_props(html: &str) -> Option<serde_json::Value> {
    let mut rest = html;
    while let Some(start) = rest.find("type=\"application/json\"") {
        let after = &rest[start..];
        let open = after.find('>')?;
        let body = &after[open + 1..];
        let close = body.find("</script>")?;
        let raw = body[..close].trim();
        if raw.starts_with('{') {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
                if let Some(props) = value.get("props") {
                    return Some(props.clone());
                }
            }
        }
        rest = &body[close..];
    }
    None
}

/// Chapter URLs from a current series page.
fn parse_new_series(props: &serde_json::Value) -> Vec<String> {
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    if let Some(chapters) = props.get("chapters").and_then(serde_json::Value::as_array) {
        for ch in chapters {
            if let Some(u) = ch.get("url").and_then(serde_json::Value::as_str) {
                let u = join_url(ROOT, u);
                if seen.insert(u.clone()) {
                    queue.push(u);
                }
            }
        }
    }
    queue
}

/// Images from a current reader page.
fn parse_new_chapter(props: &serde_json::Value, path: &str) -> Result<Vec<MediaItem>> {
    let images: Vec<String> = props
        .get("images")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if images.is_empty() {
        return Err(anyhow!("hentai2read {path}: no images in reader page"));
    }

    let book = props.get("book").cloned().unwrap_or_default();
    let chapter = props.get("chapter").cloned().unwrap_or_default();
    let manga = book
        .get("title")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let manga_id = book
        .get("id")
        .map(|v| v.to_string().trim_matches('"').to_string())
        .unwrap_or_default();
    let chapter_id = chapter
        .get("id")
        .map(|v| v.to_string().trim_matches('"').to_string())
        .unwrap_or_default();
    let chapter_number = chapter
        .get("number")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let label = chapter
        .get("label")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    // `label` is "Chapter 1: Title"; keep only the title part.
    let ch_title = label
        .split_once(':')
        .map(|(_, t)| t.trim().to_string())
        .unwrap_or_default();

    let count = images.len();
    let mut items = Vec::with_capacity(count);
    for (idx, image) in images.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&image).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        let (chapter_major, chapter_minor) = match chapter_number.split_once('.') {
            Some((major, minor)) => (major.to_string(), format!(".{minor}")),
            None => (chapter_number.clone(), String::new()),
        };
        fields.insert("category".into(), "hentai2read".into());
        fields.insert("id".into(), chapter_id.clone());
        fields.insert("chapter_id".into(), chapter_id.clone());
        fields.insert("manga_id".into(), manga_id.clone());
        fields.insert("manga".into(), manga.clone());
        fields.insert("title".into(), ch_title.clone());
        fields.insert("chapter".into(), chapter_major);
        fields.insert("chapter_minor".into(), chapter_minor);
        fields.insert("volume".into(), "0".into());
        fields.insert("page".into(), num.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert(
            "filename".into(),
            format!("hentai2read_{chapter_id}_{num:03}"),
        );
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: image,
            fields,
            referer: Some(join_url(ROOT, path)),
        });
    }
    Ok(items)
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
                let mut queue = parse_manga_chapters(&html);
                if queue.is_empty() {
                    // 2026 layout: /slug/ redirects to /original/<id>-<slug>
                    if let Some(props) = inertia_props(&html) {
                        queue = parse_new_series(&props);
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::New { path } => {
                let html = ctx.client.get_text(&join_url(ROOT, &path), &[]).await?;
                let props = inertia_props(&html)
                    .ok_or_else(|| anyhow!("hentai2read {path}: no page data"))?;
                if path.starts_with("/reader/") {
                    Ok(Extraction {
                        items: parse_new_chapter(&props, &path)?,
                        queue: Vec::new(),
                    })
                } else if path.starts_with("/original/") {
                    let queue = parse_new_series(&props);
                    if queue.is_empty() {
                        return Err(anyhow!("hentai2read {path}: no chapters found"));
                    }
                    Ok(Extraction {
                        items: Vec::new(),
                        queue,
                    })
                } else {
                    Err(anyhow!("unsupported hentai2read URL"))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_layout_routes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://hentai2read.com/original/13812-amazon-elixir").unwrap()),
            Some(Mode::New { path }) if path == "/original/13812-amazon-elixir"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://hentai2read.com/reader/13812-amazon-elixir/20902/page-1").unwrap()),
            Some(Mode::New { path }) if path == "/reader/13812-amazon-elixir/20902/page-1"
        ));
    }

    #[test]
    fn parses_inertia_page_data() {
        let html = r#"<script data-page="app" type="application/json">
            {"component":"Book/Show","props":{"chapters":[{"id":20902,"number":"1","url":"/reader/13812-amazon-elixir/20902/page-1"}]}}
        </script>"#;
        let props = inertia_props(html).expect("props");
        assert_eq!(
            parse_new_series(&props),
            vec!["https://hentai2read.com/reader/13812-amazon-elixir/20902/page-1"]
        );

        let reader = r#"{"component":"Reader/Show","props":{
            "book":{"id":13812,"title":"Amazon Elixir"},
            "chapter":{"id":20902,"label":"Chapter 1: Amazon Elixir","number":"1"},
            "images":["https://hentaicdn.com/hentai/13812/1/hcdn0001.jpg","https://hentaicdn.com/hentai/13812/1/hcdn0002.jpg"]}}"#;
        let props: serde_json::Value = serde_json::from_str(reader).expect("reader json");
        let props = props.get("props").expect("props");
        let items = parse_new_chapter(props, "/reader/13812-amazon-elixir/20902/page-1").unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://hentaicdn.com/hentai/13812/1/hcdn0001.jpg");
        assert_eq!(items[0].fields["manga"], "Amazon Elixir");
        assert_eq!(items[0].fields["manga_id"], "13812");
        assert_eq!(items[0].fields["chapter_id"], "20902");
        assert_eq!(items[0].fields["chapter"], "1");
        assert_eq!(items[0].fields["page"], "1");
        assert_eq!(items[1].fields["page"], "2");
    }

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
