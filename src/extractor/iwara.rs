use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const API_ROOT: &str = "https://apiq.iwara.tv";
const IMG_CDN: &str = "https://i.iwara.tv";
const SHA_POSTFIX: &str = "mSvL05GfEmeEmsEYfGCnVpEjYgTJraJN";
const PAGE_LIMIT: usize = 50;

enum Mode {
    Image { id: String },
    Video { id: String },
    Playlist { id: String },
    UserImages { user: String },
    UserVideos { user: String },
    UserPlaylists { user: String },
    UserFollowing { user: String },
    UserFollowers { user: String },
    Favorites { media_type: String },
    User { user: String },
    Search { media_type: String, query: String },
    Tag { media_type: String, tags: String },
}

pub struct IwaraExtractor;

fn site_host(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    match host.as_str() {
        "iwara.tv" | "www.iwara.tv" | "iwara.ai" | "www.iwara.ai" => Some(host),
        _ => None,
    }
}

fn query_param(url: &Url, name: &str) -> String {
    url.query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    site_host(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["image", id, ..] => Some(Mode::Image {
            id: (*id).to_string(),
        }),
        ["video", id, ..] => Some(Mode::Video {
            id: (*id).to_string(),
        }),
        ["playlist", id, ..] => Some(Mode::Playlist {
            id: (*id).to_string(),
        }),
        ["profile", user, "images"] => Some(Mode::UserImages {
            user: (*user).to_string(),
        }),
        ["profile", user, "videos"] => Some(Mode::UserVideos {
            user: (*user).to_string(),
        }),
        ["profile", user, "playlists"] => Some(Mode::UserPlaylists {
            user: (*user).to_string(),
        }),
        ["profile", user, "following"] => Some(Mode::UserFollowing {
            user: (*user).to_string(),
        }),
        ["profile", user, "followers"] => Some(Mode::UserFollowers {
            user: (*user).to_string(),
        }),
        ["favorites"] => Some(Mode::Favorites {
            media_type: "videos".to_string(),
        }),
        ["favorites", "images" | "image"] => Some(Mode::Favorites {
            media_type: "images".to_string(),
        }),
        ["favorites", "videos" | "video"] => Some(Mode::Favorites {
            media_type: "videos".to_string(),
        }),
        ["profile", user] => Some(Mode::User {
            user: (*user).to_string(),
        }),
        ["search"] => {
            let query = query_param(url, "query");
            if query.is_empty() {
                return None;
            }
            let raw_type = query_param(url, "type");
            let media_type = match raw_type.as_str() {
                "image" | "images" => "images",
                _ => "videos",
            };
            Some(Mode::Search {
                media_type: media_type.to_string(),
                query,
            })
        }
        ["images"] => Some(Mode::Tag {
            media_type: "images".to_string(),
            tags: query_param(url, "tags"),
        }),
        ["videos"] => Some(Mode::Tag {
            media_type: "videos".to_string(),
            tags: query_param(url, "tags"),
        }),
        _ => None,
    }
}

fn x_version_hash(file_url: &str) -> Option<String> {
    let (base, query) = file_url.split_once('?')?;
    let expires = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("expires="))
        .filter(|s| !s.is_empty())?;
    let file_id = base.rsplit('/').next().filter(|s| !s.is_empty())?;
    let key = format!("{file_id}_{expires}_{SHA_POSTFIX}");
    let digest = Sha1::digest(key.as_bytes());
    let mut hex = String::with_capacity(40);
    for b in digest {
        let _ = write!(hex, "{b:02x}");
    }
    Some(hex)
}

fn normalize_proto_url(raw: &str) -> String {
    if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.to_string()
    }
}

