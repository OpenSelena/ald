use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor, MediaItem};

enum Mode {
    Post { id: String },
    Playlist { id: String },
    Tag { raw: String },
}

pub struct Rule34xyzExtractor;

fn site_roots(url: &Url) -> Option<(&'static str, &'static str)> {
    match url.host_str().map(|h| h.to_ascii_lowercase()).as_deref() {
        Some("rule34.xyz") | Some("www.rule34.xyz") => {
            Some(("https://rule34.xyz", "https://rule34xyz.b-cdn.net"))
        }
        Some("rule34.world") | Some("www.rule34.world") => {
            Some(("https://rule34.world", "https://rule34storage.b-cdn.net"))
        }
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    site_roots(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["post", id] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        ["playlists", "view", id] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Playlist {
                id: (*id).to_string(),
            })
        }
        [tag]
            if !matches!(
                *tag,
                "post" | "playlists" | "auth" | "api" | "tags" | "upload"
            ) =>
        {
            Some(Mode::Tag {
                raw: (*tag).to_string(),
            })
        }
        _ => None,
    }
}

fn select_format(post: &Value) -> (&'static str, &'static str) {
    if let Some(files) = post.get("files").and_then(Value::as_object) {
        for (key, suffix, ext) in [
            ("10", "pic.jpg", "jpg"),
            ("100", "mov.mp4", "mp4"),
            ("101", "mov720.mp4", "mp4"),
            ("102", "mov480.mp4", "mp4"),
        ] {
            if files.get(key).is_some_and(|v| !v.is_null()) {
                return (suffix, ext);
            }
        }
    }
    let kind = post.get("type").and_then(Value::as_u64).unwrap_or(0);
    if kind == 0 {
        ("pic.jpg", "jpg")
    } else {
        ("mov.mp4", "mp4")
    }
}

fn post_to_item(post: &Value, root: &str, cdn: &str, folder_hint: &str) -> Option<MediaItem> {
    let id = post.get("id").and_then(Value::as_u64)?;
    let (suffix, ext) = select_format(post);
    let bucket = id / 1000;
    let url = format!("{cdn}/posts/{bucket}/{id}/{id}.{suffix}");

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "rule34xyz".into());
    fields.insert("id".into(), id.to_string());
    if !folder_hint.is_empty() {
        fields.insert("search_tags".into(), folder_hint.to_string());
    }
    fields.insert("filename".into(), format!("rule34xyz_{id}"));
    fields.insert("extension".into(), ext.into());
    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{root}/post/{id}")),
    })
}

async fn paginate_search(
    ctx: &Ctx<'_>,
    root: &str,
    cdn: &str,
    endpoint: &str,
    mut body: Value,
    folder_hint: &str,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut skip = 0u64;
    for _ in 0..100 {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("CountTotal".into(), Value::Bool(false));
            obj.insert("Skip".into(), json!(skip));
            obj.insert("take".into(), json!(100));
        }
        let resp = ctx
            .client
            .post_json(&format!("{root}/api{endpoint}"), &body, &[])
            .await?;
        let Some(arr) = resp.get("items").and_then(Value::as_array) else {
            break;
        };
        for post in arr {
            if let Some(item) = post_to_item(post, root, cdn, folder_hint) {
                items.push(item);
            }
        }
        if arr.len() < 100 {
            break;
        }
        if let Some(cursor) = resp.get("cursor").cloned() {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("cursor".into(), cursor);
            }
        }
        skip += 100;
    }
    Ok(items)
}

#[async_trait]
impl Extractor for Rule34xyzExtractor {
    fn name(&self) -> &'static str {
        "Rule34.xyz"
    }

    fn category(&self) -> &'static str {
        "rule34xyz"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (root, cdn) = site_roots(&url).ok_or_else(|| anyhow!("unsupported rule34xyz host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported rule34xyz URL"))?;
        let items = match mode {
            Mode::Post { id } => {
                let post = ctx
                    .client
                    .get_json(&format!("{root}/api/v2/post/{id}"), &[])
                    .await?;
                post_to_item(&post, root, cdn, "").into_iter().collect()
            }
            Mode::Playlist { id } => {
                paginate_search(
                    ctx,
                    root,
                    cdn,
                    &format!("/v2/post/search/playlist/{id}"),
                    json!({}),
                    &id,
                )
                .await?
            }
            Mode::Tag { raw } => {
                let decoded = percent_decode_str(&raw).decode_utf8_lossy().into_owned();
                let tags: Vec<String> = decoded
                    .split('|')
                    .map(|t| t.replace('_', " "))
                    .filter(|t| !t.is_empty())
                    .collect();
                let hint = tags.join(" ");
                paginate_search(
                    ctx,
                    root,
                    cdn,
                    "/v2/post/search/root",
                    json!({ "includeTags": tags }),
                    &hint,
                )
                .await?
            }
        };

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{search_tags}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://rule34.xyz/post/42150",
            "https://rule34.xyz/playlists/view/77",
            "https://rule34.xyz/original_character",
            "https://rule34.world/post/12345",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }
    }

    #[test]
    fn format_and_cdn_selection() {
        let img = json!({
            "id": 123456,
            "files": { "10": { "type": 1 } }
        });
        let item = post_to_item(
            &img,
            "https://rule34.xyz",
            "https://rule34xyz.b-cdn.net",
            "",
        )
        .unwrap();
        assert_eq!(
            item.url,
            "https://rule34xyz.b-cdn.net/posts/123/123456/123456.pic.jpg"
        );
        assert_eq!(item.fields["extension"], "jpg");

        let vid = json!({
            "id": 4500,
            "files": { "101": { "type": 2 } }
        });
        let vitem = post_to_item(
            &vid,
            "https://rule34.world",
            "https://rule34storage.b-cdn.net",
            "anim",
        )
        .unwrap();
        assert_eq!(
            vitem.url,
            "https://rule34storage.b-cdn.net/posts/4/4500/4500.mov720.mp4"
        );
        assert_eq!(vitem.fields["extension"], "mp4");
        assert_eq!(vitem.fields["search_tags"], "anim");
    }
}
