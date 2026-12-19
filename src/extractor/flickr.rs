use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};
use crate::oauth::oauth1_header_for_config;

const SITE_ROOT: &str = "https://www.flickr.com";
const API_URL: &str = "https://api.flickr.com/services/rest/";
const FLICK_ALPHABET: &[u8] = b"123456789abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ";
const SIZE_KEYS: &[&str] = &["url_o", "url_6k", "url_5k", "url_4k", "url_3k", "url_k", "url_h", "url_l"];

enum Mode {
    Photo { id: String },
    Album { user: String, album_id: String },
    AlbumsList { user: String },
    Gallery { user: String, gallery_id: String },
    Group { group: String },
    User { user: String },
    Favorites { user: String },
    Search { params: Vec<(String, String)> },
}

pub struct FlickrExtractor;

fn decode_flic_kr(code: &str) -> Option<String> {
    let mut num: u128 = 0;
    for b in code.as_bytes() {
        let pos = FLICK_ALPHABET.iter().position(|c| c == b)? as u128;
        num = num * 58 + pos;
    }
    Some(num.to_string())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();

    if host == "flic.kr" {
        if let ["p", code] = segments.as_slice() {
            return decode_flic_kr(code).map(|id| Mode::Photo { id });
        }
        return None;
    }
    if host.contains("staticflickr.com") || host.contains("static.flickr.com") {
        let last = segments.last()?;
        let id: String = last.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !id.is_empty() {
            return Some(Mode::Photo { id });
        }
        return None;
    }
    let clean = host
        .trim_start_matches("www.")
        .trim_start_matches("secure.")
        .trim_start_matches("m.");
    if clean != "flickr.com" {
        return None;
    }
    match segments.as_slice() {
        ["photos", user] => Some(Mode::User {
            user: (*user).to_string(),
        }),
        ["photos", user, "favorites"] => Some(Mode::Favorites {
            user: (*user).to_string(),
        }),
        ["photos", user, "albums" | "sets"] => Some(Mode::AlbumsList {
            user: (*user).to_string(),
        }),
        ["photos", user, "albums" | "sets", id] => Some(Mode::Album {
            user: (*user).to_string(),
            album_id: (*id).to_string(),
        }),
        ["photos", user, "galleries", id] => Some(Mode::Gallery {
            user: (*user).to_string(),
            gallery_id: (*id).to_string(),
        }),
        ["photos", _, id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Photo {
            id: (*id).to_string(),
        }),
        ["groups", group, ..] => Some(Mode::Group {
            group: (*group).to_string(),
        }),
        ["search"] => Some(Mode::Search {
            params: url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        }),
        _ => None,
    }
}

async fn resolve_api_key(ctx: &Ctx<'_>) -> Result<String> {
    if let Some(cfg_key) = ctx
        .config
        .extractor_value("flickr", "api-key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Ok(cfg_key.to_string());
    }
    if let Some(cached) = ctx.cache_get("flickr:site_key") {
        return Ok(cached);
    }
    let html = ctx.client.get_text(&format!("{SITE_ROOT}/photos/"), &[]).await?;
    let marker = ".flickr.api.site_key = \"";
    let start = html
        .find(marker)
        .map(|p| p + marker.len())
        .ok_or_else(|| anyhow!("flickr: unable to extract public site_key"))?;
    let rest = &html[start..];
    let end = rest
        .find('"')
        .ok_or_else(|| anyhow!("flickr: unterminated site_key"))?;
    let site_key = rest[..end].to_string();
    ctx.cache_set("flickr:site_key", &site_key, Some(3600));
    Ok(site_key)
}

async fn api_call(
    ctx: &Ctx<'_>,
    api_key: &str,
    method: &str,
    params: &[(&str, &str)],
) -> Result<Value> {
    let mut url = Url::parse(API_URL)?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("method", &format!("flickr.{method}"));
        qp.append_pair("format", "json");
        qp.append_pair("nojsoncallback", "1");
        qp.append_pair("api_key", api_key);
        for (k, v) in params {
            qp.append_pair(k, v);
        }
    }
    let auth_header = oauth1_header_for_config(ctx.config, "flickr", api_key, "", "", url.as_str())?;
    let data = if let Some(ref auth) = auth_header {
        ctx.client
            .get_json(url.as_str(), &[("Authorization", auth.as_str())])
            .await?
    } else {
        ctx.client.get_json(url.as_str(), &[]).await?
    };
    if data.get("code").is_some() {
        let msg = data
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("API error");
        return Err(anyhow!("flickr {method}: {msg}"));
    }
    Ok(data)
}

