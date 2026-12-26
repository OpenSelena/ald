use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://are.na";
const API_ROOT: &str = "https://api.are.na/v2";
const PAGE_SIZE: usize = 100;

pub struct ArenaExtractor;

struct ChannelMeta {
    channel_id: String,
    channel_title: String,
    channel_slug: String,
    user_id: String,
    user_name: String,
    date: String,
    date_updated: String,
}

fn parse_channel_slug(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "are.na" && host != "www.are.na" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [first, slug, ..]
            if !first.is_empty()
                && !slug.is_empty()
                && !matches!(*first, "block" | "api" | "settings" | "tools") =>
        {
            Some((*slug).to_string())
        }
        _ => None,
    }
}

fn value_id(v: Option<&Value>) -> String {
    v.and_then(|val| {
        val.as_u64()
            .map(|n| n.to_string())
            .or_else(|| val.as_str().map(str::to_string))
    })
    .unwrap_or_default()
}

fn parse_channel_meta(channel: &Value, slug: &str) -> ChannelMeta {
    let channel_id = value_id(channel.get("id"));
    let channel_title = channel
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(slug)
        .to_string();
    let user_id = value_id(channel.pointer("/user/id").or_else(|| channel.pointer("/owner/id")));
    let user_name = channel
        .pointer("/user/full_name")
        .or_else(|| channel.pointer("/owner/full_name"))
        .or_else(|| channel.pointer("/user/username"))
        .or_else(|| channel.pointer("/owner/username"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("are.na")
        .to_string();
    let date = channel
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date_updated = channel
        .get("updated_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    ChannelMeta {
        channel_id,
        channel_title,
        channel_slug: slug.to_string(),
        user_id,
        user_name,
        date,
        date_updated,
    }
}

fn block_media_url(block: &Value) -> Option<&str> {
    block
        .pointer("/attachment/url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            block
                .pointer("/image/original/url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            block
                .pointer("/image/display/url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            block
                .pointer("/image/large/url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
}

fn parse_contents_blocks(contents: &[Value], meta: &ChannelMeta, start_num: usize) -> Vec<MediaItem> {
    let mut items = Vec::new();
    for block in contents {
        let Some(media_url) = block_media_url(block) else {
            continue;
        };
        let num = start_num + items.len() + 1;
        let block_id = value_id(block.get("id"));
        let block_title = block
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        let ext = extension_from_url(media_url)
            .or_else(|| {
                block
                    .pointer("/attachment/extension")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_lowercase())
            })
            .unwrap_or_else(|| "jpg".to_string());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "arena".into());
        fields.insert("channel_slug".into(), meta.channel_slug.clone());
        fields.insert(
            "channel".into(),
            serde_json::json!({"id": meta.channel_id.clone(), "title": meta.channel_title.clone()}).to_string(),
        );
        fields.insert("channel_id".into(), meta.channel_id.clone());
        fields.insert("channel_title".into(), meta.channel_title.clone());
        fields.insert("user_id".into(), meta.user_id.clone());
        fields.insert("user_name".into(), meta.user_name.clone());
        fields.insert(
            "user".into(),
            serde_json::json!({"id": meta.user_id.clone(), "full_name": meta.user_name.clone()}).to_string(),
        );
        fields.insert(
            "block".into(),
            serde_json::json!({"id": block_id.clone()}).to_string(),
        );
        if !meta.date.is_empty() {
            fields.insert("channel_date".into(), meta.date.clone());
        }
        if !meta.date_updated.is_empty() {
            fields.insert("channel_date_updated".into(), meta.date_updated.clone());
        }
        if !block_id.is_empty() {
            fields.insert("id".into(), block_id.clone());
        }
        if !block_title.is_empty() {
            fields.insert("title".into(), block_title.to_string());
        }
        if let Some(created) = block.get("created_at").and_then(Value::as_str) {
            fields.insert("date".into(), created.to_string());
        }
        if let Some(updated) = block.get("updated_at").and_then(Value::as_str) {
            fields.insert("date_updated".into(), updated.to_string());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert(
            "filename".into(),
            if block_id.is_empty() {
                format!("{num:03}")
            } else {
                format!("{num:03} {block_id}")
            },
        );
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url.to_string(),
            fields,
            referer: Some(format!("{ROOT}/")),
        });
    }
    items
}

#[async_trait]
impl Extractor for ArenaExtractor {
    fn name(&self) -> &'static str {
        "Are.na"
    }

    fn category(&self) -> &'static str {
        "arena"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_channel_slug(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[full_name]} ({user[id]})/{channel[title]} ({channel[id]})"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}{block[id]:? //}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{channel[id]}/{block[id]}"
    }

    /// The v2 API answers 403 to any request carrying a `Referer`.
    fn referer_enabled(&self) -> bool {
        false
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let slug = parse_channel_slug(&url)
            .ok_or_else(|| anyhow!("unsupported Are.na URL: {url}"))?;
        let meta_url = format!("{API_ROOT}/channels/{slug}");
        let channel_json = ctx.client.get_json(&meta_url, &[]).await?;
        let meta = parse_channel_meta(&channel_json, &slug);

        let mut items = Vec::new();
        let mut page = 1u32;
        loop {
            let api_url = format!("{API_ROOT}/channels/{slug}/contents?page={page}&per={PAGE_SIZE}");
            let data = ctx.client.get_json(&api_url, &[]).await?;
            let Some(contents) = data.get("contents").and_then(Value::as_array) else {
                break;
            };
            if contents.is_empty() {
                break;
            }
            let batch = parse_contents_blocks(contents, &meta, items.len());
            items.extend(batch);
            if contents.len() < PAGE_SIZE {
                break;
            }
            page += 1;
            if page > 1000 {
                bail!("arena pagination exceeded limit for channel {slug}");
            }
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
    fn parses_arena_channel_urls() {
        let url = Url::parse("https://are.na/evan-collins-1522646491/cassette-futurism").unwrap();
        assert_eq!(parse_channel_slug(&url).as_deref(), Some("cassette-futurism"));

        let www = Url::parse("https://www.are.na/user/my-channel").unwrap();
        assert_eq!(parse_channel_slug(&www).as_deref(), Some("my-channel"));

        let block = Url::parse("https://are.na/block/12345").unwrap();
        assert_eq!(parse_channel_slug(&block), None);
    }

    #[test]
    fn extracts_attachments_and_images_skipping_empty_links() {
        let meta = parse_channel_meta(
            &json!({
                "id": 99,
                "title": "Cassette Futurism",
                "created_at": "2024-01-01T00:00:00Z",
                "updated_at": "2024-02-01T00:00:00Z",
                "user": { "id": 12, "full_name": "Evan Collins" }
            }),
            "cassette-futurism",
        );

        let contents = vec![
            json!({
                "id": 1001,
                "title": "PDF doc",
                "created_at": "2024-01-02T00:00:00Z",
                "updated_at": "2024-01-02T00:00:00Z",
                "attachment": { "url": "https://d2w9rnfcy7mm78.cloudfront.net/doc.pdf", "extension": "pdf" }
            }),
            json!({
                "id": 1002,
                "title": "Bookmark only",
                "created_at": "2024-01-03T00:00:00Z",
                "updated_at": "2024-01-03T00:00:00Z"
            }),
            json!({
                "id": 1003,
                "title": "Display fallback",
                "created_at": "2024-01-04T00:00:00Z",
                "updated_at": "2024-01-04T00:00:00Z",
                "image": {
                    "display": { "url": "https://d2w9rnfcy7mm78.cloudfront.net/pic.png" },
                    "large": { "url": "https://d2w9rnfcy7mm78.cloudfront.net/small.jpg" }
                }
            }),
        ];

        let items = parse_contents_blocks(&contents, &meta, 0);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://d2w9rnfcy7mm78.cloudfront.net/doc.pdf");
        assert_eq!(items[0].fields["filename"], "001 1001");
        assert_eq!(items[0].fields["extension"], "pdf");
        assert_eq!(items[1].url, "https://d2w9rnfcy7mm78.cloudfront.net/pic.png");
        assert_eq!(items[1].fields["filename"], "002 1003");
        assert_eq!(items[1].fields["user_name"], "Evan Collins");
    }
}
