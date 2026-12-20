use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://myhentaigallery.com";

enum Mode {
    Gallery { id: String },
    Tag { path_and_query: String },
}

pub struct MyhentaigalleryExtractor;

fn inner_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<div\s+class="comic-inner"[\s\S]*?<a[^>]*\shref="([^"]+)""#).unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("myhentaigallery.com") | Some("www.myhentaigallery.com")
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
        ["g", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Gallery {
            id: (*id).to_string(),
        }),
        ["gallery", "thumbnails" | "show", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Gallery {
                id: (*id).to_string(),
            })
        }
        ["g", kind, id, ..]
            if matches!(*kind, "artist" | "category" | "group" | "parody")
                && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            let mut path = url.path().to_string();
            if let Some(q) = url.query() {
                path.push('?');
                path.push_str(q);
            }
            Some(Mode::Tag {
                path_and_query: path,
            })
        }
        _ => None,
    }
}

fn split_html_values(input: &str) -> String {
    let mut values = Vec::new();
    let mut current = String::new();
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => {
                let trimmed = unescape_html(current.trim());
                if !trimmed.is_empty() {
                    values.push(trimmed);
                }
                current.clear();
                in_tag = true;
            }
            '>' => in_tag = false,
            _ if !in_tag => current.push(ch),
            _ => {}
        }
    }
    let trimmed = unescape_html(current.trim());
    if !trimmed.is_empty() {
        values.push(trimmed);
    }
    values.join(", ")
}

fn metadata_section(html: &str, label: &str) -> String {
    let marker = format!("        {label}:");
    let Some(pos) = html.find(&marker) else {
        return String::new();
    };
    let rest = &html[pos + marker.len()..];
    let end = rest.find("</div>").unwrap_or(rest.len());
    split_html_values(&rest[..end])
}

fn parse_gallery_html(id: &str, html: &str) -> Result<Vec<MediaItem>> {
    let raw_title = between(html, "<div class=\"comic-description\">\n", "</h1>").trim();
    let title = unescape_html(raw_title.strip_prefix("<h1>").unwrap_or(raw_title).trim());
    if title.is_empty() && html.matches("class=\"comic-thumb\"").count() == 0 {
        return Err(anyhow!("myhentaigallery {id}: gallery not found"));
    }
    let tags = metadata_section(html, "Categories");
    let artist = metadata_section(html, "Artists");
    let group = metadata_section(html, "Groups");
    let parodies = metadata_section(html, "Parodies");

    let urls: Vec<String> = html
        .split("class=\"comic-thumb\"")
        .skip(1)
        .filter_map(|chunk| {
            let block = chunk.split("</div>").next()?;
            let src = between(block, "src=\"", "\"");
            (!src.is_empty()).then(|| join_url(ROOT, &unescape_html(src).replace("/thumbnail/", "/original/")))
        })
        .collect();

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "myhentaigallery".into());
        fields.insert("id".into(), id.to_string());
        fields.insert("gallery_id".into(), id.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("tags".into(), tags.clone());
        fields.insert("artist".into(), artist.clone());
        fields.insert("group".into(), group.clone());
        fields.insert("parodies".into(), parodies.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("myhentaigallery_{id}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/g/{id}")),
        });
    }
    Ok(items)
}

fn next_page_url(html: &str) -> Option<String> {
    let pos = html.find(">Next<")?;
    let before = &html[..pos];
    let href_pos = before.rfind("href=\"")?;
    let after = &before[href_pos + 6..];
    let end = after.find('"')?;
    let raw = &after[..end];
    (!raw.is_empty()).then(|| join_url(ROOT, &unescape_html(raw)))
}

#[async_trait]
impl Extractor for MyhentaigalleryExtractor {
    fn name(&self) -> &'static str {
        "MyHentaiGallery"
    }

    fn category(&self) -> &'static str {
        "myhentaigallery"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {artist:?[/] /J, }{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported myhentaigallery URL"))?;
        match mode {
            Mode::Gallery { id } => {
                let page_url = format!("{ROOT}/g/{id}");
                let html = ctx
                    .client
                    .get_text(&page_url, &[("Referer", page_url.as_str())])
                    .await?;
                Ok(Extraction {
                    items: parse_gallery_html(&id, &html)?,
                    queue: Vec::new(),
                })
            }
            Mode::Tag { path_and_query } => {
                let mut cur = join_url(ROOT, &path_and_query);
                let mut seen_pages = HashSet::new();
                let mut seen_gals = HashSet::new();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    if !seen_pages.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[]).await?;
                    for caps in inner_href_re().captures_iter(&html) {
                        let u = join_url(ROOT, &caps[1]);
                        if seen_gals.insert(u.clone()) {
                            queue.push(u);
                        }
                    }
                    let Some(next) = next_page_url(&html) else {
                        break;
                    };
                    cur = next;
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
    fn route_and_html_parsing() {
        for raw in [
            "https://myhentaigallery.com/g/12345",
            "https://myhentaigallery.com/gallery/thumbnails/12345",
            "https://myhentaigallery.com/g/category/99",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let html = "<div class=\"comic-description\">\n<h1>Demo Comic</h1></div><div class=\"comic-thumb\"><img src=\"https://myhentaigallery.com/comics/thumbnail/12345/001.jpg\"></div>";
        let items = parse_gallery_html("12345", html).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].url,
            "https://myhentaigallery.com/comics/original/12345/001.jpg"
        );
        assert_eq!(items[0].fields["title"], "Demo Comic");
    }
}
