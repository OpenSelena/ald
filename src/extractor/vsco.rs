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
        [user, "spaces", id, ..] => Some(Mode::Space {
            id: (*id).to_string(),
        })
        .filter(|_| !user.is_empty()),
        [user, "spaces"] => Some(Mode::UserSpaces {
            user: (*user).to_string(),
        }),
        [user, "avatar"] => Some(Mode::Avatar {
            user: (*user).to_string(),
        }),
        [user, "collection"] => Some(Mode::Collection {
            user: (*user).to_string(),
        }),
        [user, "media", id] if id.chars().all(|c| c.is_ascii_hexdigit()) => Some(Mode::Image {
            user: (*user).to_string(),
            id: (*id).to_string(),
        }),
        [user, "video", id] => Some(Mode::Video {
            user: (*user).to_string(),
            id: (*id).to_string(),
        }),
        [user] | [user, "gallery"] | [user, "images"]
            if !matches!(
                *user,
                "spaces" | "feed" | "journal" | "search" | "login" | "signup" | "api" | "grpc"
            ) =>
        {
            Some(Mode::User {
                user: (*user).to_string(),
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

fn json_str<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
}

fn media_to_item(media: &Value, user_hint: &str) -> Option<MediaItem> {
    let id = json_str(media, &["_id", "id"])?.to_string();
    let is_video = media
        .get("is_video")
        .or_else(|| media.get("isVideo"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let video_raw = json_str(media, &["video_url", "videoUrl", "playbackUrl"]);
    let image_raw = json_str(media, &["responsive_url", "responsiveUrl", "posterUrl"]);

    let chosen = if is_video {
        video_raw.or(image_raw)?
    } else {
        image_raw.or(video_raw)?
    };
    let normalized = normalize_url(chosen);
    let is_hls = normalized.contains(".m3u8");
    let final_url = if is_hls {
        format!("ytdl:{normalized}")
    } else {
        normalized.clone()
    };

    let ext = if is_hls || is_video {
        if is_hls {
            "mp4".to_string()
        } else {
            extension_from_url(&normalized).unwrap_or_else(|| "mp4".to_string())
        }
    } else {
        extension_from_url(&normalized).unwrap_or_else(|| "jpg".to_string())
    };

    let user = json_str(media, &["grid_name", "gridName", "permaSubdomain"])
        .unwrap_or(user_hint)
        .to_string();
    let description = json_str(media, &["description"]).unwrap_or("").to_string();
    let date = media
        .get("upload_date")
        .or_else(|| media.get("createdDate"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().map(|u| u as i64))
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "vsco".into());
    fields.insert("id".into(), id.clone());
    fields.insert("user".into(), user.clone());
    fields.insert("description".into(), description);
    fields.insert("date".into(), date);
    fields.insert("filename".into(), format!("vsco_{id}"));
    fields.insert("extension".into(), ext);

    let referer = if user.is_empty() {
        Some(ROOT.to_string())
    } else {
        Some(format!("{ROOT}/{user}/media/{id}"))
    };
    Some(MediaItem {
        url: final_url,
        fields,
        referer,
    })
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
                let items = media_to_item(media, &user).into_iter().collect();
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
                let items = media_to_item(&v, &user).into_iter().collect();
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
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "vsco".into());
                fields.insert("id".into(), piid.clone());
                fields.insert("user".into(), user);
                fields.insert("filename".into(), format!("vsco_avatar_{piid}"));
                fields.insert("extension".into(), "jpg".into());
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: format!("https://im.vsco.co/{piid}"),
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
                let headers = vsco_api_headers(tkn, &page_url, &bearer);

                let mut items = Vec::new();
                let mut cursor = String::new();
                for _ in 0..200 {
                    let mut api_url =
                        format!("{ROOT}/api/3.0/medias/profile?site_id={site_id}&limit=14");
                    if !cursor.is_empty() {
                        api_url.push_str("&cursor=");
                        api_url.push_str(&cursor);
                    }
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
                        let media = entry.get("image").or_else(|| entry.get("video")).unwrap_or(&entry);
                        if let Some(item) = media_to_item(media, &user) {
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
                    .ok_or_else(|| anyhow!("vsco {user}: missing collection id"))?;
                let bearer = format!("Bearer {tkn}");
                let headers = vsco_api_headers(tkn, &page_url, &bearer);

                let mut items = Vec::new();
                for page in 1..=200 {
                    let api_url =
                        format!("{ROOT}/api/2.0/collections/{cid}/medias?page={page}&size=20");
                    let resp = ctx.client.get_json(&api_url, &headers).await?;
                    let arr = resp
                        .get("medias")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if arr.is_empty() {
                        break;
                    }
                    let len = arr.len();
                    for media in arr {
                        if let Some(item) = media_to_item(&media, &user) {
                            items.push(item);
                        }
                    }
                    if len < 20 {
                        break;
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
                let headers = vsco_api_headers(tkn, &page_url, &bearer);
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
                let headers = vsco_api_headers(tkn, &page_url, &bearer);
                let resp = ctx
                    .client
                    .get_json(&format!("{ROOT}/grpc/spaces/{id}/posts"), &headers)
                    .await?;
                let mut items = Vec::new();
                if let Some(posts) = resp
                    .get("posts")
                    .or_else(|| resp.get("spacePosts"))
                    .and_then(Value::as_array)
                {
                    for post in posts {
                        let media = post.get("media").unwrap_or(post);
                        if let Some(item) = media_to_item(media, "") {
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
        assert_eq!(item.url, "https://im.vsco.co/aws-us-west-2/img.jpg");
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
