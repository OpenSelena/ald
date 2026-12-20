use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::oauth::SMUGMUG_DEFAULT_API_SECRET;
use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};
use crate::oauth::oauth1_header_for_config;

const API_BASE: &str = "https://api.smugmug.com/api/v2";
const DEFAULT_API_KEY: &str = "RCVHDGjcbc4Fhzq4qzqLdZmvwmwB6LM2";

enum Mode {
    Album { album_id: String },
    Image { image_id: String },
    Node { node_id: String },
    UserPath { user: String, path: String },
    User { user: String },
}

pub struct SmugmugExtractor;

fn smug_user(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let sub = host.strip_suffix(".smugmug.com")?;
    if sub.is_empty() || matches!(sub, "www" | "api" | "photos") || sub.contains('.') {
        return None;
    }
    Some(sub.to_string())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if url.scheme() == "smugmug" {
        if let Some(album_id) = url.path().strip_prefix("album:") {
            if !album_id.is_empty() {
                return Some(Mode::Album {
                    album_id: album_id.to_string(),
                });
            }
        }
        return None;
    }

    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if matches!(host.as_str(), "smugmug.com" | "www.smugmug.com") {
        if let ["gallery", slug, ..] = segments.as_slice() {
            if let Some(node_id) = slug.strip_prefix("n-") {
                if !node_id.is_empty() {
                    return Some(Mode::Node {
                        node_id: node_id.to_string(),
                    });
                }
            }
        }
        return None;
    }
    let user = smug_user(url)?;
    if let Some(image_id) = segments.iter().rev().find_map(|s| s.strip_prefix("i-")) {
        if !image_id.is_empty() {
            return Some(Mode::Image {
                image_id: image_id.to_string(),
            });
        }
    }
    if let ["gallery", slug, ..] = segments.as_slice() {
        if let Some(node_id) = slug.strip_prefix("n-") {
            if !node_id.is_empty() {
                return Some(Mode::Node {
                    node_id: node_id.to_string(),
                });
            }
        }
    }
    if segments.is_empty() {
        return Some(Mode::User { user });
    }
    Some(Mode::UserPath {
        user,
        path: url.path().to_string(),
    })
}

fn unwrap_locator(obj: &Value) -> Vec<Value> {
    let Some(locator) = obj.get("Locator").and_then(Value::as_str) else {
        return Vec::new();
    };
    match obj.get(locator) {
        Some(Value::Array(arr)) => arr.clone(),
        Some(v) if !v.is_null() => vec![v.clone()],
        _ => Vec::new(),
    }
}

fn apply_expansions(data: &Value, expands: &[&str]) -> Vec<Value> {
    let Some(resp) = data.get("Response") else {
        return Vec::new();
    };
    let mut objs = unwrap_locator(resp);
    let expansions = data.get("Expansions").and_then(Value::as_object);
    if let Some(exp_map) = expansions {
        for obj in &mut objs {
            let Some(uris) = obj.get("Uris").and_then(Value::as_object).cloned() else {
                continue;
            };
            let Some(obj_map) = obj.as_object_mut() else {
                continue;
            };
            let mut resolved = serde_json::Map::new();
            for &name in expands {
                if let Some(uri_str) = uris.get(name).and_then(Value::as_str) {
                    if let Some(exp_obj) = exp_map.get(uri_str) {
                        let vals = unwrap_locator(exp_obj);
                        if let Some(first) = vals.into_iter().next() {
                            resolved.insert(name.to_string(), first);
                        }
                    }
                }
            }
            obj_map.insert("_expanded".into(), Value::Object(resolved));
        }
    }
    objs
}

fn pick_best_size(details: &serde_json::Map<String, Value>, is_video: bool) -> Option<&Value> {
    if !is_video {
        if let Some(orig) = details.get("ImageSizeOriginal") {
            return Some(orig);
        }
    }
    let prefix = if is_video { "VideoSize" } else { "ImageSize" };
    details
        .iter()
        .filter(|(k, _)| k.starts_with(prefix))
        .max_by_key(|(_, v)| v.get("Width").and_then(Value::as_u64).unwrap_or(0))
        .map(|(_, v)| v)
}

