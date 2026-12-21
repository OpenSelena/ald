use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::oauth::REDDIT_DEFAULT_CLIENT_ID;
use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};
use crate::oauth::{oauth2_refresh_bearer, resolve_token_value};

const SORTS: &[&str] = &["hot", "new", "top", "rising", "controversial", "best"];

enum Mode {
    Subreddit { subreddit: String, sort: String },
    SubredditSearch { subreddit: String, query: String },
    User { user: String, sort: String },
    Search { query: String },
    Submission { id: String },
    Redirect { url: String },
    Image { url: String },
}

pub struct RedditExtractor;

fn reddit_limit(ctx: &Ctx<'_>, default: u64) -> String {
    ctx.config
        .extractor_value("reddit", "limit")
        .and_then(Value::as_u64)
        .unwrap_or(default)
        .to_string()
}

fn user_agent() -> String {
    format!("ald/{} (by /u/igect)", env!("CARGO_PKG_VERSION"))
}

fn is_reddit_host(url: &Url) -> bool {
    let host = url
        .host_str()
        .map(|h| h.to_ascii_lowercase())
        .unwrap_or_default();
    host == "reddit.com"
        || host.ends_with(".reddit.com")
        || host == "redd.it"
        || host == "i.redd.it"
        || host == "preview.redd.it"
        || host == "i.reddituploads.com"
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_reddit_host(url) {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<String> = url
        .path_segments()?
        .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
    if matches!(
        host.as_str(),
        "i.redd.it" | "preview.redd.it" | "i.reddituploads.com"
    ) {
        let raw_path = url.path().trim_start_matches('/');
        if raw_path.is_empty() {
            return None;
        }
        let query = if host == "preview.redd.it" {
            String::new()
        } else {
            url.query().map(|q| format!("?{q}")).unwrap_or_default()
        };
        let domain = if host == "preview.redd.it" {
            "i.redd.it"
        } else {
            host.as_str()
        };
        return Some(Mode::Image {
            url: format!("https://{domain}/{raw_path}{query}"),
        });
    }
    if host == "redd.it" {
        return match refs.as_slice() {
            [id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
                Some(Mode::Submission { id: (*id).to_string() })
            }
            _ => None,
        };
    }
    match refs.as_slice() {
        [kind @ ("r" | "u" | "user"), target, "s", share_id]
            if !target.is_empty() && !share_id.is_empty() =>
        {
            let prefix = if *kind == "u" { "user" } else { *kind };
            Some(Mode::Redirect {
                url: format!("https://www.reddit.com/{prefix}/{target}/s/{share_id}"),
            })
        }
        ["r", sub] if !sub.is_empty() => Some(Mode::Subreddit {
            subreddit: sub.to_string(),
            sort: "hot".into(),
        }),
        ["r", sub, third] if SORTS.contains(third) => Some(Mode::Subreddit {
            subreddit: sub.to_string(),
            sort: third.to_string(),
        }),
        ["r", sub, "search"] => Some(Mode::SubredditSearch {
            subreddit: sub.to_string(),
            query: query_param(url, "q").unwrap_or_default(),
        }),
        ["r" | "u" | "user", _, "comments", id, ..] if !id.is_empty() => {
            Some(Mode::Submission { id: id.to_string() })
        }
        ["gallery", id, ..] if !id.is_empty() => {
            Some(Mode::Submission { id: id.to_string() })
        }
        ["comments", id, ..] if !id.is_empty() => {
            Some(Mode::Submission { id: id.to_string() })
        }
        ["user", user] | ["u", user] if !user.is_empty() => Some(Mode::User {
            user: user.to_string(),
            sort: "submitted".into(),
        }),
        ["user", user, sort] | ["u", user, sort] if !user.is_empty() => Some(Mode::User {
            user: user.to_string(),
            sort: sort.to_string(),
        }),
        ["search"] => Some(Mode::Search {
            query: query_param(url, "q").unwrap_or_default(),
        }),
        [sort] if SORTS.contains(sort) => Some(Mode::Subreddit {
            subreddit: String::new(),
            sort: (*sort).to_string(),
        }),
        [] => Some(Mode::Subreddit {
            subreddit: String::new(),
            sort: "hot".into(),
        }),
        _ => None,
    }
}

fn epoch_to_iso(secs: f64) -> String {
    let total = secs as i64;
    let days = total.div_euclid(86400);
    let rem = total.rem_euclid(86400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn unescape(value: &str) -> String {
    value.replace("&amp;", "&").replace("&quot;", "\"")
}

fn base_fields(post: &Value) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let get_str = |key: &str| {
        post.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    fields.insert("category".into(), "reddit".into());
    fields.insert("id".into(), get_str("id"));
    fields.insert("subreddit".into(), get_str("subreddit"));
    fields.insert("author".into(), get_str("author"));
    fields.insert("title".into(), get_str("title"));
    fields.insert("link_title".into(), get_str("title"));
    fields.insert("url".into(), unescape(&get_str("url")));
    fields.insert("permalink".into(), get_str("permalink"));
    let created = post
        .get("created_utc")
        .and_then(Value::as_f64)
        .map(epoch_to_iso)
        .unwrap_or_default();
    fields.insert("created".into(), created.clone());
    fields.insert("date".into(), created);
    fields
}

fn nameext(fields: &mut BTreeMap<String, String>, url: &str, fallback_ext: &str) {
    let stem = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| fields.get("id").cloned().unwrap_or_else(|| "file".into()));
    let ext = extension_from_url(url)
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| fallback_ext.to_string());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
}

fn media_urls_from_entry(entry: &Value) -> Option<String> {
    let source = entry.get("s")?;
    for key in ["u", "gif", "mp4"] {
        if let Some(url) = source.get(key).and_then(Value::as_str) {
            if !url.is_empty() {
                return Some(unescape(url));
            }
        }
    }
    None
}

fn post_media(post: &Value) -> (Vec<String>, Option<String>) {
    let media = post
        .get("crosspost_parent_list")
        .and_then(Value::as_array)
        .and_then(|list| list.last())
        .unwrap_or(post);
    let url = media
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let url = unescape(&url);

    if url.starts_with("https://i.redd.it/") || url.starts_with("https://preview.redd.it/") {
        return (vec![url], None);
    }
    if let Some(gallery) = media.get("gallery_data").and_then(|g| g.get("items")).and_then(Value::as_array) {
        let mut urls = Vec::new();
        if let Some(metadata) = media.get("media_metadata").and_then(Value::as_object) {
            for item in gallery {
                let Some(media_id) = item.get("media_id").and_then(Value::as_str) else {
                    continue;
                };
                if let Some(entry) = metadata.get(media_id) {
                    if let Some(found) = media_urls_from_entry(entry) {
                        urls.push(found);
                    }
                }
            }
        }
        if !urls.is_empty() {
            return (urls, None);
        }
    }
    if let Some(metadata) = media.get("media_metadata").and_then(Value::as_object) {
        let mut urls = Vec::new();
        for entry in metadata.values() {
            if let Some(found) = media_urls_from_entry(entry) {
                urls.push(found);
            }
        }
        if !urls.is_empty() {
            return (urls, None);
        }
    }
    let is_video = media
        .get("is_video")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if is_video {
        if let Some(fallback) = media
            .pointer("/preview/reddit_video_preview/fallback_url")
            .and_then(Value::as_str)
        {
            return (vec![unescape(fallback)], None);
        }
        return (Vec::new(), None);
    }
    let is_self = media.get("is_self").and_then(Value::as_bool).unwrap_or(false);
    if !is_self && !url.is_empty() {
        return (Vec::new(), Some(url));
    }
    (Vec::new(), None)
}

fn posts_from_value(post: &Value, queue: &mut Vec<String>) -> Vec<MediaItem> {
    let mut fields = base_fields(post);
    let (urls, external) = post_media(post);
    if let Some(external) = external {
        queue.push(external);
    }
    let referer = {
        let permalink = fields.get("permalink").cloned().unwrap_or_default();
        if permalink.is_empty() {
            None
        } else {
            Some(format!("https://www.reddit.com{permalink}"))
        }
    };
    let mut items = Vec::new();
    for (index, url) in urls.iter().enumerate() {
        let mut item_fields = fields.clone();
        let num = if urls.len() == 1 { 0 } else { index + 1 };
        item_fields.insert("num".into(), num.to_string());
        nameext(&mut item_fields, url, "bin");
        items.push(MediaItem {
            url: url.clone(),
            fields: item_fields,
            referer: referer.clone(),
        });
    }
    let _ = &mut fields;
    items
}

fn listing_posts(data: &Value) -> Vec<Value> {
    data.pointer("/data/children")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|child| child.get("data").cloned())
                .collect()
        })
        .unwrap_or_default()
}

