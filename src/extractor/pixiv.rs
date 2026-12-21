use anyhow::{anyhow, Result};
use async_trait::async_trait;
use md5::{Digest, Md5};
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::oauth::{PIXIV_DEFAULT_CLIENT_ID, PIXIV_DEFAULT_CLIENT_SECRET};
use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};
use crate::oauth::{cache_get_str, iso_utc_now, resolve_token_value};

const PIXIV_HASH_SECRET: &str =
    "28c1fdd170a5204386cb1313c7077b34f83e4aaf4aa829ce78c231e05b0bae2c";
const PIXIV_IOS_UA: &str = "PixivIOSApp/7.19.1 (iOS 16.7.2; iPhone12,8)";

const ROOT: &str = "https://www.pixiv.net";

enum Mode {
    Artwork {
        id: String,
    },
    Unlisted {
        id: String,
    },
    User {
        id: String,
    },
    Bookmark {
        user_id: Option<String>,
        tag: Option<String>,
        restrict: String,
    },
    Following {
        user_id: Option<String>,
        restrict: String,
    },
    Followed {
        restrict: String,
    },
    Me,
    Avatar {
        id: String,
    },
    Background {
        id: String,
    },
    Series {
        id: String,
    },
    Search {
        word: String,
    },
    Ranking,
    ShortLink {
        code: String,
    },
    Pixivision {
        id: String,
    },
    Sketch {
        user: String,
    },
}

pub struct PixivExtractor;

fn is_pixiv_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("pixiv.net")
            | Some("www.pixiv.net")
            | Some("touch.pixiv.net")
            | Some("phixiv.net")
            | Some("www.phixiv.net")
    )
}

fn is_pixiv_media_host(host: &str) -> bool {
    matches!(
        host,
        "i.pximg.net" | "i.pixiv.net" | "i1.pixiv.net" | "i2.pixiv.net" | "img.pixiv.net"
    ) || host
        .strip_prefix('i')
        .and_then(|rest| rest.strip_suffix(".pximg.net"))
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if is_pixiv_media_host(&host) {
        let last = url.path_segments()?.rfind(|s| !s.is_empty())?;
        let stem = last.split('.').next().unwrap_or(last);
        let id: String = stem.chars().take_while(|c| c.is_ascii_digit()).collect();
        if id.is_empty() {
            return None;
        }
        return Some(Mode::Artwork { id });
    }
    if host == "pixiv.me" {
        let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
        return segments.first().map(|code| Mode::ShortLink { code: (*code).to_string() });
    }
    if host == "sketch.pixiv.net" {
        let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
        if let Some(first) = segments.first().and_then(|s| s.strip_prefix('@')) {
            if !first.is_empty() {
                return Some(Mode::Sketch {
                    user: first.to_string(),
                });
            }
        }
        return None;
    }
    if host == "pixivision.net" || host == "www.pixivision.net" {
        let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
        return match segments.as_slice() {
            ["a", id] | ["en", "a", id] if id.chars().all(|c| c.is_ascii_digit()) => {
                Some(Mode::Pixivision {
                    id: (*id).to_string(),
                })
            }
            _ => None,
        };
    }
    if !is_pixiv_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    // strip a leading language segment like /en/
    let segments: Vec<&str> = match segments.first() {
        Some(lang) if lang.len() == 2 && lang.chars().all(|c| c.is_ascii_alphabetic()) => {
            segments[1..].to_vec()
        }
        _ => segments,
    };
    let query_val = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
            .filter(|s| !s.is_empty())
    };
    let fragment_id = url
        .fragment()
        .and_then(|fragment| {
            fragment
                .split('&')
                .find_map(|part| part.strip_prefix("id="))
        })
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_string);
    let restrict = if query_val("rest").as_deref() == Some("hide") {
        "private".to_string()
    } else {
        "public".to_string()
    };
    match segments.as_slice() {
        [] => query_val("id").or(fragment_id).map(|id| Mode::User { id }),
        ["member.php"] | ["mypage.php"] => {
            query_val("id").or(fragment_id).map(|id| Mode::User { id })
        }
        ["member_illust.php"] => {
            if let Some(id) = query_val("illust_id") {
                Some(Mode::Artwork { id })
            } else {
                query_val("id").or(fragment_id).map(|id| Mode::User { id })
            }
        }
        ["u", id] => Some(Mode::User { id: (*id).to_string() }),
        ["artworks", "unlisted", id] => Some(Mode::Unlisted {
            id: (*id).to_string(),
        }),
        ["artworks", id] => Some(Mode::Artwork { id: (*id).to_string() }),
        ["i", id] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Artwork {
            id: (*id).to_string(),
        }),
        ["users", id]
        | ["users", id, "artworks" | "illustrations" | "manga", ..] => {
            Some(Mode::User { id: (*id).to_string() })
        }
        ["users", id, "bookmarks", "artworks"] => Some(Mode::Bookmark {
            user_id: Some((*id).to_string()),
            tag: query_val("tag"),
            restrict,
        }),
        ["users", id, "bookmarks", "artworks", tag] => Some(Mode::Bookmark {
            user_id: Some((*id).to_string()),
            tag: Some(percent_decode_str(tag).decode_utf8_lossy().into_owned()),
            restrict,
        }),
        ["users", id, "following"] => Some(Mode::Following {
            user_id: Some((*id).to_string()),
            restrict,
        }),
        ["bookmark.php"] => {
            let user_id = query_val("id");
            if query_val("type").as_deref() == Some("user") {
                Some(Mode::Following { user_id, restrict })
            } else {
                Some(Mode::Bookmark {
                    user_id,
                    tag: query_val("tag"),
                    restrict,
                })
            }
        }
        ["bookmark_new_illust.php"] | ["bookmark_new_illust_r18.php"] => {
            let follow_restrict = match query_val("rest").as_deref() {
                Some("hide") => "private",
                Some("show") => "public",
                _ => "all",
            }
            .to_string();
            Some(Mode::Followed {
                restrict: follow_restrict,
            })
        }
        ["dashboard", "works", ..] => Some(Mode::Me),
        ["users", id, "avatar"] => Some(Mode::Avatar { id: (*id).to_string() }),
        ["users", id, "background"] => Some(Mode::Background { id: (*id).to_string() }),
        ["user" | "users", _uid, "series", sid] => Some(Mode::Series {
            id: (*sid).to_string(),
        }),
        ["tags", tag]
        | ["tags", tag, "artworks" | "illustrations" | "manga" | "top"] => Some(Mode::Search {
            word: percent_decode_str(tag).decode_utf8_lossy().into_owned(),
        }),
        ["search.php"] => Some(Mode::Search {
            word: query_val("word")
                .or_else(|| query_val("name"))
                .unwrap_or_default(),
        }),
        ["ranking.php"] | ["ranking"] => Some(Mode::Ranking),
        _ => None,
    }
}

fn extract_preload(html: &str) -> Option<Value> {
    let marker = "window[\"__PRELOAD__\"] = ";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find(";\n").or_else(|| rest.find(";</script>"))?;
    serde_json::from_str(&rest[..end]).ok()
}

