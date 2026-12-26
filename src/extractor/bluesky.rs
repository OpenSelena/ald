use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use url::form_urlencoded::byte_serialize;
use url::Url;

use crate::extractor::{range_cap, Ctx, Extractor, Extraction, MediaItem};

const API: &str = "https://api.bsky.app/xrpc";

#[derive(Default)]
pub struct BlueskyExtractor {
    pds_cache: Mutex<HashMap<String, String>>,
}

#[derive(Clone, Copy)]
enum FeedKind {
    Media,
    Posts,
    Replies,
    Video,
}

impl FeedKind {
    fn filter(self) -> &'static str {
        match self {
            FeedKind::Media | FeedKind::Video => "posts_with_media",
            FeedKind::Posts => "posts_and_author_threads",
            FeedKind::Replies => "posts_with_replies",
        }
    }
}

enum Target {
    Profile { actor: String, kind: FeedKind },
    Post { actor: String, rkey: String },
    Feed { actor: String, rkey: String },
    List { actor: String, rkey: String },
    Follows { actor: String },
    Likes { actor: String },
    Info { actor: String },
    Avatar { actor: String },
    Banner { actor: String },
    Search { query: String },
    Hashtag { tag: String },
    Bookmark,
}

fn encode(value: &str) -> String {
    byte_serialize(value.as_bytes()).collect()
}

fn is_bsky_host(host: &str) -> bool {
    let clean = host.trim_start_matches("www.");
    matches!(
        clean,
        "bsky.app"
            | "bsky.social"
            | "fxbsky.app"
            | "vxbsky.app"
            | "cbsky.app"
            | "bskyx.app"
            | "bskye.app"
            | "bsyy.app"
            | "main.bsky.dev"
    )
}

