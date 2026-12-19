use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://civitai.com";
const IMG_CDN: &str = "https://image.civitai.com/xG1nkqKTMzGDvpLrqFT7WA";
const SEARCH_ROOT: &str = "https://search-new.civitai.com";
const DEFAULT_SEARCH_TOKEN: &str =
    "Bearer 8c46eb2508e21db1e9828a97968d91ab1ca1caa5f70a00e88a2ba1e286603b61";

enum Mode {
    Image { id: u64 },
    Post { id: u64 },
    Model { id: u64, version_id: Option<u64> },
    Collection { id: u64 },
    Tag { tag: String },
    SearchModels { query: String, index_uid: Option<String> },
    SearchImages { query: String, index_uid: Option<String> },
    User { user: String, kind: &'static str, query: Vec<(String, String)> },
    UserReactions { user: String, kind: &'static str, reactions: Vec<String> },
    UserCollections { user: String },
    Generated,
    Listing { kind: &'static str, query: Vec<(String, String)> },
}

pub struct CivitaiExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("civitai.com")
            | Some("www.civitai.com")
            | Some("civitai.red")
            | Some("www.civitai.red")
    )
}

fn qparam(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    let query: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    match segments.as_slice() {
        ["images", id] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Image { id: id.parse().ok()? })
        }
        ["posts", id] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Post { id: id.parse().ok()? })
        }
        ["models", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Model {
            id: id.parse().ok()?,
            version_id: qparam(url, "modelVersionId").and_then(|v| v.parse().ok()),
        }),
        ["collections", id] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Collection { id: id.parse().ok()? })
        }
        ["tag", tag] => Some(Mode::Tag {
            tag: (*tag).to_string(),
        }),
        ["search", "models"] => Some(Mode::SearchModels {
            query: qparam(url, "query").unwrap_or_default(),
            index_uid: qparam(url, "sortBy"),
        }),
        ["search", "images"] => Some(Mode::SearchImages {
            query: qparam(url, "query").unwrap_or_default(),
            index_uid: qparam(url, "sortBy"),
        }),
        ["user", user] | ["user", user, "images"] => {
            if qparam(url, "section").as_deref() == Some("reactions") {
                let reactions = qparam(url, "reactions")
                    .map(|r| r.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
                    .unwrap_or_default();
                Some(Mode::UserReactions {
                    user: (*user).to_string(),
                    kind: "image",
                    reactions,
                })
            } else {
                Some(Mode::User {
                    user: (*user).to_string(),
                    kind: "images",
                    query: query.clone(),
                })
            }
        }
        ["user", user, "videos"] => {
            if qparam(url, "section").as_deref() == Some("reactions") {
                let reactions = qparam(url, "reactions")
                    .map(|r| r.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
                    .unwrap_or_default();
                Some(Mode::UserReactions {
                    user: (*user).to_string(),
                    kind: "video",
                    reactions,
                })
            } else {
                Some(Mode::User {
                    user: (*user).to_string(),
                    kind: "videos",
                    query: query.clone(),
                })
            }
        }
        ["user", user, "posts"] => Some(Mode::User {
            user: (*user).to_string(),
            kind: "posts",
            query: query.clone(),
        }),
        ["user", user, "models"] => Some(Mode::User {
            user: (*user).to_string(),
            kind: "models",
            query: query.clone(),
        }),
        ["user", user, "collections"] => Some(Mode::UserCollections {
            user: (*user).to_string(),
        }),
        ["generate"] => Some(Mode::Generated),
        ["images"] => Some(Mode::Listing { kind: "images", query }),
        ["videos"] => Some(Mode::Listing { kind: "videos", query }),
        ["posts"] => Some(Mode::Listing { kind: "posts", query }),
        ["models"] => Some(Mode::Listing { kind: "models", query }),
        _ => None,
    }
}