fn artwork_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"/artworks/(\d+)"#).unwrap())
}

fn clean_background_url(raw: &str) -> String {
    let mut url = raw.to_string();
    if let Some(pos) = url.find("/c/") {
        let prefix = &url[..pos];
        let rest = &url[pos + 3..];
        if let Some((_, tail)) = rest.split_once('/') {
            url = format!("{prefix}/{tail}");
        }
    }
    url.replace("_master1200.", ".")
}

fn profile_asset_item(kind: &str, url: String, user_id: &str, user_name: &str) -> MediaItem {
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "pixiv".into());
    fields.insert("id".into(), kind.to_string());
    fields.insert("user_id".into(), user_id.to_string());
    fields.insert("user_name".into(), user_name.to_string());
    fields.insert("user_account".into(), user_name.to_string());
    fields.insert(
        "user".into(),
        serde_json::json!({"id": user_id, "account": user_name, "name": user_name}).to_string(),
    );
    fields.insert("suffix".into(), String::new());
    fields.insert("num".into(), "0".into());
    fields.insert("filename".into(), kind.to_string());
    fields.insert(
        "extension".into(),
        extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
    );
    MediaItem {
        url,
        fields,
        referer: Some(format!("{ROOT}/")),
    }
}

fn ajax_illust_to_items(body: &Value, fallback_id: &str) -> Vec<MediaItem> {
    let id = value_to_id(body.get("illustId"));
    let key = if id.is_empty() { fallback_id } else { id.as_str() };
    let wrapped = serde_json::json!({ "artworks": { key: body } });
    artwork_items(&wrapped, fallback_id)
}

fn artwork_items(data: &Value, fallback_id: &str) -> Vec<MediaItem> {
    let artworks = data.get("artworks");
    let mut items = Vec::new();
    let entries: Vec<(&String, &Value)> = match artworks {
        Some(Value::Object(map)) => map.iter().collect(),
        _ => Vec::new(),
    };
    for (key, art) in entries {
        let id = {
            let s = value_to_id(art.get("illustId"));
            if s.is_empty() { key.clone() } else { s }
        };
        if id.is_empty() {
            continue;
        }
        let original = art
            .pointer("/urls/original")
            .and_then(Value::as_str)
            .unwrap_or("");
        if original.is_empty() {
            continue;
        }
        let page_count = art
            .get("pageCount")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        let tags: Vec<String> = art
            .pointer("/tags/tags")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|t| t.get("tag").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        for page in 0..page_count {
            let url = if page == 0 {
                original.to_string()
            } else {
                replace_page_index(original, page)
            };
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "pixiv".into());
            fields.insert("id".into(), id.clone());
            fields.insert("illust_id".into(), id.clone());
            fields.insert(
                "title".into(),
                art.get("illustTitle")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            );
            let user_id_value = value_to_id(art.get("userId"));
            let user_name_value = art
                .get("userName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let user_account_value = art
                .get("userAccount")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or(&user_name_value)
                .to_string();
            fields.insert("user_id".into(), user_id_value.clone());
            fields.insert("user_name".into(), user_name_value.clone());
            fields.insert("user_account".into(), user_account_value.clone());
            fields.insert(
                "user".into(),
                serde_json::json!({
                    "id": user_id_value,
                    "account": user_account_value,
                    "name": user_name_value,
                })
                .to_string(),
            );
            let created = art
                .get("createDate")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            fields.insert("created_at".into(), created.clone());
            fields.insert("date".into(), created);
            fields.insert("tags".into(), tags.join(" "));
            fields.insert("page".into(), page.to_string());
            fields.insert("num".into(), page.to_string());
            fields.insert(
                "suffix".into(),
                if page_count > 1 {
                    format!("_p{page:02}")
                } else {
                    String::new()
                },
            );
            fields.insert(
                "width".into(),
                value_to_id(art.get("width")),
            );
            fields.insert(
                "height".into(),
                value_to_id(art.get("height")),
            );
            let stem = url
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| id.clone());
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
            );
            let _ = fallback_id;
            items.push(MediaItem {
                url,
                fields,
                referer: Some(format!("{ROOT}/artworks/{id}")),
            });
        }
    }
    items
}

fn replace_page_index(url: &str, page: u64) -> String {
    // pixiv originals look like ..._p0.jpg / ..._p0_master1200.jpg
    if let Some(pos) = url.rfind("_p0") {
        let mut result = url.to_string();
        result.replace_range(pos..pos + 3, &format!("_p{page}"));
        result
    } else {
        url.to_string()
    }
}

fn value_to_id(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn app_illust_items(illust: &Value) -> Vec<MediaItem> {
    let id = value_to_id(illust.get("id"));
    if id.is_empty() {
        return Vec::new();
    }
    let mut urls: Vec<String> = Vec::new();
    if let Some(pages) = illust.get("meta_pages").and_then(Value::as_array) {
        for page in pages {
            if let Some(url) = page.pointer("/image_urls/original").and_then(Value::as_str) {
                if !url.is_empty() {
                    urls.push(url.to_string());
                }
            }
        }
    }
    if urls.is_empty() {
        if let Some(single) = illust
            .pointer("/meta_single_page/original_image_url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            urls.push(single.to_string());
        } else if let Some(large) = illust
            .pointer("/image_urls/large")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            urls.push(large.to_string());
        }
    }
    let tags: Vec<String> = illust
        .get("tags")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let title = illust
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user_id = value_to_id(illust.pointer("/user/id"));
    let user_name = illust
        .pointer("/user/name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let created = illust
        .get("create_date")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let width = value_to_id(illust.get("width"));
    let height = value_to_id(illust.get("height"));

    let page_count = urls.len();
    let user_json = serde_json::json!({
        "id": user_id.clone(),
        "account": user_name.clone(),
        "name": user_name.clone(),
    })
    .to_string();
    let mut items = Vec::new();
    for (page, url) in urls.into_iter().enumerate() {
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "pixiv".into());
        fields.insert("id".into(), id.clone());
        fields.insert("illust_id".into(), id.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("user_id".into(), user_id.clone());
        fields.insert("user_name".into(), user_name.clone());
        fields.insert("user_account".into(), user_name.clone());
        fields.insert("user".into(), user_json.clone());
        fields.insert("created_at".into(), created.clone());
        fields.insert("date".into(), created.clone());
        fields.insert("tags".into(), tags.join(" "));
        fields.insert("page".into(), page.to_string());
        fields.insert("num".into(), page.to_string());
        fields.insert(
            "suffix".into(),
            if page_count > 1 { format!("_p{page:02}") } else { String::new() },
        );
        fields.insert("width".into(), width.clone());
        fields.insert("height".into(), height.clone());
        let stem = url
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| id.clone());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
        );
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/artworks/{id}")),
        });
    }
    items
}

