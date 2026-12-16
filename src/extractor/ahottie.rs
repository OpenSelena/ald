use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://ahottie.top";
const MAX_PAGES: usize = 10_000;

enum Mode {
    Gallery { id: String },
    Tag { tag: String },
    Search { params: Vec<(String, String)> },
}

pub struct AhottieExtractor;

struct HtmlCursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> HtmlCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn next(&mut self, begin: &str, end: &str) -> &'a str {
        let Some(rel_b) = self.src[self.pos..].find(begin) else {
            return "";
        };
        let val_start = self.pos + rel_b + begin.len();
        let Some(rel_e) = self.src[val_start..].find(end) else {
            return "";
        };
        let val_end = val_start + rel_e;
        self.pos = val_end + end.len();
        &self.src[val_start..val_end]
    }
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("ahottie.top" | "www.ahottie.top")
    )
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["albums", id] if is_word(id) => Some(Mode::Gallery {
            id: (*id).to_string(),
        }),
        ["tags", tag] if !tag.is_empty() => Some(Mode::Tag {
            tag: (*tag).to_string(),
        }),
        ["search"] if url.query().is_some_and(|q| !q.is_empty()) => {
            let params = url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            Some(Mode::Search { params })
        }
        _ => None,
    }
}

fn rextr<'a>(text: &'a str, begin: &str, end: &str, pos: usize) -> &'a str {
    let prefix = &text[..pos.min(text.len())];
    let Some(start) = prefix.rfind(begin).map(|i| i + begin.len()) else {
        return "";
    };
    let rest = &text[start..];
    match rest.find(end) {
        Some(stop) => &rest[..stop],
        None => "",
    }
}

fn text_nodes_after_gt(raw: &str) -> Vec<String> {
    let Some((_, body)) = raw.split_once('>') else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for chunk in body.split('<') {
        let text = chunk
            .split_once('>')
            .map(|(_, after)| after)
            .unwrap_or(chunk);
        let cleaned = unescape_html(text).trim().to_string();
        if !cleaned.is_empty() {
            out.push(cleaned);
        }
    }
    out
}

struct GalleryMeta {
    title: String,
    date: String,
    tags: String,
}

fn parse_gallery_metadata(page: &str) -> GalleryMeta {
    let mut cur = HtmlCursor::new(page);
    let raw_title = cur.next("<title>", "<");
    let title = unescape_html(
        raw_title
            .rsplit_once(" | ")
            .map(|(left, _)| left)
            .unwrap_or(raw_title)
            .trim(),
    );
    let date = cur.next("datetime=\"", "\"").trim().to_string();
    let tags = text_nodes_after_gt(cur.next("<i ", "</div>")).join(", ");
    GalleryMeta { title, date, tags }
}

fn parse_gallery_page_images(page: &str) -> (Vec<String>, Option<String>) {
    let pos = page.find("<time ").map(|i| i + 1).unwrap_or(0);
    let slice = &page[pos..];
    let urls: Vec<String> = slice
        .split("\" src=\"")
        .skip(1)
        .filter_map(|chunk| chunk.split('"').next())
        .filter(|s| !s.is_empty())
        .map(|u| join_url(ROOT, u))
        .collect();

    let next_url = slice.find("rel=\"next\"").and_then(|rel_pos| {
        let abs_pos = pos + rel_pos;
        let href = rextr(page, "href=\"", "\"", abs_pos);
        (!href.is_empty()).then(|| join_url(ROOT, &unescape_html(href)))
    });

    (urls, next_url)
}

fn nameext_from_url(url: &str) -> (String, String) {
    let path_part = url.split(['?', '#']).next().unwrap_or(url);
    let seg = path_part.rsplit('/').next().unwrap_or("");
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (decoded.into_owned(), String::new()),
    }
}

fn build_gallery_items(
    gallery_id: &str,
    meta: &GalleryMeta,
    urls: Vec<String>,
    page_reverse: bool,
) -> Vec<MediaItem> {
    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let (stem, ext) = nameext_from_url(&media_url);
        let ext = if ext.is_empty() {
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
        } else {
            ext
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "ahottie".into());
        fields.insert("gallery_id".into(), gallery_id.to_string());
        fields.insert("id".into(), gallery_id.to_string());
        fields.insert("title".into(), meta.title.clone());
        fields.insert("date".into(), meta.date.clone());
        fields.insert("tags".into(), meta.tags.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: None,
        });
    }
    if page_reverse {
        items.reverse();
    }
    items
}

fn parse_listing_albums(page: &str) -> (Vec<String>, bool) {
    let mut urls = Vec::new();
    for block in page.split("<div class=\"relative\">").skip(1) {
        let card = block.split("</div>").next().unwrap_or("");
        let href = between(card, " href=\"", "\"");
        if !href.is_empty() {
            urls.push(join_url(ROOT, &unescape_html(href)));
        }
    }
    let has_next = page.contains("rel=\"next\"");
    (urls, has_next)
}

