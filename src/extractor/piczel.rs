use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://piczel.tv";
const API_ROOT: &str = "https://api.piczel.tv";

#[derive(Debug, Clone)]
enum Mode {
    User { user: String },
    Folder { folder_id: String },
    Image { id: String },
}

pub struct PiczelExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "piczel.tv" && host != "www.piczel.tv" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["gallery", "image", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Image {
                id: (*id).to_string(),
            })
        }
        ["gallery", user, folder_id]
            if *user != "image"
                && !user.is_empty()
                && !folder_id.is_empty()
                && folder_id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Folder {
                folder_id: (*folder_id).to_string(),
            })
        }
        ["gallery", user] if *user != "image" && !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
        }),
        _ => None,
    }
}

fn post_to_items(post: &Value, folder_mode: bool) -> Vec<MediaItem> {
    let id = post
        .get("id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();
    let title = post.get("title").and_then(Value::as_str).unwrap_or("");
    let user = post
        .pointer("/user/username")
        .and_then(Value::as_str)
        .unwrap_or("");
    let folder = post
        .pointer("/folder/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_multi = post.get("multi").and_then(Value::as_bool).unwrap_or(false);

    let mut urls: Vec<(usize, String)> = Vec::new();
    if is_multi {
        if let Some(images) = post.get("images").and_then(Value::as_array) {
            for (idx, img) in images.iter().enumerate() {
                if let Some(u) = img.pointer("/image/url").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    urls.push((idx, u.to_string()));
                }
            }
        }
    } else if let Some(u) = post
        .pointer("/image/url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        urls.push((0, u.to_string()));
    }

    let mut items = Vec::new();
    for (num, media_url) in urls {
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "piczel".into());
        if !id.is_empty() {
            fields.insert("id".into(), id.clone());
        }
        let user_obj = post
            .get("user")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| serde_json::json!({"username": user}));
        fields.insert("user".into(), user_obj.to_string());
        let folder_obj = post
            .get("folder")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| serde_json::json!({"name": folder}));
        fields.insert("folder".into(), folder_obj.to_string());
        if folder_mode {
            fields.insert(
                "_directory_format".into(),
                "{category}/{user[username]}/{folder[name]}".into(),
            );
            fields.insert(
                "_archive_format".into(),
                "f{folder[id]}_{id}_{num}".into(),
            );
        }
        if !title.is_empty() {
            fields.insert("title".into(), title.to_string());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert(
            "filename".into(),
            if title.is_empty() {
                format!("piczel_{id}_{num:02}")
            } else {
                format!("piczel_{id}_{title}_{num:02}")
            },
        );
        if let Some(ext) = extension_from_url(&media_url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/gallery/image/{id}")),
        });
    }
    items
}

async fn paginate_endpoint(ctx: &Ctx<'_>, base: &str, folder_mode: bool) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut page = 1u64;
    for _ in 0..200 {
        let resp = ctx.client.get_json(&format!("{base}/{page}"), &[]).await?;
        let data_arr = resp
            .as_array()
            .or_else(|| resp.get("data").and_then(Value::as_array));
        if let Some(arr) = data_arr {
            if arr.is_empty() {
                break;
            }
            for post in arr {
                items.extend(post_to_items(post, folder_mode));
            }
        } else {
            break;
        }
        let Some(next) = resp.pointer("/meta/next_page").and_then(Value::as_u64) else {
            // Unwrapped array responses paginate by incrementing until empty page
            if resp.is_array() {
                page += 1;
                continue;
            }
            break;
        };
        if next == 0 {
            break;
        }
        page = next;
    }
    Ok(items)
}

#[async_trait]
impl Extractor for PiczelExtractor {
    fn name(&self) -> &'static str {
        "Piczel"
    }

    fn category(&self) -> &'static str {
        "piczel"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[username]}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{title}_{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Piczel URL"))?;
        let items = match mode {
            Mode::Image { id } => {
                let post = ctx
                    .client
                    .get_json(&format!("{API_ROOT}/gallery/{id}"), &[])
                    .await?;
                post_to_items(&post, false)
            }
            Mode::User { user } => {
                paginate_endpoint(ctx, &format!("{API_ROOT}/users/{user}/gallery"), false).await?
            }
            Mode::Folder { folder_id } => {
                paginate_endpoint(ctx, &format!("{API_ROOT}/gallery/folder/{folder_id}/page"), true).await?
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
    use serde_json::json;

    #[test]
    fn route_matching() {
        for raw in [
            "https://piczel.tv/gallery/alice",
            "https://piczel.tv/gallery/alice/1234",
            "https://piczel.tv/gallery/image/5678",
        ] {
            assert!(PiczelExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_multi_post() {
        let post = json!({
            "id": 99,
            "title": "Sketchbook",
            "multi": true,
            "user": { "username": "alice" },
            "images": [
                { "image": { "url": "https://piczel.tv/img/1.png" } },
                { "image": { "url": "https://piczel.tv/img/2.jpg" } }
            ]
        });
        let items = post_to_items(&post, false);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://piczel.tv/img/1.png");
        assert_eq!(items[1].fields.get("num").map(String::as_str), Some("1"));
    }
}
