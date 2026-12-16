use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use url::form_urlencoded::byte_serialize;
use url::Url;

use crate::extractor::{Ctx, Extractor, Extraction, MediaItem};

const API: &str = "https://public.api.bsky.app/xrpc";

#[derive(Default)]
pub struct BlueskyExtractor {
    pds_cache: Mutex<HashMap<String, String>>,
}

#[derive(Clone, Copy)]
enum FeedKind {
    Media,
    Posts,
    Replies,
}

impl FeedKind {
    fn filter(self) -> &'static str {
        match self {
            FeedKind::Media => "posts_with_media",
            FeedKind::Posts => "posts_and_author_threads",
            FeedKind::Replies => "posts_with_replies",
        }
    }
}

enum Target {
    Profile { actor: String, kind: FeedKind },
    Post { actor: String, rkey: String },
}

fn encode(value: &str) -> String {
    byte_serialize(value.as_bytes()).collect()
}

fn parse_target(url: &Url) -> Option<Target> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "bsky.app" && host != "www.bsky.app" {
        return None;
    }
    let segments: Vec<String> = url
        .path_segments()?
        .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
        .collect();
    if segments.len() < 2 || segments[0] != "profile" || segments[1].is_empty() {
        return None;
    }
    let actor = segments[1].clone();
    match segments.len() {
        2 => Some(Target::Profile {
            actor,
            kind: FeedKind::Media,
        }),
        3 => match segments[2].as_str() {
            "media" => Some(Target::Profile { actor, kind: FeedKind::Media }),
            "posts" => Some(Target::Profile { actor, kind: FeedKind::Posts }),
            "replies" => Some(Target::Profile { actor, kind: FeedKind::Replies }),
            _ => None,
        },
        4 if segments[2] == "post" && !segments[3].is_empty() => Some(Target::Post {
            actor,
            rkey: segments[3].clone(),
        }),
        _ => None,
    }
}

struct Profile {
    did: String,
    handle: String,
}

async fn get_profile(ctx: &Ctx<'_>, actor: &str) -> Result<Profile> {
    let url = format!("{API}/app.bsky.actor.getProfile?actor={}", encode(actor));
    let data = ctx
        .client
        .get_json(&url, &[("Accept", "application/json")])
        .await?;
    let did = data
        .get("did")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing did in Bluesky profile for {actor}"))?
        .to_string();
    let handle = data
        .get("handle")
        .and_then(Value::as_str)
        .unwrap_or(actor)
        .to_string();
    Ok(Profile { did, handle })
}

impl BlueskyExtractor {
    async fn pds_endpoint(&self, ctx: &Ctx<'_>, did: &str) -> Result<String> {
        {
            let cache = self.pds_cache.lock().unwrap();
            if let Some(endpoint) = cache.get(did) {
                return Ok(endpoint.clone());
            }
        }
        let doc_url = if let Some(rest) = did.strip_prefix("did:web:") {
            format!("https://{rest}/.well-known/did.json")
        } else {
            format!("https://plc.directory/{did}")
        };
        let doc = ctx
            .client
            .get_json(&doc_url, &[("Accept", "application/json")])
            .await?;
        let endpoint = doc
            .get("service")
            .and_then(Value::as_array)
            .and_then(|services| {
                services.iter().find(|service| {
                    service.get("type").and_then(Value::as_str) == Some("AtprotoPersonalDataServer")
                })
            })
            .and_then(|service| service.get("serviceEndpoint"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("no PDS endpoint found for {did}"))?;
        let endpoint = endpoint.trim_end_matches('/').to_string();
        self.pds_cache
            .lock()
            .unwrap()
            .insert(did.to_string(), endpoint.clone());
        Ok(endpoint)
    }

    async fn parse_post(
        &self,
        ctx: &Ctx<'_>,
        post: &Value,
        fallback_handle: &str,
        expected_did: Option<&str>,
    ) -> Result<Vec<MediaItem>> {
        let author_did = post
            .pointer("/author/did")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(expected) = expected_did {
            if author_did != expected {
                return Ok(Vec::new());
            }
        }
        let post_id = post
            .get("uri")
            .and_then(Value::as_str)
            .and_then(|uri| uri.rsplit('/').next())
            .unwrap_or("")
            .to_string();
        if post_id.is_empty() || author_did.is_empty() {
            return Ok(Vec::new());
        }
        let author_handle = post
            .pointer("/author/handle")
            .and_then(Value::as_str)
            .unwrap_or(fallback_handle)
            .to_string();
        let created_full = post
            .pointer("/record/createdAt")
            .and_then(Value::as_str)
            .or_else(|| post.get("indexedAt").and_then(Value::as_str))
            .unwrap_or("");
        let created: String = created_full.chars().take(19).collect();

        let Some(embed) = post.get("embed") else {
            return Ok(Vec::new());
        };
        let media = match embed.get("media") {
            Some(media) if media.is_object() => media,
            _ => embed,
        };
        let Some(images) = media.get("images").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        if images.is_empty() {
            return Ok(Vec::new());
        }

        let pds = self.pds_endpoint(ctx, &author_did).await?;
        let mut items = Vec::new();
        for (index, image) in images.iter().enumerate() {
            let num = index + 1;
            let image_data = image.get("image");
            let cid = image_data
                .and_then(|data| data.pointer("/ref/$link"))
                .or_else(|| image_data.and_then(|data| data.get("cid")))
                .and_then(Value::as_str)
                .unwrap_or("");
            if cid.is_empty() {
                continue;
            }
            let mime = image_data
                .and_then(|data| data.get("mimeType"))
                .and_then(Value::as_str)
                .unwrap_or("image/jpeg");
            let extension = mime.rsplit('/').next().unwrap_or("jpg").to_string();
            let alt = image.get("alt").and_then(Value::as_str).unwrap_or("");
            let width = image
                .pointer("/aspectRatio/width")
                .and_then(Value::as_u64)
                .map(|v| v.to_string())
                .unwrap_or_default();
            let height = image
                .pointer("/aspectRatio/height")
                .and_then(Value::as_u64)
                .map(|v| v.to_string())
                .unwrap_or_default();

            let url = format!(
                "{pds}/xrpc/com.atproto.sync.getBlob?did={}&cid={}",
                encode(&author_did),
                encode(cid)
            );

            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "bluesky".into());
            fields.insert("id".into(), post_id.clone());
            fields.insert("post_id".into(), post_id.clone());
            fields.insert("author_handle".into(), author_handle.clone());
            fields.insert("author_did".into(), author_did.clone());
            fields.insert("author".into(), author_handle.clone());
            fields.insert("created".into(), created.clone());
            fields.insert("created_at".into(), created_full.to_string());
            fields.insert("num".into(), num.to_string());
            fields.insert("filename".into(), cid.to_string());
            fields.insert("extension".into(), extension);
            fields.insert("description".into(), alt.to_string());
            fields.insert("width".into(), width);
            fields.insert("height".into(), height);

            items.push(MediaItem {
                url,
                fields,
                referer: None,
            });
        }
        Ok(items)
    }
}

