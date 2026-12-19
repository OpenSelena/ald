use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const SITE_ROOT: &str = "https://www.boosty.to";
const API_ROOT: &str = "https://api.boosty.to";

const VIDEO_PREF: &[&str] = &[
    "ultra_hd", "quad_hd", "full_hd", "high", "medium", "low", "lowest", "tiny",
];

enum Mode {
    Post { user: String, id: String },
    Media { user: String, media_type: String },
    User { user: String, query: Vec<(String, String)> },
    Feed { query: Vec<(String, String)> },
    Following,
    DirectMessages { dialog_id: String },
}

pub struct BoostyExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("boosty.to") | Some("www.boosty.to")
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
    let query: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    match segments.as_slice() {
        [] => Some(Mode::Feed { query }),
        ["app", "settings", "subscriptions"] => Some(Mode::Following),
        ["app", "messages"] => url
            .query_pairs()
            .find(|(k, _)| k == "dialogId")
            .map(|(_, id)| Mode::DirectMessages {
                dialog_id: id.into_owned(),
            }),
        [user, "posts", id] => Some(Mode::Post {
            user: (*user).to_string(),
            id: (*id).to_string(),
        }),
        [user, "media", media_type] => Some(Mode::Media {
            user: (*user).to_string(),
            media_type: (*media_type).to_string(),
        }),
        [user] if !matches!(*user, "app" | "auth" | "search") => Some(Mode::User {
            user: (*user).to_string(),
            query,
        }),
        _ => None,
    }
}

fn bearer_from_cookie(ctx: &Ctx<'_>) -> Option<String> {
    let raw = ctx.client.cookie_value(SITE_ROOT, "auth")?;
    let decoded = percent_decode_str(&raw).decode_utf8_lossy();
    let parsed: Value = serde_json::from_str(&decoded).ok()?;
    let tok = parsed.get("accessToken").and_then(Value::as_str)?;
    if tok.is_empty() {
        None
    } else {
        Some(format!("Bearer {tok}"))
    }
}

async fn api_get(ctx: &Ctx<'_>, url: &str, auth: Option<&str>) -> Result<Value> {
    let mut headers = vec![("Accept", "application/json, text/plain, */*"), ("Origin", SITE_ROOT)];
    if let Some(a) = auth {
        headers.push(("Authorization", a));
    }
    ctx.client.get_json(url, &headers).await
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn append_signed(raw_url: &str, post: &Value) -> String {
    let mut url = raw_url.to_string();
    let mut sep = if url.contains('?') { '&' } else { '?' };
    if let Some(sq) = post.get("signedQuery").and_then(Value::as_str).filter(|s| s.len() > 1) {
        url.push(sep);
        url.push_str(sq.trim_start_matches('?'));
        sep = '&';
    }
    if let Some(migrated) = post.get("isMigrated").and_then(Value::as_bool) {
        url.push(sep);
        url.push_str("is_migrated=");
        url.push_str(if migrated { "true" } else { "false" });
    }
    url
}

fn extract_post_items(post: &Value, user_hint: &str, include_videos: bool, out: &mut Vec<MediaItem>) {
    if post.get("hasAccess").and_then(Value::as_bool) == Some(false) {
        return;
    }
    let post_id = str_val(post.get("id"));
    let blog_url = post
        .pointer("/user/blogUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(user_hint)
        .to_string();
    let user_id = str_val(post.pointer("/user/id"));
    let user_json = serde_json::json!({"blogUrl": blog_url.clone(), "id": user_id.clone()}).to_string();
    let post_date = post
        .get("createdAt")
        .map(crate::extractor::timestamp_to_iso)
        .unwrap_or_default();
    let int_id_raw = str_val(post.get("int_id"));
    let int_id = if int_id_raw.is_empty() {
        post_id.clone()
    } else {
        int_id_raw
    };
    let post_json = serde_json::json!({"date": post_date, "int_id": int_id}).to_string();
    let Some(blocks) = post.get("data").and_then(Value::as_array) else {
        return;
    };

    let mut urls: Vec<(String, String)> = Vec::new();
    for block in blocks {
        let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
        let bid = str_val(block.get("id"));
        match kind {
            "image" | "audio_file" | "file" => {
                if let Some(u) = block.get("url").and_then(Value::as_str) {
                    urls.push((append_signed(u, post), bid));
                }
            }
            "ok_video" if include_videos => {
                if let Some(players) = block.get("playerUrls").and_then(Value::as_array) {
                    let chosen = VIDEO_PREF.iter().find_map(|pref| {
                        players.iter().find_map(|p| {
                            if p.get("type").and_then(Value::as_str) == Some(*pref) {
                                p.get("url")
                                    .and_then(Value::as_str)
                                    .filter(|u| !u.is_empty())
                                    .map(str::to_string)
                            } else {
                                None
                            }
                        })
                    });
                    if let Some(u) = chosen {
                        urls.push((u, bid));
                    }
                }
            }
            _ => {}
        }
    }

    let count = urls.len();
    for (idx, (media_url, fid)) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let fid_str = if fid.is_empty() { num.to_string() } else { fid };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "boosty".into());
        fields.insert("id".into(), fid_str.clone());
        fields.insert("post_id".into(), post_id.clone());
        fields.insert("user".into(), user_json.clone());
        fields.insert("blog_url".into(), blog_url.clone());
        fields.insert("user_id".into(), user_id.clone());
        fields.insert("post".into(), post_json.clone());
        fields.insert(
            "file".into(),
            serde_json::json!({"id": fid_str.clone()}).to_string(),
        );
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("{num:02} {fid_str}"));
        fields.insert(
            "extension".into(),
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
        );
        out.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{SITE_ROOT}/")),
        });
    }
}

