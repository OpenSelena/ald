use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://vsco.co";

enum Mode {
    Image { user: String, id: String },
    Video { user: String, id: String },
    Avatar { user: String },
    Space { id: String },
    UserSpaces { user: String },
    Collection { user: String },
    User { user: String },
}

pub struct VscoExtractor;

fn profile_image_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""profileImageId"\s*:\s*"([^"]+)""#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("vsco.co") | Some("www.vsco.co")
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
        ["spaces", id, ..] => Some(Mode::Space {
            id: (*id).to_string(),
        }),
        [_, "spaces", id, ..] => Some(Mode::Space {
            id: (*id).to_string(),
        }),
        [user, "spaces"] => Some(Mode::UserSpaces {
            user: user.to_ascii_lowercase(),
        }),
        [user, "avatar"] => Some(Mode::Avatar {
            user: user.to_ascii_lowercase(),
        }),
        [user, "collection", ..] => Some(Mode::Collection {
            user: user.to_ascii_lowercase(),
        }),
        [user, "media", id] if id.chars().all(|c| c.is_ascii_hexdigit()) => Some(Mode::Image {
            user: user.to_ascii_lowercase(),
            id: (*id).to_string(),
        }),
        [user, "video", id] => Some(Mode::Video {
            user: user.to_ascii_lowercase(),
            id: (*id).to_string(),
        }),
        [user] | [user, "gallery", ..] | [user, "images", ..]
            if !matches!(
                *user,
                "spaces" | "feed" | "journal" | "search" | "login" | "signup" | "api" | "grpc"
            ) =>
        {
            Some(Mode::User {
                user: user.to_ascii_lowercase(),
            })
        }
        _ => None,
    }
}

fn extract_preload_state(html: &str) -> Result<Value> {
    let marker = "__PRELOADED_STATE__";
    let start = html
        .find(marker)
        .ok_or_else(|| anyhow!("vsco: missing __PRELOADED_STATE__"))?;
    let rest = &html[start + marker.len()..];
    let brace = rest
        .find('{')
        .ok_or_else(|| anyhow!("vsco: missing state JSON object"))?;
    let slice = &rest[brace..];

    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    let mut end = None;
    for (i, ch) in slice.char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end = Some(i + ch.len_utf8());
                    break;
                }
            }
            _ => {}
        }
    }
    let raw = end
        .map(|e| &slice[..e])
        .ok_or_else(|| anyhow!("vsco: unterminated state JSON"))?;
    let sanitized = raw
        .replace("\":undefined", "\":null")
        .replace("\": undefined", "\": null");
    serde_json::from_str(&sanitized)
        .map_err(|e| anyhow!("vsco: invalid preloaded state JSON: {e}"))
}

fn normalize_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_string()
    } else if let Some(no_slashes) = trimmed.strip_prefix("//") {
        format!("https://{no_slashes}")
    } else {
        format!("https://{trimmed}")
    }
}

fn rewrite_media_url(raw: &str) -> String {
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return raw.to_string();
    }
    let cleaned = raw.trim_start_matches('/');
    let base = cleaned.split_once('/').map(|(_, rest)| rest).unwrap_or("");
    let (cdn, path) = base.split_once('/').unwrap_or((base, ""));
    if cdn.starts_with("aws") {
        format!("https://image-{cdn}.vsco.co/{path}")
    } else if !cdn.is_empty() && cdn.chars().all(|c| c.is_ascii_digit()) {
        format!("https://image.vsco.co/{base}")
    } else {
        normalize_url(cleaned)
    }
}

fn json_str<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
}

fn url_name_ext(url: &str) -> (String, String) {
    let decoded = percent_encoding::percent_decode_str(url)
        .decode_utf8_lossy()
        .into_owned();
    let path = decoded.split(['?', '#']).next().unwrap_or(&decoded);
    let name = path.rsplit('/').next().unwrap_or("");
    match name.rsplit_once('.') {
        Some((stem, ext)) => (stem.to_string(), ext.to_ascii_lowercase()),
        None => (name.to_string(), String::new()),
    }
}

fn media_date(media: &Value) -> String {
    let value = media
        .get("upload_date")
        .or_else(|| media.get("uploadDate"))
        .or_else(|| media.get("createdDate"))
        .or_else(|| media.get("created_date"));
    match value {
        Some(Value::Object(obj)) => obj
            .get("sec")
            .and_then(Value::as_i64)
            .map(crate::extractor::epoch_to_iso)
            .unwrap_or_default(),
        Some(other) => crate::extractor::timestamp_to_iso(other),
        None => String::new(),
    }
}

