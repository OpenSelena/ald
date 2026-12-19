use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{Ctx, Extractor, Extraction, MediaItem};

const PER_PAGE: u64 = 320;

pub struct E621Extractor;

enum Target {
    TagSearch { tags: String, start_page: u64 },
    Post { id: String },
    Pool { id: String },
    Popular { query: Vec<(String, String)> },
    Favorites { query: Vec<(String, String)> },
    Artist { id: String },
    ArtistSearch { query: Vec<(String, String)> },
}

fn instance(host: &str) -> Option<(&'static str, &'static str)> {
    match host.trim_start_matches("www.") {
        "e621.net" | "e621.cc" | "e621.anthro.fr" => Some(("e621", "https://e621.net")),
        "e926.net" => Some(("e926", "https://e926.net")),
        "e6ai.net" => Some(("e6ai", "https://e6ai.net")),
        _ => None,
    }
}

fn parse_target(url: &Url) -> Option<(Target, &'static str, &'static str)> {
    let host = url.host_str()?.to_ascii_lowercase();
    let (category, root) = instance(&host)?;
    let clean_host = host.trim_start_matches("www.");
    let params: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let path = url.path().trim_end_matches('/');

    if clean_host == "e621.cc" && path.is_empty() {
        if let Some(tags) = params.iter().find(|(k, _)| k == "tags").map(|(_, v)| v.clone()) {
            return Some((Target::TagSearch { tags, start_page: 1 }, category, root));
        }
    }
    if clean_host == "e621.anthro.fr" && path.is_empty() {
        if let Some(tags) = params.iter().find(|(k, _)| k == "q").map(|(_, v)| v.clone()) {
            return Some((Target::TagSearch { tags, start_page: 1 }, category, root));
        }
    }

    if path == "/posts" || path == "/post" {
        let tags = params
            .iter()
            .find(|(k, _)| k == "tags")
            .map(|(_, v)| v.clone());
        if let Some(tags) = tags {
            let start_page = params
                .iter()
                .find(|(k, _)| k == "page")
                .and_then(|(_, v)| v.parse::<u64>().ok())
                .filter(|n| *n >= 1)
                .unwrap_or(1);
            return Some((Target::TagSearch { tags, start_page }, category, root));
        }
        return None;
    }
    if path == "/explore/posts/popular" {
        return Some((Target::Popular { query: params }, category, root));
    }
    if path == "/favorites" {
        return Some((Target::Favorites { query: params }, category, root));
    }
    if path == "/artists" && !params.is_empty() {
        return Some((Target::ArtistSearch { query: params }, category, root));
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["post" | "posts", "index", page, tags]
            if page.chars().all(|c| c.is_ascii_digit()) && !tags.is_empty() =>
        {
            let start_page = page.parse::<u64>().unwrap_or(1).max(1);
            Some((
                Target::TagSearch {
                    tags: (*tags).to_string(),
                    start_page,
                },
                category,
                root,
            ))
        }
        ["posts" | "post", id] | ["post" | "posts", "show", id] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some((Target::Post { id: (*id).to_string() }, category, root))
        }
        ["p", b32] if !b32.is_empty() => {
            let id = u64::from_str_radix(b32, 32).ok()?.to_string();
            Some((Target::Post { id }, category, root))
        }
        ["pools" | "pool", id] | ["pool" | "pools", "show", id] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some((Target::Pool { id: (*id).to_string() }, category, root))
        }
        ["artists", id] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some((Target::Artist { id: (*id).to_string() }, category, root))
        }
        _ => None,
    }
}

fn api_user_agent() -> String {
    format!("ald/{} (by igect)", env!("CARGO_PKG_VERSION"))
}