#[async_trait]
impl Extractor for BoostyExtractor {
    fn name(&self) -> &'static str {
        "Boosty"
    }

    fn category(&self) -> &'static str {
        "boosty"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported boosty URL"))?;
        let auth = bearer_from_cookie(ctx);
        let include_videos = ctx
            .config
            .extractor_value("boosty", "videos")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let only_allowed = ctx
            .config
            .extractor_value("boosty", "allowed")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        match mode {
            Mode::Post { user, id } => {
                let post = api_get(
                    ctx,
                    &format!("{API_ROOT}/v1/blog/{user}/post/{id}"),
                    auth.as_deref(),
                )
                .await?;
                let mut items = Vec::new();
                extract_post_items(&post, &user, include_videos, &mut items);
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::User { user, query } => {
                let mut offset: Option<String> = None;
                let mut items = Vec::new();
                for _ in 0..200 {
                    let mut req_url = Url::parse(&format!("{API_ROOT}/v1/blog/{user}/post/"))?;
                    {
                        let mut qp = req_url.query_pairs_mut();
                        qp.append_pair("limit", "5");
                        qp.append_pair("comments_limit", "2");
                        qp.append_pair("reply_limit", "1");
                        if only_allowed {
                            qp.append_pair("only_allowed", "true");
                            qp.append_pair("is_only_allowed", "true");
                        }
                        for (k, v) in &query {
                            qp.append_pair(k, v);
                        }
                        if let Some(ref off) = offset {
                            qp.append_pair("offset", off);
                        }
                    }
                    let resp = api_get(ctx, req_url.as_str(), auth.as_deref()).await?;
                    if let Some(posts) = resp.get("data").and_then(Value::as_array) {
                        for p in posts {
                            extract_post_items(p, &user, include_videos, &mut items);
                        }
                    }
                    if resp.pointer("/extra/isLast").and_then(Value::as_bool) == Some(true) {
                        break;
                    }
                    offset = resp
                        .pointer("/extra/offset")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if offset.is_none() {
                        break;
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Media { user, media_type } => {
                let kind = media_type.trim_end_matches('s');
                let mut offset: Option<String> = None;
                let mut items = Vec::new();
                for _ in 0..200 {
                    let mut req_url =
                        Url::parse(&format!("{API_ROOT}/v1/blog/{user}/media_album/"))?;
                    {
                        let mut qp = req_url.query_pairs_mut();
                        qp.append_pair("type", kind);
                        qp.append_pair("limit", "15");
                        qp.append_pair("limit_by", "media");
                        if only_allowed {
                            qp.append_pair("only_allowed", "true");
                            qp.append_pair("is_only_allowed", "true");
                        }
                        if let Some(ref off) = offset {
                            qp.append_pair("offset", off);
                        }
                    }
                    let resp = api_get(ctx, req_url.as_str(), auth.as_deref()).await?;
                    if let Some(mposts) = resp.pointer("/data/mediaPosts").and_then(Value::as_array) {
                        for obj in mposts {
                            if let Some(mut post) = obj.get("post").cloned() {
                                if let Some(media) = obj.get("media").cloned() {
                                    if let Some(map) = post.as_object_mut() {
                                        map.insert("data".into(), media);
                                    }
                                }
                                let start = items.len();
                                extract_post_items(&post, &user, include_videos, &mut items);
                                for item in &mut items[start..] {
                                    item.fields.insert(
                                        "_directory_format".into(),
                                        "{category}/{user[blogUrl]} ({user[id]})/media".into(),
                                    );
                                    item.fields.insert(
                                        "_filename_format".into(),
                                        "{post[id]}_{num}.{extension}".into(),
                                    );
                                }
                            }
                        }
                    }
                    if resp.pointer("/extra/isLast").and_then(Value::as_bool) == Some(true) {
                        break;
                    }
                    offset = resp
                        .pointer("/extra/offset")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if offset.is_none() {
                        break;
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Feed { query } => {
                let mut offset: Option<String> = None;
                let mut items = Vec::new();
                for _ in 0..200 {
                    let mut req_url = Url::parse(&format!("{API_ROOT}/v1/feed/post/"))?;
                    {
                        let mut qp = req_url.query_pairs_mut();
                        qp.append_pair("limit", "5");
                        qp.append_pair("comments_limit", "2");
                        if only_allowed {
                            qp.append_pair("only_allowed", "true");
                        }
                        for (k, v) in &query {
                            qp.append_pair(k, v);
                        }
                        if let Some(ref off) = offset {
                            qp.append_pair("offset", off);
                        }
                    }
                    let resp = api_get(ctx, req_url.as_str(), auth.as_deref()).await?;
                    if let Some(posts) = resp.pointer("/data/posts").and_then(Value::as_array) {
                        for p in posts {
                            extract_post_items(p, "feed", include_videos, &mut items);
                        }
                    }
                    if resp.pointer("/extra/isLast").and_then(Value::as_bool) == Some(true) {
                        break;
                    }
                    offset = resp
                        .pointer("/extra/offset")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if offset.is_none() {
                        break;
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Following => {
                let mut offset = 0u64;
                let mut queue = Vec::new();
                for _ in 0..50 {
                    let resp = api_get(
                        ctx,
                        &format!("{API_ROOT}/v1/user/subscriptions?limit=30&with_follow=true&offset={offset}"),
                        auth.as_deref(),
                    )
                    .await?;
                    let Some(arr) = resp.get("data").and_then(Value::as_array) else {
                        break;
                    };
                    for sub in arr {
                        if let Some(burl) = sub.pointer("/blog/blogUrl").and_then(Value::as_str) {
                            queue.push(format!("{SITE_ROOT}/{burl}"));
                        }
                    }
                    let total = resp.get("total").and_then(Value::as_u64).unwrap_or(0);
                    offset += 30;
                    if offset > total || arr.is_empty() {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::DirectMessages { dialog_id } => {
                let dlg = api_get(
                    ctx,
                    &format!("{API_ROOT}/v1/dialog/{dialog_id}"),
                    auth.as_deref(),
                )
                .await?;
                let mut items = Vec::new();
                if let Some(msgs) = dlg.pointer("/messages/data").and_then(Value::as_array) {
                    for msg in msgs.iter().rev() {
                        extract_post_items(msg, &dialog_id, include_videos, &mut items);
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
        "{category}/{user[blogUrl]} ({user[id]})/{post[date]:%Y-%m-%d} {post[int_id]}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>02} {file[id]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{file[id]}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_boosty_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://boosty.to/alice/posts/0123-abcd").unwrap()),
            Some(Mode::Post { user, id }) if user == "alice" && id == "0123-abcd"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://boosty.to/alice/media/all").unwrap()),
            Some(Mode::Media { user, media_type }) if user == "alice" && media_type == "all"
        ));
    }

    #[test]
    fn extracts_images_and_signed_query() {
        let post = json!({
            "id": "p1",
            "hasAccess": true,
            "signedQuery": "?auth=tok",
            "isMigrated": false,
            "user": { "blogUrl": "alice" },
            "data": [{ "type": "image", "id": "img1", "url": "https://images.boosty.to/a.png" }]
        });
        let mut items = Vec::new();
        extract_post_items(&post, "alice", true, &mut items);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://images.boosty.to/a.png?auth=tok&is_migrated=false");
    }
}