fn parse_target(url: &Url) -> Option<Target> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !is_bsky_host(&host) {
        return None;
    }
    let segments: Vec<String> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
        .collect();
    if segments.first().map(String::as_str) == Some("saved") && segments.len() == 1 {
        return Some(Target::Bookmark);
    }
    if segments.first().map(String::as_str) == Some("search") {
        let q = url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.into_owned())
            .or_else(|| segments.get(1).cloned())?;
        return Some(Target::Search { query: q });
    }
    if segments.len() >= 2 && segments[0] == "hashtag" && !segments[1].is_empty() {
        return Some(Target::Hashtag {
            tag: segments[1].clone(),
        });
    }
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
            "video" => Some(Target::Profile { actor, kind: FeedKind::Video }),
            "follows" => Some(Target::Follows { actor }),
            "likes" => Some(Target::Likes { actor }),
            "info" => Some(Target::Info { actor }),
            "avatar" => Some(Target::Avatar { actor }),
            "banner" | "background" => Some(Target::Banner { actor }),
            _ => None,
        },
        4 if segments[2] == "post" && !segments[3].is_empty() => Some(Target::Post {
            actor,
            rkey: segments[3].clone(),
        }),
        4 if segments[2] == "feed" && !segments[3].is_empty() => Some(Target::Feed {
            actor,
            rkey: segments[3].clone(),
        }),
        4 if segments[2] == "lists" && !segments[3].is_empty() => Some(Target::List {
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

async fn bluesky_auth_bearer(ctx: &Ctx<'_>) -> Result<String> {
    if let Some(tok) = ctx
        .config
        .extractor_value("bluesky", "access-token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Ok(if tok.starts_with("Bearer ") {
            tok.to_string()
        } else {
            format!("Bearer {tok}")
        });
    }
    let username = ctx
        .config
        .extractor_value("bluesky", "username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("bluesky bookmarks require username/password or access-token"))?;
    let password = ctx
        .config
        .extractor_value("bluesky", "password")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("bluesky bookmarks require username/password or access-token"))?;
    let resp = ctx
        .client
        .post_json(
            "https://bsky.social/xrpc/com.atproto.server.createSession",
            &serde_json::json!({ "identifier": username, "password": password }),
            &[],
        )
        .await?;
    let jwt = resp
        .get("accessJwt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("bluesky login failed: missing accessJwt"))?;
    Ok(format!("Bearer {jwt}"))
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

        let Some(embed) = post.pointer("/record/embed").or_else(|| post.get("embed")) else {
            return Ok(Vec::new());
        };
        let media = match embed.get("media") {
            Some(media) if media.is_object() => media,
            _ => embed,
        };
        let include_videos = ctx
            .config
            .extractor_value("bluesky", "videos")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let mut raw_media: Vec<(String, String, String, String, String)> = Vec::new();
        if let Some(images) = media.get("images").and_then(Value::as_array) {
            for image in images {
                let image_data = image.get("image");
                let cid = image_data
                    .and_then(|data| data.pointer("/ref/$link"))
                    .or_else(|| image_data.and_then(|data| data.get("cid")))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mime = image_data
                    .and_then(|data| data.get("mimeType"))
                    .and_then(Value::as_str)
                    .unwrap_or("image/jpeg");
                let extension = mime.rsplit('/').next().unwrap_or("jpg").to_string();
                let alt = image.get("alt").and_then(Value::as_str).unwrap_or("").to_string();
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
                if !cid.is_empty() {
                    raw_media.push((cid.to_string(), extension, alt, width, height));
                } else if let Some(full) = image.get("fullsize").and_then(Value::as_str) {
                    let ext = full.rsplit('@').next().filter(|s| !s.contains('/')).unwrap_or("jpg").to_string();
                    raw_media.push((full.to_string(), ext, alt, width, height));
                }
            }
        }
        if include_videos {
            let vid = media.get("video");
            let vid_cid = vid
                .and_then(|v| v.pointer("/ref/$link"))
                .or_else(|| vid.and_then(|v| v.get("cid")))
                .or_else(|| {
                    if media.get("$type").and_then(Value::as_str) == Some("app.bsky.embed.video#view") {
                        media.get("cid")
                    } else {
                        None
                    }
                })
                .and_then(Value::as_str)
                .unwrap_or("");
            if !vid_cid.is_empty() {
                let mime = vid
                    .and_then(|v| v.get("mimeType"))
                    .and_then(Value::as_str)
                    .unwrap_or("video/mp4");
                let extension = mime.rsplit('/').next().unwrap_or("mp4").to_string();
                let alt = media.get("alt").and_then(Value::as_str).unwrap_or("").to_string();
                let width = media
                    .pointer("/aspectRatio/width")
                    .and_then(Value::as_u64)
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                let height = media
                    .pointer("/aspectRatio/height")
                    .and_then(Value::as_u64)
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                raw_media.push((vid_cid.to_string(), extension, alt, width, height));
            }
        }
        if raw_media.is_empty() {
            return Ok(Vec::new());
        }

        let needs_pds = raw_media.iter().any(|(id_or_url, ..)| !id_or_url.starts_with("http"));
        let pds = if needs_pds {
            self.pds_endpoint(ctx, &author_did).await?
        } else {
            String::new()
        };
        let mut items = Vec::new();
        for (index, (cid_or_url, extension, alt, width, height)) in raw_media.into_iter().enumerate() {
            let num = index + 1;
            let (url, filename) = if cid_or_url.starts_with("http") {
                let stem = cid_or_url
                    .rsplit('/')
                    .next()
                    .and_then(|s| s.split('@').next())
                    .unwrap_or("media")
                    .to_string();
                (cid_or_url, stem)
            } else {
                let u = format!(
                    "{pds}/xrpc/com.atproto.sync.getBlob?did={}&cid={}",
                    encode(&author_did),
                    encode(&cid_or_url)
                );
                (u, cid_or_url)
            };

            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "bluesky".into());
            fields.insert("id".into(), post_id.clone());
            fields.insert("post_id".into(), post_id.clone());
            fields.insert("author_handle".into(), author_handle.clone());
            fields.insert("author_did".into(), author_did.clone());
            fields.insert(
                "author".into(),
                serde_json::json!({
                    "handle": author_handle.clone(),
                    "did": author_did.clone(),
                })
                .to_string(),
            );
            fields.insert("created".into(), created.clone());
            fields.insert("createdAt".into(), created_full.to_string());
            fields.insert("created_at".into(), created_full.to_string());
            fields.insert("num".into(), num.to_string());
            fields.insert("filename".into(), filename);
            fields.insert("extension".into(), extension);
            fields.insert("description".into(), alt);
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

fn emit_bluesky_batch(
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
    collected: &mut Vec<MediaItem>,
    batch: Vec<MediaItem>,
    label: &str,
    page: u64,
    produced: &mut usize,
) -> bool {
    if tx.is_some() {
        let sent = batch.len();
        *produced += sent;
        eprintln!("[bluesky] {label}: fetched page {page} (+{sent} items, {} total)", *produced);
        if let Some(sender) = tx {
            for item in batch {
                if sender.send(item).is_err() {
                    return false;
                }
            }
        }
    } else {
        collected.extend(batch);
    }
    true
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
        extract_bluesky_impl(self, ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_bluesky_impl(self, ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{author[handle]}"
    }

    fn filename_format(&self) -> &'static str {
        "{createdAt[:19]}_{post_id}_{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{filename}"
    }
}

async fn extract_bluesky_impl(
    ext: &BlueskyExtractor,
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported Bluesky URL"))?;
        let mut items = Vec::new();
        let mut queue = Vec::new();

        match target {
            Target::Search { query } => {
                let mut cursor: Option<String> = None;
                let mut seen_cursors: HashSet<String> = HashSet::new();
                let mut produced = 0usize;
                for page_idx in 0..50 {
                    let mut api_url = format!(
                        "{API}/app.bsky.feed.searchPosts?q={}&limit=100",
                        encode(&query)
                    );
                    if let Some(c) = &cursor {
                        api_url.push_str("&cursor=");
                        api_url.push_str(&encode(c));
                    }
                    let data = match ctx
                        .client
                        .get_json(&api_url, &[("Accept", "application/json")])
                        .await
                    {
                        Ok(d) => d,
                        Err(err) if tx.is_some() && produced > 0 => {
                            eprintln!("[bluesky] search page {} failed ({err:#}), keeping {produced} emitted items", page_idx + 1);
                            break;
                        }
                        Err(err) => return Err(err),
                    };
                    let posts = data.get("posts").and_then(Value::as_array).cloned().unwrap_or_default();
                    if posts.is_empty() {
                        break;
                    }
                    let posts: Vec<_> = match range_cap(ctx) {
                        Some(cap) => posts.iter().take(cap).cloned().collect(),
                        None => posts,
                    };
                    let mut batch = Vec::new();
                    for post in &posts {
                        batch.extend(ext.parse_post(ctx, post, "search", None).await?);
                    }
                    if !emit_bluesky_batch(tx, &mut items, batch, "search", page_idx + 1, &mut produced) {
                        return Ok(Extraction { items: Vec::new(), queue });
                    }
                    match data.get("cursor").and_then(Value::as_str) {
                        Some(next) if !next.is_empty() && seen_cursors.insert(next.to_string()) => {
                            cursor = Some(next.to_string());
                        }
                        _ => break,
                    }
                }
            }
            Target::Hashtag { tag } => {
                let q = format!("#{tag}");
                let data = ctx
                    .client
                    .get_json(
                        &format!("{API}/app.bsky.feed.searchPosts?q={}&limit=100", encode(&q)),
                        &[("Accept", "application/json")],
                    )
                    .await?;
                if let Some(posts) = data.get("posts").and_then(Value::as_array) {
                    let posts: Vec<_> = match range_cap(ctx) {
                        Some(cap) => posts.iter().take(cap).collect(),
                        None => posts.iter().collect(),
                    };
                    for post in posts {
                        items.extend(ext.parse_post(ctx, post, &tag, None).await?);
                    }
                }
            }
            Target::Bookmark => {
                let bearer = bluesky_auth_bearer(ctx).await?;
                let mut cursor: Option<String> = None;
                let mut seen_cursors: HashSet<String> = HashSet::new();
                let mut produced = 0usize;
                for page_idx in 0..50 {
                    let api_url = match &cursor {
                        Some(c) => format!(
                            "https://bsky.social/xrpc/app.bsky.bookmark.getBookmarks?cursor={}",
                            encode(c)
                        ),
                        None => "https://bsky.social/xrpc/app.bsky.bookmark.getBookmarks".to_string(),
                    };
                    let data = match ctx
                        .client
                        .get_json(
                            &api_url,
                            &[
                                ("Accept", "application/json"),
                                ("Authorization", bearer.as_str()),
                            ],
                        )
                        .await
                    {
                        Ok(d) => d,
                        Err(err) if tx.is_some() && produced > 0 => {
                            eprintln!("[bluesky] saved page {} failed ({err:#}), keeping {produced} emitted items", page_idx + 1);
                            break;
                        }
                        Err(err) => return Err(err),
                    };
                    let list = data
                        .get("bookmarks")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if list.is_empty() {
                        break;
                    }
                    let mut batch = Vec::new();
                    for entry in &list {
                        let post = entry.get("item").unwrap_or(entry);
                        batch.extend(ext.parse_post(ctx, post, "saved", None).await?);
                    }
                    if !emit_bluesky_batch(tx, &mut items, batch, "saved", page_idx + 1, &mut produced) {
                        return Ok(Extraction { items: Vec::new(), queue });
                    }
                    match data.get("cursor").and_then(Value::as_str) {
                        Some(next) if !next.is_empty() && seen_cursors.insert(next.to_string()) => {
                            cursor = Some(next.to_string());
                        }
                        _ => break,
                    }
                }
            }
            Target::Follows { actor } => {
                let profile = get_profile(ctx, &actor).await?;
                let data = ctx
                    .client
                    .get_json(
                        &format!("{API}/app.bsky.graph.getFollows?actor={}&limit=100", encode(&profile.did)),
                        &[("Accept", "application/json")],
                    )
                    .await?;
                if let Some(follows) = data.get("follows").and_then(Value::as_array) {
                    for f in follows {
                        if let Some(handle) = f.get("handle").and_then(Value::as_str) {
                            queue.push(format!("https://bsky.app/profile/{handle}"));
                        }
                    }
                }
            }
            Target::Info { actor } => {
                let _ = get_profile(ctx, &actor).await?;
            }
            Target::Likes { actor } => {
                let profile = get_profile(ctx, &actor).await?;
                let endpoint = ctx
                    .config
                    .extractor_value("bluesky", "endpoint")
                    .and_then(Value::as_str);
                let mut cursor: Option<String> = None;
                let mut seen_cursors: HashSet<String> = HashSet::new();
                let mut produced = 0usize;
                if endpoint == Some("getActorLikes") {
                    let bearer = bluesky_auth_bearer(ctx).await?;
                    for page_idx in 0..50 {
                        let mut api_url = format!(
                            "https://bsky.social/xrpc/app.bsky.feed.getActorLikes?actor={}&limit=100",
                            encode(&profile.did)
                        );
                        if let Some(c) = &cursor {
                            api_url.push_str("&cursor=");
                            api_url.push_str(&encode(c));
                        }
                        let data = match ctx
                            .client
                            .get_json(
                                &api_url,
                                &[
                                    ("Accept", "application/json"),
                                    ("Authorization", bearer.as_str()),
                                ],
                            )
                            .await
                        {
                            Ok(d) => d,
                            Err(err) if tx.is_some() && produced > 0 => {
                                eprintln!("[bluesky] likes page {} failed ({err:#}), keeping {produced} emitted items", page_idx + 1);
                                break;
                            }
                            Err(err) => return Err(err),
                        };
                        let feed = data
                            .get("feed")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if feed.is_empty() {
                            break;
                        }
                        let mut batch = Vec::new();
                        for entry in &feed {
                            if let Some(post) = entry.get("post") {
                                batch.extend(ext.parse_post(ctx, post, &profile.handle, None).await?);
                            }
                        }
                        if !emit_bluesky_batch(tx, &mut items, batch, "likes", page_idx + 1, &mut produced) {
                            return Ok(Extraction { items: Vec::new(), queue });
                        }
                        match data.get("cursor").and_then(Value::as_str) {
                            Some(next) if !next.is_empty() && seen_cursors.insert(next.to_string()) => {
                                cursor = Some(next.to_string());
                            }
                            _ => break,
                        }
                    }
                } else {
                    let pds = ext.pds_endpoint(ctx, &profile.did).await?;
                    for page_idx in 0..50 {
                        let mut api_url = format!(
                            "{pds}/xrpc/com.atproto.repo.listRecords?repo={}&collection=app.bsky.feed.like&limit=100",
                            encode(&profile.did)
                        );
                        if let Some(c) = &cursor {
                            api_url.push_str("&cursor=");
                            api_url.push_str(&encode(c));
                        }
                        let data = match ctx
                            .client
                            .get_json(&api_url, &[("Accept", "application/json")])
                            .await
                        {
                            Ok(d) => d,
                            Err(err) if tx.is_some() && produced > 0 => {
                                eprintln!("[bluesky] likes page {} failed ({err:#}), keeping {produced} emitted items", page_idx + 1);
                                break;
                            }
                            Err(err) => return Err(err),
                        };
                        let records = data
                            .get("records")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if records.is_empty() {
                            break;
                        }
                        let mut batch = Vec::new();
                        for rec in &records {
                            let Some(uri) = rec.pointer("/value/subject/uri").and_then(Value::as_str) else {
                                continue;
                            };
                            if !uri.contains("/app.bsky.feed.post/") {
                                continue;
                            }
                            let thread_url = format!(
                                "{API}/app.bsky.feed.getPostThread?uri={}&depth=0&parentHeight=0",
                                encode(uri)
                            );
                            if let Ok(tdata) = ctx
                                .client
                                .get_json(&thread_url, &[("Accept", "application/json")])
                                .await
                            {
                                if let Some(post) = tdata.pointer("/thread/post").or_else(|| tdata.get("thread")) {
                                    batch.extend(ext.parse_post(ctx, post, &profile.handle, None).await?);
                                }
                            }
                        }
                        if !emit_bluesky_batch(tx, &mut items, batch, "likes", page_idx + 1, &mut produced) {
                            return Ok(Extraction { items: Vec::new(), queue });
                        }
                        match data.get("cursor").and_then(Value::as_str) {
                            Some(next) if !next.is_empty() && seen_cursors.insert(next.to_string()) => {
                                cursor = Some(next.to_string());
                            }
                            _ => break,
                        }
                    }
                }
            }
            Target::Avatar { ref actor } | Target::Banner { ref actor } => {
                let is_avatar = matches!(target, Target::Avatar { .. });
                let prof_json = ctx
                    .client
                    .get_json(
                        &format!("{API}/app.bsky.actor.getProfile?actor={}", encode(actor)),
                        &[("Accept", "application/json")],
                    )
                    .await?;
                let handle = prof_json
                    .get("handle")
                    .and_then(Value::as_str)
                    .unwrap_or(actor.as_str())
                    .to_string();
                let key = if is_avatar { "avatar" } else { "banner" };
                if let Some(img_url) = prof_json.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    let stem = img_url.rsplit('/').next().unwrap_or(key).split('@').next().unwrap_or(key).to_string();
                    let ext = img_url.rsplit('@').next().filter(|e| !e.contains('/')).unwrap_or("jpg").to_string();
                    let did = prof_json.get("did").and_then(Value::as_str).unwrap_or("");
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "bluesky".into());
                    fields.insert("author_handle".into(), handle.clone());
                    fields.insert(
                        "author".into(),
                        serde_json::json!({"handle": handle.clone(), "did": did}).to_string(),
                    );
                    fields.insert("id".into(), stem.clone());
                    fields.insert("post_id".into(), stem.clone());
                    fields.insert("createdAt".into(), String::new());
                    fields.insert("num".into(), "1".into());
                    fields.insert("filename".into(), stem.clone());
                    fields.insert("extension".into(), ext.clone());
                    fields.insert(
                        "_filename_format".into(),
                        if is_avatar {
                            "avatar_{post_id}.{extension}".into()
                        } else {
                            "background_{post_id}.{extension}".into()
                        },
                    );
                    items.push(MediaItem {
                        url: img_url.to_string(),
                        fields,
                        referer: None,
                    });
                }
            }
            Target::Feed { ref actor, ref rkey } | Target::List { ref actor, ref rkey } => {
                let is_feed = matches!(target, Target::Feed { .. });
                let profile = get_profile(ctx, actor).await?;
                let (endpoint, uri_kind, param_key) = if is_feed {
                    ("app.bsky.feed.getFeed", "app.bsky.feed.generator", "feed")
                } else {
                    ("app.bsky.feed.getListFeed", "app.bsky.graph.list", "list")
                };
                let uri = format!("at://{}/{uri_kind}/{rkey}", profile.did);
                let mut cursor: Option<String> = None;
                let mut seen_cursors: HashSet<String> = HashSet::new();
                let mut produced = 0usize;
                for page_idx in 0..50 {
                    let mut api_url = format!("{API}/{endpoint}?{param_key}={}&limit=100", encode(&uri));
                    if let Some(c) = &cursor {
                        api_url.push_str("&cursor=");
                        api_url.push_str(&encode(c));
                    }
                    let data = match ctx.client.get_json(&api_url, &[("Accept", "application/json")]).await {
                        Ok(d) => d,
                        Err(err) if tx.is_some() && produced > 0 => {
                            eprintln!("[bluesky] feed page {} failed ({err:#}), keeping {produced} emitted items", page_idx + 1);
                            break;
                        }
                        Err(err) => return Err(err),
                    };
                    let feed = data.get("feed").and_then(Value::as_array).cloned().unwrap_or_default();
                    if feed.is_empty() {
                        break;
                    }
                    let mut batch = Vec::new();
                    for entry in &feed {
                        if let Some(post) = entry.get("post") {
                            batch.extend(ext.parse_post(ctx, post, &profile.handle, None).await?);
                        }
                    }
                    if !emit_bluesky_batch(tx, &mut items, batch, "feed", page_idx + 1, &mut produced) {
                        return Ok(Extraction { items: Vec::new(), queue });
                    }
                    match data.get("cursor").and_then(Value::as_str) {
                        Some(next) if !next.is_empty() && seen_cursors.insert(next.to_string()) => {
                            cursor = Some(next.to_string());
                        }
                        _ => break,
                    }
                }
            }
            Target::Post { actor, rkey } => {
                let profile = get_profile(ctx, &actor).await?;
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
                items.extend(ext.parse_post(ctx, post, &profile.handle, None).await?);
            }
            Target::Profile { actor, kind } => {
                let profile = get_profile(ctx, &actor).await?;
                let mut cursor: Option<String> = None;
                let mut seen_cursors: HashSet<String> = HashSet::new();
                let mut produced = 0usize;
                let mut page_idx = 0u64;
                loop {
                    page_idx += 1;
                    let mut api_url = format!(
                        "{API}/app.bsky.feed.getAuthorFeed?actor={}&filter={}&limit=100",
                        encode(&profile.did),
                        kind.filter()
                    );
                    if let Some(cursor) = &cursor {
                        api_url.push_str("&cursor=");
                        api_url.push_str(&encode(cursor));
                    }
                    let data = match ctx
                        .client
                        .get_json(&api_url, &[("Accept", "application/json")])
                        .await
                    {
                        Ok(d) => d,
                        Err(err) if tx.is_some() && produced > 0 => {
                            eprintln!("[bluesky] profile page {page_idx} failed ({err:#}), keeping {produced} emitted items");
                            break;
                        }
                        Err(err) => return Err(err),
                    };
                    let feed = data
                        .get("feed")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if feed.is_empty() {
                        break;
                    }
                    let mut batch = Vec::new();
                    for entry in &feed {
                        if let Some(post) = entry.get("post") {
                            batch.extend(
                                ext.parse_post(ctx, post, &profile.handle, Some(&profile.did))
                                    .await?,
                            );
                        }
                    }
                    if !emit_bluesky_batch(tx, &mut items, batch, "profile", page_idx, &mut produced) {
                        return Ok(Extraction { items: Vec::new(), queue });
                    }
                    match data.get("cursor").and_then(Value::as_str) {
                        Some(next) if !next.is_empty() && seen_cursors.insert(next.to_string()) => {
                            cursor = Some(next.to_string());
                        }
                        _ => break,
                    }
                }
            }
        }

        Ok(Extraction { items, queue })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_profile_and_post_urls() {
        assert!(parse_target(&Url::parse("https://bsky.app/profile/bsky.app").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://bsky.app/profile/bsky.app/media").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://bsky.app/profile/bsky.app/post/abc123").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://bsky.social/profile/alice.bsky.social/media").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://fxbsky.app/profile/alice/post/xyz").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://bsky.app/search?q=art").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://bsky.app/hashtag/illustration").unwrap()).is_some());
        assert!(matches!(
            parse_target(&Url::parse("https://bsky.app/saved").unwrap()),
            Some(Target::Bookmark)
        ));
        assert!(matches!(
            parse_target(&Url::parse("https://bsky.app/profile/bsky.app/likes").unwrap()),
            Some(Target::Likes { actor }) if actor == "bsky.app"
        ));
        assert!(matches!(
            parse_target(&Url::parse("https://bsky.app/profile/bsky.app/info").unwrap()),
            Some(Target::Info { actor }) if actor == "bsky.app"
        ));
        assert!(parse_target(&Url::parse("https://bsky.app/profile/bsky.app/unknown").unwrap()).is_none());
        assert!(parse_target(&Url::parse("https://example.com/profile/bsky.app").unwrap()).is_none());
    }

    #[tokio::test]
    async fn parses_record_embed_video_post() {
        use clap::Parser as _;
        let ext = BlueskyExtractor::default();
        ext.pds_cache
            .lock()
            .unwrap()
            .insert("did:plc:abc".into(), "https://bsky.social".into());
        let client = crate::http::Client::with_options(Default::default()).unwrap();
        let cli = crate::cli::Cli::parse_from(["ald", "--ignore-config"]);
        let cfg = crate::config::RuntimeConfig::from_cli(&cli).unwrap();
        let ctx = Ctx {
            client: &client,
            config: &cfg,
        };
        let post = serde_json::json!({
            "uri": "at://did:plc:abc/app.bsky.feed.post/3xyz",
            "author": { "did": "did:plc:abc", "handle": "alice.bsky.social" },
            "record": {
                "createdAt": "2026-12-17T00:00:00Z",
                "embed": {
                    "$type": "app.bsky.embed.video",
                    "alt": "demo",
                    "aspectRatio": { "width": 1080, "height": 1920 },
                    "video": { "ref": { "$link": "bafkreivid" }, "mimeType": "video/mp4" }
                }
            }
        });
        let items = ext.parse_post(&ctx, &post, "alice.bsky.social", Some("did:plc:abc")).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].url,
            "https://bsky.social/xrpc/com.atproto.sync.getBlob?did=did%3Aplc%3Aabc&cid=bafkreivid"
        );
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("mp4"));
    }
}
