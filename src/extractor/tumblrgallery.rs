use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://tumblrgallery.xyz";

#[derive(Debug, Clone)]
enum Mode {
    Tumblrblog { gallery_id: String },
    Post { gallery_id: String },
    Search { query: String },
}

pub struct TumblrgalleryExtractor;

fn image_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<div class="report">\s*<a class="xx-co-me" href="([^"]+)""#).unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("tumblrgallery.xyz")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["tumblrblog", "gallery", file] => {
            let id = file.strip_suffix(".html")?;
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                Some(Mode::Tumblrblog {
                    gallery_id: id.to_string(),
                })
            } else {
                None
            }
        }
        ["post", file] => {
            let id = file.strip_suffix(".html")?;
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                Some(Mode::Post {
                    gallery_id: id.to_string(),
                })
            } else {
                None
            }
        }
        ["s.php"] => {
            let query = url
                .query()?
                .split('&')
                .find_map(|pair| pair.strip_prefix("q="))
                .filter(|v| !v.is_empty())?;
            Some(Mode::Search {
                query: query.to_string(),
            })
        }
        _ => None,
    }
}

fn urls_from_page(html: &str) -> Vec<String> {
    image_link_re()
        .captures_iter(html)
        .map(|cap| join_url(ROOT, &unescape_html(&cap[1])))
        .collect()
}

fn id_from_media_url(url: &str) -> String {
    let clean = url.split(['?', '#']).next().unwrap_or(url);
    let seg = clean.rsplit('/').next().unwrap_or(clean);
    let stem = seg.rsplit_once('.').map_or(seg, |(name, _)| name);
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.len() >= 2 {
        if parts[1] == "inline" {
            parts.get(2).copied().unwrap_or(stem).to_string()
        } else {
            parts[1].to_string()
        }
    } else {
        stem.to_string()
    }
}

fn clean_post_title(html: &str) -> String {
    let raw = unescape_html(between(html, "<title>", "</title>"));
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().replace('_', "-")
}

fn build_item(
    media_url: String,
    gallery_id: &str,
    title: &str,
    folder: &str,
    search_term: Option<&str>,
    num: usize,
) -> MediaItem {
    let id = id_from_media_url(&media_url);
    let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "tumblrgallery".into());
    fields.insert("gallery_id".into(), gallery_id.to_string());
    fields.insert("title".into(), title.to_string());
    fields.insert("folder".into(), folder.to_string());
    if let Some(term) = search_term {
        fields.insert("search_term".into(), term.to_string());
        fields.insert("_directory_format".into(), "{category}/{search_term}".into());
        fields.insert(
            "_filename_format".into(),
            "{category}_{num:>03}_{gallery_id}_{id}_{title}.{extension}".into(),
        );
    }
    fields.insert("id".into(), id.clone());
    fields.insert("num".into(), num.to_string());
    fields.insert(
        "filename".into(),
        format!("tumblrgallery_{gallery_id}_{num:03}_{id}"),
    );
    fields.insert("extension".into(), ext);
    MediaItem {
        url: media_url,
        fields,
        referer: None,
    }
}

fn extract_search_gallery_ids(html: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let marker = "<div class=\"title\"><a href=\"post/";
    let mut rest = html;
    while let Some(pos) = rest.find(marker) {
        rest = &rest[pos + marker.len()..];
        if let Some(end) = rest.find(".html") {
            let id = &rest[..end];
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                ids.push(id.to_string());
            }
            rest = &rest[end + 5..];
        } else {
            break;
        }
    }
    ids
}

#[async_trait]
impl Extractor for TumblrgalleryExtractor {
    fn name(&self) -> &'static str {
        "TumblrGallery"
    }

    fn category(&self) -> &'static str {
        "tumblrgallery"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_tumblrgallery_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_tumblrgallery_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}"
    }
}