fn image_to_item(
    image: &Value,
    user_hint: &str,
    album_title: &str,
    album_key: &str,
    allow_videos: bool,
) -> Option<MediaItem> {
    let key = image.get("ImageKey").and_then(Value::as_str)?.to_string();
    let is_video = image
        .get("IsVideo")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let details = image
        .pointer("/_expanded/ImageSizeDetails")
        .or_else(|| image.pointer("/Uris/ImageSizeDetails"))
        .and_then(Value::as_object)?;
    let chosen = pick_best_size(details, allow_videos && is_video)?;
    let media_url = chosen.get("Url").and_then(Value::as_str)?.to_string();
    let ext = extension_from_url(&media_url).unwrap_or_else(|| {
        if is_video && allow_videos {
            "mp4".to_string()
        } else {
            "jpg".to_string()
        }
    });
    let width = chosen
        .get("Width")
        .and_then(Value::as_u64)
        .map(|w| w.to_string())
        .unwrap_or_default();
    let height = chosen
        .get("Height")
        .and_then(Value::as_u64)
        .map(|h| h.to_string())
        .unwrap_or_default();
    let title = image
        .get("Title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let upload_key = image.get("UploadKey").and_then(Value::as_str).unwrap_or("");

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "smugmug".into());
    fields.insert("id".into(), key.clone());
    fields.insert("title".into(), title.clone());
    fields.insert("user".into(), user_hint.to_string());
    fields.insert(
        "User".into(),
        serde_json::json!({"NickName": user_hint}).to_string(),
    );
    if !album_title.is_empty() {
        fields.insert("album".into(), album_title.to_string());
    }
    fields.insert(
        "Album".into(),
        serde_json::json!({"Name": album_title, "AlbumKey": album_key}).to_string(),
    );
    fields.insert(
        "Image".into(),
        serde_json::json!({
            "ImageKey": key,
            "UploadKey": upload_key,
            "Title": title,
        })
        .to_string(),
    );
    fields.insert("width".into(), width);
    fields.insert("height".into(), height);
    fields.insert("filename".into(), key.clone());
    fields.insert("extension".into(), ext);
    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some("https://www.smugmug.com/".into()),
    })
}

