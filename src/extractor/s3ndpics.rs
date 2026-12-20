use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor, MediaItem};

const ROOT_API: &str = "https://s3nd.pics/api";
const S3_BASE: &str = "https://s3.s3nd.pics/s3nd-pics/";

pub struct S3ndpicsExtractor;

enum Mode {
    Post { id: String },
    User { username: String },
    Search { params: Vec<(String, String)> },
}

fn post_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/post/([0-9a-f]+)").unwrap())
}

fn user_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/user/(\w+)").unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("s3nd.pics") | Some("www.s3nd.pics")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if let Some(caps) = post_path_re().captures(path) {
        return Some(Mode::Post {
            id: caps[1].to_string(),
        });
    }
    if let Some(caps) = user_path_re().captures(path) {
        return Some(Mode::User {
            username: caps[1].to_string(),
        });
    }
    if path == "/search" || path == "/search/" {
        let params: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if !params.is_empty() {
            return Some(Mode::Search { params });
        }
    }
    None
}

fn json_scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn nameext_from_url(raw_url: &str, default_ext: &str) -> (String, String) {
    let without_frag = raw_url.split('#').next().unwrap_or(raw_url);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let last_seg = without_query.rsplit('/').next().unwrap_or("");
    let cleaned_seg = last_seg.split(':').next().unwrap_or(last_seg);
    let decoded = percent_decode_str(cleaned_seg).decode_utf8_lossy();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    (decoded.into_owned(), default_ext.to_string())
}

fn build_posts_url(params: &[(String, String)], page: usize) -> String {
    let mut ser = Serializer::new(String::new());
    for (k, v) in params {
        if k != "page" {
            ser.append_pair(k, v);
        }
    }
    ser.append_pair("page", &page.to_string());
    format!("{ROOT_API}/posts?{}", ser.finish())
}

fn parse_post_items(
    post: &Value,
    fallback_user: Option<&str>,
    total: Option<&str>,
    search_tags: Option<&str>,
) -> Vec<MediaItem> {
    let id = post.get("_id").and_then(json_scalar).unwrap_or_default();
    let (username, user_id) = match post.get("userId") {
        Some(Value::Object(obj)) => (
            obj.get("username")
                .and_then(Value::as_str)
                .or(fallback_user)
                .unwrap_or("")
                .to_string(),
            obj.get("_id").and_then(json_scalar).unwrap_or_default(),
        ),
        Some(v) => (
            fallback_user.unwrap_or("").to_string(),
            json_scalar(v).unwrap_or_default(),
        ),
        None => (fallback_user.unwrap_or("").to_string(), String::new()),
    };
    let username = if username.is_empty() {
        "unknown".to_string()
    } else {
        username
    };

    let title = post
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let date = post
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date_updated = post
        .get("updatedAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tags = match post.get("tags") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };

    let date_prefix: String = date.chars().take(10).collect();
    let safe_title = title.replace('/', "_");
    let safe_user = username.replace('/', "_");
    let folder = match (date_prefix.is_empty(), safe_title.is_empty()) {
        (true, true) => format!("({id})"),
        (false, true) => format!("{date_prefix} ({id})"),
        (true, false) => format!("{safe_title} ({id})"),
        (false, false) => format!("{date_prefix} {safe_title} ({id})"),
    };

    let files = post
        .get("files")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let count = files.len();
    let mut items = Vec::with_capacity(count);

    for (idx, file) in files.iter().enumerate() {
        let Some(path) = file.get("url").and_then(Value::as_str) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let num = idx + 1;
        let file_type = file
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let media_url = if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{S3_BASE}{}", path.trim_start_matches('/'))
        };
        let default_ext = if file_type == "video" { "mp4" } else { "jpg" };
        let (stem, ext) = nameext_from_url(&media_url, default_ext);

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "s3ndpics".into());
        fields.insert("id".into(), id.clone());
        fields.insert(
            "user".into(),
            serde_json::json!({"username": username}).to_string(),
        );
        fields.insert("username".into(), safe_user.clone());
        fields.insert("user_id".into(), user_id.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("date".into(), date.clone());
        fields.insert("date_updated".into(), date_updated.clone());
        fields.insert("tags".into(), tags.clone());
        fields.insert("folder".into(), folder.clone());
        fields.insert("count".into(), count.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("type".into(), file_type);
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        if let Some(t) = total {
            fields.insert("total".into(), t.to_string());
        }
        if let Some(st) = search_tags {
            fields.insert("search_tags".into(), st.to_string());
        }

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: None,
        });
    }
    items
}

