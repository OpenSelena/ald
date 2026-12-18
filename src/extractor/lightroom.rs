use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{between, extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://lightroom.adobe.com";

pub struct LightroomExtractor;

fn parse_id(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "lightroom.adobe.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["shares", href, ..] if !href.is_empty() && href.chars().all(|c| c.is_ascii_hexdigit()) => {
            Some((*href).to_string())
        }
        _ => None,
    }
}

fn nameext_from_url(url: &str) -> (String, String) {
    let seg = Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments()?.next_back().map(str::to_string))
        .unwrap_or_else(|| {
            url.split('?')
                .next()
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string()
        });
    let decoded = percent_decode_str(&seg).decode_utf8_lossy().into_owned();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    let ext = extension_from_url(url).unwrap_or_else(|| "jpg".to_string());
    (decoded, ext)
}

fn parse_album_json(page: &str) -> Result<Value> {
    let raw = between(page, "albumAttributes: ", "\n").trim();
    let trimmed = raw.trim_end_matches(';').trim();
    serde_json::from_str(trimmed).context("invalid Lightroom albumAttributes JSON")
}

fn parse_resource_page(raw: &str) -> Result<Value> {
    let body = match raw.split_once('\n') {
        Some((_, after)) => after.trim(),
        None => raw.strip_prefix("while(1){}").unwrap_or(raw).trim(),
    };
    serde_json::from_str(body).context("invalid Lightroom resource page JSON")
}

fn extract_resources(
    data: &Value,
    gallery_id: &str,
    user: &str,
    title: &str,
    start_num: usize,
) -> (Vec<MediaItem>, Option<String>) {
    let base_url = data.get("base").and_then(Value::as_str).unwrap_or("");
    let mut items = Vec::new();

    if let Some(resources) = data.get("resources").and_then(Value::as_array) {
        for res in resources {
            let Some(asset) = res.get("asset") else {
                continue;
            };
            let asset_id = asset
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let Some(links) = asset.get("links").and_then(Value::as_object) else {
                continue;
            };

            let mut best_href: Option<&str> = None;
            let mut best_size: u64 = 0;
            for (key, value) in links {
                if !key.starts_with("/rels/rendition_type/") {
                    continue;
                }
                let size = key
                    .rsplit('/')
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                if size > best_size {
                    if let Some(href) = value.get("href").and_then(Value::as_str) {
                        best_size = size;
                        best_href = Some(href);
                    }
                }
            }

            let Some(href) = best_href else {
                continue;
            };
            let raw_url = format!("{base_url}{href}");
            let img_url = raw_url.replace("https://photos.adobe.io/v2/", "https://lightroom.adobe.com/v2c/");
            let num = start_num + items.len();
            let (mut stem, ext) = nameext_from_url(&img_url);
            if stem.is_empty() {
                stem = asset_id.clone();
            }

            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "lightroom".into());
            fields.insert("gallery_id".into(), gallery_id.to_string());
            fields.insert("user".into(), user.to_string());
            fields.insert("title".into(), title.to_string());
            fields.insert("id".into(), asset_id);
            fields.insert("num".into(), num.to_string());
            fields.insert("filename".into(), stem);
            fields.insert("extension".into(), ext);

            items.push(MediaItem {
                url: img_url,
                fields,
                referer: Some(format!("{ROOT}/shares/{gallery_id}")),
            });
        }
    }

    let next_url = data
        .get("links")
        .and_then(|l| l.get("next"))
        .and_then(|n| n.get("href"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    (items, next_url)
}

#[async_trait]
impl Extractor for LightroomExtractor {
    fn name(&self) -> &'static str {
        "Lightroom"
    }

    fn category(&self) -> &'static str {
        "lightroom"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_id(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let href = parse_id(&url).ok_or_else(|| anyhow!("unsupported Lightroom URL: {url}"))?;
        let share_url = format!("{ROOT}/shares/{href}");
        let page = ctx.client.get_text(&share_url, &[]).await?;
        let album = parse_album_json(&page)?;

        let payload = album.get("payload").unwrap_or(&Value::Null);
        let story = payload.get("story").filter(|v| v.is_object());
        let user = story
            .and_then(|s| s.get("author"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let title = story
            .and_then(|s| s.get("title"))
            .and_then(Value::as_str)
            .or_else(|| payload.get("name").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();

        let mut base_url = album
            .get("base")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("lightroom {href}: missing base URL"))?
            .to_string();
        let mut next_rel = album
            .get("links")
            .and_then(|l| l.get("/rels/space_album_images_videos"))
            .and_then(|v| v.get("href"))
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut items = Vec::new();
        let mut seen_urls = HashSet::new();
        while let Some(rel) = next_rel {
            let full_url = format!("{base_url}{rel}");
            if !seen_urls.insert(full_url.clone()) {
                break;
            }
            let body = ctx.client.get_text(&full_url, &[]).await?;
            let data = parse_resource_page(&body)?;
            if let Some(new_base) = data.get("base").and_then(Value::as_str) {
                if !new_base.is_empty() {
                    base_url = new_base.to_string();
                }
            }
            let start_num = items.len() + 1;
            let (page_items, next) =
                extract_resources(&data, &href, &user, &title, start_num);
            // Ensure final media URLs also work when `base_url` remained on photos.adobe.io
            let page_items: Vec<MediaItem> = page_items
                .into_iter()
                .map(|mut item| {
                    item.url = item
                        .url
                        .replace("https://photos.adobe.io/v2/", "https://lightroom.adobe.com/v2c/");
                    item
                })
                .collect();
            items.extend(page_items);
            next_rel = next;
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}/{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>04}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lightroom_urls() {
        assert_eq!(
            parse_id(&Url::parse("https://lightroom.adobe.com/shares/0123456789abcdef").unwrap())
                .as_deref(),
            Some("0123456789abcdef")
        );
        assert!(parse_id(&Url::parse("https://lightroom.adobe.com/").unwrap()).is_none());
    }

    #[test]
    fn extracts_album_and_highest_rendition() {
        let html = "albumAttributes: {\"base\":\"https://lightroom.adobe.com/v2/\",\"payload\":{\"name\":\"Trip\",\"story\":{\"author\":\"Bob\",\"title\":\"Alps\"}},\"links\":{\"/rels/space_album_images_videos\":{\"href\":\"albums/1/assets\"}}}\n";
        let album = parse_album_json(html).unwrap();
        assert_eq!(album["payload"]["story"]["author"], "Bob");

        let raw_page = "while(1){}\n{\"base\":\"https://cdn.example/\",\"resources\":[{\"asset\":{\"id\":\"a1\",\"links\":{\"/rels/rendition_type/640\":{\"href\":\"640.jpg\"},\"/rels/rendition_type/2048\":{\"href\":\"2048.png\"}}}}],\"links\":{\"next\":{\"href\":\"next_page\"}}}";
        let data = parse_resource_page(raw_page).unwrap();
        let (items, next) = extract_resources(&data, "0123", "Bob", "Alps", 1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://cdn.example/2048.png");
        assert_eq!(items[0].fields["id"], "a1");
        assert_eq!(items[0].fields["user"], "Bob");
        assert_eq!(items[0].fields["title"], "Alps");
        assert_eq!(items[0].fields["extension"], "png");
        assert_eq!(next.as_deref(), Some("next_page"));
    }
}