fn media_to_item(media: &Value, user_hint: &str) -> Option<MediaItem> {
    let id = json_str(media, &["_id", "id"])?.to_string();
    let is_video = media
        .get("is_video")
        .or_else(|| media.get("isVideo"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let video_raw = json_str(media, &["video_url", "videoUrl", "playback_url", "playbackUrl", "playbackURL"]);
    let image_raw = json_str(media, &["responsive_url", "responsiveUrl", "poster_url", "posterUrl"]);

    let chosen = if is_video {
        video_raw.or(image_raw)?
    } else {
        image_raw.or(video_raw)?
    };
    let normalized = if is_video {
        normalize_url(chosen)
    } else {
        rewrite_media_url(chosen)
    };
    let hls = extension_from_url(&normalized).as_deref() == Some("m3u8")
        || normalized.contains(".m3u8?");
    let final_url = if hls {
        format!("ytdl:{normalized}")
    } else {
        normalized.clone()
    };

    let user = user_hint.to_ascii_lowercase();
    let grid = json_str(media, &["grid_name", "gridName"]).unwrap_or("").to_string();
    let description = json_str(media, &["description"]).unwrap_or("").to_string();
    let date = media_date(media);
    let (mut filename, mut ext) = url_name_ext(&normalized);
    if ext.is_empty() {
        ext = if is_video { "mp4".into() } else { "jpg".into() };
    }
    if filename.is_empty() {
        filename = id.clone();
    }
    if hls {
        ext = "mp4".into();
    }

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "vsco".into());
    fields.insert("id".into(), id);
    fields.insert("user".into(), user.clone());
    fields.insert("grid".into(), grid);
    fields.insert("description".into(), description);
    fields.insert("date".into(), date);
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), ext);
    fields.insert("video".into(), is_video.to_string());
    if let Some(width) = media.get("width").and_then(Value::as_u64) {
        fields.insert("width".into(), width.to_string());
    }
    if let Some(height) = media.get("height").and_then(Value::as_u64) {
        fields.insert("height".into(), height.to_string());
    }
    let meta = media
        .get("image_meta")
        .or_else(|| media.get("imageMeta"))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    fields.insert("meta".into(), meta.to_string());
    if let Some(tags) = media.get("tags").and_then(Value::as_array) {
        let rendered = tags
            .iter()
            .filter_map(|tag| {
                tag.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| tag.as_str())
            })
            .collect::<Vec<_>>()
            .join(", ");
        fields.insert("tags".into(), rendered);
    } else {
        fields.insert("tags".into(), String::new());
    }
    if hls {
        fields.insert("_ytdl_manifest".into(), "hls".into());
    }

    let referer = if user.is_empty() {
        Some(ROOT.to_string())
    } else {
        Some(format!("{ROOT}/{user}"))
    };
    Some(MediaItem {
        url: final_url,
        fields,
        referer,
    })
}

fn videos_enabled(ctx: &Ctx<'_>) -> bool {
    ctx.config
        .extractor_value("vsco", "videos")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn filter_video(item: MediaItem, videos: bool) -> Option<MediaItem> {
    if !videos && item.fields.get("video").map(String::as_str) == Some("true") {
        None
    } else {
        Some(item)
    }
}

fn space_api_headers<'a>(referer: &'a str, bearer: &'a str) -> Vec<(&'static str, &'a str)> {
    vec![
        ("Accept", "application/json"),
        ("Referer", referer),
        ("Content-Type", "application/json"),
        ("Authorization", bearer),
    ]
}

fn find_site<'a>(state: &'a Value, user: &str) -> Option<&'a Value> {
    let map = state.pointer("/sites/siteByUsername")?.as_object()?;
    if let Some(exact) = map.get(user).and_then(|s| s.get("site")) {
        return Some(exact);
    }
    let needle = user.to_ascii_lowercase();
    map.iter()
        .find(|(k, _)| k.to_ascii_lowercase() == needle)
        .and_then(|(_, v)| v.get("site"))
}

fn vsco_api_headers<'a>(tkn: &'a str, referer: &'a str, bearer: &'a str) -> Vec<(&'static str, &'a str)> {
    let mut h = vec![
        ("Accept", "application/json"),
        ("Referer", referer),
        ("Content-Type", "application/json"),
        ("X-Client-Platform", "web"),
        ("X-Client-Build", "1"),
    ];
    if !tkn.is_empty() {
        h.push(("Authorization", bearer));
    }
    h
}