fn resolve_refresh_token(ctx: &Ctx<'_>) -> Option<String> {
    if let Some(tok) = ctx
        .config
        .extractor_value("pixiv", "refresh-token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "cache")
    {
        return Some(tok.to_string());
    }
    if let Some(user) = ctx
        .config
        .extractor_value("pixiv", "username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if let Some(tok) = cache_get_str(&format!("pixiv:{user}:refresh-token")) {
            return Some(tok);
        }
    }
    resolve_token_value(ctx.config, "pixiv", "refresh-token", "pixiv:refresh-token")
}

async fn refresh_app_token(ctx: &Ctx<'_>, refresh_token: &str) -> Result<(String, Option<String>)> {
    let token_hash = format!("{:x}", Md5::digest(refresh_token.as_bytes()));
    let token_key = format!("pixiv:bearer:{token_hash}");
    let self_key = format!("pixiv:self_id:{token_hash}");
    let client_id = ctx
        .config
        .extractor_value("pixiv", "client-id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(PIXIV_DEFAULT_CLIENT_ID);
    let client_secret = ctx
        .config
        .extractor_value("pixiv", "client-secret")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(PIXIV_DEFAULT_CLIENT_SECRET);
    let time_str = iso_utc_now();
    let hash_hex = format!(
        "{:x}",
        Md5::digest(format!("{time_str}{PIXIV_HASH_SECRET}").as_bytes())
    );
    let headers = [
        ("User-Agent", PIXIV_IOS_UA),
        ("Referer", "https://app-api.pixiv.net/"),
        ("X-Client-Time", time_str.as_str()),
        ("X-Client-Hash", hash_hex.as_str()),
    ];
    let (status, bytes) = ctx
        .client
        .post_form_status(
            "https://oauth.secure.pixiv.net/auth/token",
            &[
                ("client_id", client_id),
                ("client_secret", client_secret),
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
                ("get_secure_url", "1"),
            ],
            &headers,
        )
        .await?;
    let data: Value = serde_json::from_slice(&bytes)?;
    if status >= 400 || data.get("has_error").and_then(Value::as_bool) == Some(true) {
        return Err(anyhow!("pixiv OAuth refresh failed: {data}"));
    }
    let access = data
        .get("access_token")
        .or_else(|| data.pointer("/response/access_token"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("pixiv OAuth response missing access_token: {data}"))?;
    let self_id = value_to_id(
        data.pointer("/user/id")
            .or_else(|| data.pointer("/response/user/id")),
    );
    let self_id_opt = if self_id.is_empty() {
        None
    } else {
        ctx.cache_set(&self_key, &self_id, Some(3500));
        Some(self_id)
    };
    let bearer = format!("Bearer {access}");
    ctx.cache_set(&token_key, &bearer, Some(3500));
    Ok((bearer, self_id_opt))
}

async fn app_api_bearer(ctx: &Ctx<'_>, refresh_token: &str) -> Result<String> {
    let token_key = format!(
        "pixiv:bearer:{:x}",
        Md5::digest(refresh_token.as_bytes())
    );
    if let Some(cached) = ctx.cache_get(&token_key) {
        return Ok(cached);
    }
    let (bearer, _) = refresh_app_token(ctx, refresh_token).await?;
    Ok(bearer)
}

async fn resolve_self_id(ctx: &Ctx<'_>, refresh_token: &str) -> Result<String> {
    let self_key = format!(
        "pixiv:self_id:{:x}",
        Md5::digest(refresh_token.as_bytes())
    );
    if let Some(cached) = ctx.cache_get(&self_key).filter(|s| !s.is_empty()) {
        return Ok(cached);
    }
    let (_, self_id) = refresh_app_token(ctx, refresh_token).await?;
    self_id.ok_or_else(|| anyhow!("pixiv OAuth response did not include authenticated user ID"))
}

async fn app_api_get(ctx: &Ctx<'_>, bearer: &str, url: &str) -> Result<Value> {
    let headers = [
        ("Authorization", bearer),
        ("User-Agent", PIXIV_IOS_UA),
        ("Referer", "https://app-api.pixiv.net/"),
        ("App-OS", "ios"),
        ("App-OS-Version", "16.7.2"),
        ("App-Version", "7.19.1"),
    ];
    ctx.client.get_json(url, &headers).await
}

async fn attach_app_ugoira_meta(ctx: &Ctx<'_>, bearer: &str, illust: &Value, items: &mut [MediaItem]) {
    if illust.get("type").and_then(Value::as_str) != Some("ugoira") {
        return;
    }
    let id = value_to_id(illust.get("id"));
    if id.is_empty() {
        return;
    }
    if let Ok(meta) = app_api_get(
        ctx,
        bearer,
        &format!("https://app-api.pixiv.net/v1/ugoira/metadata?illust_id={id}"),
    )
    .await
    {
        if let Some(frames) = meta
            .pointer("/ugoira_metadata/frames")
            .and_then(Value::as_array)
        {
            let spec = frames
                .iter()
                .filter_map(|frame| {
                    let file = frame.get("file")?.as_str()?;
                    let delay = frame.get("delay")?.as_u64()?;
                    Some(format!("{file}:{delay}"))
                })
                .collect::<Vec<_>>()
                .join(",");
            if !spec.is_empty() {
                for item in items.iter_mut() {
                    item.fields.insert("ugoira_frames".into(), spec.clone());
                    item.fields.insert("ugoira".into(), "true".into());
                }
            }
        }
    }
}

async fn collect_app_illusts(
    ctx: &Ctx<'_>,
    bearer: &str,
    first_url: String,
    items: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<()> {
    let mut next_url = Some(first_url);
    let mut produced = 0usize;
    for page_idx in 0..50 {
        let Some(endpoint) = next_url.take() else {
            break;
        };
        let data = match app_api_get(ctx, bearer, &endpoint).await {
            Ok(d) => d,
            Err(err) if tx.is_some() && produced > 0 => {
                eprintln!("[pixiv] page {} failed ({err:#}), keeping {produced} emitted items", page_idx + 1);
                break;
            }
            Err(err) => return Err(err),
        };
        let Some(illusts) = data.get("illusts").and_then(Value::as_array) else {
            break;
        };
        let mut batch = Vec::new();
        for illust in illusts {
            let mut found = app_illust_items(illust);
            attach_app_ugoira_meta(ctx, bearer, illust, &mut found).await;
            batch.extend(found);
        }
        if tx.is_some() {
            let sent = batch.len();
            produced += sent;
            eprintln!("[pixiv] fetched page {} (+{sent} items, {produced} total)", page_idx + 1);
            if let Some(sender) = tx {
                for item in batch {
                    if sender.send(item).is_err() {
                        return Ok(());
                    }
                }
            }
        } else {
            items.extend(batch);
        }
        next_url = data
            .get("next_url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    Ok(())
}

fn apply_pixiv_options(ctx: &Ctx<'_>, items: &mut Vec<MediaItem>) {
    let ugoira = ctx
        .config
        .extractor_value("pixiv", "ugoira")
        .unwrap_or(&Value::Bool(true));
    let allow_ugoira = !matches!(ugoira, Value::Bool(false))
        && !matches!(ugoira, Value::String(text) if text == "false");
    if !allow_ugoira {
        items.retain(|item| {
            item.fields.get("extension").map(String::as_str) != Some("zip")
                && item.fields.get("ugoira").map(String::as_str) != Some("true")
        });
    }
    if let Some(max_posts) = ctx
        .config
        .extractor_value("pixiv", "max-posts")
        .and_then(Value::as_u64)
    {
        if max_posts > 0 {
            let mut seen = std::collections::HashSet::new();
            let mut count = 0u64;
            let mut allowed_ids = std::collections::HashSet::new();
            for item in items.iter() {
                let id = item
                    .fields
                    .get("id")
                    .or_else(|| item.fields.get("illust_id"))
                    .cloned()
                    .unwrap_or_default();
                if seen.insert(id.clone()) {
                    count += 1;
                    if count <= max_posts {
                        allowed_ids.insert(id);
                    }
                }
            }
            if count > max_posts {
                items.retain(|item| {
                    let id = item
                        .fields
                        .get("id")
                        .or_else(|| item.fields.get("illust_id"))
                        .cloned()
                        .unwrap_or_default();
                    allowed_ids.contains(&id)
                });
            }
        }
    }
}

#[async_trait]
impl Extractor for PixivExtractor {
    fn name(&self) -> &'static str {
        "Pixiv"
    }

    fn category(&self) -> &'static str {
        "pixiv"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_pixiv_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_pixiv_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[id]} {user[account]}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_p{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}{suffix}.{extension}"
    }
}

async fn extract_pixiv_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported pixiv URL"))?;
        let mut items = Vec::new();
        let mut queue = Vec::new();

        if matches!(mode, Mode::ShortLink { .. } | Mode::Pixivision { .. } | Mode::Sketch { .. }) {
            match mode {
                Mode::ShortLink { code } => {
                    let (_text, final_url) = ctx
                        .client
                        .get_text_final(&format!("https://pixiv.me/{code}"), &[])
                        .await?;
                    queue.push(final_url.to_string());
                    return Ok(Extraction { items, queue });
                }
                Mode::Pixivision { id } => {
                    let html = ctx
                        .client
                        .get_text(
                            &format!("https://www.pixivision.net/en/a/{id}"),
                            &[("User-Agent", "Mozilla/5.0")],
                        )
                        .await?;
                    let mut seen = HashSet::new();
                    for cap in artwork_id_re().captures_iter(&html) {
                        let art_id = cap[1].to_string();
                        if seen.insert(art_id.clone()) {
                            queue.push(format!("{ROOT}/artworks/{art_id}"));
                        }
                    }
                    return Ok(Extraction { items, queue });
                }
                Mode::Sketch { user } => {
                    let items = fetch_sketch_posts(ctx, &user).await?;
                    return Ok(Extraction { items, queue });
                }
                _ => {}
            }
        }

        if let Mode::Unlisted { id } = &mode {
            let data = ctx
                .client
                .get_json(&format!("{ROOT}/ajax/illust/unlisted/{id}"), &[])
                .await?;
            let body = data.get("body").unwrap_or(&data);
            items.extend(ajax_illust_to_items(body, id));
            return Ok(Extraction { items, queue });
        }

        if let Some(rt) = resolve_refresh_token(ctx) {
            let bearer = app_api_bearer(ctx, &rt).await?;
            match mode {
                Mode::Artwork { id } => {
                    let data = app_api_get(
                        ctx,
                        &bearer,
                        &format!("https://app-api.pixiv.net/v1/illust/detail?illust_id={id}"),
                    )
                    .await?;
                    if let Some(illust) = data.get("illust") {
                        let mut found = app_illust_items(illust);
                        attach_app_ugoira_meta(ctx, &bearer, illust, &mut found).await;
                        items.extend(found);
                    }
                }
                Mode::User { id } => {
                    collect_app_illusts(
                        ctx,
                        &bearer,
                        format!("https://app-api.pixiv.net/v1/user/illusts?user_id={id}"),
                        &mut items,
                        tx,
                    )
                    .await?;
                }
                Mode::Me => {
                    let self_id = resolve_self_id(ctx, &rt).await?;
                    collect_app_illusts(
                        ctx,
                        &bearer,
                        format!("https://app-api.pixiv.net/v1/user/illusts?user_id={self_id}"),
                        &mut items,
                        tx,
                    )
                    .await?;
                }
                Mode::Bookmark {
                    user_id,
                    tag,
                    restrict,
                } => {
                    let uid = match user_id {
                        Some(id) => id,
                        None => resolve_self_id(ctx, &rt).await?,
                    };
                    let query = {
                        let mut ser = Serializer::new(String::new());
                        ser.append_pair("user_id", &uid)
                            .append_pair("restrict", &restrict);
                        if let Some(ref t) = tag {
                            ser.append_pair("tag", t);
                        }
                        ser.finish()
                    };
                    collect_app_illusts(
                        ctx,
                        &bearer,
                        format!("https://app-api.pixiv.net/v1/user/bookmarks/illust?{query}"),
                        &mut items,
                        tx,
                    )
                    .await?;
                }
                Mode::Following { user_id, restrict } => {
                    let uid = match user_id {
                        Some(id) => id,
                        None => resolve_self_id(ctx, &rt).await?,
                    };
                    let mut next_url = Some(format!(
                        "https://app-api.pixiv.net/v1/user/following?user_id={uid}&restrict={restrict}"
                    ));
                    let mut seen = HashSet::new();
                    for _ in 0..50 {
                        let Some(endpoint) = next_url.take() else {
                            break;
                        };
                        let data = app_api_get(ctx, &bearer, &endpoint).await?;
                        let Some(previews) = data.get("user_previews").and_then(Value::as_array) else {
                            break;
                        };
                        for prev in previews {
                            let target_id = value_to_id(prev.pointer("/user/id"));
                            if !target_id.is_empty() && seen.insert(target_id.clone()) {
                                queue.push(format!("{ROOT}/users/{target_id}"));
                            }
                        }
                        next_url = data
                            .get("next_url")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                    }
                }
                Mode::Followed { restrict } => {
                    collect_app_illusts(
                        ctx,
                        &bearer,
                        format!("https://app-api.pixiv.net/v2/illust/follow?restrict={restrict}"),
                        &mut items,
                        tx,
                    )
                    .await?;
                }
                Mode::Avatar { id } => {
                    let detail = app_api_get(
                        ctx,
                        &bearer,
                        &format!("https://app-api.pixiv.net/v1/user/detail?user_id={id}"),
                    )
                    .await?;
                    let uname = detail
                        .pointer("/user/account")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(raw) = detail
                        .pointer("/user/profile_image_urls/medium")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        items.push(profile_asset_item(
                            "avatar",
                            raw.replace("_170.", "."),
                            &id,
                            uname,
                        ));
                    }
                }
                Mode::Background { id } => {
                    let detail = app_api_get(
                        ctx,
                        &bearer,
                        &format!("https://app-api.pixiv.net/v1/user/detail?user_id={id}"),
                    )
                    .await?;
                    let uname = detail
                        .pointer("/user/account")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(raw) = detail
                        .pointer("/profile/background_image_url")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        items.push(profile_asset_item(
                            "background",
                            clean_background_url(raw),
                            &id,
                            uname,
                        ));
                    }
                }
                Mode::Series { id } => {
                    collect_app_illusts(
                        ctx,
                        &bearer,
                        format!("https://app-api.pixiv.net/v1/illust/series?series_id={id}"),
                        &mut items,
                        tx,
                    )
                    .await?;
                }
                Mode::Search { word } => {
                    let encoded =
                        url::form_urlencoded::byte_serialize(word.as_bytes()).collect::<String>();
                    collect_app_illusts(
                        ctx,
                        &bearer,
                        format!("https://app-api.pixiv.net/v1/search/illust?word={encoded}&search_target=partial_match_for_tags&sort=date_desc"),
                        &mut items,
                        tx,
                    )
                    .await?;
                }
                Mode::Ranking => {
                    collect_app_illusts(
                        ctx,
                        &bearer,
                        "https://app-api.pixiv.net/v1/illust/ranking?mode=day".to_string(),
                        &mut items,
                        tx,
                    )
                    .await?;
                }
                Mode::Unlisted { .. } | Mode::ShortLink { .. } | Mode::Pixivision { .. } | Mode::Sketch { .. } => {}
            }
            apply_pixiv_options(ctx, &mut items);
            return Ok(Extraction { items, queue });
        }

        match mode {
            Mode::Unlisted { .. } | Mode::ShortLink { .. } | Mode::Pixivision { .. } | Mode::Sketch { .. } => unreachable!(),
            Mode::Avatar { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{ROOT}/ajax/user/{id}?full=1"), &[])
                    .await?;
                let body = data.get("body").unwrap_or(&data);
                let uname = body.get("name").and_then(Value::as_str).unwrap_or("");
                if let Some(raw) = body
                    .get("imageBig")
                    .or_else(|| body.get("image"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    items.push(profile_asset_item(
                        "avatar",
                        raw.replace("_170.", "."),
                        &id,
                        uname,
                    ));
                }
            }
            Mode::Background { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{ROOT}/ajax/user/{id}?full=1"), &[])
                    .await?;
                let body = data.get("body").unwrap_or(&data);
                let uname = body.get("name").and_then(Value::as_str).unwrap_or("");
                if let Some(raw) = body
                    .pointer("/background/url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    items.push(profile_asset_item(
                        "background",
                        clean_background_url(raw),
                        &id,
                        uname,
                    ));
                }
            }
            Mode::Series { id } => {
                let mut seen = HashSet::new();
                for page in 1..=50u32 {
                    let data = ctx
                        .client
                        .get_json(&format!("{ROOT}/ajax/series/{id}?p={page}"), &[])
                        .await?;
                    let works = data
                        .pointer("/body/page/series")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if works.is_empty() {
                        break;
                    }
                    for w in &works {
                        let wid = value_to_id(w.get("workId"));
                        if !wid.is_empty() && seen.insert(wid.clone()) {
                            queue.push(format!("{ROOT}/artworks/{wid}"));
                        }
                    }
                }
            }
            Mode::Artwork { id } => {
                let mut found = match ctx
                    .client
                    .get_json(&format!("{ROOT}/ajax/illust/{id}"), &[])
                    .await
                {
                    Ok(ajax) => ajax
                        .get("body")
                        .map(|body| ajax_illust_to_items(body, &id))
                        .unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                if found.is_empty() {
                    let page_url = format!("{ROOT}/artworks/{id}");
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    if let Some(data) = extract_preload(&html) {
                        found = artwork_items(&data, &id);
                    }
                }
                for item in found.iter_mut() {
                    let is_zip = item
                        .fields
                        .get("extension")
                        .map(|e| e == "zip")
                        .unwrap_or(false);
                    if is_zip {
                        let meta_url =
                            format!("https://www.pixiv.net/ajax/illust/{id}/ugoira_meta");
                        if let Ok(meta) = ctx.client.get_json(&meta_url, &[]).await {
                            if let Some(frames) =
                                meta.pointer("/body/frames").and_then(Value::as_array)
                            {
                                let spec = frames
                                    .iter()
                                    .filter_map(|frame| {
                                        let file = frame.get("file")?.as_str()?;
                                        let delay = frame.get("delay")?.as_u64()?;
                                        Some(format!("{file}:{delay}"))
                                    })
                                    .collect::<Vec<_>>()
                                    .join(",");
                                if !spec.is_empty() {
                                    item.fields.insert("ugoira_frames".into(), spec);
                                    item.fields.insert("ugoira".into(), "true".into());
                                }
                            }
                        }
                    }
                }
                items.extend(found);
            }
            Mode::User { id } => {
                let mut seen = HashSet::new();
                if let Ok(profile) = ctx
                    .client
                    .get_json(&format!("{ROOT}/ajax/user/{id}/profile/all"), &[])
                    .await
                {
                    let mut ids: Vec<u64> = Vec::new();
                    for section in ["illusts", "manga"] {
                        if let Some(obj) = profile
                            .pointer(&format!("/body/{section}"))
                            .and_then(Value::as_object)
                        {
                            for k in obj.keys() {
                                if let Ok(num) = k.parse::<u64>() {
                                    ids.push(num);
                                }
                            }
                        }
                    }
                    ids.sort_unstable_by(|a, b| b.cmp(a));
                    for num in ids {
                        let key = num.to_string();
                        if seen.insert(key.clone()) {
                            queue.push(format!("{ROOT}/artworks/{key}"));
                        }
                    }
                }
                if queue.is_empty() {
                    let page_url = format!("{ROOT}/users/{id}/artworks");
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    for cap in artwork_id_re().captures_iter(&html) {
                        let art_id = cap[1].to_string();
                        if seen.insert(art_id.clone()) {
                            queue.push(format!("{ROOT}/artworks/{art_id}"));
                        }
                    }
                    if queue.is_empty() {
                        if let Some(data) = extract_preload(&html) {
                            if let Some(map) = data.get("artworks").and_then(Value::as_object) {
                                for key in map.keys() {
                                    if seen.insert(key.clone()) {
                                        queue.push(format!("{ROOT}/artworks/{key}"));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Mode::Bookmark {
                user_id,
                tag,
                restrict,
            } => {
                let uid = user_id.ok_or_else(|| {
                    anyhow!("pixiv /bookmark.php without ?id requires OAuth ('ald oauth:pixiv')")
                })?;
                let rest = if restrict == "private" { "hide" } else { "show" };
                let mut seen = HashSet::new();
                for page in 0..50usize {
                    let offset = page * 48;
                    let query = {
                        let mut ser = Serializer::new(String::new());
                        ser.append_pair("tag", tag.as_deref().unwrap_or(""))
                            .append_pair("offset", &offset.to_string())
                            .append_pair("limit", "48")
                            .append_pair("rest", rest);
                        ser.finish()
                    };
                    let data = ctx
                        .client
                        .get_json(&format!("{ROOT}/ajax/user/{uid}/illusts/bookmarks?{query}"), &[])
                        .await?;
                    let Some(works) = data.pointer("/body/works").and_then(Value::as_array) else {
                        break;
                    };
                    if works.is_empty() {
                        break;
                    }
                    for work in works {
                        let wid = value_to_id(work.get("id"));
                        if !wid.is_empty() && seen.insert(wid.clone()) {
                            queue.push(format!("{ROOT}/artworks/{wid}"));
                        }
                    }
                    if works.len() < 48 {
                        break;
                    }
                }
            }
            Mode::Following { user_id, restrict } => {
                let uid = user_id.ok_or_else(|| {
                    anyhow!("pixiv /bookmark.php?type=user requires OAuth ('ald oauth:pixiv')")
                })?;
                let rest = if restrict == "private" { "hide" } else { "show" };
                let mut seen = HashSet::new();
                for page in 0..50usize {
                    let offset = page * 24;
                    let data = ctx
                        .client
                        .get_json(
                            &format!("{ROOT}/ajax/user/{uid}/following?offset={offset}&limit=24&rest={rest}"),
                            &[],
                        )
                        .await?;
                    let Some(users) = data.pointer("/body/users").and_then(Value::as_array) else {
                        break;
                    };
                    if users.is_empty() {
                        break;
                    }
                    for entry in users {
                        let target_id = value_to_id(entry.get("userId"));
                        if !target_id.is_empty() && seen.insert(target_id.clone()) {
                            queue.push(format!("{ROOT}/users/{target_id}"));
                        }
                    }
                    if users.len() < 24 {
                        break;
                    }
                }
            }
            Mode::Followed { .. } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/bookmark_new_illust.php"), &[])
                    .await?;
                let mut seen = HashSet::new();
                for cap in artwork_id_re().captures_iter(&html) {
                    let art_id = cap[1].to_string();
                    if seen.insert(art_id.clone()) {
                        queue.push(format!("{ROOT}/artworks/{art_id}"));
                    }
                }
            }
            Mode::Me => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/dashboard/works"), &[])
                    .await?;
                let mut seen = HashSet::new();
                for cap in artwork_id_re().captures_iter(&html) {
                    let art_id = cap[1].to_string();
                    if seen.insert(art_id.clone()) {
                        queue.push(format!("{ROOT}/artworks/{art_id}"));
                    }
                }
            }
            Mode::Search { word } => {
                let encoded = url::form_urlencoded::byte_serialize(word.as_bytes()).collect::<String>();
                let page_url = format!("{ROOT}/search.php?word={encoded}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut seen = HashSet::new();
                for cap in artwork_id_re().captures_iter(&html) {
                    let art_id = cap[1].to_string();
                    if seen.insert(art_id) {
                        queue.push(format!("{ROOT}/artworks/{}", &cap[1]));
                    }
                }
            }
            Mode::Ranking => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/ranking.php?mode=daily"), &[])
                    .await?;
                let mut seen = HashSet::new();
                for cap in artwork_id_re().captures_iter(&html) {
                    let art_id = cap[1].to_string();
                    if seen.insert(art_id.clone()) {
                        queue.push(format!("{ROOT}/artworks/{art_id}"));
                    }
                }
            }
        }
        apply_pixiv_options(ctx, &mut items);
        Ok(Extraction { items, queue })
}

async fn fetch_sketch_posts(ctx: &Ctx<'_>, username: &str) -> Result<Vec<MediaItem>> {
    let sketch_root = "https://sketch.pixiv.net";
    let mut url = format!("{sketch_root}/api/walls/@{username}/posts/public.json");
    let x_req = format!("{sketch_root}/@{username}");
    let headers = [
        ("Accept", "application/vnd.sketch-v4+json"),
        ("Referer", "https://sketch.pixiv.net/"),
        ("X-Requested-With", x_req.as_str()),
    ];
    let mut items = Vec::new();
    for _ in 0..100 {
        let resp = ctx.client.get_json(&url, &headers).await?;
        let Some(posts) = resp.pointer("/data/items").and_then(Value::as_array) else {
            break;
        };
        for post in posts {
            let post_id = value_to_id(post.get("id"));
            let created = post
                .get("created_at")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let user_acc = post
                .pointer("/user/unique_name")
                .and_then(Value::as_str)
                .unwrap_or(username)
                .to_string();
            let user_id = value_to_id(post.pointer("/user/id"));
            let Some(media_list) = post.get("media").and_then(Value::as_array) else {
                continue;
            };
            for (idx, photo) in media_list.iter().enumerate() {
                let Some(orig_url) = photo.pointer("/photo/original/url").and_then(Value::as_str) else {
                    continue;
                };
                let photo_id = value_to_id(photo.get("id"));
                let width = value_to_id(photo.pointer("/photo/original/width"));
                let height = value_to_id(photo.pointer("/photo/original/height"));
                let stem = orig_url
                    .rsplit('/')
                    .next()
                    .and_then(|n| n.rsplit_once('.'))
                    .map(|(s, _)| s.to_string())
                    .unwrap_or_else(|| photo_id.clone());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "pixiv".into());
                fields.insert("subcategory".into(), "sketch".into());
                fields.insert("post_id".into(), post_id.clone());
                fields.insert("id".into(), if photo_id.is_empty() { post_id.clone() } else { photo_id });
                fields.insert("user_id".into(), user_id.clone());
                fields.insert("user_name".into(), user_acc.clone());
                fields.insert("user_account".into(), user_acc.clone());
                fields.insert(
                    "user".into(),
                    serde_json::json!({"id": user_id.clone(), "unique_name": user_acc.clone(), "account": user_acc.clone()}).to_string(),
                );
                fields.insert("date".into(), created.clone());
                fields.insert(
                    "_directory_format".into(),
                    "{category}/sketch/{user[unique_name]}".into(),
                );
                fields.insert(
                    "_filename_format".into(),
                    "{post_id} {id}.{extension}".into(),
                );
                fields.insert(
                    "_archive_format".into(),
                    "S{user[id]}_{id}".into(),
                );
                fields.insert("width".into(), width);
                fields.insert("height".into(), height);
                fields.insert("num".into(), (idx + 1).to_string());
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(orig_url).unwrap_or_else(|| "jpg".into()),
                );
                items.push(MediaItem {
                    url: orig_url.to_string(),
                    fields,
                    referer: Some(format!("{sketch_root}/@{username}")),
                });
            }
        }
        let next_href = resp
            .pointer("/_links/next/href")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let Some(next) = next_href else {
            break;
        };
        url = if next.starts_with("http") {
            next.to_string()
        } else {
            format!("{sketch_root}{next}")
        };
    }
    Ok(items)
}

enum NovelMode {
    Novel { id: String },
    User { id: String },
    Series { id: String },
    Bookmark { id: String, restrict: &'static str, tag: Option<String> },
}

pub struct PixivNovelExtractor;

fn parse_novel_mode(url: &Url) -> Option<NovelMode> {
    if !is_pixiv_host(url) {
        return None;
    }
    let raw_segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let segments: Vec<&str> = match raw_segments.first() {
        Some(lang) if lang.len() == 2 && lang.chars().all(|c| c.is_ascii_alphabetic()) => {
            raw_segments[1..].to_vec()
        }
        _ => raw_segments,
    };
    match segments.as_slice() {
        ["novel", "show.php"] => url
            .query_pairs()
            .find(|(k, _)| k == "id")
            .filter(|(_, v)| v.chars().all(|c| c.is_ascii_digit()) && !v.is_empty())
            .map(|(_, id)| NovelMode::Novel { id: id.into_owned() }),
        ["n", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(NovelMode::Novel { id: (*id).to_string() })
        }
        ["novel", "series", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(NovelMode::Series { id: (*id).to_string() })
        }
        ["users", id, "novels"] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(NovelMode::User { id: (*id).to_string() })
        }
        ["users", id, "bookmarks", "novels", rest @ ..]
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            let restrict = if url.query_pairs().any(|(k, v)| k == "rest" && v == "hide") {
                "private"
            } else {
                "public"
            };
            let tag = rest.first().map(|s| (*s).to_string()).filter(|s| !s.is_empty());
            Some(NovelMode::Bookmark {
                id: (*id).to_string(),
                restrict,
                tag,
            })
        }
        _ => None,
    }
}

fn novel_media_item(novel: &Value, content: &str) -> MediaItem {
    let id = value_to_id(novel.get("id"));
    let title = novel
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user_id = value_to_id(novel.pointer("/user/id").or_else(|| novel.get("userId")));
    let user_name = novel
        .pointer("/user/name")
        .or_else(|| novel.get("userName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let created = novel
        .get("create_date")
        .or_else(|| novel.get("createDate"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tags = novel
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    t.get("name")
                        .or_else(|| t.get("tag"))
                        .and_then(Value::as_str)
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "pixiv-novel".into());
    fields.insert("id".into(), id.clone());
    fields.insert("title".into(), title);
    let user = serde_json::json!({
        "id": user_id.clone(),
        "account": user_name.clone(),
        "name": user_name.clone(),
    })
    .to_string();
    fields.insert("user_id".into(), user_id);
    fields.insert("user_name".into(), user_name.clone());
    fields.insert("user_account".into(), user_name);
    fields.insert("user".into(), user);
    fields.insert("date".into(), created.clone());
    fields.insert("created_at".into(), created);
    fields.insert("tags".into(), tags);
    fields.insert("num".into(), "0".into());
    fields.insert("suffix".into(), String::new());
    fields.insert("filename".into(), id.clone());
    fields.insert("extension".into(), "txt".into());
    MediaItem {
        url: format!("text:{content}"),
        fields,
        referer: Some(format!("{ROOT}/novel/show.php?id={id}")),
    }
}

async fn fetch_novel_entry(ctx: &Ctx<'_>, bearer: Option<&str>, id: &str) -> Result<Vec<MediaItem>> {
    if let Some(auth) = bearer {
        let detail = app_api_get(
            ctx,
            auth,
            &format!("https://app-api.pixiv.net/v2/novel/detail?novel_id={id}"),
        )
        .await?;
        let novel = detail.get("novel").unwrap_or(&detail);
        let webview = app_api_get(
            ctx,
            auth,
            &format!("https://app-api.pixiv.net/webview/v2/novel?id={id}&raw=true"),
        )
        .await?;
        let content = webview
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("");
        return Ok(vec![novel_media_item(novel, content)]);
    }
    let ajax = ctx
        .client
        .get_json(
            &format!("{ROOT}/ajax/novel/{id}"),
            &[("Referer", &format!("{ROOT}/novel/show.php?id={id}"))],
        )
        .await?;
    let body = ajax.get("body").unwrap_or(&ajax);
    let content = body.get("content").and_then(Value::as_str).unwrap_or("");
    Ok(vec![novel_media_item(body, content)])
}

#[async_trait]
impl Extractor for PixivNovelExtractor {
    fn name(&self) -> &'static str {
        "Pixiv Novel"
    }

    fn category(&self) -> &'static str {
        "pixiv-novel"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_novel_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_novel_mode(&url).ok_or_else(|| anyhow!("unsupported pixiv novel URL"))?;
        let bearer = match resolve_refresh_token(ctx) {
            Some(rt) => Some(app_api_bearer(ctx, &rt).await?),
            None => None,
        };
        let auth = bearer.as_deref();

        match mode {
            NovelMode::Novel { id } => {
                let items = fetch_novel_entry(ctx, auth, &id).await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            NovelMode::Series { id } => {
                let mut items = Vec::new();
                let mut queue = Vec::new();
                if let Some(a) = auth {
                    let mut next = Some(format!("https://app-api.pixiv.net/v2/novel/series?series_id={id}"));
                    for _ in 0..50 {
                        let Some(ep) = next.take() else { break };
                        let data = app_api_get(ctx, a, &ep).await?;
                        if let Some(novels) = data.get("novels").and_then(Value::as_array) {
                            for n in novels {
                                let nid = value_to_id(n.get("id"));
                                if !nid.is_empty() {
                                    if let Ok(mut found) = fetch_novel_entry(ctx, Some(a), &nid).await {
                                        items.append(&mut found);
                                    }
                                }
                            }
                        }
                        next = data
                            .get("next_url")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                    }
                } else {
                    let resp = ctx
                        .client
                        .get_json(&format!("{ROOT}/ajax/novel/series_content/{id}?limit=30&last_order=0&order_by=asc"), &[])
                        .await?;
                    if let Some(list) = resp.pointer("/body/page/seriesContents").and_then(Value::as_array) {
                        for entry in list {
                            let nid = value_to_id(entry.get("id"));
                            if !nid.is_empty() {
                                queue.push(format!("{ROOT}/novel/show.php?id={nid}"));
                            }
                        }
                    }
                }
                Ok(Extraction { items, queue })
            }
            NovelMode::User { id } => {
                let mut queue = Vec::new();
                if let Some(a) = auth {
                    let mut next = Some(format!("https://app-api.pixiv.net/v1/user/novels?user_id={id}"));
                    for _ in 0..50 {
                        let Some(ep) = next.take() else { break };
                        let data = app_api_get(ctx, a, &ep).await?;
                        if let Some(novels) = data.get("novels").and_then(Value::as_array) {
                            for n in novels {
                                let nid = value_to_id(n.get("id"));
                                if !nid.is_empty() {
                                    queue.push(format!("{ROOT}/novel/show.php?id={nid}"));
                                }
                            }
                        }
                        next = data
                            .get("next_url")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                    }
                } else {
                    let resp = ctx
                        .client
                        .get_json(&format!("{ROOT}/ajax/user/{id}/profile/all"), &[])
                        .await?;
                    if let Some(map) = resp.pointer("/body/novels").and_then(Value::as_object) {
                        for nid in map.keys() {
                            queue.push(format!("{ROOT}/novel/show.php?id={nid}"));
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            NovelMode::Bookmark { id, restrict, tag } => {
                let a = auth.ok_or_else(|| anyhow!("pixiv-novel bookmarks require OAuth refresh-token"))?;
                let mut url = format!("https://app-api.pixiv.net/v1/user/bookmarks/novel?user_id={id}&restrict={restrict}");
                if let Some(t) = tag {
                    url.push_str("&tag=");
                    url.push_str(&url::form_urlencoded::byte_serialize(t.as_bytes()).collect::<String>());
                }
                let mut next = Some(url);
                let mut queue = Vec::new();
                for _ in 0..50 {
                    let Some(ep) = next.take() else { break };
                    let data = app_api_get(ctx, a, &ep).await?;
                    if let Some(novels) = data.get("novels").and_then(Value::as_array) {
                        for n in novels {
                            let nid = value_to_id(n.get("id"));
                            if !nid.is_empty() {
                                queue.push(format!("{ROOT}/novel/show.php?id={nid}"));
                            }
                        }
                    }
                    next = data
                        .get("next_url")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[id]} {user[account]}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_p{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}{suffix}.{extension}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/artworks/12345").unwrap()),
            Some(Mode::Artwork { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/en/users/678/artworks").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://pixiv.me/abc123").unwrap()),
            Some(Mode::ShortLink { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/search.php?word=wolf").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/artworks/1").unwrap()).is_none());
    }

    #[test]
    fn parses_preload_artwork() {
        let data = json!({
            "artworks": {
                "100": {
                    "illustId": "100",
                    "illustTitle": "Wolf",
                    "userId": "55",
                    "userName": "artist",
                    "createDate": "2026-12-16T00:00:00+09:00",
                    "pageCount": 2,
                    "width": 800,
                    "height": 600,
                    "urls": {"original": "https://i.pximg.net/img-original/img/2026/01/01/00/00/00/100_p0.jpg"},
                    "tags": {"tags": [{"tag": "wolf"}, {"tag": "animal"}]}
                }
            }
        });
        let items = artwork_items(&data, "100");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://i.pximg.net/img-original/img/2026/01/01/00/00/00/100_p0.jpg");
        assert_eq!(items[1].url, "https://i.pximg.net/img-original/img/2026/01/01/00/00/00/100_p1.jpg");
        assert_eq!(items[0].fields.get("tags").map(String::as_str), Some("wolf animal"));
        assert_eq!(items[1].fields.get("page").map(String::as_str), Some("1"));
    }

    #[test]
    fn extracts_preload_json() {
        let html = "x window[\"__PRELOAD__\"] = {\"artworks\": {}};\n rest";
        let data = extract_preload(html).unwrap();
        assert!(data.get("artworks").is_some());
    }

    #[test]
    fn parses_app_api_illust_json() {
        let single = json!({
            "id": 12345,
            "title": "Single",
            "user": {"id": 99, "name": "alice"},
            "create_date": "2026-12-16T10:00:00+09:00",
            "width": 1000,
            "height": 800,
            "tags": [{"name": "original"}],
            "meta_single_page": {"original_image_url": "https://i.pximg.net/img-original/12345_p0.png"}
        });
        let single_items = app_illust_items(&single);
        assert_eq!(single_items.len(), 1);
        assert_eq!(single_items[0].url, "https://i.pximg.net/img-original/12345_p0.png");
        assert_eq!(single_items[0].fields.get("user_name").map(String::as_str), Some("alice"));

        let multi = json!({
            "id": 67890,
            "title": "Album",
            "user": {"id": 99, "name": "alice"},
            "create_date": "2026-12-16T11:00:00+09:00",
            "tags": [],
            "meta_pages": [
                {"image_urls": {"original": "https://i.pximg.net/img-original/67890_p0.jpg"}},
                {"image_urls": {"original": "https://i.pximg.net/img-original/67890_p1.jpg"}}
            ]
        });
        let multi_items = app_illust_items(&multi);
        assert_eq!(multi_items.len(), 2);
        assert_eq!(multi_items[1].fields.get("page").map(String::as_str), Some("1"));
    }

    #[test]
    fn matches_sketch_pixivision_and_novel_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://sketch.pixiv.net/@alice").unwrap()),
            Some(Mode::Sketch { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixivision.net/en/a/12345").unwrap()),
            Some(Mode::Pixivision { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_novel_mode(&Url::parse("https://www.pixiv.net/novel/show.php?id=999").unwrap()),
            Some(NovelMode::Novel { id }) if id == "999"
        ));
        assert!(matches!(
            parse_novel_mode(&Url::parse("https://www.pixiv.net/novel/series/44").unwrap()),
            Some(NovelMode::Series { id }) if id == "44"
        ));
        assert!(matches!(
            parse_novel_mode(&Url::parse("https://www.pixiv.net/en/users/55/novels").unwrap()),
            Some(NovelMode::User { id }) if id == "55"
        ));
        assert!(matches!(
            parse_novel_mode(&Url::parse("https://www.pixiv.net/users/55/bookmarks/novels").unwrap()),
            Some(NovelMode::Bookmark { id, .. }) if id == "55"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/en/users/55/avatar").unwrap()),
            Some(Mode::Avatar { id }) if id == "55"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/users/55/background").unwrap()),
            Some(Mode::Background { id }) if id == "55"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/en/artworks/unlisted/a1b2c3").unwrap()),
            Some(Mode::Unlisted { id }) if id == "a1b2c3"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/user/55/series/99").unwrap()),
            Some(Mode::Series { id }) if id == "99"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/en/users/55/bookmarks/artworks").unwrap()),
            Some(Mode::Bookmark { user_id: Some(id), .. }) if id == "55"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/users/55/following").unwrap()),
            Some(Mode::Following { user_id: Some(id), .. }) if id == "55"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/bookmark_new_illust.php").unwrap()),
            Some(Mode::Followed { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/dashboard/works").unwrap()),
            Some(Mode::Me)
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/en/tags/cat%20ears/artworks").unwrap()),
            Some(Mode::Search { word }) if word == "cat ears"
        ));
        assert_eq!(
            clean_background_url("https://i.pximg.net/c/1200x600/img-master/bg_master1200.jpg"),
            "https://i.pximg.net/img-master/bg.jpg"
        );
        let ajax_body = serde_json::json!({
            "illustId": "123456",
            "illustTitle": "Ajax Art",
            "userId": "789",
            "userName": "Artist",
            "pageCount": 1,
            "urls": { "original": "https://i.pximg.net/img-original/img/2025/01/01/00/00/00/123456_p0.png" }
        });
        let items = ajax_illust_to_items(&ajax_body, "123456");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("123456"));
        assert_eq!(items[0].fields.get("user_id").map(String::as_str), Some("789"));
    }
}
