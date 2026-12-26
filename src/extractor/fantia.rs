use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, range_cap, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://fantia.jp";

enum Mode {
    Post { id: String },
    Fanclub { id: String },
    Supporting { filter: Option<String> },
}

pub struct FantiaExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("fantia.jp") | Some("www.fantia.jp")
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
        ["posts", id] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        ["fanclubs", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Fanclub {
            id: (*id).to_string(),
        }),
        ["mypage", "users", "plans"] => {
            let filter = url
                .query_pairs()
                .find(|(k, _)| k == "type")
                .map(|(_, v)| v.into_owned())
                .filter(|v| v == "free" || v == "not_free");
            Some(Mode::Supporting { filter })
        }
        _ => None,
    }
}

fn post_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="link-block" href="/posts/(\d+)""#).unwrap())
}

fn fanclub_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="user-avatar" href="/fanclubs/(\d+)""#).unwrap())
}

fn csrf_token_from_html(html: &str) -> String {
    let marker = "name=\"csrf-token\" content=\"";
    let Some(start) = html.find(marker).map(|p| p + marker.len()) else {
        return String::new();
    };
    let rest = &html[start..];
    rest.find('"').map(|end| rest[..end].to_string()).unwrap_or_default()
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn push_fantia_item(
    post_id: &str,
    fanclub_id: &str,
    title: &str,
    file_id: &str,
    raw_url: &str,
    name_hint: Option<&str>,
    items_out: &mut Vec<MediaItem>,
) {
    let abs_url = if raw_url.starts_with('/') {
        format!("{ROOT}{raw_url}")
    } else {
        raw_url.to_string()
    };
    let ext = name_hint
        .and_then(|n| extension_from_url(n).or_else(|| n.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())))
        .or_else(|| extension_from_url(&abs_url))
        .unwrap_or_else(|| "jpg".into());
    let num = items_out.len() + 1;
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "fantia".into());
    fields.insert("post_id".into(), post_id.to_string());
    fields.insert("fanclub_id".into(), fanclub_id.to_string());
    fields.insert("file_id".into(), file_id.to_string());
    fields.insert("id".into(), format!("{post_id}_{file_id}"));
    fields.insert("title".into(), title.to_string());
    fields.insert("num".into(), num.to_string());
    fields.insert("filename".into(), format!("{post_id}_{file_id}"));
    fields.insert("extension".into(), ext);
    items_out.push(MediaItem {
        url: abs_url,
        fields,
        referer: Some(format!("{ROOT}/posts/{post_id}")),
    });
}

