use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.pillowfort.social";

enum Mode {
    Post { id: String },
    User { item: String, user: String },
}

pub struct PillowfortExtractor;

fn inline_img_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"https?://img\d*\.pillowfort\.social/posts/[^"'\s<>\\)]+"#).unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("pillowfort.social") | Some("www.pillowfort.social")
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
        ["posts", id] | ["posts", id, "json"] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Post {
                id: (*id).to_string(),
            })
        }
        [user, "tagged", tag]
            if !matches!(
                *user,
                "posts"
                    | "users"
                    | "about"
                    | "privacy"
                    | "tos"
                    | "login"
                    | "signup"
                    | "explore"
                    | "search"
                    | "tags"
                    | "not_found"
            ) =>
        {
            Some(Mode::User {
                item: format!("{user}/tagged/{tag}"),
                user: (*user).to_string(),
            })
        }
        [user] | [user, "json"]
            if !matches!(
                *user,
                "posts"
                    | "users"
                    | "about"
                    | "privacy"
                    | "tos"
                    | "login"
                    | "signup"
                    | "explore"
                    | "search"
                    | "tags"
                    | "not_found"
            ) =>
        {
            Some(Mode::User {
                item: (*user).to_string(),
                user: (*user).to_string(),
            })
        }
        _ => None,
    }
}

fn extract_post_items(post: &Value, user_hint: &str) -> Vec<MediaItem> {
    let id = post
        .get("id")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default();
    if id.is_empty() {
        return Vec::new();
    }

    let title = post
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = post
        .get("username")
        .or_else(|| post.get("author"))
        .and_then(Value::as_str)
        .unwrap_or(user_hint)
        .to_string();
    let date = post
        .get("created_at")
        .or_else(|| post.get("publish_at"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    if let Some(media_arr) = post.get("media").and_then(Value::as_array) {
        for m in media_arr {
            let candidate = m
                .get("url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    m.get("b2_lg_url")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                });
            if let Some(u) = candidate {
                if u.starts_with("http") && seen.insert(u.to_string()) {
                    urls.push(u.to_string());
                }
            }
        }
    }
    if let Some(content) = post.get("content").and_then(Value::as_str) {
        for m in inline_img_re().find_iter(content) {
            let u = m.as_str();
            if seen.insert(u.to_string()) {
                urls.push(u.to_string());
            }
        }
    }

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "pillowfort".into());
        fields.insert("id".into(), id.clone());
        fields.insert("post_id".into(), id.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("username".into(), user.clone());
        fields.insert("date".into(), date.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("pillowfort_{id}_{num:02}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/posts/{id}")),
        });
    }
    items
}

#[async_trait]
impl Extractor for PillowfortExtractor {
    fn name(&self) -> &'static str {
        "Pillowfort"
    }

    fn category(&self) -> &'static str {
        "pillowfort"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}/{username}"
    }

    fn filename_format(&self) -> &'static str {
        "{post_id} {title|original_post[title]:?/ /}{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported pillowfort URL"))?;
        let reblogs = ctx
            .config
            .extractor_value("pillowfort", "reblogs")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut items = Vec::new();
        match mode {
            Mode::Post { id } => {
                let post = ctx
                    .client
                    .get_json(&format!("{ROOT}/posts/{id}/json/"), &[])
                    .await?;
                items.extend(extract_post_items(&post, ""));
            }
            Mode::User { item, user } => {
                for page in 1..=200 {
                    let resp = ctx
                        .client
                        .get_json(&format!("{ROOT}/{item}/json/?p={page}"), &[])
                        .await?;
                    let posts = resp
                        .get("posts")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if posts.is_empty() {
                        break;
                    }
                    let count = posts.len();
                    for post in posts {
                        let is_reblog = post
                            .get("original_post")
                            .is_some_and(|v| !v.is_null());
                        if !reblogs && is_reblog {
                            continue;
                        }
                        items.extend(extract_post_items(&post, &user));
                    }
                    if count < 20 {
                        break;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pillowfort.social/posts/12345").unwrap()),
            Some(Mode::Post { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pillowfort.social/posts/12345/json/").unwrap()),
            Some(Mode::Post { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pillowfort.social/alice").unwrap()),
            Some(Mode::User { item, user }) if item == "alice" && user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pillowfort.social/alice/tagged/sketch").unwrap()),
            Some(Mode::User { item, user }) if item == "alice/tagged/sketch" && user == "alice"
        ));
        assert!(
            parse_mode(&Url::parse("https://www.pillowfort.social/explore").unwrap()).is_none()
        );
    }

    #[test]
    fn post_media_and_inline_dedup() {
        let post = json!({
            "id": 999,
            "title": "Sketchbook",
            "username": "alice",
            "media": [
                { "url": "https://img1.pillowfort.social/posts/a.png" },
                { "url": "", "b2_lg_url": "https://img2.pillowfort.social/posts/b.jpg" }
            ],
            "content": "<p><img src=\"https://img1.pillowfort.social/posts/a.png\"><img src=\"https://img3.pillowfort.social/posts/c.webp\"></p>"
        });
        let items = extract_post_items(&post, "");
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].url, "https://img1.pillowfort.social/posts/a.png");
        assert_eq!(items[1].url, "https://img2.pillowfort.social/posts/b.jpg");
        assert_eq!(items[2].url, "https://img3.pillowfort.social/posts/c.webp");
        assert_eq!(items[2].fields["filename"], "pillowfort_999_03");
    }
}
