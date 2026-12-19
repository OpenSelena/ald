use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://imgth.com";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Mode {
    gallery_id: String,
}

struct GalleryMeta {
    gallery_id: String,
    title: String,
    count: String,
    date: String,
    user: String,
}

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let Some(start) = self.rest.find(begin).map(|i| i + begin.len()) else {
            return "";
        };
        let after = &self.rest[start..];
        let Some(stop) = after.find(end) else {
            return "";
        };
        self.rest = &after[stop + end.len()..];
        &after[..stop]
    }
}

pub struct ImgthExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("imgth.com") | Some("www.imgth.com")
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
        ["gallery", id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode {
                gallery_id: (*id).to_string(),
            })
        }
        _ => None,
    }
}

fn parse_month(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "january" => Some("01"),
        "february" => Some("02"),
        "march" => Some("03"),
        "april" => Some("04"),
        "may" => Some("05"),
        "june" => Some("06"),
        "july" => Some("07"),
        "august" => Some("08"),
        "september" => Some("09"),
        "october" => Some("10"),
        "november" => Some("11"),
        "december" => Some("12"),
        _ => None,
    }
}

fn format_imgth_date(cleaned: &str) -> Option<String> {
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    let [month, day, year, "at", hhmm] = parts.as_slice() else {
        return None;
    };
    let m = parse_month(month)?;
    let d = day.parse::<u32>().ok()?;
    let y = year.parse::<u32>().ok()?;
    Some(format!("{y:04}-{m}-{d:02}T{hhmm}:00"))
}

fn parse_imgth_date(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .replacen("th, ", " ", 1)
        .replacen("nd, ", " ", 1)
        .replacen("st, ", " ", 1)
        .replacen("rd, ", " ", 1);
    format_imgth_date(&cleaned).unwrap_or(cleaned)
}

fn parse_metadata(gallery_id: &str, page: &str) -> GalleryMeta {
    let mut c = Cursor::new(page);
    let title = unescape_html(c.extr("<h1>", "</h1>").trim());
    let count = c
        .extr("total of images in this gallery: ", " ")
        .trim()
        .to_string();
    let date = parse_imgth_date(c.extr("created on ", " by <"));
    let user = unescape_html(c.extr(">", "<").trim());
    GalleryMeta {
        gallery_id: gallery_id.to_string(),
        title,
        count,
        date,
        user,
    }
}

fn parse_page_images(page: &str) -> Vec<String> {
    let thumbs = between(page, "<ul class=\"thumbnails\">", "</ul>");
    let mut urls = Vec::new();
    let mut rest = thumbs;
    let marker = "<img src=\"";
    while let Some(pos) = rest.find(marker).map(|i| i + marker.len()) {
        let after = &rest[pos..];
        let Some(end) = after.find('"') else {
            break;
        };
        let src = &after[..end];
        if let Some((_, path)) = src.split_once("/thumbs/").filter(|(_, p)| !p.is_empty()) {
            urls.push(format!("{ROOT}/images/{path}"));
        }
        rest = &after[end + 1..];
    }
    urls
}

fn build_items(
    meta: &GalleryMeta,
    urls: Vec<String>,
    page_url: &str,
    page_reverse: bool,
) -> Vec<MediaItem> {
    let total = meta
        .count
        .parse::<usize>()
        .ok()
        .filter(|&n| n >= urls.len())
        .unwrap_or(urls.len());
    let mut items = Vec::with_capacity(urls.len());
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = if page_reverse {
            total - idx
        } else {
            idx + 1
        };
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "imgth".into());
        fields.insert("gallery_id".into(), meta.gallery_id.clone());
        fields.insert("title".into(), meta.title.clone());
        fields.insert("count".into(), total.to_string());
        fields.insert("date".into(), meta.date.clone());
        fields.insert("user".into(), meta.user.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert(
            "filename".into(),
            format!("imgth_{}_{num:03}", meta.gallery_id),
        );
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
impl Extractor for ImgthExtractor {
    fn name(&self) -> &'static str {
        "imgth"
    }

    fn category(&self) -> &'static str {
        "imgth"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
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

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imgth URL: {url}"))?;
        let page_url = format!("{ROOT}/gallery/{}/g/", mode.gallery_id);
        let mut page = ctx.client.get_text(&page_url, &[]).await?;
        let meta = parse_metadata(&mode.gallery_id, &page);

        let mut urls = Vec::new();
        let mut seen = HashSet::new();
        for pnum in 0usize..1000 {
            let mut added = 0usize;
            for img_url in parse_page_images(&page) {
                if seen.insert(img_url.clone()) {
                    urls.push(img_url);
                    added += 1;
                }
            }
            if !page.contains("<li class=\"next\">") || (pnum > 0 && added == 0) {
                break;
            }
            let next_page = pnum + 1;
            let next_url = format!("{ROOT}/gallery/{}/g/page/{next_page}", mode.gallery_id);
            page = ctx.client.get_text(&next_url, &[]).await?;
        }

        let page_reverse = ctx
            .config
            .extractor_value("imgth", "page-reverse")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(Extraction {
            items: build_items(&meta, urls, &page_url, page_reverse),
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_imgth_urls() {
        assert_eq!(
            parse_mode(&Url::parse("https://imgth.com/gallery/123/TITLE").unwrap()),
            Some(Mode {
                gallery_id: "123".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://www.imgth.com/gallery/99/g/page/2").unwrap()),
            Some(Mode {
                gallery_id: "99".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://imgth.com/user/alice").unwrap()).is_none());
    }

    #[test]
    fn parses_gallery_metadata_and_thumbs() {
        let html = r#"
            <h1>Sample &amp; Title</h1>
            <p>total of images in this gallery: 2 created on May 14th, 2024 at 18:30 by <a href="/u/bob">Bob &amp; Co</a></p>
            <ul class="thumbnails">
                <li><img src="https://imgth.com/thumbs/a/001.jpg"></li>
                <li><img src="https://imgth.com/thumbs/a/002.png"></li>
            </ul>
        "#;
        let meta = parse_metadata("123", html);
        assert_eq!(meta.title, "Sample & Title");
        assert_eq!(meta.count, "2");
        assert_eq!(meta.date, "2024-05-14T18:30:00");
        assert_eq!(meta.user, "Bob & Co");

        let urls = parse_page_images(html);
        let items = build_items(&meta, urls, "https://imgth.com/gallery/123/g/", false);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://imgth.com/images/a/001.jpg");
        assert_eq!(items[1].fields["extension"], "png");
    }
}
