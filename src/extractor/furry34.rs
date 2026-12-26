use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{range_cap, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://furry34.com";
const CDN: &str = "https://furry34com.b-cdn.net";
const PER_PAGE: usize = 30;

#[derive(Debug, Clone)]
enum Mode {
    Post {
        id: String,
    },
    Playlist {
        id: String,
    },
    Search {
        tags: Vec<String>,
        post_type: Option<u64>,
    },
}

pub struct Furry34Extractor;

fn is_furry34_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("furry34.com" | "www.furry34.com")
    )
}

fn split_tag_tokens(raw: &str) -> Vec<String> {
    let decoded = percent_decode_str(raw).decode_utf8_lossy();
    decoded
        .split(['|', ' ', ','])
        .map(|s| s.trim().replace('_', " "))
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_furry34_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["post", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Post {
                id: (*id).to_string(),
            })
        }
        ["playlists", "view", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Playlist {
                id: (*id).to_string(),
            })
        }
        [] | [_] => {
            if let Some(first) = segments.first() {
                if matches!(
                    *first,
                    "post" | "playlists" | "auth" | "api" | "tags" | "upload"
                ) {
                    return None;
                }
            }
            let mut tags = Vec::new();
            if let Some(first) = segments.first() {
                tags.extend(split_tag_tokens(first));
            }
            let mut post_type = None;
            for (k, v) in url.query_pairs() {
                if k == "tags" {
                    tags.extend(split_tag_tokens(&v));
                } else if k == "type" {
                    post_type = match v.as_ref() {
                        "video" => Some(1),
                        "image" => Some(0),
                        _ => None,
                    };
                }
            }
            if tags.is_empty() && post_type.is_none() {
                return None;
            }
            Some(Mode::Search { tags, post_type })
        }
        _ => None,
    }
}

fn is_truthy(val: &Value) -> bool {
    match val {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_u64().unwrap_or(0) > 0,
        Value::String(s) => !s.is_empty() && s != "0" && s != "false",
        Value::Null => false,
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn select_format(post: &Value) -> (&'static str, &'static str, &'static str) {
    if let Some(files) = post.get("files").and_then(Value::as_object) {
        for (key, suffix, ext) in [
            ("100", "mov.mp4", "mp4"),
            ("101", "mov720.mp4", "mp4"),
            ("102", "mov480.mp4", "mp4"),
            ("10", "pic.jpg", "jpg"),
        ] {
            if let Some(entry) = files.get(key) {
                let first = entry.as_array().and_then(|a| a.first());
                if let Some(flag) = first {
                    let base = if is_truthy(flag) { CDN } else { ROOT };
                    return (base, suffix, ext);
                }
            }
        }
    }
    let kind = post.get("type").and_then(Value::as_u64).unwrap_or(0);
    if kind == 1 {
        (CDN, "mov.mp4", "mp4")
    } else {
        (CDN, "pic.jpg", "jpg")
    }
}

fn post_to_item(post: &Value, folder_hint: &str) -> Option<MediaItem> {
    let id = post.get("id").and_then(Value::as_u64)?;
    let (base, suffix, ext) = select_format(post);
    let bucket = id / 1000;
    let url = format!("{base}/posts/{bucket}/{id}/{id}.{suffix}");

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "furry34".into());
    fields.insert("id".into(), id.to_string());
    if !folder_hint.is_empty() {
        fields.insert("search_tags".into(), folder_hint.to_string());
    }
    fields.insert("filename".into(), format!("furry34_{id}"));
    fields.insert("extension".into(), ext.into());
    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{ROOT}/post/{id}")),
    })
}

async fn paginate_search(
    ctx: &Ctx<'_>,
    endpoint: &str,
    mut body: Value,
    folder_hint: &str,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let cap = range_cap(ctx);
    let mut cursor: Option<Value> = None;

    for _ in 0..200 {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("take".into(), json!(PER_PAGE));
            if let Some(c) = cursor.clone() {
                obj.insert("cursor".into(), c);
            }
        }
        let resp = ctx
            .client
            .post_json(&format!("{ROOT}/api{endpoint}"), &body, &[])
            .await?;
        let Some(arr) = resp.get("items").and_then(Value::as_array) else {
            break;
        };
        for post in arr {
            if let Some(item) = post_to_item(post, folder_hint) {
                items.push(item);
            }
        }
        if cap.is_some_and(|cap| items.len() >= cap) {
            break;
        }
        let next_cursor = resp.get("cursor").cloned().filter(|v| !v.is_null());
        if arr.len() < PER_PAGE || next_cursor.is_none() {
            break;
        }
        cursor = next_cursor;
    }

    Ok(items)
}

#[async_trait]
impl Extractor for Furry34Extractor {
    fn name(&self) -> &'static str {
        "Furry34"
    }

    fn category(&self) -> &'static str {
        "furry34"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported furry34 URL"))?;
        let items = match mode {
            Mode::Post { id } => {
                let post = ctx
                    .client
                    .get_json(&format!("{ROOT}/api/v2/post/{id}"), &[])
                    .await?;
                post_to_item(&post, "").into_iter().collect()
            }
            Mode::Playlist { id } => {
                let mut items = paginate_search(
                    ctx,
                    &format!("/v2/post/search/playlist/{id}"),
                    json!({}),
                    &id,
                )
                .await?;
                for item in &mut items {
                    item.fields.insert("playlist_id".into(), id.clone());
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/{playlist_id}".into(),
                    );
                    item.fields.insert(
                        "_archive_format".into(),
                        "p_{playlist_id}_{id}".into(),
                    );
                }
                items
            }
            Mode::Search { tags, post_type } => {
                let hint = tags.join(" ");
                let mut payload = json!({
                    "includeTags": tags,
                    "sortBy": 0,
                });
                if let (Some(t), Some(obj)) = (post_type, payload.as_object_mut()) {
                    obj.insert("type".into(), json!(t));
                }
                let mut items = paginate_search(ctx, "/v2/post/search/root", payload, &hint).await?;
                for item in &mut items {
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/{search_tags}".into(),
                    );
                    item.fields.insert(
                        "_archive_format".into(),
                        "t_{search_tags}_{id}".into(),
                    );
                }
                items
            }
        };

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://furry34.com/post/42150",
            "https://www.furry34.com/playlists/view/77",
            "https://furry34.com/wolf?type=video",
            "https://furry34.com/?tags=fox|canine",
        ] {
            let url = Url::parse(raw).unwrap();
            assert!(Furry34Extractor.matches(&url), "failed to match {raw}");
        }
        assert!(!Furry34Extractor.matches(&Url::parse("https://furry34.com/").unwrap()));
    }

    #[test]
    fn prefers_cdn_or_root_format() {
        let post = json!({
            "id": 12345,
            "files": {
                "10": [false],
                "100": [true]
            }
        });
        let item = post_to_item(&post, "fox").unwrap();
        assert_eq!(item.url, "https://furry34com.b-cdn.net/posts/12/12345/12345.mov.mp4");
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("mp4"));
    }
}