async fn lookup_user_nsid(ctx: &Ctx<'_>, api_key: &str, user: &str) -> Result<String> {
    let resp = api_call(
        ctx,
        api_key,
        "urls.lookupUser",
        &[("url", &format!("{SITE_ROOT}/photos/{user}"))],
    )
    .await?;
    resp.pointer("/user/id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| anyhow!("flickr user '{user}' not found"))
}

fn to_download_url(raw: &str) -> String {
    if raw.contains("/video/") {
        return raw.to_string();
    }
    match raw.rsplit_once('.') {
        Some((stem, ext)) => format!("{stem}_d.{ext}"),
        None => raw.to_string(),
    }
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

async fn photo_to_item(ctx: &Ctx<'_>, api_key: &str, photo: &Value, folder_hint: &str) -> Option<MediaItem> {
    let id = str_val(photo.get("id"));
    if id.is_empty() {
        return None;
    }
    let title = photo
        .pointer("/title/_content")
        .or_else(|| photo.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let owner = photo
        .get("ownername")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(folder_hint)
        .to_string();

    let mut chosen_url: Option<String> = None;
    if photo.get("media").and_then(Value::as_str) == Some("video") {
        let secret = photo.get("secret").and_then(Value::as_str).unwrap_or("");
        if let Ok(vresp) = api_call(
            ctx,
            api_key,
            "video.getStreamInfo",
            &[("photo_id", &id), ("secret", secret)],
        )
        .await
        {
            if let Some(streams) = vresp.pointer("/streams/stream").and_then(Value::as_array) {
                chosen_url = streams
                    .iter()
                    .find_map(|s| s.get("_content").and_then(Value::as_str).map(str::to_string));
            }
        }
    }
    if chosen_url.is_none() {
        for key in SIZE_KEYS {
            if let Some(u) = photo.get(*key).and_then(Value::as_str) {
                chosen_url = Some(to_download_url(u));
                break;
            }
        }
    }
    if chosen_url.is_none() {
        if let Ok(sresp) = api_call(ctx, api_key, "photos.getSizes", &[("photo_id", &id)]).await {
            if let Some(last) = sresp.pointer("/sizes/size").and_then(Value::as_array).and_then(|a| a.last()) {
                if let Some(src) = last.get("source").and_then(Value::as_str) {
                    chosen_url = Some(to_download_url(src));
                }
            }
        }
    }

    let url = chosen_url?;
    let owner_nsid = photo
        .get("owner")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let description = photo
        .pointer("/description/_content")
        .or_else(|| photo.get("description"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date = photo
        .get("dateupload")
        .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))
        .unwrap_or_default();
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "flickr".into());
    fields.insert("id".into(), id.clone());
    fields.insert("title".into(), title);
    fields.insert(
        "user".into(),
        serde_json::json!({"username": owner.clone(), "nsid": owner_nsid}).to_string(),
    );
    fields.insert("username".into(), owner);
    fields.insert("date".into(), date);
    fields.insert("description".into(), description);
    fields.insert("filename".into(), format!("flickr_{id}"));
    fields.insert(
        "extension".into(),
        extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
    );
    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{SITE_ROOT}/")),
    })
}

async fn paginate_photos(
    ctx: &Ctx<'_>,
    api_key: &str,
    method: &str,
    base_params: &[(&str, &str)],
    resp_key: &str,
    folder_hint: &str,
) -> Result<Vec<MediaItem>> {
    let extras = format!(
        "description,date_upload,tags,views,media,path_alias,owner_name,{}",
        SIZE_KEYS.join(",")
    );
    let mut items = Vec::new();
    for page in 1..=100u64 {
        let p_str = page.to_string();
        let mut params = base_params.to_vec();
        params.push(("extras", &extras));
        params.push(("page", &p_str));
        let resp = api_call(ctx, api_key, method, &params).await?;
        let Some(block) = resp.get(resp_key) else { break };
        if let Some(arr) = block.get("photo").and_then(Value::as_array) {
            for photo in arr {
                if let Some(item) = photo_to_item(ctx, api_key, photo, folder_hint).await {
                    items.push(item);
                }
            }
        }
        let total_pages = block.get("pages").and_then(Value::as_u64).unwrap_or(page);
        if page >= total_pages {
            break;
        }
    }
    Ok(items)
}