async fn emit_tumblrgallery_item(
    item: MediaItem,
    items_out: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> bool {
    if let Some(sender) = tx {
        sender.send(item).is_err()
    } else {
        items_out.push(item);
        false
    }
}

async fn extract_tumblrgallery_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported tumblrgallery URL"))?;
    match mode {
        Mode::Tumblrblog { gallery_id } => {
            let first_url = format!("{ROOT}/tumblrblog/gallery/{gallery_id}.html");
            let first_page = ctx.client.get_text(&first_url, &[]).await?;
            let title = unescape_html(between(&first_page, "<h1>", "</h1>").trim());
            let folder = format!("{gallery_id} {title}").trim().to_string();

            let mut items = Vec::new();
            let mut count = 0usize;
            let mut seen_urls = HashSet::new();
            'blog_loop: for pnum in 1..=1000 {
                let page_url = format!("{ROOT}/tumblrblog/gallery/{gallery_id}/{pnum}.html");
                let (redir_status, _) = ctx.client.redirect_location(&page_url, &[]).await?;
                if redir_status >= 300 {
                    break;
                }
                let (status, page) = ctx.client.get_text_status(&page_url, &[]).await?;
                if status >= 300 {
                    break;
                }
                let mut fresh = 0usize;
                for media_url in urls_from_page(&page) {
                    if seen_urls.insert(media_url.clone()) {
                        fresh += 1;
                        count += 1;
                        let item = build_item(
                            media_url,
                            &gallery_id,
                            &title,
                            &folder,
                            None,
                            count,
                        );
                        if emit_tumblrgallery_item(item, &mut items, tx).await {
                            break 'blog_loop;
                        }
                    }
                }
                if fresh == 0 {
                    break;
                }
            }
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Post { gallery_id } => {
            let page_url = format!("{ROOT}/post/{gallery_id}.html");
            let page = ctx.client.get_text(&page_url, &[]).await?;
            let title = clean_post_title(&page);
            let folder = format!("{gallery_id} {title}").trim().to_string();
            let urls = urls_from_page(&page);
            let items = urls
                .into_iter()
                .enumerate()
                .map(|(idx, media_url)| {
                    build_item(media_url, &gallery_id, &title, &folder, None, idx + 1)
                })
                .collect();
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Search { query } => {
            let mut items = Vec::new();
            let mut count = 0usize;
            let mut page_url = format!("{ROOT}/s.php?q={query}");
            let mut seen_pages = HashSet::new();
            let mut seen_posts = HashSet::new();

            'search_loop: for _ in 0..500 {
                if !seen_pages.insert(page_url.clone()) {
                    break;
                }
                let page = ctx.client.get_text(&page_url, &[]).await?;
                for gallery_id in extract_search_gallery_ids(&page) {
                    if !seen_posts.insert(gallery_id.clone()) {
                        continue;
                    }
                    let post_url = format!("{ROOT}/post/{gallery_id}.html");
                    let post_page = ctx.client.get_text(&post_url, &[]).await?;
                    let title = clean_post_title(&post_page);
                    for media_url in urls_from_page(&post_page) {
                        count += 1;
                        let item = build_item(
                            media_url,
                            &gallery_id,
                            &title,
                            &query,
                            Some(&query),
                            count,
                        );
                        if emit_tumblrgallery_item(item, &mut items, tx).await {
                            break 'search_loop;
                        }
                    }
                }
                let next_rel = unescape_html(between(
                    &page,
                    "</span> <a class=\"btn btn-primary\" href=\"",
                    "\"",
                ));
                if next_rel.is_empty() {
                    break;
                }
                let next_url = join_url(ROOT, &next_rel);
                if next_url == page_url {
                    break;
                }
                page_url = next_url;
            }

            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://tumblrgallery.xyz/tumblrblog/gallery/12345.html").unwrap()),
            Some(Mode::Tumblrblog { ref gallery_id }) if gallery_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://tumblrgallery.xyz/post/67890.html").unwrap()),
            Some(Mode::Post { ref gallery_id }) if gallery_id == "67890"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://tumblrgallery.xyz/s.php?q=cats").unwrap()),
            Some(Mode::Search { ref query }) if query == "cats"
        ));
        assert!(parse_mode(&Url::parse("https://tumblrgallery.xyz/s.php").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.com/post/1.html").unwrap()).is_none());
    }

    #[test]
    fn parses_urls_ids_and_search_results() {
        let html = r#"
            <title>My_Post &amp; <b>Title</b></title>
            <div class="report"> <a class="xx-co-me" href="https://img.example/tumblr_abc123_1280.jpg">x</a></div>
            <div class="report"> <a class="xx-co-me" href="/local/tumblr_inline_def456_500.png">y</a></div>
        "#;
        assert_eq!(clean_post_title(html), "My-Post & Title");
        let urls = urls_from_page(html);
        assert_eq!(urls.len(), 2);
        assert_eq!(id_from_media_url(&urls[0]), "abc123");
        assert_eq!(id_from_media_url(&urls[1]), "def456");

        let search_html = r#"
            <div class="title"><a href="post/111.html">One</a></div>
            <div class="title"><a href="post/222.html">Two</a></div>
        "#;
        assert_eq!(extract_search_gallery_ids(search_html), vec!["111", "222"]);
    }
}