fn api_headers<'a>(api_key: Option<&'a str>, ts: &'a str) -> Vec<(&'a str, &'a str)> {
    let mut h = vec![
        ("content-type", "application/json"),
        ("x-client-version", "5.0.1386"),
        ("x-client-date", ts),
        ("x-client", "web"),
        ("x-fingerprint", "undefined"),
    ];
    if let Some(auth) = api_key {
        h.push(("Authorization", auth));
    }
    h
}

const TRPC_FALLBACK_ROOT: &str = "https://civitai.red";

fn param_period(ctx: &Ctx<'_>) -> String {
    ctx.config
        .extractor_value("civitai", "period")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("AllTime")
        .to_string()
}

fn param_sort(ctx: &Ctx<'_>) -> String {
    let Some(sort) = ctx
        .config
        .extractor_value("civitai", "sort")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return "Newest".to_string();
    };
    match sort.chars().next().map(|c| c.to_ascii_lowercase()) {
        Some('d' | 'r' | 'n') => "Newest".to_string(),
        Some('a' | 'o') => "Oldest".to_string(),
        _ => sort.to_string(),
    }
}

fn merge_params(defaults: Value, override_params: Value) -> Value {
    let mut merged = defaults;
    if let (Some(default_obj), Some(override_obj)) =
        (merged.as_object_mut(), override_params.as_object())
    {
        for (key, value) in override_obj {
            default_obj.insert(key.clone(), value.clone());
        }
    }
    merged
}

fn apply_type_params(params: &mut Value) {
    let Some(obj) = params.as_object_mut() else {
        return;
    };
    let integer_keys = ["tags", "tools", "techniques", "modelId", "modelVersionId"];
    for key in integer_keys {
        if let Some(value) = obj.get_mut(key) {
            let converted = match &*value {
                Value::String(text) => text
                    .parse::<i64>()
                    .ok()
                    .map(|number| json!(number))
                    .unwrap_or(Value::Null),
                Value::Array(items) => Value::Array(
                    items
                        .iter()
                        .map(|item| match item {
                            Value::String(text) => text
                                .parse::<i64>()
                                .ok()
                                .map(|number| json!(number))
                                .unwrap_or(Value::Null),
                            other => other.clone(),
                        })
                        .collect(),
                ),
                other => other.clone(),
            };
            *value = converted;
        }
    }
    let bool_keys = [
        "remixesOnly",
        "nonRemixesOnly",
        "withMeta",
        "fromPlatform",
        "supportsGeneration",
    ];
    for key in bool_keys {
        if let Some(value) = obj.get_mut(key) {
            if let Value::String(text) = value {
                *value = json!(text == "true");
            }
        }
    }
}

fn query_pairs_object(query: &[(String, String)]) -> Value {
    let list_keys = [
        "tags",
        "reactions",
        "baseModels",
        "tools",
        "techniques",
        "types",
        "fileFormats",
    ];
    let mut obj = serde_json::Map::new();
    for (key, value) in query {
        if list_keys.contains(&key.as_str()) {
            match obj.get_mut(key) {
                Some(Value::Array(items)) => items.push(json!(value)),
                _ => {
                    obj.insert(key.clone(), json!([value]));
                }
            }
        } else if !obj.contains_key(key) {
            obj.insert(key.clone(), json!(value));
        }
    }
    let mut result = Value::Object(obj);
    apply_type_params(&mut result);
    result
}

fn images_defaults(ctx: &Ctx<'_>, browsing: u8) -> Value {
    json!({
        "useIndex": true,
        "period": param_period(ctx),
        "sort": param_sort(ctx),
        "withMeta": false,
        "fromPlatform": false,
        "browsingLevel": browsing,
        "include": ["cosmetics"],
    })
}

fn images_params(ctx: &Ctx<'_>, browsing: u8, params: Value) -> Value {
    merge_params(images_defaults(ctx, browsing), params)
}

fn models_defaults(ctx: &Ctx<'_>, browsing: u8) -> Value {
    json!({
        "period": param_period(ctx),
        "periodMode": "published",
        "sort": param_sort(ctx),
        "pending": false,
        "hidden": false,
        "followed": false,
        "earlyAccess": false,
        "fromPlatform": false,
        "supportsGeneration": false,
        "browsingLevel": browsing,
    })
}