fn extract_post_media(post: &Value) -> Vec<MediaItem> {
    let post_id = str_val(post.get("id"));
    let fanclub_id = str_val(post.pointer("/fanclub/id"));
    let title = str_val(post.get("title"));
    let mut items = Vec::new();

    if let Some(thumb) = post.pointer("/thumb/original").and_then(Value::as_str) {
        push_fantia_item(&post_id, &fanclub_id, &title, "thumb", thumb, None, &mut items);
    }

    if let Some(contents) = post.get("post_contents").and_then(Value::as_array) {
        for content in contents {
            let cid = str_val(content.get("id"));
            let name_hint = content.get("filename").and_then(Value::as_str);
            if let Some(photos) = content.get("post_content_photos").and_then(Value::as_array) {
                for photo in photos {
                    let pid = str_val(photo.get("id"));
                    if let Some(u) = photo.pointer("/url/original").and_then(Value::as_str) {
                        push_fantia_item(&post_id, &fanclub_id, &title, &pid, u, name_hint, &mut items);
                    }
                }
            }
            if let Some(dl) = content.get("download_uri").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                push_fantia_item(&post_id, &fanclub_id, &title, &cid, dl, name_hint, &mut items);
            }
            if content.get("category").and_then(Value::as_str) == Some("blog") {
                if let Some(raw_comment) = content.get("comment").and_then(Value::as_str) {
                    if let Ok(cjson) = serde_json::from_str::<Value>(raw_comment) {
                        if let Some(ops) = cjson.get("ops").and_then(Value::as_array) {
                            for op in ops {
                                if let Some(img) = op.pointer("/insert/fantiaImage") {
                                    let iid = str_val(img.get("id"));
                                    if let Some(u) = img.get("original_url").and_then(Value::as_str) {
                                        push_fantia_item(&post_id, &fanclub_id, &title, &iid, u, None, &mut items);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    items
}

async fn fetch_post_items(ctx: &Ctx<'_>, id: &str, csrf: &str) -> Result<Vec<MediaItem>> {
    let resp = ctx
        .client
        .get_json(
            &format!("{ROOT}/api/v1/posts/{id}"),
            &[
                ("Accept", "application/json, text/plain, */*"),
                ("X-Requested-With", "XMLHttpRequest"),
                ("X-CSRF-Token", csrf),
            ],
        )
        .await?;
    let post = resp
        .get("post")
        .ok_or_else(|| anyhow!("fantia post {id}: missing post object"))?;
    Ok(extract_post_media(post))
}

#[async_trait]
impl Extractor for FantiaExtractor {
    fn name(&self) -> &'static str {
        "Fantia"
    }

    fn category(&self) -> &'static str {
        "fantia"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported fantia URL"))?;
        match mode {
            Mode::Post { id } => {
                let home = ctx.client.get_text(&format!("{ROOT}/"), &[]).await.unwrap_or_default();
                let csrf = csrf_token_from_html(&home);
                Ok(Extraction {
                    items: fetch_post_items(ctx, &id, &csrf).await?,
                    queue: Vec::new(),
                })
            }
            Mode::Fanclub { id } => {
                // gallery-dl reads every post of a fanclub inline, so
                // `--range` decides when to stop instead of `--child-range`
                // cutting the listing down to the newest few posts.
                let cap = range_cap(ctx);
                let home = ctx.client.get_text(&format!("{ROOT}/"), &[]).await.unwrap_or_default();
                let csrf = csrf_token_from_html(&home);
                let mut items = Vec::new();
                let mut seen = HashSet::new();
                for page in 1..=200u32 {
                    let html = ctx
                        .client
                        .get_text(&format!("{ROOT}/fanclubs/{id}/posts?page={page}"), &[])
                        .await?;
                    let mut found = 0usize;
                    for hit in post_link_re().captures_iter(&html) {
                        let post_id = hit[1].to_string();
                        if !seen.insert(post_id.clone()) {
                            continue;
                        }
                        found += 1;
                        match fetch_post_items(ctx, &post_id, &csrf).await {
                            Ok(mut post_items) => items.append(&mut post_items),
                            Err(err) => {
                                eprintln!("warning: [fantia] post {post_id} failed: {err:#}");
                            }
                        }
                        if cap.is_some_and(|cap| items.len() >= cap) {
                            break;
                        }
                    }
                    if found == 0 || cap.is_some_and(|cap| items.len() >= cap) {
                        break;
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Supporting { filter } => {
                let types: Vec<&str> = match filter.as_deref() {
                    Some(t) => vec![t],
                    None => vec!["not_free", "free"],
                };
                let mut queue = Vec::new();
                for plan_type in types {
                    for page in 1..=100u32 {
                        let html = ctx
                            .client
                            .get_text(
                                &format!("{ROOT}/mypage/users/plans?type={plan_type}&page={page}"),
                                &[],
                            )
                            .await?;
                        let mut found = 0usize;
                        for cap in fanclub_link_re().captures_iter(&html) {
                            let u = format!("{ROOT}/fanclubs/{}", &cap[1]);
                            if !queue.contains(&u) {
                                queue.push(u);
                                found += 1;
                            }
                        }
                        if found == 0 {
                            break;
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{fanclub_id}"
    }

    fn filename_format(&self) -> &'static str {
        "{post_id}_{file_id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post_id}_{file_id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_fantia_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://fantia.jp/posts/123456").unwrap()),
            Some(Mode::Post { id }) if id == "123456"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fantia.jp/fanclubs/999/posts").unwrap()),
            Some(Mode::Fanclub { id }) if id == "999"
        ));
    }

    #[test]
    fn extracts_post_photos_and_thumb() {
        let post = json!({
            "id": 100,
            "title": "Demo",
            "fanclub": { "id": 22 },
            "thumb": { "original": "https://c.fantia.jp/thumb.jpg" },
            "post_contents": [{
                "id": 300,
                "category": "photo_gallery",
                "post_content_photos": [
                    { "id": 301, "url": { "original": "https://c.fantia.jp/p1.png" } }
                ]
            }]
        });
        let items = extract_post_media(&post);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://c.fantia.jp/thumb.jpg");
        assert_eq!(items[1].url, "https://c.fantia.jp/p1.png");
    }
}
