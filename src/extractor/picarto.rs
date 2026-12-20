use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://picarto.tv";
const API_URL: &str = "https://ptvintern.picarto.tv/api/channel-gallery";
const IMG_BASE: &str = "https://images.picarto.tv/gallery/";

pub struct PicartoExtractor;

fn parse_username(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "picarto.tv" && host != "www.picarto.tv" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [user, "gallery", ..] if !user.is_empty() => Some((*user).to_string()),
        _ => None,
    }
}

fn build_gallery_url(username: &str, page: u32) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("first", "30");
    ser.append_pair("page", &page.to_string());
    ser.append_pair("filter_params[album_id]", "");
    ser.append_pair("filter_params[channel_name]", username);
    ser.append_pair("filter_params[q]", "");
    ser.append_pair("filter_params[visibility]", "");
    ser.append_pair("order_by[field]", "published_at");
    ser.append_pair("order_by[order]", "DESC");
    format!("{API_URL}?{}", ser.finish())
}

fn push_image_item(
    items: &mut Vec<MediaItem>,
    entry: &Value,
    fallback_id: &str,
    fallback_title: &str,
    channel: &str,
) {
    let Some(img_name) = entry
        .pointer("/default_image/name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let id = entry
        .get("id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_else(|| fallback_id.to_string());
    let title = entry
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_title);

    let url = format!("{IMG_BASE}{img_name}");
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "picarto".into());
    fields.insert(
        "channel".into(),
        serde_json::json!({"name": channel}).to_string(),
    );
    fields.insert("channel_name".into(), channel.to_string());
    if !id.is_empty() {
        fields.insert("id".into(), id.clone());
    }
    if !title.is_empty() {
        fields.insert("title".into(), title.to_string());
    }
    fields.insert(
        "filename".into(),
        if title.is_empty() {
            id
        } else {
            format!("{id} {title}")
        },
    );
    if let Some(ext) = extension_from_url(&url) {
        fields.insert("extension".into(), ext);
    }
    items.push(MediaItem {
        url,
        fields,
        referer: Some(format!("{ROOT}/{channel}/gallery")),
    });
}

fn posts_to_items(posts: &[Value], username: &str) -> Vec<MediaItem> {
    let mut items = Vec::new();
    for post in posts {
        let id = post
            .get("id")
            .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
            .unwrap_or_default();
        let title = post.get("title").and_then(Value::as_str).unwrap_or("");
        let channel = post
            .pointer("/channel/name")
            .and_then(Value::as_str)
            .unwrap_or(username);

        push_image_item(&mut items, post, &id, title, channel);
        if let Some(variations) = post.get("variations").and_then(Value::as_array) {
            for var in variations {
                push_image_item(&mut items, var, &id, title, channel);
            }
        }
    }
    items
}

#[async_trait]
impl Extractor for PicartoExtractor {
    fn name(&self) -> &'static str {
        "Picarto"
    }

    fn category(&self) -> &'static str {
        "picarto"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_username(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{channel[name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{id} {title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let username = parse_username(&url).ok_or_else(|| anyhow!("unsupported Picarto URL"))?;
        let mut items = Vec::new();
        for page in 1..=200 {
            let api_url = build_gallery_url(&username, page);
            let resp = ctx.client.get_json(&api_url, &[]).await?;
            let Some(posts) = resp.as_array() else {
                break;
            };
            if posts.is_empty() {
                break;
            }
            items.extend(posts_to_items(posts, &username));
        }
        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(PicartoExtractor.matches(&Url::parse("https://picarto.tv/alice/gallery/").unwrap()));
        assert!(!PicartoExtractor.matches(&Url::parse("https://picarto.tv/alice").unwrap()));
    }

    #[test]
    fn parses_posts_and_variations() {
        let posts = vec![json!({
            "id": 100,
            "title": "Portrait",
            "channel": { "name": "alice" },
            "default_image": { "name": "main.png" },
            "variations": [{ "id": 101, "default_image": { "name": "alt.jpg" } }]
        })];
        let items = posts_to_items(&posts, "alice");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://images.picarto.tv/gallery/main.png");
        assert_eq!(items[1].url, "https://images.picarto.tv/gallery/alt.jpg");
    }
}
