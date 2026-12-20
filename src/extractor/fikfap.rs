use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://fikfap.com";
const ROOT_API: &str = "https://api.fikfap.com";
const PAGE_SIZE: usize = 21;
const MAX_PAGES: usize = 10_000;

const API_HEADERS: &[(&str, &str)] = &[
    ("Referer", "https://fikfap.com/"),
    (
        "Authorization-Anonymous",
        "2527cc30-c3c5-41be-b8bb-104b6ea7a206",
    ),
    ("IsLoggedIn", "false"),
    ("IsPWA", "false"),
    ("Origin", ROOT),
    ("Sec-Fetch-Dest", "empty"),
    ("Sec-Fetch-Mode", "cors"),
    ("Sec-Fetch-Site", "same-site"),
];

enum Mode {
    Post { id: String },
    User { user: String },
    Hashtag { hashtag: String },
}

pub struct FikfapExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("fikfap.com" | "www.fikfap.com")
    )
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["post", pid, ..] if is_digits(pid) => Some(Mode::Post {
            id: (*pid).to_string(),
        }),
        ["user", _, "post", pid, ..] if is_digits(pid) => Some(Mode::Post {
            id: (*pid).to_string(),
        }),
        ["user", user, ..] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
        }),
        ["hash", hashtag, ..] if !hashtag.is_empty() => Some(Mode::Hashtag {
            hashtag: (*hashtag).to_string(),
        }),
        _ => None,
    }
}

fn value_id(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn parse_post(post: &Value, hashtag: Option<&str>) -> Option<MediaItem> {
    let post_id = value_id(post.get("postId"))?;

    let (media_url, ext, is_hls) = if let Some(orig) = post
        .get("videoFileOriginalUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let ext = extension_from_url(orig).unwrap_or_else(|| "mp4".to_string());
        (orig.to_string(), ext, false)
    } else {
        let stream = post
            .get("videoStreamUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?;
        (format!("ytdl:{stream}"), "mp4".to_string(), true)
    };

    let label = post
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let author = post
        .pointer("/author/username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let created_at = post
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let updated_at = post
        .get("updatedAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tags = post
        .get("hashtags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t.get("label").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "fikfap".into());
    fields.insert("postId".into(), post_id.clone());
    fields.insert("id".into(), post_id.clone());
    fields.insert("label".into(), label.clone());
    fields.insert(
        "filename".into(),
        if label.is_empty() { post_id } else { label },
    );
    fields.insert("extension".into(), ext);
    fields.insert(
        "author".into(),
        serde_json::json!({"username": author}).to_string(),
    );
    fields.insert("username".into(), author);
    fields.insert("date".into(), created_at);
    fields.insert("date_updated".into(), updated_at);
    fields.insert("tags".into(), tags);
    if let Some(tag) = hashtag {
        fields.insert("hashtag".into(), tag.to_string());
        fields.insert("_directory_format".into(), "{category}/{hashtag}".into());
    }
    if is_hls {
        fields.insert("_ytdl_manifest".into(), "hls".into());
        fields.insert(
            "_ytdl_manifest_headers".into(),
            format!(r#"{{"Referer":"{ROOT}/","Origin":"{ROOT}"}}"#),
        );
    }

    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}/")),
    })
}

fn build_posts_url(base: &str, after_id: Option<&str>) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("amount", &PAGE_SIZE.to_string());
    if let Some(cursor) = after_id {
        ser.append_pair("afterId", cursor);
    }
    format!("{base}?{}", ser.finish())
}

async fn paginate_posts(
    ctx: &Ctx<'_>,
    base_url: &str,
    hashtag: Option<&str>,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut after_id: Option<String> = None;
    let mut seen_cursors = HashSet::new();

    for _ in 0..MAX_PAGES {
        let req_url = build_posts_url(base_url, after_id.as_deref());
        let data = ctx.client.get_json(&req_url, API_HEADERS).await?;
        let Some(arr) = data.as_array() else {
            break;
        };
        for post in arr {
            if let Some(item) = parse_post(post, hashtag) {
                items.push(item);
            }
        }
        if arr.len() < PAGE_SIZE {
            break;
        }
        let Some(last_id) = arr.last().and_then(|p| value_id(p.get("postId"))) else {
            break;
        };
        if !seen_cursors.insert(last_id.clone()) {
            break;
        }
        after_id = Some(last_id);
    }
    Ok(items)
}

#[async_trait]
impl Extractor for FikfapExtractor {
    fn name(&self) -> &'static str {
        "FikFap"
    }

    fn category(&self) -> &'static str {
        "fikfap"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported fikfap URL"))?;
        let items = match mode {
            Mode::Post { id } => {
                let api_url = format!("{ROOT_API}/posts/{id}");
                let post = ctx.client.get_json(&api_url, API_HEADERS).await?;
                let got_id = value_id(post.get("postId")).unwrap_or_default();
                if got_id != id {
                    bail!("fikfap {id}: post not found");
                }
                parse_post(&post, None).into_iter().collect()
            }
            Mode::User { user } => {
                let base_url = format!("{ROOT_API}/profile/username/{user}/posts");
                paginate_posts(ctx, &base_url, None).await?
            }
            Mode::Hashtag { hashtag } => {
                let base_url = format!("{ROOT_API}/hashtags/label/{hashtag}/posts");
                paginate_posts(ctx, &base_url, Some(&hashtag)).await?
            }
        };

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{author[username]}"
    }

    fn filename_format(&self) -> &'static str {
        "{postId} {label[:240]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{postId}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://fikfap.com/user/alice/post/12345").unwrap()),
            Some(Mode::Post { id, .. }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fikfap.com/post/678").unwrap()),
            Some(Mode::Post { id, .. }) if id == "678"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.fikfap.com/user/alice").unwrap()),
            Some(Mode::User { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fikfap.com/hash/dance").unwrap()),
            Some(Mode::Hashtag { hashtag }) if hashtag == "dance"
        ));
        assert!(parse_mode(&Url::parse("https://example.com/post/1").unwrap()).is_none());
    }

    #[test]
    fn parses_original_and_hls_posts() {
        let orig = json!({
            "postId": 100,
            "label": "Test Clip",
            "videoFileOriginalUrl": "https://cdn.fikfap.com/vid.mp4",
            "createdAt": "2025-01-01T00:00:00Z",
            "updatedAt": "2025-01-02T00:00:00Z",
            "author": {"username": "alice"},
            "hashtags": [{"label": "tag1"}, {"label": "tag2"}]
        });
        let item = parse_post(&orig, None).unwrap();
        assert_eq!(item.url, "https://cdn.fikfap.com/vid.mp4");
        assert_eq!(item.fields["author"], r#"{"username":"alice"}"#);
        assert_eq!(item.fields["tags"], "tag1, tag2");
        assert_eq!(item.fields["extension"], "mp4");

        let hls = json!({
            "postId": 101,
            "label": "Stream Clip",
            "videoStreamUrl": "https://cdn.fikfap.com/stream.m3u8",
            "createdAt": "2025-01-01T00:00:00Z",
            "updatedAt": "2025-01-01T00:00:00Z",
            "author": {"username": "bob"},
            "hashtags": []
        });
        let sitem = parse_post(&hls, Some("dance")).unwrap();
        assert_eq!(sitem.url, "ytdl:https://cdn.fikfap.com/stream.m3u8");
        assert_eq!(sitem.fields["_ytdl_manifest"], "hls");
        assert_eq!(sitem.fields["hashtag"], "dance");
    }
}