fn posts_defaults(ctx: &Ctx<'_>, browsing: u8) -> Value {
    json!({
        "browsingLevel": browsing,
        "period": param_period(ctx),
        "periodMode": "published",
        "sort": param_sort(ctx),
        "followed": false,
        "draftOnly": false,
        "pending": true,
        "include": ["cosmetics"],
    })
}

fn collections_defaults(ctx: &Ctx<'_>, browsing: u8) -> Value {
    json!({
        "browsingLevel": browsing,
        "sort": param_sort(ctx),
    })
}

async fn trpc_call(ctx: &Ctx<'_>, endpoint: &str, params: Value, meta: Option<Value>, auth: Option<&str>) -> Result<Value> {
    let input = match meta {
        Some(m) => json!({ "json": params, "meta": { "values": m } }),
        None => json!({ "json": params }),
    };
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_else(|_| "0".into());
    let headers = api_headers(auth, &ts);
    let resp = match fetch_trpc_json(ctx, ROOT, endpoint, &input, &headers).await {
        Ok(val) => val,
        Err(primary_err) => {
            let mut fallback_headers = headers.clone();
            fallback_headers.push(("Referer", "https://civitai.red/"));
            fetch_trpc_json(ctx, TRPC_FALLBACK_ROOT, endpoint, &input, &fallback_headers)
                .await
                .map_err(|_| primary_err)?
        }
    };
    Ok(resp
        .pointer("/result/data/json")
        .cloned()
        .unwrap_or(Value::Null))
}

async fn fetch_trpc_json(
    ctx: &Ctx<'_>,
    root: &str,
    endpoint: &str,
    input: &Value,
    headers: &[(&str, &str)],
) -> Result<Value> {
    let mut url = Url::parse(&format!("{root}/api/trpc/{endpoint}"))?;
    url.query_pairs_mut().append_pair("input", &input.to_string());
    ctx.client.get_json(url.as_str(), headers).await
}

async fn trpc_paginate(ctx: &Ctx<'_>, endpoint: &str, mut params: Value, auth: Option<&str>) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut meta = Some(json!({ "cursor": ["undefined"] }));
    if let Some(obj) = params.as_object_mut() {
        obj.entry("cursor").or_insert(Value::Null);
    }
    for _ in 0..100 {
        let data = trpc_call(ctx, endpoint, params.clone(), meta.take(), auth).await?;
        if let Some(arr) = data.get("items").and_then(Value::as_array) {
            if arr.is_empty() {
                break;
            }
            out.extend(arr.iter().cloned());
        } else {
            break;
        }
        let next = data.get("nextCursor");
        if next.is_none() || next == Some(&Value::Null) {
            break;
        }
        if let Some(obj) = params.as_object_mut() {
            obj.insert("cursor".into(), next.cloned().unwrap_or(Value::Null));
        }
    }
    Ok(out)
}

fn meilisearch_filter(level: u8) -> String {
    let mut parts = Vec::new();
    for bit in [1u8, 2, 4, 8, 16] {
        if level & bit != 0 {
            parts.push(bit.to_string());
        }
    }
    if parts.is_empty() {
        "()".to_string()
    } else {
        format!("(nsfwLevel={})", parts.join(" OR nsfwLevel="))
    }
}