#[async_trait]
impl Extractor for BlueskyExtractor {
    fn name(&self) -> &'static str {
        "Bluesky"
    }

    fn category(&self) -> &'static str {
        "bluesky"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported Bluesky URL"))?;
        let (actor, kind, single_rkey) = match target {
            Target::Profile { actor, kind } => (actor, Some(kind), None),
            Target::Post { actor, rkey } => (actor, None, Some(rkey)),
        };
        let profile = get_profile(ctx, &actor).await?;
        let mut items = Vec::new();

        if let Some(rkey) = single_rkey {
            let uri = format!("at://{}/app.bsky.feed.post/{rkey}", profile.did);
            let api_url = format!(
                "{API}/app.bsky.feed.getPostThread?uri={}&depth=0&parentHeight=0",
                encode(&uri)
            );
            let data = ctx
                .client
                .get_json(&api_url, &[("Accept", "application/json")])
                .await?;
            let thread = data.get("thread").ok_or_else(|| anyhow!("missing thread in response"))?;
            let post = thread.get("post").unwrap_or(thread);
            items.extend(
                self.parse_post(ctx, post, &profile.handle, None)
                    .await?,
            );
        } else if let Some(kind) = kind {
            let mut cursor: Option<String> = None;
            let mut seen_cursors: HashSet<String> = HashSet::new();
            loop {
                let mut api_url = format!(
                    "{API}/app.bsky.feed.getAuthorFeed?actor={}&filter={}&limit=100",
                    encode(&profile.did),
                    kind.filter()
                );
                if let Some(cursor) = &cursor {
                    api_url.push_str("&cursor=");
                    api_url.push_str(&encode(cursor));
                }
                let data = ctx
                    .client
                    .get_json(&api_url, &[("Accept", "application/json")])
                    .await?;
                let feed = data
                    .get("feed")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if feed.is_empty() {
                    break;
                }
                for entry in &feed {
                    if let Some(post) = entry.get("post") {
                        items.extend(
                            self.parse_post(ctx, post, &profile.handle, Some(&profile.did))
                                .await?,
                        );
                    }
                }
                match data.get("cursor").and_then(Value::as_str) {
                    Some(next) if !next.is_empty() && seen_cursors.insert(next.to_string()) => {
                        cursor = Some(next.to_string());
                    }
                    _ => break,
                }
            }
        }

        Ok(Extraction { items, queue: Vec::new() })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{author_handle}"
    }

    fn filename_format(&self) -> &'static str {
        "{created}_{post_id}_{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{post_id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_profile_and_post_urls() {
        assert!(parse_target(&Url::parse("https://bsky.app/profile/bsky.app").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://bsky.app/profile/bsky.app/media").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://bsky.app/profile/bsky.app/post/abc123").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://bsky.app/profile/bsky.app/unknown").unwrap()).is_none());
        assert!(parse_target(&Url::parse("https://example.com/profile/bsky.app").unwrap()).is_none());
    }
}