#[async_trait]
impl Extractor for RedditExtractor {
    fn name(&self) -> &'static str {
        "Reddit"
    }

    fn category(&self) -> &'static str {
        "reddit"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_reddit_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_reddit_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{subreddit}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}{num:? //>02} {title|link_title:[:220]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{filename}"
    }
}

async fn collect_listing(
    ctx: &Ctx<'_>,
    base: &str,
    headers: &[(&str, &str)],
    items: &mut Vec<MediaItem>,
    queue: &mut Vec<String>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
    user_name: Option<&str>,
) -> Result<()> {
    let separator = if base.contains('?') { "&" } else { "?" };
    let mut after: Option<String> = None;
    let limit = reddit_limit(ctx, 100);
    let mut produced = 0usize;
    let mut page_idx = 0u64;
    loop {
        page_idx += 1;
        let mut endpoint = base.to_string();
        if !endpoint.contains("limit=") {
            endpoint.push_str(separator);
            endpoint.push_str(&format!("limit={limit}"));
        }
        if let Some(cursor) = &after {
            endpoint.push_str(separator);
            endpoint.push_str(&format!("after={cursor}"));
        }
        let data = match ctx.client.get_json(&endpoint, headers).await {
            Ok(d) => d,
            Err(err) if tx.is_some() && produced > 0 => {
                eprintln!("[reddit] page {page_idx} failed ({err:#}), keeping {produced} emitted items");
                break;
            }
            Err(err) => return Err(err),
        };
        let posts = listing_posts(&data);
        if posts.is_empty() {
            break;
        }
        let count = posts.len();
        let mut batch = Vec::new();
        for post in &posts {
            let mut parsed = posts_from_value(post, queue);
            if let Some(user) = user_name {
                for item in &mut parsed {
                    let user_json = serde_json::json!({"name": user}).to_string();
                    item.fields.insert("user".into(), user_json);
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/Users/{user[name]}".into(),
                    );
                }
            }
            batch.append(&mut parsed);
        }
        if tx.is_some() {
            let sent = batch.len();
            produced += sent;
            eprintln!("[reddit] fetched page {page_idx} (+{sent} items, {produced} total)");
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
        match data.pointer("/data/after").and_then(Value::as_str) {
            Some(next) if !next.is_empty() => {
                if after.as_deref() == Some(next) {
                    break;
                }
                after = Some(next.to_string());
            }
            _ => break,
        }
        if count < 100 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    Ok(())
}

async fn extract_reddit_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported reddit URL"))?;
        let ua = ctx
            .config
            .extractor_value("reddit", "user-agent")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(user_agent);
        let client_id = ctx
            .config
            .extractor_value("reddit", "client-id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(REDDIT_DEFAULT_CLIENT_ID);
        let refresh_token = resolve_token_value(
            ctx.config,
            "reddit",
            "refresh-token",
            &format!("reddit:refresh-token:#{client_id}"),
        );
        let auth_bearer = if let Some(rt) = refresh_token {
            let cache_key = format!("reddit:bearer:{client_id}");
            if let Some(cached) = ctx.cache_get(&cache_key) {
                Some(cached)
            } else {
                let fresh = oauth2_refresh_bearer(
                    ctx.client,
                    "https://www.reddit.com/api/v1/access_token",
                    client_id,
                    "",
                    &rt,
                    Some(&ua),
                )
                .await?;
                ctx.cache_set(&cache_key, &fresh, Some(3500));
                Some(fresh)
            }
        } else {
            None
        };
        let host_base = if auth_bearer.is_some() {
            "https://oauth.reddit.com"
        } else {
            "https://www.reddit.com"
        };
        let mut headers: Vec<(&str, &str)> =
            vec![("User-Agent", ua.as_str()), ("Accept", "application/json")];
        if let Some(ref bearer) = auth_bearer {
            headers.push(("Authorization", bearer.as_str()));
        }
        let mut items = Vec::new();
        let mut queue = Vec::new();

        match mode {
            Mode::Submission { id } => {
                let endpoint = format!(
                    "{host_base}/comments/{id}.json?limit={}",
                    reddit_limit(ctx, 500)
                );
                let data = ctx.client.get_json(&endpoint, &headers).await?;
                let posts = data
                    .as_array()
                    .and_then(|list| list.first())
                    .map(listing_posts)
                    .unwrap_or_default();
                for post in &posts {
                    items.extend(posts_from_value(post, &mut queue));
                }
            }
            Mode::Subreddit { subreddit, sort } => {
                let base = if subreddit.is_empty() {
                    format!("{host_base}/{sort}.json")
                } else {
                    format!("{host_base}/r/{subreddit}/{sort}.json")
                };
                collect_listing(ctx, &base, &headers, &mut items, &mut queue, tx, None).await?;
            }
            Mode::User { user, sort } => {
                let base = format!("{host_base}/user/{user}/{sort}.json");
                collect_listing(ctx, &base, &headers, &mut items, &mut queue, tx, Some(&user)).await?;
            }
            Mode::SubredditSearch { subreddit, query } => {
                let query_string = Serializer::new(String::new())
                    .append_pair("q", &query)
                    .append_pair("restrict_sr", "1")
                    .append_pair("limit", &reddit_limit(ctx, 100))
                    .finish();
                let base = format!("{host_base}/r/{subreddit}/search.json?{query_string}");
                collect_listing(ctx, &base, &headers, &mut items, &mut queue, tx, None).await?;
            }
            Mode::Search { query } => {
                let query_string = Serializer::new(String::new())
                    .append_pair("q", &query)
                    .append_pair("limit", &reddit_limit(ctx, 100))
                    .finish();
                let base = format!("{host_base}/search.json?{query_string}");
                collect_listing(ctx, &base, &headers, &mut items, &mut queue, tx, None).await?;
            }
            Mode::Redirect { url: share_url } => {
                let loc = match ctx
                    .client
                    .redirect_location(&share_url, &[("User-Agent", ua.as_str())])
                    .await
                {
                    Ok((_, Some(location))) if !location.is_empty() => location,
                    _ => {
                        let (_, final_url) = ctx
                            .client
                            .get_text_final(&share_url, &[("User-Agent", ua.as_str())])
                            .await?;
                        final_url.to_string()
                    }
                };
                queue.push(loc.split('?').next().unwrap_or(&loc).to_string());
            }
            Mode::Image { url: image_url } => {
                let stem = image_url
                    .split(['?', '#'])
                    .next()
                    .unwrap_or(&image_url)
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .unwrap_or_else(|| "image".into());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "reddit".into());
                fields.insert("id".into(), stem.clone());
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&image_url).unwrap_or_else(|| "jpg".into()),
                );
                fields.insert("url".into(), image_url.clone());
                items.push(MediaItem {
                    url: image_url.clone(),
                    fields,
                    referer: None,
                });
            }
        }
        Ok(Extraction { items, queue })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.reddit.com/r/pics/").unwrap()),
            Some(Mode::Subreddit { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.reddit.com/user/spez/submitted").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://old.reddit.com/r/pics/comments/abc123/title/").unwrap()),
            Some(Mode::Submission { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://redd.it/abc123").unwrap()),
            Some(Mode::Submission { id }) if id == "abc123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.reddit.com/r/pics/s/abc456GHIJ").unwrap()),
            Some(Mode::Redirect { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.reddit.com/").unwrap()),
            Some(Mode::Subreddit { subreddit, sort }) if subreddit.is_empty() && sort == "hot"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.reddit.com/top").unwrap()),
            Some(Mode::Subreddit { subreddit, sort }) if subreddit.is_empty() && sort == "top"
        ));
        assert!(matches!(parse_mode(&Url::parse("https://i.redd.it/xyz.jpg").unwrap()), Some(Mode::Image { .. })));
    }

    #[test]
    fn extracts_direct_and_gallery_media() {
        let direct = json!({
            "id": "a1", "subreddit": "pics", "author": "u1", "title": "T",
            "url": "https://i.redd.it/abc.jpg", "permalink": "/r/pics/comments/a1/t/",
            "created_utc": 0.0, "is_self": false, "is_video": false
        });
        let mut queue = Vec::new();
        let items = posts_from_value(&direct, &mut queue);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://i.redd.it/abc.jpg");
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("jpg"));
        assert_eq!(items[0].fields.get("date").map(String::as_str), Some("1970-01-01T00:00:00Z"));

        let gallery = json!({
            "id": "b2", "subreddit": "pics", "author": "u2", "title": "G",
            "url": "https://www.reddit.com/gallery/b2", "permalink": "/r/pics/comments/b2/g/",
            "created_utc": 0.0, "is_self": false, "is_video": false,
            "gallery_data": {"items": [{"media_id": "m1"}, {"media_id": "m2"}]},
            "media_metadata": {
                "m1": {"s": {"u": "https://preview.redd.it/m1.jpg"}},
                "m2": {"s": {"gif": "https://preview.redd.it/m2.gif"}}
            }
        });
        let items = posts_from_value(&gallery, &mut queue);
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].fields.get("num").map(String::as_str), Some("2"));

        let external = json!({
            "id": "c3", "subreddit": "pics", "author": "u3", "title": "E",
            "url": "https://example.org/page", "permalink": "/r/pics/comments/c3/e/",
            "created_utc": 0.0, "is_self": false, "is_video": false
        });
        let items = posts_from_value(&external, &mut queue);
        assert!(items.is_empty());
        assert!(queue.iter().any(|u| u == "https://example.org/page"));
    }
}