#[async_trait]
impl Extractor for VscoExtractor {
    fn name(&self) -> &'static str {
        "VSCO"
    }

    fn category(&self) -> &'static str {
        "vsco"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported vsco URL"))?;
        let videos = videos_enabled(ctx);
        match mode {
            Mode::Image { user, id } => {
                let page_url = format!("{ROOT}/{user}/media/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let state = extract_preload_state(&html)?;
                let by_id = state
                    .pointer("/medias/byId")
                    .and_then(Value::as_object)
                    .ok_or_else(|| anyhow!("vsco {id}: missing medias.byId"))?;
                let media = by_id
                    .get(&id)
                    .or_else(|| by_id.values().next())
                    .and_then(|entry| entry.get("media").or(Some(entry)))
                    .ok_or_else(|| anyhow!("vsco {id}: media entry missing"))?;
                let items = media_to_item(media, &user)
                    .and_then(|item| filter_video(item, videos))
                    .into_iter()
                    .collect();
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Video { user, id } => {
                let page_url = format!("{ROOT}/{user}/video/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let state = extract_preload_state(&html)?;
                let by_id = state
                    .pointer("/medias/byId")
                    .and_then(Value::as_object)
                    .ok_or_else(|| anyhow!("vsco video {id}: missing medias.byId"))?;
                let media = by_id
                    .get(&id)
                    .or_else(|| by_id.values().next())
                    .and_then(|entry| entry.get("media").or(Some(entry)))
                    .ok_or_else(|| anyhow!("vsco video {id}: media entry missing"))?;
                let mut v = media.clone();
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("is_video".into(), Value::Bool(true));
                }
                let items = media_to_item(&v, &user)
                    .and_then(|item| filter_video(item, videos))
                    .into_iter()
                    .collect();
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Avatar { user } => {
                let page_url = format!("{ROOT}/{user}/gallery");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let caps = profile_image_re()
                    .captures(&html)
                    .ok_or_else(|| anyhow!("vsco {user}: profileImageId not found"))?;
                let piid = caps[1].to_string();
                let im_url = format!("https://im.vsco.co/{piid}");
                let (_status, location) = ctx.client.get_redirect_location(&im_url, &[]).await?;
                let avatar_url = location.unwrap_or_else(|| im_url.clone());
                let (mut filename, mut ext) = url_name_ext(&avatar_url);
                if filename.is_empty() {
                    filename = piid.clone();
                }
                if ext.is_empty() {
                    ext = "jpg".into();
                }
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "vsco".into());
                fields.insert("id".into(), piid);
                fields.insert("user".into(), user);
                fields.insert("filename".into(), filename);
                fields.insert("extension".into(), ext);
                fields.insert("video".into(), "false".into());
                fields.insert("grid".into(), String::new());
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: avatar_url,
                        fields,
                        referer: Some(page_url),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::User { user } => {
                let page_url = format!("{ROOT}/{user}/gallery");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let state = extract_preload_state(&html)?;
                let tkn = state
                    .pointer("/users/currentUser/tkn")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let site_id = find_site(&state, &user)
                    .and_then(|s| s.get("id"))
                    .and_then(|v| {
                        v.as_u64()
                            .map(|n| n.to_string())
                            .or_else(|| v.as_str().map(str::to_string))
                    })
                    .ok_or_else(|| anyhow!("vsco {user}: missing site id"))?;
                let bearer = format!("Bearer {tkn}");
                let referer = format!("{ROOT}/{user}");
                let headers = vsco_api_headers(tkn, &referer, &bearer);

                let mut items = Vec::new();
                let mut cursor = String::new();
                for _ in 0..200 {
                    let query = {
                        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
                        serializer.append_pair("site_id", &site_id);
                        serializer.append_pair("limit", "14");
                        if !cursor.is_empty() {
                            serializer.append_pair("cursor", &cursor);
                        }
                        serializer.finish()
                    };
                    let api_url = format!("{ROOT}/api/3.0/medias/profile?{query}");
                    let resp = ctx.client.get_json(&api_url, &headers).await?;
                    let arr = resp
                        .get("media")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if arr.is_empty() {
                        break;
                    }
                    for entry in arr {
                        let media = entry
                            .get("image")
                            .or_else(|| entry.get("video"))
                            .unwrap_or(&entry);
                        if let Some(item) =
                            media_to_item(media, &user).and_then(|i| filter_video(i, videos))
                        {
                            items.push(item);
                        }
                    }
                    let next = resp
                        .get("next_cursor")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if next.is_empty() || next == cursor {
                        break;
                    }
                    cursor = next.to_string();
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Collection { user } => {
                let page_url = format!("{ROOT}/{user}/collection");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let state = extract_preload_state(&html)?;
                let tkn = state
                    .pointer("/users/currentUser/tkn")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cid = find_site(&state, &user)
                    .and_then(|s| s.get("siteCollectionId"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("vsco {user}: missing collection id"))?
                    .to_string();
                let bearer = format!("Bearer {tkn}");
                let referer = format!("{ROOT}/{user}");
                let headers = vsco_api_headers(tkn, &referer, &bearer);

                let mut items = Vec::new();
                if let Some(entries) = state
                    .get("collections")
                    .and_then(|v| v.get("byId"))
                    .and_then(|v| v.get(&cid))
                    .and_then(|v| v.get("1"))
                    .and_then(|v| v.get("collection"))
                    .and_then(Value::as_array)
                {
                    let medias = state
                        .get("medias")
                        .and_then(|v| v.get("byId"))
                        .and_then(Value::as_object);
                    for entry in entries {
                        let Some(mid) = entry.get("id").and_then(Value::as_str) else {
                            continue;
                        };
                        if let Some(media) = medias
                            .and_then(|m| m.get(mid))
                            .and_then(|e| e.get("media").or(Some(e)))
                        {
                            if let Some(item) =
                                media_to_item(media, &user).and_then(|i| filter_video(i, videos))
                            {
                                items.push(item);
                            }
                        }
                    }
                }
                for page in 2..=200 {
                    let api_url = format!(
                        "{ROOT}/api/2.0/collections/{cid}/medias?page={page}&size=20"
                    );
                    let resp = ctx.client.get_json(&api_url, &headers).await?;
                    let arr = resp
                        .get("medias")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if arr.is_empty() {
                        break;
                    }
                    for media in arr {
                        if let Some(item) =
                            media_to_item(&media, &user).and_then(|i| filter_video(i, videos))
                        {
                            items.push(item);
                        }
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::UserSpaces { user } => {
                let page_url = format!("{ROOT}/{user}/spaces");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let state = extract_preload_state(&html)?;
                let tkn = state
                    .pointer("/users/currentUser/tkn")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let uid = find_site(&state, &user)
                    .and_then(|s| s.get("userId"))
                    .and_then(|v| {
                        v.as_u64()
                            .map(|n| n.to_string())
                            .or_else(|| v.as_str().map(str::to_string))
                    })
                    .ok_or_else(|| anyhow!("vsco {user}: missing userId"))?;
                let bearer = format!("Bearer {tkn}");
                let headers = space_api_headers(&page_url, &bearer);
                let resp = ctx
                    .client
                    .get_json(&format!("{ROOT}/grpc/spaces/user/{uid}"), &headers)
                    .await?;
                let mut queue = Vec::new();
                if let Some(list) = resp.get("spacesWithRoleList").and_then(Value::as_array) {
                    for entry in list {
                        if let Some(id) = entry.pointer("/space/id").and_then(Value::as_str) {
                            queue.push(format!("{ROOT}/spaces/{id}"));
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Space { id } => {
                let page_url = format!("{ROOT}/spaces/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let state = extract_preload_state(&html)?;
                let tkn = state
                    .pointer("/users/currentUser/tkn")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let bearer = format!("Bearer {tkn}");
                let headers = space_api_headers(&page_url, &bearer);
                let user_hint = id.to_ascii_lowercase();
                let mut items = Vec::new();
                let entities_posts = state
                    .get("entities")
                    .and_then(|v| v.get("posts"))
                    .and_then(Value::as_object);
                let entities_images = state
                    .get("entities")
                    .and_then(|v| v.get("postImages"))
                    .and_then(Value::as_object);
                let space = state
                    .get("spaces")
                    .and_then(|v| v.get("byId"))
                    .and_then(|v| v.get(&id));
                if let Some(space) = space {
                    if let Some(posts_list) = space.get("postsList").and_then(Value::as_array) {
                        for pid_value in posts_list {
                            let pid = pid_value
                                .as_str()
                                .map(str::to_string)
                                .or_else(|| {
                                    pid_value.get("id").and_then(Value::as_str).map(str::to_string)
                                });
                            let post = pid
                                .as_deref()
                                .and_then(|pid| entities_posts.and_then(|m| m.get(pid)));
                            let image = post
                                .and_then(|p| p.get("image"))
                                .and_then(|image| match image {
                                    Value::String(image_id) => {
                                        entities_images.and_then(|m| m.get(image_id))
                                    }
                                    other => Some(other),
                                })
                                .or(post);
                            if let Some(image) = image {
                                if let Some(item) = media_to_item(image, &user_hint)
                                    .and_then(|i| filter_video(i, videos))
                                {
                                    items.push(item);
                                }
                            }
                        }
                    }
                    let cursor = space.get("cursor");
                    if cursor
                        .and_then(|c| c.get("atEnd"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        return Ok(Extraction {
                            items,
                            queue: Vec::new(),
                        });
                    }
                    let mut cursor_id = cursor
                        .and_then(|c| c.pointer("/postcursorcontext/postId"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let mut requests = 0;
                    loop {
                        requests += 1;
                        if requests > 200 {
                            break;
                        }
                        let api_url = match cursor_id.as_deref() {
                            Some(cur) => format!("{ROOT}/grpc/spaces/{id}/posts?cursor={cur}"),
                            None => format!("{ROOT}/grpc/spaces/{id}/posts"),
                        };
                        let resp = ctx.client.get_json(&api_url, &headers).await?;
                        if let Some(posts) = resp.get("postsList").and_then(Value::as_array) {
                            for post in posts {
                                let image = post.get("image").unwrap_or(post);
                                if let Some(item) = media_to_item(image, &user_hint)
                                    .and_then(|i| filter_video(i, videos))
                                {
                                    items.push(item);
                                }
                            }
                        }
                        if let Some(posts) = resp
                            .get("posts")
                            .or_else(|| resp.get("spacePosts"))
                            .and_then(Value::as_array)
                        {
                            for post in posts {
                                let image = post.get("media").unwrap_or(post);
                                if let Some(item) = media_to_item(image, &user_hint)
                                    .and_then(|i| filter_video(i, videos))
                                {
                                    items.push(item);
                                }
                            }
                        }
                        let at_end = resp
                            .pointer("/cursor/atEnd")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        if at_end {
                            break;
                        }
                        let next = resp
                            .pointer("/cursor/postcursorcontext/postId")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        if next.is_none() || next == cursor_id {
                            break;
                        }
                        cursor_id = next;
                    }
                    return Ok(Extraction {
                        items,
                        queue: Vec::new(),
                    });
                }

                let resp = ctx
                    .client
                    .get_json(&format!("{ROOT}/grpc/spaces/{id}/posts"), &headers)
                    .await?;
                if let Some(posts) = resp
                    .get("posts")
                    .or_else(|| resp.get("spacePosts"))
                    .and_then(Value::as_array)
                {
                    for post in posts {
                        let media = post.get("media").unwrap_or(post);
                        if let Some(item) =
                            media_to_item(media, &user_hint).and_then(|i| filter_video(i, videos))
                        {
                            items.push(item);
                        }
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        let cases = [
            "https://vsco.co/alice",
            "https://vsco.co/alice/gallery",
            "https://vsco.co/alice/images",
            "https://vsco.co/alice/collection",
            "https://vsco.co/alice/spaces",
            "https://vsco.co/alice/avatar",
            "https://vsco.co/spaces/space-123",
            "https://vsco.co/alice/media/0123456789abcdef",
            "https://vsco.co/alice/video/012345678-9abc-def0",
        ];
        for raw in cases {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }
    }

    #[test]
    fn preloaded_state_undefined_and_media_parsing() {
        let html = r#"<script>window.__PRELOADED_STATE__ = {"users":{"currentUser":{"tkn":"tok","foo":undefined}},"medias":{"byId":{"abc":{"media":{"id":"abc","isVideo":false,"responsiveUrl":"//im.vsco.co/aws-us-west-2/img.jpg","description":"brace } inside string"}}}}};</script>"#;
        let state = extract_preload_state(html).unwrap();
        assert_eq!(state["users"]["currentUser"]["tkn"], "tok");
        assert!(state["users"]["currentUser"]["foo"].is_null());

        let media = &state["medias"]["byId"]["abc"]["media"];
        let item = media_to_item(media, "alice").unwrap();
        assert_eq!(item.url, "https://image-aws-us-west-2.vsco.co/img.jpg");
        assert_eq!(item.fields["extension"], "jpg");

        let hls_media = json!({
            "_id": "vid1",
            "is_video": true,
            "grid_name": "alice",
            "video_url": "vsco.co/stream/master.m3u8"
        });
        let vid = media_to_item(&hls_media, "alice").unwrap();
        assert_eq!(vid.url, "ytdl:https://vsco.co/stream/master.m3u8");
        assert_eq!(vid.fields["extension"], "mp4");
    }
}