#[async_trait]
impl Extractor for FlickrExtractor {
    fn name(&self) -> &'static str {
        "Flickr"
    }

    fn category(&self) -> &'static str {
        "flickr"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported flickr URL"))?;
        let api_key = resolve_api_key(ctx).await?;

        match mode {
            Mode::Photo { id } => {
                let info = api_call(ctx, &api_key, "photos.getInfo", &[("photo_id", &id)]).await?;
                let photo = info
                    .get("photo")
                    .ok_or_else(|| anyhow!("flickr photo {id}: missing info"))?;
                let item = photo_to_item(ctx, &api_key, photo, "")
                    .await
                    .ok_or_else(|| anyhow!("flickr photo {id}: no download URL found"))?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::User { user } => {
                let nsid = lookup_user_nsid(ctx, &api_key, &user).await?;
                let items =
                    paginate_photos(ctx, &api_key, "people.getPhotos", &[("user_id", &nsid)], "photos", &user)
                        .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Favorites { user } => {
                let nsid = lookup_user_nsid(ctx, &api_key, &user).await?;
                let items =
                    paginate_photos(ctx, &api_key, "favorites.getList", &[("user_id", &nsid)], "photos", &user)
                        .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Album { user, album_id } => {
                let items = paginate_photos(
                    ctx,
                    &api_key,
                    "photosets.getPhotos",
                    &[("photoset_id", &album_id)],
                    "photoset",
                    &user,
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::AlbumsList { user } => {
                let nsid = lookup_user_nsid(ctx, &api_key, &user).await?;
                let mut queue = Vec::new();
                for page in 1..=50u64 {
                    let p_str = page.to_string();
                    let resp = api_call(
                        ctx,
                        &api_key,
                        "photosets.getList",
                        &[("user_id", &nsid), ("page", &p_str)],
                    )
                    .await?;
                    let Some(sets) = resp.pointer("/photosets/photoset").and_then(Value::as_array) else {
                        break;
                    };
                    for set in sets {
                        let sid = str_val(set.get("id"));
                        if !sid.is_empty() {
                            queue.push(format!("{SITE_ROOT}/photos/{user}/albums/{sid}"));
                        }
                    }
                    let total = resp.pointer("/photosets/pages").and_then(Value::as_u64).unwrap_or(page);
                    if page >= total {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Gallery { user, gallery_id } => {
                let items = paginate_photos(
                    ctx,
                    &api_key,
                    "galleries.getPhotos",
                    &[("gallery_id", &gallery_id)],
                    "photos",
                    &user,
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Group { group } => {
                let gresp = api_call(
                    ctx,
                    &api_key,
                    "urls.lookupGroup",
                    &[("url", &format!("{SITE_ROOT}/groups/{group}"))],
                )
                .await?;
                let gid = gresp
                    .pointer("/group/id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("flickr group '{group}' not found"))?
                    .to_string();
                let items = paginate_photos(
                    ctx,
                    &api_key,
                    "groups.pools.getPhotos",
                    &[("group_id", &gid)],
                    "photos",
                    &group,
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Search { params } => {
                let pairs: Vec<(&str, &str)> = params
                    .iter()
                    .filter(|(k, _)| k != "page")
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                let items =
                    paginate_photos(ctx, &api_key, "photos.search", &pairs, "photos", "search")
                        .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[username]}"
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
    fn matches_flickr_and_flic_kr_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.flickr.com/photos/alice/51234567890/").unwrap()),
            Some(Mode::Photo { id }) if id == "51234567890"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://flic.kr/p/2kAbCd").unwrap()),
            Some(Mode::Photo { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.flickr.com/photos/alice/albums/721577123").unwrap()),
            Some(Mode::Album { user, album_id }) if user == "alice" && album_id == "721577123"
        ));
    }

    #[test]
    fn appends_download_suffix() {
        assert_eq!(
            to_download_url("https://live.staticflickr.com/1/2_o.jpg"),
            "https://live.staticflickr.com/1/2_o_d.jpg"
        );
    }
}