#[async_trait]
impl Extractor for E621Extractor {
    fn name(&self) -> &'static str {
        "e621 / e926 / e6ai"
    }

    fn category(&self) -> &'static str {
        "e621"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (target, category, root) =
            parse_target(&url).ok_or_else(|| anyhow::anyhow!("unsupported e621 URL"))?;
        let ua = api_user_agent();
        let headers = [("User-Agent", ua.as_str()), ("Accept", "application/json")];
        let mut items = Vec::new();
        let mut queue = Vec::new();

        match target {
            Target::Post { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{root}/posts/{id}.json"), &headers)
                    .await?;
                let post = data.get("post").unwrap_or(&data);
                if let Some(item) = parse_post(post, root, category) {
                    items.push(item);
                }
            }
            Target::Pool { id } => {
                let pool = ctx
                    .client
                    .get_json(&format!("{root}/pools/{id}.json"), &headers)
                    .await?;
                let pool_obj = pool.get("pool").unwrap_or(&pool);
                let pool_name = pool_obj
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace('_', " ");
                let mut page = 1u64;
                let tags = format!("pool:{id}");
                loop {
                    let query = Serializer::new(String::new())
                        .append_pair("tags", &tags)
                        .append_pair("limit", &PER_PAGE.to_string())
                        .append_pair("page", &page.to_string())
                        .finish();
                    let data = ctx
                        .client
                        .get_json(&format!("{root}/posts.json?{query}"), &headers)
                        .await?;
                    let posts = data.get("posts").and_then(Value::as_array).cloned().unwrap_or_default();
                    if posts.is_empty() {
                        break;
                    }
                    let count = posts.len();
                    for post in &posts {
                        if let Some(mut item) = parse_post(post, root, category) {
                            item.fields.insert("pool".into(), id.clone());
                            item.fields.insert("pool_name".into(), pool_name.clone());
                            items.push(item);
                        }
                    }
                    if count < PER_PAGE as usize || page >= 1000 {
                        break;
                    }
                    page += 1;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
            Target::Popular { query } => {
                let q = {
                    let mut ser = Serializer::new(String::new());
                    for (k, v) in &query {
                        ser.append_pair(k, v);
                    }
                    ser.finish()
                };
                let endpoint = if q.is_empty() {
                    format!("{root}/popular.json")
                } else {
                    format!("{root}/popular.json?{q}")
                };
                let data = ctx.client.get_json(&endpoint, &headers).await?;
                let posts = match &data {
                    Value::Array(arr) => arr.as_slice(),
                    Value::Object(map) => map.get("posts").and_then(Value::as_array).map(|v| v.as_slice()).unwrap_or(&[]),
                    _ => &[],
                };
                for post in posts {
                    if let Some(item) = parse_post(post, root, category) {
                        items.push(item);
                    }
                }
            }
            Target::Favorites { query } => {
                let mut page = 1u64;
                loop {
                    let q = {
                        let mut ser = Serializer::new(String::new());
                        for (k, v) in &query {
                            if k != "page" {
                                ser.append_pair(k, v);
                            }
                        }
                        ser.append_pair("limit", &PER_PAGE.to_string());
                        ser.append_pair("page", &page.to_string());
                        ser.finish()
                    };
                    let data = ctx
                        .client
                        .get_json(&format!("{root}/favorites.json?{q}"), &headers)
                        .await?;
                    let posts = data.get("posts").and_then(Value::as_array).cloned().unwrap_or_default();
                    if posts.is_empty() {
                        break;
                    }
                    let count = posts.len();
                    for post in &posts {
                        if let Some(item) = parse_post(post, root, category) {
                            items.push(item);
                        }
                    }
                    if count < PER_PAGE as usize || page >= 750 {
                        break;
                    }
                    page += 1;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
            Target::Artist { id } => {
                let artist = ctx
                    .client
                    .get_json(&format!("{root}/artists/{id}.json"), &headers)
                    .await?;
                if let Some(name) = artist.get("name").and_then(Value::as_str) {
                    let encoded = url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>();
                    queue.push(format!("{root}/posts?tags={encoded}"));
                }
            }
            Target::ArtistSearch { query } => {
                let mut page = query
                    .iter()
                    .find(|(k, _)| k == "page")
                    .and_then(|(_, v)| v.parse::<u64>().ok())
                    .unwrap_or(1);
                loop {
                    let q = {
                        let mut ser = Serializer::new(String::new());
                        for (k, v) in &query {
                            if k != "page" {
                                ser.append_pair(k, v);
                            }
                        }
                        ser.append_pair("page", &page.to_string());
                        ser.finish()
                    };
                    let artists = ctx
                        .client
                        .get_json(&format!("{root}/artists.json?{q}"), &headers)
                        .await?;
                    let Some(arr) = artists.as_array() else {
                        break;
                    };
                    if arr.is_empty() {
                        break;
                    }
                    for artist in arr {
                        if let Some(name) = artist.get("name").and_then(Value::as_str) {
                            let encoded = url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>();
                            queue.push(format!("{root}/posts?tags={encoded}"));
                        }
                    }
                    if arr.len() < 20 || page >= 750 {
                        break;
                    }
                    page += 1;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
            Target::TagSearch { tags, start_page } => {
                let mut page = start_page.max(1);
                loop {
                    let query = Serializer::new(String::new())
                        .append_pair("tags", &tags)
                        .append_pair("limit", &PER_PAGE.to_string())
                        .append_pair("page", &page.to_string())
                        .finish();
                    let data = ctx
                        .client
                        .get_json(&format!("{root}/posts.json?{query}"), &headers)
                        .await?;
                    let posts: &[Value] = match &data {
                        Value::Array(list) => list.as_slice(),
                        Value::Object(map) => map
                            .get("posts")
                            .and_then(Value::as_array)
                            .map(|v| v.as_slice())
                            .unwrap_or(&[]),
                        _ => &[],
                    };
                    if posts.is_empty() {
                        break;
                    }
                    let count = posts.len();
                    for post in posts {
                        if let Some(item) = parse_post(post, root, category) {
                            items.push(item);
                        }
                    }
                    if count < PER_PAGE as usize || page >= 100_000 {
                        break;
                    }
                    page += 1;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
        Ok(Extraction { items, queue })
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        ""
    }
}

fn json_id(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn parse_post(post: &Value, root: &str, category: &str) -> Option<MediaItem> {
    let id = json_id(post.get("id")?)?;
    let files = post.get("files");

    let original_url = files
        .and_then(|f| f.pointer("/original/url"))
        .and_then(Value::as_str)
        .or_else(|| post.pointer("/file/url").and_then(Value::as_str))
        .unwrap_or("");
    let ext = files
        .and_then(|f| f.pointer("/meta/ext"))
        .and_then(Value::as_str)
        .or_else(|| post.pointer("/file/ext").and_then(Value::as_str))
        .unwrap_or("bin");
    let md5 = files
        .and_then(|f| f.pointer("/meta/md5"))
        .and_then(Value::as_str)
        .or_else(|| post.pointer("/file/md5").and_then(Value::as_str))
        .unwrap_or("");

    let url = if !original_url.is_empty() {
        original_url.to_string()
    } else if md5.len() >= 4 {
        let host = root.trim_start_matches("https://");
        format!(
            "https://static1.{host}/data/{}/{}/{md5}.{ext}",
            &md5[0..2],
            &md5[2..4]
        )
    } else {
        return None;
    };

    let filename = if md5.is_empty() {
        id.clone()
    } else {
        md5.to_string()
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), category.to_string());
    fields.insert("id".into(), id.clone());
    fields.insert("md5".into(), md5.to_string());
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), ext.to_string());
    fields.insert(
        "created_at".into(),
        post.get("created_at").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert(
        "rating".into(),
        post.get("rating").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert(
        "uploader".into(),
        post.get("uploader_name").and_then(Value::as_str).unwrap_or("").to_string(),
    );

    let mut tags: Vec<String> = Vec::new();
    match post.get("tags") {
        Some(Value::Array(list)) => {
            for tag in list {
                if let Some(tag) = tag.as_str() {
                    tags.push(tag.to_string());
                }
            }
        }
        Some(Value::Object(map)) => {
            for (group, values) in map {
                let Some(list) = values.as_array() else {
                    continue;
                };
                let names: Vec<String> = list
                    .iter()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect();
                fields.insert(format!("tags_{group}"), names.join(" "));
                tags.extend(names);
            }
        }
        _ => {}
    }
    tags.sort();
    fields.insert("tags".into(), tags.join(" "));

    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{root}/posts/{id}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_new_e621_schema() {
        let post = json!({
            "id": 6933322u64,
            "created_at": "2026-12-15T23:24:02.533-05:00",
            "rating": "s",
            "uploader_name": "SkyWater",
            "files": {
                "meta": {"md5": "1517d432fedcd82421170f538b4a8679", "ext": "jpg"},
                "original": {"url": "https://static1.e621.net/data/15/17/1517d432fedcd82421170f538b4a8679.jpg"}
            },
            "tags": ["wolf", "canine"],
            "file": {"url": "https://old.example/ignored.jpg", "ext": "jpg", "md5": "old"}
        });
        let item = parse_post(&post, "https://e621.net", "e621").unwrap();
        assert_eq!(item.url, "https://static1.e621.net/data/15/17/1517d432fedcd82421170f538b4a8679.jpg");
        assert_eq!(item.fields.get("filename").map(String::as_str), Some("1517d432fedcd82421170f538b4a8679"));
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("jpg"));
        assert_eq!(item.fields.get("tags").map(String::as_str), Some("canine wolf"));
        assert_eq!(item.fields.get("rating").map(String::as_str), Some("s"));
    }

    #[test]
    fn parses_old_e621_schema_and_falls_back_to_static_url() {
        let post = json!({
            "id": 12,
            "created_at": "2020-01-01T00:00:00Z",
            "rating": "q",
            "file": {"url": "", "ext": "png", "md5": "aabbccddeeff"},
            "tags": {"artist": ["someone"], "general": ["tag1"]}
        });
        let item = parse_post(&post, "https://e926.net", "e926").unwrap();
        assert_eq!(item.url, "https://static1.e926.net/data/aa/bb/aabbccddeeff.png");
        assert_eq!(item.fields.get("tags_artist").map(String::as_str), Some("someone"));
        assert_eq!(item.fields.get("tags_general").map(String::as_str), Some("tag1"));
        assert_eq!(item.fields.get("category").map(String::as_str), Some("e926"));
    }

    #[test]
    fn matches_post_and_tag_search_urls_only() {
        assert!(parse_target(&Url::parse("https://e621.net/posts?tags=wolf").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://e621.cc/?tags=wolf").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://e621.anthro.fr/?q=fox").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://e621.net/posts/12345").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://e621.net/pools/77").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://e621.net/artists?search[name]=bob").unwrap()).is_some());
        assert!(parse_target(&Url::parse("https://e621.net/posts").unwrap()).is_none());
        assert!(parse_target(&Url::parse("https://example.com/posts?tags=wolf").unwrap()).is_none());
    }
}