fn pick_best_video_source(sources: &[Value]) -> Option<String> {
    let best = sources.iter().max_by_key(|src| {
        let name = src.get("name").and_then(Value::as_str).unwrap_or("");
        if name == "Source" {
            99_999u32
        } else {
            name.parse::<u32>().unwrap_or(0)
        }
    })?;
    let raw = best
        .pointer("/src/download")
        .or_else(|| best.pointer("/src/view"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    Some(normalize_proto_url(raw))
}

fn extract_image_items(media: &Value, site_root: &str) -> Vec<MediaItem> {
    let id = media
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if id.is_empty() {
        return Vec::new();
    }
    let title = media
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let username = media
        .pointer("/user/username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let display_name = media
        .pointer("/user/name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&username)
        .to_string();
    let user = serde_json::json!({"name": display_name, "username": username.clone()}).to_string();
    let date = media
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let Some(files) = media.get("files").and_then(Value::as_array) else {
        return Vec::new();
    };
    let count = files.len();
    let mut items = Vec::with_capacity(count);
    for (idx, file) in files.iter().enumerate() {
        let Some(fid) = file.get("id").and_then(Value::as_str) else {
            continue;
        };
        let ext = file
            .get("name")
            .and_then(Value::as_str)
            .and_then(|n| n.rsplit('.').next())
            .filter(|e| !e.is_empty() && e.len() <= 5)
            .or_else(|| {
                file.get("mime")
                    .and_then(Value::as_str)
                    .and_then(|m| m.rsplit('/').next())
                    .map(|e| if e == "jpeg" { "jpg" } else { e })
            })
            .unwrap_or("jpg")
            .to_ascii_lowercase();
        let num = idx + 1;
        let url = format!("{IMG_CDN}/image/original/{fid}/{fid}.{ext}");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "iwara".into());
        fields.insert("id".into(), id.clone());
        fields.insert("file_id".into(), fid.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("username".into(), username.clone());
        fields.insert("type".into(), "image".into());
        fields.insert("date".into(), date.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        let file_stem = file
            .get("name")
            .and_then(Value::as_str)
            .and_then(|n| n.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .filter(|stem| !stem.is_empty())
            .unwrap_or_else(|| format!("iwara_{id}_{num:02}"));
        fields.insert("filename".into(), file_stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{site_root}/image/{id}")),
        });
    }
    items
}

fn base_headers(host: &str, auth: &str) -> Vec<(&'static str, String)> {
    let mut h = vec![
        ("Referer", format!("https://{host}/")),
        ("Origin", format!("https://{host}")),
        ("X-Site", host.to_string()),
    ];
    if !auth.is_empty() {
        h.push(("Authorization", auth.to_string()));
    }
    h
}

async fn maybe_authenticate(ctx: &Ctx<'_>, host: &str) -> String {
    let Some(user) = ctx
        .config
        .extractor_value("iwara", "username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return String::new();
    };
    let Some(pass) = ctx
        .config
        .extractor_value("iwara", "password")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return String::new();
    };
    let hdr = base_headers(host, "");
    let hdr_refs: Vec<(&str, &str)> = hdr.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let Ok(login_resp) = ctx
        .client
        .post_json(
            &format!("{API_ROOT}/user/login"),
            &json!({ "email": user, "password": pass }),
            &hdr_refs,
        )
        .await
    else {
        return String::new();
    };
    let Some(refresh) = login_resp.get("token").and_then(Value::as_str) else {
        return String::new();
    };
    let bearer = format!("Bearer {refresh}");
    let tok_hdr = base_headers(host, &bearer);
    let tok_refs: Vec<(&str, &str)> = tok_hdr.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let Ok(tok_resp) = ctx
        .client
        .post_json(&format!("{API_ROOT}/user/token"), &json!({}), &tok_refs)
        .await
    else {
        return String::new();
    };
    tok_resp
        .get("accessToken")
        .and_then(Value::as_str)
        .map(|t| format!("Bearer {t}"))
        .unwrap_or_default()
}

async fn resolve_video_item(
    ctx: &Ctx<'_>,
    video: &Value,
    host: &str,
    auth: &str,
) -> Result<Option<MediaItem>> {
    let id = video
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if id.is_empty() {
        return Ok(None);
    }
    let site_root = format!("https://{host}");
    let title = video
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let username = video
        .pointer("/user/username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let display_name = video
        .pointer("/user/name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&username)
        .to_string();
    let user = serde_json::json!({"name": display_name, "username": username.clone()}).to_string();
    let video_file_id = video
        .pointer("/file/id")
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .unwrap_or_default();
    let video_filename_stem = video
        .pointer("/file/name")
        .and_then(Value::as_str)
        .and_then(|n| n.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .filter(|stem| !stem.is_empty());
    let date = video
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if let Some(embed) = video
        .get("embedUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "iwara".into());
        fields.insert("id".into(), id.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("username".into(), username.clone());
        fields.insert("type".into(), "video".into());
        fields.insert("file_id".into(), video_file_id.clone());
        fields.insert("date".into(), date);
        fields.insert(
            "filename".into(),
            video_filename_stem.clone().unwrap_or_else(|| format!("iwara_{id}")),
        );
        fields.insert("extension".into(), "mp4".into());
        return Ok(Some(MediaItem {
            url: format!("ytdl:{embed}"),
            fields,
            referer: Some(format!("{site_root}/video/{id}")),
        }));
    }

    let Some(file_url) = video
        .get("fileUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };

    let mut hdr = base_headers(host, auth);
    if let Some(hash) = x_version_hash(file_url) {
        hdr.push(("X-Version", hash));
    }
    let hdr_refs: Vec<(&str, &str)> = hdr.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let sources = ctx.client.get_json(file_url, &hdr_refs).await?;
    let Some(best_url) = sources
        .as_array()
        .and_then(|arr| pick_best_video_source(arr))
    else {
        return Ok(None);
    };
    let ext = extension_from_url(&best_url).unwrap_or_else(|| "mp4".to_string());
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "iwara".into());
    fields.insert("id".into(), id.clone());
    fields.insert("title".into(), title);
    fields.insert("user".into(), user);
    fields.insert("username".into(), username);
    fields.insert("type".into(), "video".into());
    fields.insert("file_id".into(), video_file_id);
    fields.insert("date".into(), date);
    fields.insert(
        "filename".into(),
        video_filename_stem.unwrap_or_else(|| format!("iwara_{id}")),
    );
    fields.insert("extension".into(), ext);
    Ok(Some(MediaItem {
        url: best_url,
        fields,
        referer: Some(format!("{site_root}/video/{id}")),
    }))
}

async fn paginate_results(
    ctx: &Ctx<'_>,
    endpoint: &str,
    extra_query: &str,
    host: &str,
    auth: &str,
) -> Result<Vec<Value>> {
    let hdr = base_headers(host, auth);
    let hdr_refs: Vec<(&str, &str)> = hdr.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut all = Vec::new();
    for page in 0..100 {
        let mut api_url = format!("{API_ROOT}{endpoint}?page={page}&limit={PAGE_LIMIT}");
        if !extra_query.is_empty() {
            api_url.push('&');
            api_url.push_str(extra_query);
        }
        let resp = ctx.client.get_json(&api_url, &hdr_refs).await?;
        let results = resp
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if results.is_empty() {
            break;
        }
        let len = results.len();
        all.extend(results);
        if len < PAGE_LIMIT {
            break;
        }
    }
    Ok(all)
}

async fn fetch_profile_id(ctx: &Ctx<'_>, user: &str, host: &str, auth: &str) -> Result<String> {
    let hdr = base_headers(host, auth);
    let hdr_refs: Vec<(&str, &str)> = hdr.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let enc = utf8_percent_encode(user, NON_ALPHANUMERIC).to_string();
    let resp = ctx
        .client
        .get_json(&format!("{API_ROOT}/profile/{enc}"), &hdr_refs)
        .await?;
    resp.pointer("/user/id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| anyhow!("iwara profile {user}: missing user id"))
}

fn collect_user_entries(
    entries: &[Value],
    key: &str,
    site_root: &str,
    queue: &mut Vec<String>,
) {
    for entry in entries {
        let user_obj = entry.get(key).unwrap_or(entry);
        if let Some(username) = user_obj.get("username").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let url = format!("{site_root}/profile/{username}");
            if !queue.contains(&url) {
                queue.push(url);
            }
        }
    }
}

fn collect_list_entries(
    entries: Vec<Value>,
    default_kind: &str,
    site_root: &str,
    queue: &mut Vec<String>,
) {
    for entry in entries {
        if let Some(id) = entry.get("id").and_then(Value::as_str) {
            let kind = entry
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or(default_kind);
            let segment = if kind.starts_with("image") {
                "image"
            } else {
                "video"
            };
            queue.push(format!("{site_root}/{segment}/{id}"));
        }
    }
}

#[async_trait]
impl Extractor for IwaraExtractor {
    fn name(&self) -> &'static str {
        "Iwara"
    }

    fn category(&self) -> &'static str {
        "iwara"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let host = site_host(&url).ok_or_else(|| anyhow!("unsupported iwara host"))?;
        let site_root = format!("https://{host}");
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported iwara URL"))?;
        let auth = maybe_authenticate(ctx, &host).await;
        let hdr = base_headers(&host, &auth);
        let hdr_refs: Vec<(&str, &str)> = hdr.iter().map(|(k, v)| (*k, v.as_str())).collect();

        let mut items = Vec::new();
        let mut queue = Vec::new();

        match mode {
            Mode::Image { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{API_ROOT}/image/{id}"), &hdr_refs)
                    .await?;
                items.extend(extract_image_items(&data, &site_root));
            }
            Mode::Video { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{API_ROOT}/video/{id}"), &hdr_refs)
                    .await?;
                if let Some(item) = resolve_video_item(ctx, &data, &host, &auth).await? {
                    items.push(item);
                }
            }
            Mode::Playlist { id } => {
                let results =
                    paginate_results(ctx, &format!("/playlist/{id}"), "", &host, &auth).await?;
                collect_list_entries(results, "video", &site_root, &mut queue);
            }
            Mode::UserImages { user } => {
                let uid = fetch_profile_id(ctx, &user, &host, &auth).await?;
                let results = paginate_results(
                    ctx,
                    "/images",
                    &format!("user={uid}&rating=all"),
                    &host,
                    &auth,
                )
                .await?;
                collect_list_entries(results, "image", &site_root, &mut queue);
            }
            Mode::UserVideos { user } => {
                let uid = fetch_profile_id(ctx, &user, &host, &auth).await?;
                let results = paginate_results(
                    ctx,
                    "/videos",
                    &format!("user={uid}&rating=all"),
                    &host,
                    &auth,
                )
                .await?;
                collect_list_entries(results, "video", &site_root, &mut queue);
            }
            Mode::UserPlaylists { user } => {
                let uid = fetch_profile_id(ctx, &user, &host, &auth).await?;
                let results =
                    paginate_results(ctx, "/playlists", &format!("user={uid}"), &host, &auth)
                        .await?;
                for entry in results {
                    if let Some(id) = entry.get("id").and_then(Value::as_str) {
                        queue.push(format!("{site_root}/playlist/{id}"));
                    }
                }
            }
            Mode::UserFollowing { user } => {
                let uid = fetch_profile_id(ctx, &user, &host, &auth).await?;
                let results =
                    paginate_results(ctx, &format!("/user/{uid}/following"), "", &host, &auth)
                        .await?;
                collect_user_entries(&results, "user", &site_root, &mut queue);
            }
            Mode::UserFollowers { user } => {
                let uid = fetch_profile_id(ctx, &user, &host, &auth).await?;
                let results =
                    paginate_results(ctx, &format!("/user/{uid}/followers"), "", &host, &auth)
                        .await?;
                collect_user_entries(&results, "follower", &site_root, &mut queue);
            }
            Mode::Favorites { media_type } => {
                if auth.is_empty() {
                    return Err(anyhow!("iwara favorites require authentication (username & password)"));
                }
                let results =
                    paginate_results(ctx, &format!("/favorites/{media_type}"), "", &host, &auth)
                        .await?;
                let default_kind = if media_type == "images" {
                    "image"
                } else {
                    "video"
                };
                collect_list_entries(results, default_kind, &site_root, &mut queue);
            }
            Mode::User { user } => {
                queue.push(format!("{site_root}/profile/{user}/images"));
                queue.push(format!("{site_root}/profile/{user}/videos"));
            }
            Mode::Search { media_type, query } => {
                let enc_q = utf8_percent_encode(&query, NON_ALPHANUMERIC).to_string();
                let results = paginate_results(
                    ctx,
                    "/search",
                    &format!("type={media_type}&query={enc_q}"),
                    &host,
                    &auth,
                )
                .await?;
                let default_kind = if media_type == "images" {
                    "image"
                } else {
                    "video"
                };
                collect_list_entries(results, default_kind, &site_root, &mut queue);
            }
            Mode::Tag { media_type, tags } => {
                let mut q = String::from("rating=all");
                if !tags.is_empty() {
                    let enc = utf8_percent_encode(&tags, NON_ALPHANUMERIC).to_string();
                    q.push_str("&tags=");
                    q.push_str(&enc);
                }
                let results =
                    paginate_results(ctx, &format!("/{media_type}"), &q, &host, &auth).await?;
                let default_kind = if media_type == "images" {
                    "image"
                } else {
                    "video"
                };
                collect_list_entries(results, default_kind, &site_root, &mut queue);
            }
        }

        Ok(Extraction { items, queue })
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{user[name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{date} {id} {title[:200]} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{type} {user[name]} {id} {file_id}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        let cases = [
            "https://www.iwara.tv/image/abc123",
            "https://www.iwara.tv/video/xyz789/title",
            "https://www.iwara.ai/playlist/pl-1",
            "https://www.iwara.tv/profile/alice",
            "https://www.iwara.tv/profile/alice/images",
            "https://www.iwara.tv/profile/alice/videos",
            "https://www.iwara.tv/profile/alice/playlists",
            "https://www.iwara.tv/profile/alice/following",
            "https://www.iwara.tv/profile/alice/followers",
            "https://www.iwara.tv/favorites/videos",
            "https://www.iwara.tv/favorites/images",
            "https://www.iwara.tv/videos?tags=3d",
            "https://www.iwara.tv/search?query=dance&type=videos",
        ];
        for raw in cases {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }
        let following = vec![json!({"user": {"username": "bob"}})];
        let mut q = Vec::new();
        collect_user_entries(&following, "user", "https://www.iwara.tv", &mut q);
        assert_eq!(q, vec!["https://www.iwara.tv/profile/bob"]);
    }

    #[test]
    fn x_version_sha1_and_source_ranking() {
        let file_url = "https://files.iwara.tv/file/fid-1?expires=1700000000&hash=abc";
        let hash = x_version_hash(file_url).unwrap();
        let expected_digest =
            Sha1::digest(b"fid-1_1700000000_mSvL05GfEmeEmsEYfGCnVpEjYgTJraJN");
        let mut expected = String::new();
        for b in expected_digest {
            let _ = write!(expected, "{b:02x}");
        }
        assert_eq!(hash, expected);

        let sources = vec![
            json!({ "name": "360", "src": { "download": "//cdn.iwara.tv/360.mp4" } }),
            json!({ "name": "Source", "src": { "download": "//cdn.iwara.tv/src.mp4" } }),
            json!({ "name": "540", "src": { "download": "//cdn.iwara.tv/540.mp4" } }),
        ];
        assert_eq!(
            pick_best_video_source(&sources).as_deref(),
            Some("https://cdn.iwara.tv/src.mp4")
        );

        let img_media = json!({
            "id": "img1",
            "title": "Render",
            "user": { "username": "alice" },
            "files": [{ "id": "f99", "name": "render.png", "mime": "image/png" }]
        });
        let items = extract_image_items(&img_media, "https://www.iwara.tv");
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].url,
            "https://i.iwara.tv/image/original/f99/f99.png"
        );
    }
}