fn api_key(ctx: &Ctx<'_>) -> String {
    ctx.config
        .extractor_value("smugmug", "api-key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_API_KEY)
        .to_string()
}

async fn api_call(ctx: &Ctx<'_>, key: &str, path_with_query: &str) -> Result<Value> {
    let sep = if path_with_query.contains('?') { '&' } else { '?' };
    let enc_key = utf8_percent_encode(key, NON_ALPHANUMERIC).to_string();
    let url = format!("{API_BASE}/{path_with_query}{sep}APIKey={enc_key}&_verbosity=1");
    let auth_header = oauth1_header_for_config(
        ctx.config,
        "smugmug",
        key,
        DEFAULT_API_KEY,
        SMUGMUG_DEFAULT_API_SECRET,
        &url,
    )?;
    let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
    if let Some(ref auth) = auth_header {
        headers.push(("Authorization", auth.as_str()));
    }
    let data = ctx.client.get_json(&url, &headers).await?;
    let code = data.get("Code").and_then(Value::as_u64).unwrap_or(200);
    if !(200..400).contains(&code) {
        let msg = data
            .get("Message")
            .and_then(Value::as_str)
            .unwrap_or("API error");
        return Err(anyhow!("smugmug API {code}: {msg}"));
    }
    Ok(data)
}

async fn paginate_api(
    ctx: &Ctx<'_>,
    key: &str,
    endpoint: &str,
    expands: &[&str],
) -> Result<Vec<Value>> {
    let mut all = Vec::new();
    let mut start = 1u64;
    let count = 100u64;
    let expand_q = if expands.is_empty() {
        String::new()
    } else {
        format!("_expand={}&", expands.join(","))
    };
    for _ in 0..100 {
        let sep = if endpoint.contains('?') { '&' } else { '?' };
        let q = format!("{endpoint}{sep}{expand_q}start={start}&count={count}");
        let data = api_call(ctx, key, &q).await?;
        all.extend(apply_expansions(&data, expands));
        let has_next = data
            .pointer("/Response/Pages/NextPage")
            .and_then(Value::as_str)
            .is_some();
        if !has_next {
            break;
        }
        start += count;
    }
    Ok(all)
}

async fn collect_folder_album_uris(
    ctx: &Ctx<'_>,
    key: &str,
    root_node: &Value,
    out: &mut Vec<String>,
) -> Result<()> {
    let mut stack = vec![root_node.clone()];
    while let Some(node) = stack.pop() {
        let kind = node.get("Type").and_then(Value::as_str).unwrap_or("");
        if kind == "Album" {
            if let Some(uri) = node.pointer("/Uris/Album/Uri").and_then(Value::as_str).or_else(|| node.pointer("/Uris/Album").and_then(Value::as_str)) {
                if let Some(aid) = uri.rsplit('/').next() {
                    out.push(format!("smugmug:album:{aid}"));
                }
            }
        } else if kind == "Folder" {
            if let Some(nid) = node.get("NodeID").and_then(Value::as_str) {
                let children = paginate_api(ctx, key, &format!("node/{nid}!children"), &[]).await?;
                stack.extend(children);
            }
        }
    }
    Ok(())
}

#[async_trait]
impl Extractor for SmugmugExtractor {
    fn name(&self) -> &'static str {
        "SmugMug"
    }

    fn category(&self) -> &'static str {
        "smugmug"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{User[NickName]:?/_/}{Image[UploadKey]}_{Image[ImageKey]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        ""
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported smugmug URL"))?;
        let key = api_key(ctx);
        let allow_videos = ctx
            .config
            .extractor_value("smugmug", "videos")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        match mode {
            Mode::Image { image_id } => {
                let data = api_call(ctx, &key, &format!("image/{image_id}?_expand=ImageSizeDetails")).await?;
                let imgs = apply_expansions(&data, &["ImageSizeDetails"]);
                let img = imgs
                    .first()
                    .ok_or_else(|| anyhow!("smugmug image {image_id} not found"))?;
                let mut items: Vec<MediaItem> =
                    image_to_item(img, "", "", "", allow_videos).into_iter().collect();
                for item in &mut items {
                    item.fields
                        .insert("_archive_format".into(), "{Image[ImageKey]}".into());
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Album { album_id } => {
                let album_resp = api_call(ctx, &key, &format!("album/{album_id}?_expand=User")).await?;
                let albums = apply_expansions(&album_resp, &["User"]);
                let album = albums
                    .first()
                    .ok_or_else(|| anyhow!("smugmug album {album_id} not found"))?;
                let user = album
                    .pointer("/_expanded/User/NickName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let album_title = album.get("Name").and_then(Value::as_str).unwrap_or("");
                let album_key = album.get("AlbumKey").and_then(Value::as_str).unwrap_or("");
                let imgs = paginate_api(
                    ctx,
                    &key,
                    &format!("album/{album_id}!images"),
                    &["ImageSizeDetails"],
                )
                .await?;
                let mut items: Vec<MediaItem> = imgs
                    .iter()
                    .filter_map(|img| image_to_item(img, user, album_title, album_key, allow_videos))
                    .collect();
                for item in &mut items {
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/{User[NickName]}/{Album[Name]}".into(),
                    );
                    item.fields.insert(
                        "_archive_format".into(),
                        "a_{Album[AlbumKey]}_{Image[ImageKey]}".into(),
                    );
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Node { node_id } => {
                let data = api_call(ctx, &key, &format!("node/{node_id}")).await?;
                let nodes = apply_expansions(&data, &[]);
                let mut queue = Vec::new();
                if let Some(n) = nodes.first() {
                    collect_folder_album_uris(ctx, &key, n, &mut queue).await?;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::User { user } => {
                let albums = paginate_api(ctx, &key, &format!("user/{user}!albums"), &[]).await?;
                let queue = albums
                    .iter()
                    .filter_map(|a| a.get("AlbumKey").and_then(Value::as_str))
                    .map(|aid| format!("smugmug:album:{aid}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::UserPath { user, path } => {
                let enc_path = utf8_percent_encode(&path, NON_ALPHANUMERIC).to_string();
                let data = api_call(
                    ctx,
                    &key,
                    &format!("user/{user}!urlpathlookup?urlpath={enc_path}&_expand=Node"),
                )
                .await?;
                let nodes = apply_expansions(&data, &["Node"]);
                let mut queue = Vec::new();
                if let Some(root_obj) = nodes.first() {
                    let node = root_obj.pointer("/_expanded/Node").unwrap_or(root_obj);
                    collect_folder_album_uris(ctx, &key, node, &mut queue).await?;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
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
    fn route_and_expansion_parsing() {
        for raw in [
            "smugmug:album:AbC123",
            "https://alice.smugmug.com/",
            "https://alice.smugmug.com/Trips/2024",
            "https://alice.smugmug.com/gallery/n-xyz",
            "https://alice.smugmug.com/Trips/2024/i-ImgKey1",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let resp = json!({
            "Response": {
                "Locator": "AlbumImage",
                "AlbumImage": [{
                    "ImageKey": "Img1",
                    "Title": "Alpenglow",
                    "IsVideo": false,
                    "Uris": {
                        "ImageSizeDetails": "/api/v2/image/Img1!sizedetails"
                    }
                }]
            },
            "Expansions": {
                "/api/v2/image/Img1!sizedetails": {
                    "Locator": "ImageSizeDetails",
                    "ImageSizeDetails": {
                        "ImageSizeLarge": { "Width": 1024, "Height": 768, "Url": "https://photos.smugmug.com/l.jpg" },
                        "ImageSizeOriginal": { "Width": 4000, "Height": 3000, "Url": "https://photos.smugmug.com/o.jpg" }
                    }
                }
            }
        });
        let expanded = apply_expansions(&resp, &["ImageSizeDetails"]);
        let item = image_to_item(&expanded[0], "alice", "Trips", "A1", true).unwrap();
        assert_eq!(item.url, "https://photos.smugmug.com/o.jpg");
        assert_eq!(item.fields["width"], "4000");
        assert_eq!(item.fields["album"], "Trips");
    }
}