async fn paginate_posts(
    ctx: &Ctx<'_>,
    params: &[(String, String)],
    fallback_user: Option<&str>,
    search_tags: Option<&str>,
) -> Result<Vec<MediaItem>> {
    let mut seen_ids = HashSet::new();
    let mut items = Vec::new();

    for page in 1..=1000 {
        let req_url = build_posts_url(params, page);
        let data = ctx.client.get_json(&req_url, &[]).await?;
        let total = data.pointer("/pagination/total").and_then(json_scalar);
        let pages = data
            .pointer("/pagination/pages")
            .and_then(Value::as_u64)
            .unwrap_or(1) as usize;
        let Some(posts) = data.get("posts").and_then(Value::as_array) else {
            break;
        };
        if posts.is_empty() {
            break;
        }
        let mut any_new = false;
        for post in posts {
            let pid = post.get("_id").and_then(json_scalar).unwrap_or_default();
            if !pid.is_empty() && !seen_ids.insert(pid) {
                continue;
            }
            any_new = true;
            items.extend(parse_post_items(
                post,
                fallback_user,
                total.as_deref(),
                search_tags,
            ));
        }
        if !any_new || page >= pages {
            break;
        }
    }

    Ok(items)
}

#[async_trait]
impl Extractor for S3ndpicsExtractor {
    fn name(&self) -> &'static str {
        "s3nd.pics"
    }

    fn category(&self) -> &'static str {
        "s3ndpics"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[username]}/{date} {title:?/ /}({id})"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported s3ndpics URL: {url}"))?;
        let items = match mode {
            Mode::Post { id } => {
                let api_url = format!("{ROOT_API}/posts/{id}");
                let data = ctx.client.get_json(&api_url, &[]).await?;
                let post = data
                    .get("post")
                    .ok_or_else(|| anyhow!("s3ndpics post {id}: missing post payload"))?;
                parse_post_items(post, None, None, None)
            }
            Mode::User { username } => {
                let user_url = format!("{ROOT_API}/users/username/{username}");
                let data = ctx.client.get_json(&user_url, &[]).await?;
                let user_id = data
                    .pointer("/user/_id")
                    .and_then(json_scalar)
                    .ok_or_else(|| anyhow!("s3ndpics user {username}: missing user _id"))?;
                let resolved_name = data
                    .pointer("/user/username")
                    .and_then(Value::as_str)
                    .unwrap_or(&username)
                    .to_string();
                let params = vec![
                    ("userId".into(), user_id),
                    ("limit".into(), "12".into()),
                    ("sortBy".into(), "newest".into()),
                ];
                paginate_posts(ctx, &params, Some(&resolved_name), None).await?
            }
            Mode::Search { mut params } => {
                if !params.iter().any(|(k, _)| k == "limit") {
                    params.push(("limit".into(), "20".into()));
                }
                let search_tags = ["tag", "tags", "q"]
                    .iter()
                    .find_map(|key| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()));
                paginate_posts(ctx, &params, None, search_tags.as_deref()).await?
            }
        };

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://s3nd.pics/post/0123456789abcdef01234567").unwrap()),
            Some(Mode::Post { id }) if id == "0123456789abcdef01234567"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.s3nd.pics/user/USER_1").unwrap()),
            Some(Mode::User { username }) if username == "USER_1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://s3nd.pics/search?tag=demo").unwrap()),
            Some(Mode::Search { params }) if params == vec![("tag".into(), "demo".into())]
        ));
        assert!(parse_mode(&Url::parse("https://s3nd.pics/search").unwrap()).is_none());
    }

    #[test]
    fn parses_post_json() {
        let post = json!({
            "_id": "abc123",
            "title": "Sample Set",
            "createdAt": "2025-03-10T12:00:00.000Z",
            "updatedAt": "2025-03-10T13:00:00.000Z",
            "userId": {"_id": "u1", "username": "alice"},
            "tags": ["one", "two"],
            "files": [
                {"type": "image", "url": "uploads/pic1.jpg"},
                {"type": "video", "url": "uploads/vid2.mp4"}
            ]
        });
        let items = parse_post_items(&post, None, Some("42"), Some("one"));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://s3.s3nd.pics/s3nd-pics/uploads/pic1.jpg");
        assert_eq!(items[0].fields["username"], "alice");
        assert_eq!(items[0].fields["folder"], "2025-03-10 Sample Set (abc123)");
        assert_eq!(items[0].fields["total"], "42");
        assert_eq!(items[0].fields["search_tags"], "one");
        assert_eq!(items[1].fields["extension"], "mp4");
        assert_eq!(items[1].fields["num"], "2");
    }
}