async fn search_paginate(
    ctx: &Ctx<'_>,
    query_str: &str,
    index_uid: &str,
    facets: &[&str],
    browsing: u8,
    search_token: Option<&str>,
) -> Result<Vec<Value>> {
    let auth = match search_token {
        Some(t) if !t.is_empty() => {
            if t.contains(' ') {
                t.to_string()
            } else {
                format!("Bearer {t}")
            }
        }
        _ => DEFAULT_SEARCH_TOKEN.to_string(),
    };
    let endpoint = format!("{SEARCH_ROOT}/multi-search");
    let headers = [
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
        (
            "X-Meilisearch-Client",
            "Meilisearch instant-meilisearch (v0.13.5) ; Meilisearch JavaScript (v0.34.0)",
        ),
        ("Origin", ROOT),
        ("Sec-Fetch-Dest", "empty"),
        ("Sec-Fetch-Mode", "cors"),
        ("Sec-Fetch-Site", "same-site"),
        ("Priority", "u=4"),
    ];
    let filter = meilisearch_filter(browsing);
    let mut out = Vec::new();
    let mut offset = 0usize;
    let limit = 51usize;
    let step = limit - 1;
    let threshold = step / 2;

    for _ in 0..100 {
        let payload = json!({
            "queries": [{
                "q": query_str,
                "indexUid": index_uid,
                "facets": facets,
                "attributesToHighlight": [],
                "highlightPreTag": "__ais-highlight__",
                "highlightPostTag": "__/ais-highlight__",
                "limit": limit,
                "offset": offset,
                "filter": [filter],
            }]
        });
        let resp = ctx.client.post_json(&endpoint, &payload, &headers).await?;
        let hits = resp
            .pointer("/results/0/hits")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let count = hits.len();
        out.extend(hits);
        if count < threshold {
            break;
        }
        offset += step;
    }
    Ok(out)
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn image_download_url(img: &Value, img_quality: &str, vid_quality: &str) -> Option<(String, String)> {
    let raw = img.get("url").and_then(Value::as_str)?;
    let is_video = img.get("type").and_then(Value::as_str) == Some("video");
    let quality = if is_video { vid_quality } else { img_quality };
    let default_ext = if is_video { "webm" } else { "png" };
    if raw.contains('/') {
        let parts: Vec<&str> = raw.split('/').collect();
        if parts.len() >= 4 {
            let uuid = parts[parts.len() - 3].to_string();
            let mut rebuilt = parts.clone();
            let q_idx = rebuilt.len() - 2;
            rebuilt[q_idx] = quality;
            return Some((rebuilt.join("/"), uuid));
        }
        return Some((raw.to_string(), raw.to_string()));
    }
    let id = str_val(img.get("id"));
    let name = img
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let ext = img
                .get("mimeType")
                .and_then(Value::as_str)
                .and_then(|m| m.rsplit_once('/').map(|(_, e)| e))
                .unwrap_or(default_ext);
            format!("{id}.{ext}")
        });
    Some((format!("{IMG_CDN}/{raw}/{quality}/{name}"), raw.to_string()))
}

