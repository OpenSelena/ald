use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

enum Mode {
    Status { username: String, id: String },
    User { username: String },
    Search { query: String },
}

pub struct TwitterExtractor;

fn is_x_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("twitter.com")
            | Some("www.twitter.com")
            | Some("x.com")
            | Some("www.x.com")
            | Some("mobile.twitter.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_x_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        [user, "status", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Status {
            username: (*user).to_string(),
            id: (*id).to_string(),
        }),
        ["i", "status", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Status {
            username: String::new(),
            id: (*id).to_string(),
        }),
        ["search"] => Some(Mode::Search {
            query: url
                .query_pairs()
                .find(|(k, _)| k == "q")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default(),
        }),
        [user]
            if !matches!(
                *user,
                "home" | "explore" | "notifications" | "messages" | "bookmarks" | "i"
                    | "search" | "settings"
            ) =>
        {
            Some(Mode::User { username: (*user).to_string() })
        }
        _ => None,
    }
}

fn photo_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#"https://pbs\.twimg\.com/media/[A-Za-z0-9_\-]+"#).unwrap())
}

fn video_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#"https://video\.twimg\.com/[^"'\s]+\.mp4"#).unwrap())
}

/// Scrape media URLs from a timeline/search page's initial embedded data.
/// This covers the first page of results; full pagination requires the
/// GraphQL API (not implemented).
async fn scrape_timeline(ctx: &Ctx<'_>, page_url: &str, user_label: &str) -> Vec<MediaItem> {
    let Ok(html) = ctx.client.get_text(page_url, &[]).await else {
        return Vec::new();
    };
    let html = html.replace("\\/", "/");
    let mut seen = std::collections::HashSet::new();
    let mut urls: Vec<String> = Vec::new();
    for cap in photo_re().captures_iter(&html) {
        let url = format!("{}?name=orig", &cap[0]);
        if seen.insert(url.clone()) {
            urls.push(url);
        }
    }
    for cap in video_re().captures_iter(&html) {
        let url = cap[0].split('?').next().unwrap_or(&cap[0]).to_string();
        if seen.insert(url.clone()) {
            urls.push(url);
        }
    }
    let mut items = Vec::new();
    for (index, media_url) in urls.iter().take(500).enumerate() {
        let stem = media_url
            .split('?')
            .next()
            .unwrap_or(media_url)
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| format!("media{}", index + 1));
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "twitter".into());
        fields.insert("id".into(), stem.clone());
        fields.insert("user".into(), user_label.to_string());
        fields.insert("username".into(), user_label.to_string());
        fields.insert("num".into(), (index + 1).to_string());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(media_url).unwrap_or_else(|| "jpg".into()),
        );
        items.push(MediaItem {
            url: media_url.clone(),
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

const WEB_BEARER: &str = "AAAAAAAAAAAAAAAAAAAAANRILgAAAAAANR-WzUxiJikw1-2L14B0ZHIThfKQ%3D1Zv7ttfq8cRvsRcUbupnSASxhcaKj3eGiqJDeF2GbxuMa7kyTQ6k";

fn graphql_features() -> String {
    serde_json::json!({
        "rweb_video_screen_enabled": false,
        "payments_enabled": false,
        "rweb_tipjar_consumption_enabled": true,
        "verified_phone_label_enabled": false,
        "creator_subscriptions_tweet_previews_api_enabled": true,
        "responsive_web_graphql_timeline_navigation_enabled": true,
        "responsive_web_graphql_skip_user_profile_image_extension_enabled": false,
        "premium_content_api_read_enabled": false,
        "communities_web_enable_tweet_community_results_fetch": true,
        "c9s_tweet_anatomy_moderator_badge_enabled": true,
        "responsive_web_edit_tweet_api_enabled": true,
        "graphql_is_translatable_rweb_tweet_is_translatable_enabled": true,
        "view_counts_everywhere_api_enabled": true,
        "longform_notetweets_consumption_enabled": true,
        "responsive_web_twitter_article_tweet_consumption_enabled": true,
        "tweet_awards_web_tipping_enabled": false,
        "longform_notetweets_rich_text_read_enabled": true,
        "longform_notetweets_inline_media_regular_media_enabled": true,
        "rweb_limit_line_reader_enabled": true,
        "highlights_tweets_tab_ui_enabled": true,
        "responsive_web_home_timeline_navigation_enabled": true,
        "freedom_of_speech_not_reach_footer_page_enabled": false,
        "articles_preview_enabled": true,
        "graphql_timeline_v2_bookmark_timeline": true,
        "responsive_web_enhance_cards_enabled": false
    })
    .to_string()
}

fn extract_query_id_from(text: &str, operation: &str) -> Option<String> {
    let normalized = text.replace("\\\"", "\"");
    let patterns = [
        format!("queryId:\""),
        format!("operationName:\"{operation}\""),
    ];
    let _ = &patterns;
    let direct = regex::Regex::new(&format!(
        r#"queryId:"([^"]+)",operationName:"{operation}""#
    ))
    .ok()
    .and_then(|re| re.captures(&normalized).map(|c| c[1].to_string()));
    if direct.is_some() {
        return direct;
    }
    let reversed = regex::Regex::new(&format!(
        r#"operationName:"{operation}",queryId:"([^"]+)""#
    ))
    .ok()?;
    reversed.captures(&normalized).map(|c| c[1].to_string())
}

async fn find_query_id(ctx: &Ctx<'_>, html: &str, operation: &str) -> Option<String> {
    if let Some(qid) = extract_query_id_from(html, operation) {
        return Some(qid);
    }
    static SRC_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = SRC_RE.get_or_init(|| regex::Regex::new(r#"src="([^"]+\.js)""#).unwrap());
    let mut tried = 0usize;
    for cap in re.captures_iter(html) {
        if tried >= 8 {
            break;
        }
        tried += 1;
        let src = &cap[1];
        let absolute = if let Some(rest) = src.strip_prefix("//") {
            format!("https://{rest}")
        } else if src.starts_with("http") {
            src.to_string()
        } else {
            format!("https://x.com{src}")
        };
        if let Ok(bundle) = ctx.client.get_text(&absolute, &[]).await {
            if let Some(qid) = extract_query_id_from(&bundle, operation) {
                return Some(qid);
            }
        }
    }
    None
}

fn unwrap_tweet<'a>(result: &'a Value) -> &'a Value {
    result.get("tweet").unwrap_or(result)
}

fn gql_media_urls(result: &Value) -> Vec<String> {
    let result = unwrap_tweet(result);
    let Some(media_list) = result
        .pointer("/legacy/extended_entities/media")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut urls = Vec::new();
    for media in media_list {
        let mtype = media.get("type").and_then(Value::as_str).unwrap_or("");
        if mtype == "video" || mtype == "animated_gif" {
            if let Some(best) = best_video_variant(media) {
                urls.push(best);
                continue;
            }
        }
        if let Some(url) = media.get("media_url_https").and_then(Value::as_str) {
            urls.push(format!("{url}?name=orig"));
        }
    }
    urls
}

fn parse_timeline(data: &Value, user_label: &str) -> (Vec<MediaItem>, Option<String>) {
    let instructions = data
        .pointer("/data/user/result/timeline_v2/timeline/instructions")
        .or_else(|| data.pointer("/data/search_by_raw_query/search_timeline/timeline/instructions"))
        .and_then(Value::as_array);
    let Some(instructions) = instructions else {
        return (Vec::new(), None);
    };
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    for instruction in instructions {
        if instruction.get("type").and_then(Value::as_str) != Some("TimelineAddEntries") {
            continue;
        }
        let Some(entries) = instruction.get("entries").and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            let entry_id = entry.get("entryId").and_then(Value::as_str).unwrap_or("");
            if entry_id.starts_with("cursor-bottom") {
                if let Some(value) = entry.pointer("/content/value").and_then(Value::as_str) {
                    cursor = Some(value.to_string());
                }
                continue;
            }
            if !entry_id.starts_with("tweet-") {
                continue;
            }
            let Some(result) = entry.pointer("/content/itemContent/tweet_results/result") else {
                continue;
            };
            let result = unwrap_tweet(result);
            let legacy = result.get("legacy");
            let tweet_id = legacy
                .and_then(|l| l.get("id_str"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if tweet_id.is_empty() {
                continue;
            }
            let screen_name = result
                .pointer("/core/user_results/result/legacy/screen_name")
                .and_then(Value::as_str)
                .unwrap_or(user_label)
                .to_string();
            let created = legacy
                .and_then(|l| l.get("created_at"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let text = legacy
                .and_then(|l| l.get("full_text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            for (index, media_url) in gql_media_urls(result).iter().enumerate() {
                let stem = media_url
                    .split('?')
                    .next()
                    .unwrap_or(media_url)
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .unwrap_or_else(|| tweet_id.clone());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "twitter".into());
                fields.insert("id".into(), tweet_id.clone());
                fields.insert("tweet_id".into(), tweet_id.clone());
                fields.insert("user".into(), screen_name.clone());
                fields.insert("username".into(), screen_name.clone());
                fields.insert("date".into(), created.clone());
                fields.insert("created_at".into(), created.clone());
                fields.insert("text".into(), text.clone());
                fields.insert("num".into(), (index + 1).to_string());
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(media_url).unwrap_or_else(|| "jpg".into()),
                );
                items.push(MediaItem {
                    url: media_url.clone(),
                    fields,
                    referer: Some(format!("https://x.com/{screen_name}/status/{tweet_id}")),
                });
            }
        }
    }
    (items, cursor)
}

async fn graphql_paginate(
    ctx: &Ctx<'_>,
    operation: &str,
    base_variables: Value,
    user_label: &str,
    referer: &str,
    page_html: &str,
) -> Result<Vec<MediaItem>> {
    let query_id = find_query_id(ctx, page_html, operation)
        .await
        .ok_or_else(|| anyhow::anyhow!("{operation} queryId not found"))?;
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    let features = graphql_features();
    for _page in 0..20 {
        let mut variables = base_variables.clone();
        if let Some(cursor) = &cursor {
            variables["cursor"] = Value::String(cursor.clone());
        }
        let variables_text = variables.to_string();
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("variables", &variables_text)
            .append_pair("features", &features)
            .finish();
        let endpoint =
            format!("https://twitter.com/i/api/graphql/{query_id}/{operation}?{query}");
        let bearer = format!("Bearer {WEB_BEARER}");
        let mut headers: Vec<(&str, &str)> = vec![
            ("Authorization", bearer.as_str()),
            ("Referer", referer),
            ("Accept", "application/json"),
        ];
        let csrf;
        if let Some(ct0) = ctx.client.cookie_value("https://twitter.com", "ct0") {
            csrf = ct0;
            headers.push(("X-CSRF-Token", csrf.as_str()));
        }
        let data = ctx.client.get_json(&endpoint, &headers).await?;
        let (mut page_items, next_cursor) = parse_timeline(&data, user_label);
        items.append(&mut page_items);
        match next_cursor {
            Some(next) if Some(&next) != cursor.as_ref() && !next.is_empty() => {
                cursor = Some(next);
            }
            _ => break,
        }
        if items.len() >= 10_000 {
            break;
        }
    }
    Ok(items)
}

async fn graphql_user_timeline(ctx: &Ctx<'_>, username: &str) -> Result<Vec<MediaItem>> {
    let page_url = format!("https://x.com/{username}");
    let html = ctx.client.get_text(&page_url, &[]).await?;
    static REST_ID_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = REST_ID_RE.get_or_init(|| regex::Regex::new(r#""rest_id":"(\d+)""#).unwrap());
    let user_id = re
        .captures(&html)
        .map(|cap| cap[1].to_string())
        .ok_or_else(|| anyhow::anyhow!("user id not found for {username}"))?;
    let variables = serde_json::json!({"userId": user_id, "count": 100});
    graphql_paginate(ctx, "UserMedia", variables, username, &page_url, &html).await
}

async fn graphql_search_timeline(ctx: &Ctx<'_>, query: &str) -> Result<Vec<MediaItem>> {
    let encoded = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
    let page_url = format!("https://x.com/search?q={encoded}");
    let html = ctx.client.get_text(&page_url, &[]).await?;
    let variables = serde_json::json!({
        "rawQuery": query,
        "count": 100,
        "querySource": "typed_query",
        "product": "Latest"
    });
    graphql_paginate(ctx, "SearchTimeline", variables, "search", &page_url, &html).await
}

fn media_urls(tweet: &Value) -> Vec<String> {
    let mut urls = Vec::new();
    let entities = tweet
        .pointer("/extended_entities/media")
        .or_else(|| tweet.pointer("/entities/media"))
        .and_then(Value::as_array);
    if let Some(list) = entities {
        for media in list {
            let mtype = media.get("type").and_then(Value::as_str).unwrap_or("");
            if mtype == "video" || mtype == "animated_gif" {
                if let Some(best) = best_video_variant(media) {
                    urls.push(best);
                    continue;
                }
            }
            if let Some(url) = media.get("media_url_https").and_then(Value::as_str) {
                urls.push(format!("{url}?name=orig"));
            }
        }
    }
    urls
}

fn best_video_variant(media: &Value) -> Option<String> {
    let variants = media
        .pointer("/video_info/variants")
        .and_then(Value::as_array)?;
    let mut best: Option<(i64, String)> = None;
    for variant in variants {
        let Some(url) = variant.get("url").and_then(Value::as_str) else {
            continue;
        };
        if !url.contains(".mp4") {
            continue;
        }
        let bitrate = variant.get("bitrate").and_then(Value::as_i64).unwrap_or(0);
        if best.as_ref().map(|(b, _)| bitrate > *b).unwrap_or(true) {
            best = Some((bitrate, url.to_string()));
        }
    }
    best.map(|(_, url)| url)
}

#[async_trait]
impl Extractor for TwitterExtractor {
    fn name(&self) -> &'static str {
        "Twitter / X (single tweets)"
    }

    fn category(&self) -> &'static str {
        "twitter"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported twitter URL"))?;
        match &mode {
            Mode::User { username } => {
                let items = match graphql_user_timeline(ctx, username).await {
                    Ok(items) if !items.is_empty() => items,
                    _ => {
                        scrape_timeline(ctx, &format!("https://x.com/{username}"), username)
                            .await
                    }
                };
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Search { query } => {
                let items = match graphql_search_timeline(ctx, query).await {
                    Ok(items) if !items.is_empty() => items,
                    _ => {
                        let encoded = url::form_urlencoded::byte_serialize(query.as_bytes())
                            .collect::<String>();
                        scrape_timeline(
                            ctx,
                            &format!("https://x.com/search?q={encoded}&src=typed_query"),
                            "search",
                        )
                        .await
                    }
                };
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Status { .. } => {}
        }
        let (username, id) = match mode {
            Mode::Status { username, id } => (username, id),
            _ => unreachable!(),
        };
        let endpoint = format!(
            "https://cdn.syndication.twimg.com/tweet-result?id={id}&lang=en&token=ald"
        );
        let tweet = ctx.client.get_json(&endpoint, &[]).await?;
        let urls = media_urls(&tweet);
        let screen_name = tweet
            .pointer("/user/screen_name")
            .and_then(Value::as_str)
            .unwrap_or(&username)
            .to_string();
        let created = tweet.get("created_at").and_then(Value::as_str).unwrap_or("").to_string();
        let text = tweet.get("text").and_then(Value::as_str).unwrap_or("").to_string();

        let mut items = Vec::new();
        for (index, media_url) in urls.iter().enumerate() {
            let stem = media_url
                .split('?')
                .next()
                .unwrap_or(media_url)
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| id.clone());
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "twitter".into());
            fields.insert("id".into(), id.clone());
            fields.insert("tweet_id".into(), id.clone());
            fields.insert("user".into(), screen_name.clone());
            fields.insert("username".into(), screen_name.clone());
            fields.insert("date".into(), created.clone());
            fields.insert("created_at".into(), created.clone());
            fields.insert("text".into(), text.clone());
            fields.insert("num".into(), (index + 1).to_string());
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(media_url).unwrap_or_else(|| "jpg".into()),
            );
            items.push(MediaItem {
                url: media_url.clone(),
                fields,
                referer: Some(url.to_string()),
            });
        }
        Ok(Extraction { items, queue: Vec::new() })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_status_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://x.com/alice/status/12345").unwrap()),
            Some(Mode::Status { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://twitter.com/bob/status/999/photo/1").unwrap()),
            Some(Mode::Status { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://x.com/alice").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://x.com/search?q=wolf").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(parse_mode(&Url::parse("https://x.com/home").unwrap()).is_none());
    }

    #[test]
    fn extracts_media_and_best_video() {
        let tweet = json!({
            "extended_entities": {"media": [
                {"type": "photo", "media_url_https": "https://pbs.twimg.com/media/AAA.jpg"},
                {"type": "video", "media_url_https": "https://pbs.twimg.com/media/BBB.jpg",
                 "video_info": {"variants": [
                     {"url": "https://video.twimg.com/low.mp4", "bitrate": 200000},
                     {"url": "https://video.twimg.com/high.mp4", "bitrate": 2000000}
                 ]}}
            ]}
        });
        let urls = media_urls(&tweet);
        assert_eq!(urls.len(), 2);
        assert_eq!(urls[0], "https://pbs.twimg.com/media/AAA.jpg?name=orig");
        assert_eq!(urls[1], "https://video.twimg.com/high.mp4");
    }

    #[test]
    fn finds_query_ids_in_bundles() {
        let bundle = r#"{"queryId":"abc123XYZ","operationName":"UserMedia"}"#;
        assert_eq!(extract_query_id_from(bundle, "UserMedia").as_deref(), Some("abc123XYZ"));
        let reversed = r#"operationName:"SearchTimeline",queryId:"q9w8e7""#;
        assert_eq!(extract_query_id_from(reversed, "SearchTimeline").as_deref(), Some("q9w8e7"));
        assert!(extract_query_id_from("nothing here", "UserMedia").is_none());
    }

    #[test]
    fn parses_graphql_timeline() {
        let data = json!({
            "data": {
                "user": {
                    "result": {
                        "timeline_v2": {
                            "timeline": {
                                "instructions": [
                                    {
                                        "type": "TimelineAddEntries",
                                        "entries": [
                                            {
                                                "entryId": "tweet-111",
                                                "content": {
                                                    "itemContent": {
                                                        "tweet_results": {
                                                            "result": {
                                                                "__typename": "Tweet",
                                                                "legacy": {
                                                                    "id_str": "111",
                                                                    "created_at": "Wed Dec 16 00:00:00 +0000 2026",
                                                                    "full_text": "hello wolf",
                                                                    "extended_entities": {
                                                                        "media": [
                                                                            {
                                                                                "type": "photo",
                                                                                "media_url_https": "https://pbs.twimg.com/media/XYZ.jpg"
                                                                            }
                                                                        ]
                                                                    }
                                                                },
                                                                "core": {
                                                                    "user_results": {
                                                                        "result": {
                                                                            "legacy": {
                                                                                "screen_name": "alice"
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            },
                                            {
                                                "entryId": "cursor-bottom-999",
                                                "content": {"value": "CURSOR123"}
                                            }
                                        ]
                                    }
                                ]
                            }
                        }
                    }
                }
            }
        });
        let (items, cursor) = parse_timeline(&data, "alice");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://pbs.twimg.com/media/XYZ.jpg?name=orig");
        assert_eq!(items[0].fields.get("user").map(String::as_str), Some("alice"));
        assert_eq!(items[0].fields.get("text").map(String::as_str), Some("hello wolf"));
        assert_eq!(cursor.as_deref(), Some("CURSOR123"));
    }
}
