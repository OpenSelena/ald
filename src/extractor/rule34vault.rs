use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://rule34vault.com";
const CDN_ROOT: &str = "https://r34xyz.b-cdn.net";

enum Mode {
    Post { id: String },
    Playlist { id: String },
    Tag { raw: String },
}

pub struct Rule34vaultExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("rule34vault.com") | Some("www.rule34vault.com")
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
        ["post", id] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        ["playlists", "view", id] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Playlist {
                id: (*id).to_string(),
            })
        }
        [tag] if !matches!(*tag, "post" | "playlists" | "auth" | "api") => Some(Mode::Tag {
            raw: (*tag).to_string(),
        }),
        _ => None,
    }
}

fn post_to_item(post: &Value, folder_hint: &str) -> Option<MediaItem> {
    let id = post.get("id").and_then(Value::as_u64)?;
    let kind = post.get("type").and_then(Value::as_u64).unwrap_or(0);
    let ext = if kind == 0 { "jpg" } else { "mp4" };
    let bucket = id / 1000;
    let url = format!("{CDN_ROOT}/posts/{bucket}/{id}/{id}.{ext}");
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "rule34vault".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("search_tags".into(), folder_hint.to_string());
    fields.insert("filename".into(), format!("rule34vault_{id}"));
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
    let mut skip = 0u64;
    for _ in 0..100 {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("CountTotal".into(), Value::Bool(false));
            obj.insert("Skip".into(), json!(skip));
            obj.insert("take".into(), json!(100));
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
impl Extractor for Rule34vaultExtractor {
    fn name(&self) -> &'static str {
        "Rule34Vault"
    }

    fn category(&self) -> &'static str {
        "rule34vault"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported rule34vault URL"))?;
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
            Mode::Tag { raw } => {
                let decoded = percent_decode_str(&raw).decode_utf8_lossy().into_owned();
                let tags: Vec<String> = decoded
                    .split('|')
                    .map(|t| t.replace('_', " "))
                    .filter(|t| !t.is_empty())
                    .collect();
                let hint = tags.join(" ");
                let mut items = paginate_search(
                    ctx,
                    "/v2/post/search/root",
                    json!({ "includeTags": tags }),
                    &hint,
                )
                .await?;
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

    fn directory_format(&self) -> &'static str {
        "{category}"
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
    fn matches_rule34vault_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://rule34vault.com/post/12345").unwrap()),
            Some(Mode::Post { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://rule34vault.com/playlists/view/99").unwrap()),
            Some(Mode::Playlist { id }) if id == "99"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://rule34vault.com/original_character").unwrap()),
            Some(Mode::Tag { raw }) if raw == "original_character"
        ));
    }

    #[test]
    fn builds_cdn_url() {
        let post = json!({ "id": 12345, "type": 1 });
        let item = post_to_item(&post, "tag").unwrap();
        assert_eq!(item.url, "https://r34xyz.b-cdn.net/posts/12/12345/12345.mp4");
    }
}