fn push_image_item(
    img: &Value,
    user_hint: &str,
    img_q: &str,
    vid_q: &str,
    out: &mut Vec<MediaItem>,
) {
    let Some((url, uuid)) = image_download_url(img, img_q, vid_q) else {
        return;
    };
    let id = str_val(img.get("id"));
    let user = img
        .pointer("/user/username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(user_hint)
        .to_string();
    let is_video = img.get("type").and_then(Value::as_str) == Some("video");
    let ext = extension_from_url(&url).unwrap_or_else(|| {
        if is_video { "webm".into() } else { "png".into() }
    });
    let num = out.len() + 1;
    let file_id = if id.is_empty() { uuid.clone() } else { id.clone() };
    let file_uuid = uuid.clone();
    let mut user_map = serde_json::Map::new();
    user_map.insert("username".into(), Value::String(user.clone()));
    if let Some(obj) = img.get("user").and_then(Value::as_object) {
        for (key, value) in obj {
            user_map.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "civitai".into());
    fields.insert("id".into(), file_id.clone());
    fields.insert("uuid".into(), uuid);
    fields.insert("user".into(), Value::Object(user_map).to_string());
    fields.insert("username".into(), user);
    fields.insert("num".into(), num.to_string());
    fields.insert(
        "file".into(),
        serde_json::json!({
            "id": file_id.clone(),
            "uuid": file_uuid,
            "url": url,
            "type": img.get("type").cloned().unwrap_or(Value::Null),
            "name": img.get("name").cloned().unwrap_or(Value::Null),
        })
        .to_string(),
    );
    fields.insert("filename".into(), file_id);
    fields.insert("extension".into(), ext);
    if let Some(created) = img.get("createdAt") {
        let rendered = match created {
            Value::String(text) => text.clone(),
            _ => crate::extractor::timestamp_to_iso(created),
        };
        if !rendered.is_empty() {
            let date = crate::extractor::timestamp_to_iso(created);
            fields.insert("date".into(), date);
            fields.insert("createdAt".into(), rendered);
        }
    }
    for (key, value) in img.as_object().into_iter().flatten() {
        if matches!(key.as_str(), "url" | "user" | "id") || fields.contains_key(key) {
            continue;
        }
        let rendered = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            Value::Array(items) => items
                .iter()
                .filter_map(|item| match item {
                    Value::String(text) => Some(text.clone()),
                    Value::Number(number) => Some(number.to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", "),
            _ => continue,
        };
        if !rendered.is_empty() {
            fields.insert(key.clone(), rendered);
        }
    }
    for (key, value) in img
        .get("user")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if key == "username" {
            continue;
        }
        if let Some(rendered) = match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            Value::Bool(flag) => Some(flag.to_string()),
            _ => None,
        } {
            if !rendered.is_empty() {
                fields.insert(format!("user_{key}"), rendered);
            }
        }
    }
    out.push(MediaItem {
        url,
        fields,
        referer: Some(format!("{ROOT}/")),
    });
}

#[async_trait]
impl Extractor for CivitaiExtractor {
    fn name(&self) -> &'static str {
        "Civitai"
    }

    fn category(&self) -> &'static str {
        "civitai"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported civitai URL"))?;
        let auth_header = ctx
            .config
            .extractor_value("civitai", "api-key")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|k| format!("Bearer {k}"));
        let auth = auth_header.as_deref();
        let browsing = match ctx.config.extractor_value("civitai", "nsfw").and_then(Value::as_bool) {
            Some(false) => 1,
            _ => 31,
        };
        let img_q = ctx
            .config
            .extractor_value("civitai", "quality")
            .and_then(Value::as_str)
            .unwrap_or("original=true");
        let vid_q = ctx
            .config
            .extractor_value("civitai", "quality-videos")
            .and_then(Value::as_str)
            .unwrap_or("original=true,quality=100");

        match mode {
            Mode::Image { id } => {
                let img = trpc_call(ctx, "image.get", json!({ "id": id }), None, auth).await?;
                let mut items = Vec::new();
                push_image_item(&img, "", img_q, vid_q, &mut items);
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Post { id } => {
                let post = trpc_call(ctx, "post.get", json!({ "id": id }), None, auth).await?;
                let username = post
                    .pointer("/user/username")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let mut params = images_params(
                    ctx,
                    browsing,
                    json!({ "postId": id, "pending": true }),
                );
                apply_type_params(&mut params);
                let imgs = trpc_paginate(ctx, "image.getInfinite", params, auth).await?;
                let mut items = Vec::new();
                for img in &imgs {
                    push_image_item(img, &username, img_q, vid_q, &mut items);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Model { id, version_id } => {
                let model = trpc_call(ctx, "model.getById", json!({ "id": id }), None, auth).await?;
                let username = model
                    .pointer("/user/username")
                    .or_else(|| model.pointer("/creator/username"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let uid = model
                    .pointer("/user/id")
                    .or_else(|| model.pointer("/creator/id"))
                    .and_then(Value::as_u64);
                let versions = model
                    .get("modelVersions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let selected: Vec<Value> = match version_id {
                    Some(vid) => versions
                        .into_iter()
                        .filter(|v| v.get("id").and_then(Value::as_u64) == Some(vid))
                        .collect(),
                    None => versions,
                };
                let mut items = Vec::new();
                for ver in selected {
                    let Some(vid) = ver.get("id").and_then(Value::as_u64) else { continue };
                    let mut params = json!({
                        "modelVersionId": vid,
                        "prioritizedUserIds": uid.map(|u| vec![u]).unwrap_or_default(),
                        "period": param_period(ctx),
                        "sort": param_sort(ctx),
                        "limit": 20,
                        "pending": true,
                    });
                    apply_type_params(&mut params);
                    let imgs = trpc_paginate(ctx, "image.getInfinite", params, auth).await?;
                    for img in &imgs {
                        push_image_item(img, &username, img_q, vid_q, &mut items);
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Collection { id } => {
                let collection_resp = trpc_call(
                    ctx,
                    "collection.getById",
                    json!({ "id": id }),
                    None,
                    auth,
                )
                .await?;
                let collection = collection_resp
                    .get("collection")
                    .unwrap_or(&collection_resp);
                let collection_name = collection
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let collection_user = collection
                    .pointer("/user/username")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let imgs = trpc_paginate(
                    ctx,
                    "image.getInfinite",
                    json!({
                        "collectionId": id,
                        "period": param_period(ctx),
                        "sort": param_sort(ctx),
                        "browsingLevel": browsing,
                        "include": ["cosmetics"],
                    }),
                    auth,
                )
                .await?;
                let mut items = Vec::new();
                for img in &imgs {
                    push_image_item(img, &collection_user, img_q, vid_q, &mut items);
                }
                for item in &mut items {
                    item.fields.insert("collection_id".into(), id.to_string());
                    if !collection_name.is_empty() {
                        item.fields
                            .insert("collection_name".into(), collection_name.clone());
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Tag { tag } => {
                let mut params = merge_params(
                    models_defaults(ctx, browsing),
                    json!({ "tagname": tag }),
                );
                apply_type_params(&mut params);
                let models = trpc_paginate(ctx, "model.getAll", params, auth).await?;
                let queue = models
                    .into_iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_u64))
                    .map(|mid| format!("{ROOT}/models/{mid}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::SearchModels { query, index_uid } => {
                let search_token = ctx
                    .config
                    .extractor_value("civitai", "token")
                    .and_then(Value::as_str);
                let models = search_paginate(
                    ctx,
                    &query,
                    index_uid.as_deref().unwrap_or("models_v9"),
                    &[
                        "category.name",
                        "checkpointType",
                        "fileFormats",
                        "lastVersionAtUnix",
                        "tags.name",
                        "type",
                        "user.username",
                        "version.baseModel",
                    ],
                    browsing,
                    search_token,
                )
                .await?;
                let queue = models
                    .into_iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_u64))
                    .map(|mid| format!("{ROOT}/models/{mid}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::SearchImages { query, index_uid } => {
                let search_token = ctx
                    .config
                    .extractor_value("civitai", "token")
                    .and_then(Value::as_str);
                let imgs = search_paginate(
                    ctx,
                    &query,
                    index_uid.as_deref().unwrap_or("images_v6"),
                    &[
                        "aspectRatio",
                        "baseModel",
                        "createdAtUnix",
                        "tagNames",
                        "techniqueNames",
                        "toolNames",
                        "type",
                        "user.username",
                    ],
                    browsing,
                    search_token,
                )
                .await?;
                let mut items = Vec::new();
                for img in &imgs {
                    push_image_item(img, "", img_q, vid_q, &mut items);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::UserReactions { user, kind, reactions } => {
                let has_cookie = ctx
                    .client
                    .cookie_value(ROOT, "__Secure-civitai-token")
                    .is_some();
                if auth.is_none() && !has_cookie {
                    return Err(anyhow!(
                        "civitai reactions require api-key or __Secure-civitai-token cookie"
                    ));
                }
                let reaction_list = if reactions.is_empty() {
                    vec![
                        "Like".to_string(),
                        "Dislike".to_string(),
                        "Heart".to_string(),
                        "Laugh".to_string(),
                        "Cry".to_string(),
                    ]
                } else {
                    reactions
                };
                let mut params = images_params(
                    ctx,
                    browsing,
                    json!({
                        "authed": true,
                        "useIndex": false,
                        "types": [kind],
                        "reactions": reaction_list,
                    }),
                );
                apply_type_params(&mut params);
                let imgs = trpc_paginate(ctx, "image.getInfinite", params, auth).await?;
                let mut items = Vec::new();
                for img in &imgs {
                    push_image_item(img, &user, img_q, vid_q, &mut items);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::UserCollections { user } => {
                let creator = trpc_call(
                    ctx,
                    "user.getCreator",
                    json!({ "username": user }),
                    None,
                    auth,
                )
                .await?;
                let user_id = creator
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| anyhow!("missing user id for civitai user {user}"))?;
                let mut params = merge_params(
                    collections_defaults(ctx, browsing),
                    json!({ "userId": user_id }),
                );
                apply_type_params(&mut params);
                let cols = trpc_paginate(ctx, "collection.getInfinite", params, auth).await?;
                let queue = cols
                    .into_iter()
                    .filter_map(|c| c.get("id").and_then(Value::as_u64))
                    .map(|cid| format!("{ROOT}/collections/{cid}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::User { user, kind, query } => {
                let query_params = query_pairs_object(&query);
                match kind {
                    "models" => {
                        let mut params = merge_params(
                            models_defaults(ctx, browsing),
                            merge_params(query_params, json!({ "username": user })),
                        );
                        apply_type_params(&mut params);
                        let models = trpc_paginate(ctx, "model.getAll", params, auth).await?;
                        let queue = models
                            .into_iter()
                            .filter_map(|m| m.get("id").and_then(Value::as_u64))
                            .map(|mid| format!("{ROOT}/models/{mid}"))
                            .collect();
                        Ok(Extraction {
                            items: Vec::new(),
                            queue,
                        })
                    }
                    "posts" => {
                        let mut params = merge_params(
                            posts_defaults(ctx, browsing),
                            merge_params(query_params, json!({ "username": user })),
                        );
                        apply_type_params(&mut params);
                        let posts = trpc_paginate(ctx, "post.getInfinite", params, auth).await?;
                        if posts.first().is_some_and(|post| {
                            post.pointer("/user/username")
                                .and_then(Value::as_str)
                                .is_some_and(|name| name != user)
                        }) {
                            return Ok(Extraction::default());
                        }
                        let queue = posts
                            .into_iter()
                            .filter_map(|p| p.get("id").and_then(Value::as_u64))
                            .map(|pid| format!("{ROOT}/posts/{pid}"))
                            .collect();
                        Ok(Extraction {
                            items: Vec::new(),
                            queue,
                        })
                    }
                    _ => {
                        let t = if kind == "videos" { "video" } else { "image" };
                        let mut params = merge_params(
                            images_params(ctx, browsing, query_params),
                            json!({
                                "username": user,
                                "types": [t],
                            }),
                        );
                        apply_type_params(&mut params);
                        let imgs =
                            trpc_paginate(ctx, "image.getInfinite", params, auth).await?;
                        let mut items = Vec::new();
                        for img in &imgs {
                            push_image_item(img, &user, img_q, vid_q, &mut items);
                        }
                        Ok(Extraction {
                            items,
                            queue: Vec::new(),
                        })
                    }
                }
            }
            Mode::Listing { kind, query } => {
                let query_params = query_pairs_object(&query);
                match kind {
                    "models" => {
                        let mut params = merge_params(
                            models_defaults(ctx, browsing),
                            query_params,
                        );
                        apply_type_params(&mut params);
                        let models = trpc_paginate(ctx, "model.getAll", params, auth).await?;
                        let queue = models
                            .into_iter()
                            .filter_map(|m| m.get("id").and_then(Value::as_u64))
                            .map(|mid| format!("{ROOT}/models/{mid}"))
                            .collect();
                        Ok(Extraction {
                            items: Vec::new(),
                            queue,
                        })
                    }
                    "posts" => {
                        let mut params = merge_params(
                            posts_defaults(ctx, browsing),
                            query_params,
                        );
                        apply_type_params(&mut params);
                        let posts =
                            trpc_paginate(ctx, "post.getInfinite", params, auth).await?;
                        let queue = posts
                            .into_iter()
                            .filter_map(|p| p.get("id").and_then(Value::as_u64))
                            .map(|pid| format!("{ROOT}/posts/{pid}"))
                            .collect();
                        Ok(Extraction {
                            items: Vec::new(),
                            queue,
                        })
                    }
                    _ => {
                        let t = if kind == "videos" { "video" } else { "image" };
                        let mut params = merge_params(
                            images_params(ctx, browsing, query_params),
                            json!({ "types": [t] }),
                        );
                        apply_type_params(&mut params);
                        let imgs =
                            trpc_paginate(ctx, "image.getInfinite", params, auth).await?;
                        let mut items = Vec::new();
                        for img in &imgs {
                            push_image_item(img, "", img_q, vid_q, &mut items);
                        }
                        Ok(Extraction {
                            items,
                            queue: Vec::new(),
                        })
                    }
                }
            }
            Mode::Generated => {
                let has_cookie = ctx
                    .client
                    .cookie_value(ROOT, "__Secure-civitai-token")
                    .is_some();
                if auth.is_none() && !has_cookie {
                    return Err(anyhow!(
                        "civitai generated feed requires api-key or __Secure-civitai-token cookie"
                    ));
                }
                let gens = trpc_paginate(
                    ctx,
                    "orchestrator.queryGeneratedImages",
                    json!({
                        "ascending": false,
                        "tags": ["gen"],
                        "authed": true,
                    }),
                    auth,
                )
                .await?;
                let mut items = Vec::new();
                for gen in &gens {
                    if let Some(steps) = gen.get("steps").and_then(Value::as_array) {
                        for step in steps {
                            if let Some(images) = step.get("images").and_then(Value::as_array) {
                                for img in images {
                                    push_image_item(img, "generated", img_q, vid_q, &mut items);
                                }
                            }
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
        "{category}/{user[username]}/images"
    }

    fn filename_format(&self) -> &'static str {
        "{file[id]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{file[uuid]}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_civitai_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://civitai.com/images/12345").unwrap()),
            Some(Mode::Image { id: 12345 })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://civitai.red/images/12345").unwrap()),
            Some(Mode::Image { id: 12345 })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://civitai.com/models/99/slug?modelVersionId=101").unwrap()),
            Some(Mode::Model { id: 99, version_id: Some(101) })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://civitai.com/user/alice/videos").unwrap()),
            Some(Mode::User { user, kind: "videos", .. }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://civitai.com/search/models?query=anime").unwrap()),
            Some(Mode::SearchModels { query, .. }) if query == "anime"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://civitai.com/search/images?query=landscape&sortBy=images_v6").unwrap()),
            Some(Mode::SearchImages { query, index_uid }) if query == "landscape" && index_uid.as_deref() == Some("images_v6")
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://civitai.com/user/alice/images?section=reactions").unwrap()),
            Some(Mode::UserReactions { user, kind: "image", .. }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://civitai.com/user/alice/collections").unwrap()),
            Some(Mode::UserCollections { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://civitai.com/generate").unwrap()),
            Some(Mode::Generated)
        ));
        assert_eq!(meilisearch_filter(31), "(nsfwLevel=1 OR nsfwLevel=2 OR nsfwLevel=4 OR nsfwLevel=8 OR nsfwLevel=16)");
    }

    #[test]
    fn builds_original_cdn_url() {
        let img = json!({
            "id": 777,
            "url": "11111111-2222-3333-4444-555555555555",
            "mimeType": "image/jpeg"
        });
        let (u, uuid) = image_download_url(&img, "original=true", "original=true").unwrap();
        assert_eq!(uuid, "11111111-2222-3333-4444-555555555555");
        assert_eq!(u, "https://image.civitai.com/xG1nkqKTMzGDvpLrqFT7WA/11111111-2222-3333-4444-555555555555/original=true/777.jpeg");
    }
}