fn build_listing_url(base: &str, params: &[(String, String)], page: usize) -> String {
    let mut ser = Serializer::new(String::new());
    for (k, v) in params {
        if k != "page" {
            ser.append_pair(k, v);
        }
    }
    ser.append_pair("page", &page.to_string());
    format!("{base}?{}", ser.finish())
}

async fn paginate_albums(
    ctx: &Ctx<'_>,
    base: &str,
    params: &[(String, String)],
) -> Result<Vec<String>> {
    let mut page_num = params
        .iter()
        .find(|(k, _)| k == "page")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let mut queue = Vec::new();
    let mut seen_albums = HashSet::new();

    for _ in 0..MAX_PAGES {
        let page_url = build_listing_url(base, params, page_num);
        let page = ctx.client.get_text(&page_url, &[]).await?;
        let (albums, has_next) = parse_listing_albums(&page);
        let mut added = 0usize;
        for album in albums {
            if seen_albums.insert(album.clone()) {
                queue.push(album);
                added += 1;
            }
        }
        if !has_next || added == 0 {
            break;
        }
        page_num += 1;
    }
    Ok(queue)
}

#[async_trait]
impl Extractor for AhottieExtractor {
    fn name(&self) -> &'static str {
        "Ahottie"
    }

    fn category(&self) -> &'static str {
        "ahottie"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported ahottie URL"))?;
        match mode {
            Mode::Gallery { id } => {
                let page_reverse = ctx
                    .config
                    .extractor_value("ahottie", "page-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut cur_url = format!("{ROOT}/albums/{id}");
                let mut page = ctx.client.get_text(&cur_url, &[]).await?;
                let meta = parse_gallery_metadata(&page);

                let mut all_urls = Vec::new();
                let mut seen_pages = HashSet::new();
                seen_pages.insert(cur_url.clone());

                for _ in 0..MAX_PAGES {
                    let (urls, next) = parse_gallery_page_images(&page);
                    all_urls.extend(urls);
                    let Some(next_url) = next else {
                        break;
                    };
                    if !seen_pages.insert(next_url.clone()) {
                        break;
                    }
                    cur_url = next_url;
                    page = ctx.client.get_text(&cur_url, &[]).await?;
                }

                Ok(Extraction {
                    items: build_gallery_items(&id, &meta, all_urls, page_reverse),
                    queue: Vec::new(),
                })
            }
            Mode::Tag { tag } => {
                let queue = paginate_albums(ctx, &format!("{ROOT}/tags/{tag}"), &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { params } => {
                let queue = paginate_albums(ctx, &format!("{ROOT}/search"), &params).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{date:%Y-%m-%d} {title} ({gallery_id})"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}_{filename}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(parse_mode(&Url::parse("https://ahottie.top/albums/1234567890").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://www.ahottie.top/tags/cosplay").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://ahottie.top/search?kw=demo").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://ahottie.top/search").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.com/albums/123").unwrap()).is_none());
    }

    #[test]
    fn parses_gallery_and_listing() {
        let html = r#"
            <title>Test Set | Ahottie</title>
            <time datetime="2025-05-01T12:30:00Z">May 1</time>
            <i class="icon"></i><a href="/tags/a">alpha</a><a href="/tags/b">beta</a></div>
            <img class="p" src="https://cdn.ahottie.top/001.jpg">
            <img class="p" src="https://cdn.ahottie.top/002.png">
            <a href="https://ahottie.top/albums/1234567890?page=2" rel="next">Next</a>
        "#;
        let meta = parse_gallery_metadata(html);
        assert_eq!(meta.title, "Test Set");
        assert_eq!(meta.date, "2025-05-01T12:30:00Z");
        assert_eq!(meta.tags, "alpha, beta");

        let (urls, next) = parse_gallery_page_images(html);
        assert_eq!(
            urls,
            vec![
                "https://cdn.ahottie.top/001.jpg",
                "https://cdn.ahottie.top/002.png",
            ]
        );
        assert_eq!(
            next.as_deref(),
            Some("https://ahottie.top/albums/1234567890?page=2")
        );

        let items = build_gallery_items("1234567890", &meta, urls, false);
        assert_eq!(items.len(), 2);
        assert!(items[0].referer.is_none());
        assert_eq!(items[0].fields["num"], "1");
        assert_eq!(items[1].fields["filename"], "002");

        let listing = r#"
            <div class="relative"><a href="/albums/abc123"><img alt="Set%20One"></a><time datetime="2025-01-01"></time></div>
            <a href="?page=2" rel="next">Next</a>
        "#;
        let (albums, has_next) = parse_listing_albums(listing);
        assert_eq!(albums, vec!["https://ahottie.top/albums/abc123"]);
        assert!(has_next);
    }
}
