use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.adultempire.com";
const PAGE_SIZE: usize = 24;
const MAX_PAGES: usize = 10_000;

pub struct AdultempireExtractor;

struct HtmlCursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> HtmlCursor<'a> {
    fn new(src: &'a str, pos: usize) -> Self {
        Self { src, pos }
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
        Some(
            "adultempire.com"
                | "www.adultempire.com"
                | "adultdvdempire.com"
                | "www.adultdvdempire.com"
        )
    )
}

fn parse_gallery_id(url: &Url) -> Option<String> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [id, "gallery.html"] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some((*id).to_string())
        }
        _ => None,
    }
}

fn parse_mdy_date(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut parts = trimmed.split('/');
    let (Some(m), Some(d), Some(y)) = (parts.next(), parts.next(), parts.next()) else {
        return trimmed.to_string();
    };
    if parts.next().is_some() {
        return trimmed.to_string();
    }
    match (m.parse::<u32>(), d.parse::<u32>(), y.parse::<i32>()) {
        (Ok(month), Ok(day), Ok(year))
            if (1..=12).contains(&month) && (1..=31).contains(&day) =>
        {
            format!("{year:04}-{month:02}-{day:02}T00:00:00Z")
        }
        _ => trimmed.to_string(),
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
    studio: String,
    date: String,
    actors: String,
}

fn parse_metadata(html: &str, gallery_id: &str) -> Result<GalleryMeta> {
    let start = html
        .find("<div id=\"content\">")
        .ok_or_else(|| anyhow!("adultempire {gallery_id}: gallery content not found"))?;
    let mut cur = HtmlCursor::new(html, start);
    let title = unescape_html(cur.next("title=\"", "\""));
    let studio = unescape_html(cur.next(">studio</small>", "<").trim());
    let date = parse_mdy_date(cur.next(">released</small>", "<"));
    let cast_raw = cur.next("<ul class=\"item-details item-cast-list ", "</ul>");
    let mut actors = text_nodes_after_gt(cast_raw);
    actors.sort();
    Ok(GalleryMeta {
        title,
        studio,
        date,
        actors: actors.join(", "),
    })
}

fn extract_page_images(page: &str) -> Vec<String> {
    page.split("rel=\"L\"><img src=\"")
        .skip(1)
        .filter_map(|chunk| chunk.split('"').next())
        .filter(|s| !s.is_empty())
        .map(|u| join_url(ROOT, &u.replace("_200.", "_9600.")))
        .collect()
}

fn filename_stem(url: &str) -> String {
    let path_part = url.split(['?', '#']).next().unwrap_or(url);
    let seg = path_part.rsplit('/').next().unwrap_or("");
    match seg.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => seg.to_string(),
    }
}

fn build_items(
    gallery_id: &str,
    meta: &GalleryMeta,
    urls: Vec<String>,
    page_url: &str,
    page_reverse: bool,
) -> Vec<MediaItem> {
    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "adultempire".into());
        fields.insert("gallery_id".into(), gallery_id.to_string());
        fields.insert("id".into(), gallery_id.to_string());
        fields.insert("title".into(), meta.title.clone());
        fields.insert("studio".into(), meta.studio.clone());
        fields.insert("date".into(), meta.date.clone());
        fields.insert("actors".into(), meta.actors.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), filename_stem(&media_url));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    if page_reverse {
        items.reverse();
    }
    items
}

#[async_trait]
impl Extractor for AdultempireExtractor {
    fn name(&self) -> &'static str {
        "AdultEmpire"
    }

    fn category(&self) -> &'static str {
        "adultempire"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_gallery_id(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let gallery_id =
            parse_gallery_id(&url).ok_or_else(|| anyhow!("unsupported adultempire URL"))?;
        ctx.client.set_cookie(
            ROOT,
            "ageConfirmed=true; Domain=www.adultempire.com; Path=/",
        );
        let page_reverse = ctx
            .config
            .extractor_value("adultempire", "page-reverse")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let base_url = format!("{ROOT}/{gallery_id}/gallery.html");
        let mut page = ctx.client.get_text(&base_url, &[]).await?;
        let meta = parse_metadata(&page, &gallery_id)?;

        let mut all_urls = Vec::new();
        let mut seen_urls = HashSet::new();
        for pnum in 1..=MAX_PAGES {
            let batch = extract_page_images(&page);
            let batch_len = batch.len();
            let mut added = 0usize;
            for img_url in batch {
                if seen_urls.insert(img_url.clone()) {
                    all_urls.push(img_url);
                    added += 1;
                }
            }
            if batch_len < PAGE_SIZE || added == 0 || pnum == MAX_PAGES {
                break;
            }
            let next_url = format!("{base_url}?page={}", pnum + 1);
            page = ctx.client.get_text(&next_url, &[]).await?;
        }

        Ok(Extraction {
            items: build_items(&gallery_id, &meta, all_urls, &base_url, page_reverse),
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_gallery_urls() {
        assert_eq!(
            parse_gallery_id(&Url::parse("https://www.adultempire.com/12345/gallery.html").unwrap())
                .as_deref(),
            Some("12345")
        );
        assert_eq!(
            parse_gallery_id(&Url::parse("https://adultdvdempire.com/999/gallery.html").unwrap())
                .as_deref(),
            Some("999")
        );
        assert!(
            parse_gallery_id(&Url::parse("https://www.adultempire.com/12345/movie.html").unwrap())
                .is_none()
        );
        assert!(
            parse_gallery_id(&Url::parse("https://example.com/12345/gallery.html").unwrap())
                .is_none()
        );
    }

    #[test]
    fn parses_metadata_and_images() {
        let html = r#"
            <div id="content">
            <a title="Demo &amp; Gallery"></a>
            <small>studio</small> Test Studio <
            <small>released</small> 03/15/2024 <
            <ul class="item-details item-cast-list inline">
                <li><a href="/1">Zed</a></li>
                <li><a href="/2">Amy</a></li>
            </ul>
            <a rel="L"><img src="https://imgs1.adultempire.com/123/img01_200.jpg"></a>
            <a rel="L"><img src="https://imgs1.adultempire.com/123/img02_200.png"></a>
            </div>
        "#;
        let meta = parse_metadata(html, "12345").unwrap();
        assert_eq!(meta.title, "Demo & Gallery");
        assert_eq!(meta.studio, "Test Studio");
        assert_eq!(meta.date, "2024-03-15T00:00:00Z");
        assert_eq!(meta.actors, "Amy, Zed");

        let urls = extract_page_images(html);
        assert_eq!(
            urls,
            vec![
                "https://imgs1.adultempire.com/123/img01_9600.jpg",
                "https://imgs1.adultempire.com/123/img02_9600.png",
            ]
        );
        let items = build_items(
            "12345",
            &meta,
            urls,
            "https://www.adultempire.com/12345/gallery.html",
            false,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["num"], "1");
        assert_eq!(items[1].fields["extension"], "png");
    }
}
