use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{between, extension_from_url, Ctx, Extraction, Extractor, MediaItem};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UserTimelineKind {
    Media,
    Tweets,
    WithReplies,
    Likes,
    Highlights,
}

enum Mode {
    Status { username: String, id: String },
    Quotes { id: String },
    User { username: String, kind: UserTimelineKind },
    Search { query: String },
    Hashtag { tag: String },
    Home { following: bool },
    Notifications,
    Bookmarks,
    List { id: String },
    ListMembers { id: String },
    Community { id: String },
    Communities,
    Event { id: String },
    Info { username: String },
    Avatar { username: String },
    Background { username: String },
    Followers { username: String },
    Following { username: String },
    DirectImage { id: String, fmt: String },
}

pub struct TwitterExtractor;

fn is_x_host(url: &Url) -> bool {
    let host = url
        .host_str()
        .map(|h| h.to_ascii_lowercase())
        .unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let host = host.strip_prefix("mobile.").unwrap_or(host);
    matches!(
        host,
        "twitter.com" | "x.com" | "fxtwitter.com" | "vxtwitter.com" | "fixupx.com" | "fixvx.com"
    )
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn is_reserved_user(s: &str) -> bool {
    matches!(
        s,
        "home" | "explore" | "notifications" | "messages" | "bookmarks" | "i"
            | "search" | "settings" | "hashtag" | "intent"
    )
}

fn is_pbs_twimg(url: &Url) -> bool {
    url.host_str()
        .map(|h| h.eq_ignore_ascii_case("pbs.twimg.com"))
        .unwrap_or(false)
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if is_pbs_twimg(url) {
        let segments: Vec<&str> = url
            .path_segments()?
            .filter(|s| !s.is_empty())
            .collect();
        if let ["media", raw_id] = segments.as_slice() {
            if let Some((_, fmt)) = url.query_pairs().find(|(k, _)| k == "format") {
                if !raw_id.is_empty() && !fmt.is_empty() {
                    return Some(Mode::DirectImage {
                        id: (*raw_id).to_string(),
                        fmt: fmt.into_owned(),
                    });
                }
            }
            if let Some((stem, ext)) = raw_id.rsplit_once('.') {
                if !stem.is_empty() && !ext.is_empty() {
                    return Some(Mode::DirectImage {
                        id: stem.to_string(),
                        fmt: ext.to_string(),
                    });
                }
            }
        }
        return None;
    }
    if !is_x_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["home"] | ["home", "for-you"] | ["home", "for_you"] => {
            Some(Mode::Home { following: false })
        }
        ["home", "following"] => Some(Mode::Home { following: true }),
        ["notifications", ..] | ["i", "timeline", ..] => Some(Mode::Notifications),
        ["i", "bookmarks", ..] => Some(Mode::Bookmarks),
        ["i", "lists", id] if is_digits(id) => Some(Mode::List {
            id: (*id).to_string(),
        }),
        ["i", "lists", id, "members"] if is_digits(id) => Some(Mode::ListMembers {
            id: (*id).to_string(),
        }),
        ["i", "communities", id, ..] if is_digits(id) => Some(Mode::Community {
            id: (*id).to_string(),
        }),
        [user, "communities"] if *user == "i" || !is_reserved_user(user) => {
            Some(Mode::Communities)
        }
        ["i", "events", id, ..] if is_digits(id) => Some(Mode::Event {
            id: (*id).to_string(),
        }),
        ["i", "user", id] if is_digits(id) => Some(Mode::User {
            username: format!("id:{id}"),
            kind: UserTimelineKind::Media,
        }),
        ["i", "user", id, "info"] if is_digits(id) => Some(Mode::Info {
            username: format!("id:{id}"),
        }),
        ["intent", "user"] => url
            .query_pairs()
            .find(|(k, _)| k == "user_id")
            .map(|(_, id)| Mode::User {
                username: format!("id:{id}"),
                kind: UserTimelineKind::Media,
            }),
        ["hashtag", tag, ..] => Some(Mode::Hashtag {
            tag: (*tag).to_string(),
        }),
        [_user, "status", id, "quotes", ..] if is_digits(id) => Some(Mode::Quotes {
            id: (*id).to_string(),
        }),
        [user, "status", id, ..] if is_digits(id) => Some(Mode::Status {
            username: if *user == "i" { String::new() } else { (*user).to_string() },
            id: (*id).to_string(),
        }),
        ["i", "status", id, ..] if is_digits(id) => Some(Mode::Status {
            username: String::new(),
            id: (*id).to_string(),
        }),
        ["i", "web", "status", id, "quotes", ..] if is_digits(id) => Some(Mode::Quotes {
            id: (*id).to_string(),
        }),
        ["i", "web", "status", id, ..] if is_digits(id) => Some(Mode::Status {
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
        [user, "timeline"] | [user, "tweets"] if !is_reserved_user(user) => Some(Mode::User {
            username: (*user).to_string(),
            kind: UserTimelineKind::Tweets,
        }),
        [user, "with_replies"] if !is_reserved_user(user) => Some(Mode::User {
            username: (*user).to_string(),
            kind: UserTimelineKind::WithReplies,
        }),
        [user, "media"] if !is_reserved_user(user) => Some(Mode::User {
            username: (*user).to_string(),
            kind: UserTimelineKind::Media,
        }),
        [user, "likes"] if !is_reserved_user(user) => Some(Mode::User {
            username: (*user).to_string(),
            kind: UserTimelineKind::Likes,
        }),
        [user, "highlights"] if !is_reserved_user(user) => Some(Mode::User {
            username: (*user).to_string(),
            kind: UserTimelineKind::Highlights,
        }),
        [user, "info"] if !is_reserved_user(user) => Some(Mode::Info {
            username: (*user).to_string(),
        }),
        [user, "photo"] if !is_reserved_user(user) => Some(Mode::Avatar {
            username: (*user).to_string(),
        }),
        [user, "header_photo"] if !is_reserved_user(user) => Some(Mode::Background {
            username: (*user).to_string(),
        }),
        [user, "followers"] | [user, "verified_followers"] if !is_reserved_user(user) => {
            Some(Mode::Followers {
                username: (*user).to_string(),
            })
        }
        [user, "following"] if !is_reserved_user(user) => Some(Mode::Following {
            username: (*user).to_string(),
        }),
        [user] if !is_reserved_user(user) => Some(Mode::User {
            username: (*user).to_string(),
            kind: UserTimelineKind::Media,
        }),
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

const WEB_BEARER: &str = "AAAAAAAAAAAAAAAAAAAAANRILgAAAAAAnNwIzUejRCOuH5E6I8xnZz4puTs%3D1Zv7ttfk8LF81IUq16cHjhLTvJu4FA33AGWWjCpTnA";

fn graphql_features_value() -> Value {
    serde_json::json!({
        "rweb_video_screen_enabled": false,
        "payments_enabled": false,
        "rweb_xchat_enabled": false,
        "profile_label_improvements_pcf_label_in_post_enabled": true,
        "rweb_tipjar_consumption_enabled": true,
        "verified_phone_label_enabled": false,
        "creator_subscriptions_tweet_preview_api_enabled": true,
        "responsive_web_graphql_timeline_navigation_enabled": true,
        "responsive_web_graphql_skip_user_profile_image_extensions_enabled": false,
        "premium_content_api_read_enabled": false,
        "communities_web_enable_tweet_community_results_fetch": true,
        "c9s_tweet_anatomy_moderator_badge_enabled": true,
        "responsive_web_grok_analyze_button_fetch_trends_enabled": false,
        "responsive_web_grok_analyze_post_followups_enabled": true,
        "responsive_web_jetfuel_frame": true,
        "responsive_web_grok_share_attachment_enabled": true,
        "articles_preview_enabled": true,
        "responsive_web_edit_tweet_api_enabled": true,
        "graphql_is_translatable_rweb_tweet_is_translatable_enabled": true,
        "view_counts_everywhere_api_enabled": true,
        "longform_notetweets_consumption_enabled": true,
        "responsive_web_twitter_article_tweet_consumption_enabled": true,
        "tweet_awards_web_tipping_enabled": false,
        "responsive_web_grok_show_grok_translated_post": false,
        "responsive_web_grok_analysis_button_from_backend": true,
        "creator_subscriptions_quote_tweet_preview_enabled": false,
        "freedom_of_speech_not_reach_fetch_enabled": true,
        "standardized_nudges_misinfo": true,
        "tweet_with_visibility_results_prefer_gql_limited_actions_policy_enabled": true,
        "longform_notetweets_rich_text_read_enabled": true,
        "longform_notetweets_inline_media_enabled": true,
        "responsive_web_grok_image_annotation_enabled": true,
        "responsive_web_grok_imagine_annotation_enabled": true,
        "responsive_web_grok_community_note_auto_translation_is_enabled": false,
        "responsive_web_enhance_cards_enabled": false
    })
}

fn graphql_features() -> String {
    graphql_features_value().to_string()
}

fn tweet_result_features() -> String {
    let mut features = graphql_features_value();
    if let Some(obj) = features.as_object_mut() {
        obj.remove("rweb_video_screen_enabled");
    }
    features.to_string()
}

fn generate_twitter_token(len: usize) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    const HEX: &[u8] = b"0123456789abcdef";
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut state = nanos ^ COUNTER.fetch_add(0x9e3779b97f4a7c15, Ordering::Relaxed);
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push(HEX[(state as usize) % HEX.len()] as char);
    }
    out
}

fn twitter_cookie_value(ctx: &Ctx<'_>, name: &str) -> Option<String> {
    ctx.client
        .cookie_value("https://twitter.com", name)
        .or_else(|| ctx.client.cookie_value("https://x.com", name))
        .filter(|value| !value.is_empty())
}

fn ensure_twitter_csrf(ctx: &Ctx<'_>) -> String {
    if let Some(ct0) = twitter_cookie_value(ctx, "ct0") {
        return ct0;
    }
    let token = generate_twitter_token(32);
    ctx.client
        .set_cookie("https://twitter.com", &format!("ct0={token}"));
    token
}

fn header_refs(headers: &[(String, String)]) -> Vec<(&str, &str)> {
    headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

struct TwitterAuth {
    csrf: String,
    guest: Option<String>,
    authenticated: bool,
}

fn map_twitter_error(err: anyhow::Error) -> anyhow::Error {
    let message = format!("{err:#}");
    let lower = message.to_ascii_lowercase();
    if lower.contains("401")
        || lower.contains("403")
        || lower.contains("404")
        || lower.contains("unauthorized")
        || lower.contains("could not authenticate")
        || lower.contains("login required")
        || lower.contains("authentication")
    {
        anyhow::anyhow!(
            "twitter authentication required: pass --cookies-from-browser or --cookies with auth_token/ct0 ({message})"
        )
    } else {
        err
    }
}

fn check_twitter_errors(data: &Value) -> Result<()> {
    if let Some(errors) = data.get("errors").and_then(Value::as_array) {
        if errors.is_empty() {
            return Ok(());
        }
        let messages: Vec<&str> = errors
            .iter()
            .filter_map(|error| error.get("message").and_then(Value::as_str))
            .collect();
        let joined = messages.join("; ");
        let lower = joined.to_ascii_lowercase();
        if lower.contains("temporarily locked") {
            return Err(anyhow::anyhow!(
                "twitter authentication required: account temporarily locked ({joined})"
            ));
        }
        if lower.contains("could not authenticate")
            || lower.contains("login required")
            || lower.contains("authorization")
            || lower.contains("unauthorized")
        {
            return Err(anyhow::anyhow!(
                "twitter authentication required: {joined} (pass --cookies-from-browser or --cookies with auth_token/ct0)"
            ));
        }
        if !joined.is_empty() {
            return Err(anyhow::anyhow!("twitter API error: {joined}"));
        }
    }
    Ok(())
}

async fn twitter_auth(ctx: &Ctx<'_>) -> Result<TwitterAuth> {
    let csrf = ensure_twitter_csrf(ctx);
    let authenticated = twitter_cookie_value(ctx, "auth_token").is_some();
    if authenticated {
        return Ok(TwitterAuth {
            csrf,
            guest: None,
            authenticated: true,
        });
    }
    if let Some(guest) = twitter_cookie_value(ctx, "gt") {
        return Ok(TwitterAuth {
            csrf,
            guest: Some(guest),
            authenticated: false,
        });
    }
    let bearer = format!("Bearer {WEB_BEARER}");
    let headers = [
        ("Accept", "*/*"),
        ("Referer", "https://x.com/"),
        ("content-type", "application/json"),
        ("x-csrf-token", csrf.as_str()),
        ("x-twitter-client-language", "en"),
        ("x-twitter-active-user", "yes"),
        ("Sec-Fetch-Dest", "empty"),
        ("Sec-Fetch-Mode", "cors"),
        ("Sec-Fetch-Site", "same-origin"),
        ("authorization", bearer.as_str()),
    ];
    let data = ctx
        .client
        .post_json(
            "https://api.x.com/1.1/guest/activate.json",
            &serde_json::json!({}),
            &headers,
        )
        .await
        .map_err(map_twitter_error)?;
    check_twitter_errors(&data)?;
    let guest = data
        .get("guest_token")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("twitter guest token activation failed: {data}"))?
        .to_string();
    ctx.client
        .set_cookie("https://twitter.com", &format!("gt={guest}"));
    Ok(TwitterAuth {
        csrf,
        guest: Some(guest),
        authenticated: false,
    })
}

fn twitter_headers(auth: &TwitterAuth, referer: &str) -> Vec<(String, String)> {
    let bearer = format!("Bearer {WEB_BEARER}");
    let mut headers: Vec<(String, String)> = vec![
        ("Accept".into(), "*/*".into()),
        ("Referer".into(), referer.into()),
        ("content-type".into(), "application/json".into()),
        ("x-csrf-token".into(), auth.csrf.clone()),
        ("x-twitter-client-language".into(), "en".into()),
        ("x-twitter-active-user".into(), "yes".into()),
        ("Sec-Fetch-Dest".into(), "empty".into()),
        ("Sec-Fetch-Mode".into(), "cors".into()),
        ("Sec-Fetch-Site".into(), "same-origin".into()),
        ("authorization".into(), bearer),
    ];
    if auth.authenticated {
        headers.push(("x-twitter-auth-type".into(), "OAuth2Session".into()));
    } else if let Some(guest) = &auth.guest {
        headers.push(("x-guest-token".into(), guest.clone()));
    }
    headers
}

fn extract_query_id_from(text: &str, operation: &str) -> Option<String> {
    let normalized = text.replace("\\\"", "\"").replace("\\u002F", "/");
    let direct = regex::Regex::new(&format!(
        r#""?queryId"?\s*:\s*"([^"]+)".{{0,200}}?"?operationName"?\s*:\s*"{operation}""#
    ))
    .ok()
    .and_then(|re| re.captures(&normalized).map(|c| c[1].to_string()));
    if direct.is_some() {
        return direct;
    }
    let reversed = regex::Regex::new(&format!(
        r#""?operationName"?\s*:\s*"{operation}".{{0,200}}?"?queryId"?\s*:\s*"([^"]+)""#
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
    for cap in re.captures_iter(html).take(8) {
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
    default_query_id(operation).map(str::to_string)
}

fn default_query_id(operation: &str) -> Option<&'static str> {
    match operation {
        "UserTweets" => Some("E8Wq-_jFSaU7hxVcuOPR9g"),
        "UserTweetsAndReplies" => Some("-O3QOHrVn1aOm_cF5wyTCQ"),
        "UserHighlightsTweets" => Some("gmHw9geMTncZ7jeLLUUNOw"),
        "UserMedia" => Some("jCRhbOzdgOHp6u9H4g2tEg"),
        "Likes" => Some("TGEKkJG_meudeaFcqaxM-Q"),
        "Bookmarks" => Some("pLtjrO4ubNh996M_Cubwsg"),
        "SearchTimeline" => Some("4fpceYZ6-YQCx_JSl_Cn_A"),
        "CommunityTweetsTimeline" => Some("Nyt-88UX4-pPCImZNUl9RQ"),
        "CommunityMediaTimeline" => Some("ZniZ7AAK_VVu1xtSx1V-gQ"),
        "CommunitiesMainPageTimeline" => Some("p048a9n3hTPppQyK7FQTFw"),
        "HomeTimeline" => Some("DXmgQYmIft1oLP6vMkJixw"),
        "HomeLatestTimeline" => Some("SFxmNKWfN9ySJcXG_tjX8g"),
        "ListLatestTweetsTimeline" => Some("06JtmwM8k_1cthpFZITVVA"),
        "ListMembers" => Some("naea_MSad4pOb-D6_oVv_g"),
        "Followers" => Some("i6PPdIMm1MO7CpAqjau7sw"),
        "Following" => Some("SaWqzw0TFAWMx1nXWjXoaQ"),
        "UserByRestId" => Some("8r5oa_2vD0WkhIAOkY4TTA"),
        "UserByScreenName" => Some("ck5KkZ8t5cOmoLssopN99Q"),
        "TweetResultByRestId" => Some("qxWQxcMLiTPcavz9Qy5hwQ"),
        "TweetDetail" => Some("iFEr5AcP121Og4wx9Yqo3w"),
        _ => None,
    }
}

fn unwrap_tweet(result: &Value) -> &Value {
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

fn timeline_instructions(data: &Value) -> Option<&Vec<Value>> {
    for ptr in [
        "/data/user/result/timeline_v2/timeline/instructions",
        "/data/user/result/timeline/timeline/instructions",
        "/data/search_by_raw_query/search_timeline/timeline/instructions",
        "/data/bookmark_timeline_v2/timeline/instructions",
        "/data/list/tweets_timeline/timeline/instructions",
        "/data/list/members_timeline/timeline/instructions",
        "/data/home/home_timeline_urt/instructions",
        "/data/communityResults/result/community_media_timeline/timeline/instructions",
        "/data/communityResults/result/ranked_community_timeline/timeline/instructions",
        "/data/viewer/communities_timeline/timeline/instructions",
    ] {
        if let Some(arr) = data.pointer(ptr).and_then(Value::as_array) {
            return Some(arr);
        }
    }
    None
}

fn twitpic_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#"https?(://twitpic\.com/([A-Za-z0-9_]+))"#).unwrap())
}

fn collect_twitpic_urls(tweet: &Value, text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let entities = tweet
        .pointer("/entities/urls")
        .or_else(|| tweet.pointer("/legacy/entities/urls"))
        .and_then(Value::as_array);
    if let Some(arr) = entities {
        for entry in arr {
            let raw = entry
                .get("expanded_url")
                .or_else(|| entry.get("url"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if raw.contains("//twitpic.com/") && !raw.contains("/photos/") {
                let normalized = if let Some(rest) = raw.strip_prefix("http:") {
                    format!("https:{rest}")
                } else {
                    raw.to_string()
                };
                if seen.insert(normalized.clone()) {
                    urls.push(normalized);
                }
            }
        }
    }
    for cap in twitpic_re().captures_iter(text) {
        if &cap[2] != "photos" {
            let normalized = format!("https{}", &cap[1]);
            if seen.insert(normalized.clone()) {
                urls.push(normalized);
            }
        }
    }
    urls
}

fn parse_twitpic_image(html: &str) -> Option<String> {
    let img = between(html, r#"name="twitter:image" value=""#, "\"");
    if !img.is_empty() {
        return Some(img.to_string());
    }
    let fallback = between(html, r#"name="twitter:image" content=""#, "\"");
    if !fallback.is_empty() {
        return Some(fallback.to_string());
    }
    None
}

async fn append_twitpic_items(
    ctx: &Ctx<'_>,
    twitpic_urls: &[String],
    base_fields: &BTreeMap<String, String>,
    referer: &str,
    start_num: usize,
    items: &mut Vec<MediaItem>,
) {
    for (offset, tp_url) in twitpic_urls.iter().enumerate() {
        let Ok(html) = ctx.client.get_text(tp_url, &[]).await else {
            continue;
        };
        let Some(media_url) = parse_twitpic_image(&html) else {
            continue;
        };
        let stem = media_url
            .split('?')
            .next()
            .unwrap_or(&media_url)
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(s, _)| s.to_string())
            .unwrap_or_else(|| format!("twitpic_{}", start_num + offset));
        let mut fields = base_fields.clone();
        fields.insert("num".into(), (start_num + offset).to_string());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
        );
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }
}

struct TwitpicBatchItem {
    urls: Vec<String>,
    fields: BTreeMap<String, String>,
    referer: String,
    start_num: usize,
}

fn push_tweet_result_inner(
    result: &Value,
    user_label: &str,
    items: &mut Vec<MediaItem>,
    twitpic_batches: &mut Vec<TwitpicBatchItem>,
) {
    let result = unwrap_tweet(result);
    let legacy = result.get("legacy");
    let tweet_id = legacy
        .and_then(|l| l.get("id_str"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if tweet_id.is_empty() {
        return;
    }
    let screen_name = result
        .pointer("/core/user_results/result/legacy/screen_name")
        .or_else(|| result.pointer("/core/user_results/result/core/screen_name"))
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
    let media = gql_media_urls(result);
    let referer = format!("https://x.com/{screen_name}/status/{tweet_id}");
    for (index, media_url) in media.iter().enumerate() {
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
            referer: Some(referer.clone()),
        });
    }
    let tp_urls = collect_twitpic_urls(result, &text);
    if !tp_urls.is_empty() {
        let mut base = BTreeMap::new();
        base.insert("category".into(), "twitter".into());
        base.insert("id".into(), tweet_id.clone());
        base.insert("tweet_id".into(), tweet_id);
        base.insert("user".into(), screen_name.clone());
        base.insert("username".into(), screen_name);
        base.insert("date".into(), created.clone());
        base.insert("created_at".into(), created);
        base.insert("text".into(), text);
        twitpic_batches.push(TwitpicBatchItem {
            urls: tp_urls,
            fields: base,
            referer,
            start_num: media.len() + 1,
        });
    }
}

fn parse_timeline_with_twitpic(
    data: &Value,
    user_label: &str,
) -> (Vec<MediaItem>, Option<String>, Vec<TwitpicBatchItem>) {
    let Some(instructions) = timeline_instructions(data) else {
        return (Vec::new(), None, Vec::new());
    };
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    let mut twitpic_batches = Vec::new();
    for instruction in instructions {
        if let Some(entries) = instruction.get("entries").and_then(Value::as_array) {
            for entry in entries {
                let entry_id = entry.get("entryId").and_then(Value::as_str).unwrap_or("");
                if entry_id.starts_with("cursor-bottom") {
                    if let Some(value) = entry.pointer("/content/value").and_then(Value::as_str) {
                        cursor = Some(value.to_string());
                    }
                    continue;
                }
                if let Some(result) = entry.pointer("/content/itemContent/tweet_results/result") {
                    push_tweet_result_inner(result, user_label, &mut items, &mut twitpic_batches);
                } else if let Some(sub_items) = entry.pointer("/content/items").and_then(Value::as_array) {
                    for sub in sub_items {
                        if let Some(result) = sub.pointer("/item/itemContent/tweet_results/result") {
                            push_tweet_result_inner(
                                result,
                                user_label,
                                &mut items,
                                &mut twitpic_batches,
                            );
                        }
                    }
                }
            }
        }
        if let Some(module_items) = instruction.get("moduleItems").and_then(Value::as_array) {
            for sub in module_items {
                if let Some(result) = sub.pointer("/item/itemContent/tweet_results/result") {
                    push_tweet_result_inner(result, user_label, &mut items, &mut twitpic_batches);
                }
            }
        }
    }
    (items, cursor, twitpic_batches)
}

fn parse_user_entries(data: &Value) -> (Vec<String>, Option<String>) {
    let Some(instructions) = timeline_instructions(data) else {
        return (Vec::new(), None);
    };
    let mut users = Vec::new();
    let mut cursor: Option<String> = None;
    for instruction in instructions {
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
            if let Some(screen_name) = entry
                .pointer("/content/itemContent/user_results/result/legacy/screen_name")
                .or_else(|| entry.pointer("/content/itemContent/user_results/result/core/screen_name"))
                .and_then(Value::as_str)
            {
                let target = format!("https://x.com/{screen_name}");
                if !users.contains(&target) {
                    users.push(target);
                }
            }
        }
    }
    (users, cursor)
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
    let auth = twitter_auth(ctx).await?;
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
        let endpoint = format!("https://x.com/i/api/graphql/{query_id}/{operation}?{query}");
        let headers = twitter_headers(&auth, referer);
        let refs = header_refs(&headers);
        let data = ctx
            .client
            .get_json(&endpoint, &refs)
            .await
            .map_err(map_twitter_error)?;
        check_twitter_errors(&data)?;
        let (mut page_items, next_cursor, tp_batches) =
            parse_timeline_with_twitpic(&data, user_label);
        items.append(&mut page_items);
        if ctx.config.extractor_bool("twitter", "twitpic", false) {
            for batch in tp_batches {
                append_twitpic_items(
                    ctx,
                    &batch.urls,
                    &batch.fields,
                    &batch.referer,
                    batch.start_num,
                    &mut items,
                )
                .await;
            }
        }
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

async fn graphql_user_timeline(
    ctx: &Ctx<'_>,
    username: &str,
    kind: UserTimelineKind,
) -> Result<Vec<MediaItem>> {
    let page_url = if let Some(rest_id) = username.strip_prefix("id:") {
        format!("https://x.com/i/user/{rest_id}")
    } else {
        format!("https://x.com/{username}")
    };
    let html = ctx.client.get_text(&page_url, &[]).await.unwrap_or_default();
    let user_id = if let Some(rest_id) = username.strip_prefix("id:") {
        rest_id.to_string()
    } else {
        static REST_ID_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = REST_ID_RE.get_or_init(|| regex::Regex::new(r#""rest_id":"(\d+)""#).unwrap());
        if let Some(cap) = re.captures(&html) {
            cap[1].to_string()
        } else {
            let user_obj = fetch_user_object(ctx, username).await?;
            user_obj
                .get("rest_id")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("user id not found for {username}"))?
                .to_string()
        }
    };
    let operation = match kind {
        UserTimelineKind::Media => "UserMedia",
        UserTimelineKind::Tweets => "UserTweets",
        UserTimelineKind::WithReplies => "UserTweetsAndReplies",
        UserTimelineKind::Likes => "Likes",
        UserTimelineKind::Highlights => "UserHighlightsTweets",
    };
    let variables = serde_json::json!({
        "userId": user_id,
        "count": 50,
        "includePromotedContent": false,
        "withVoice": true,
    });
    graphql_paginate(ctx, operation, variables, username, &page_url, &html).await
}

async fn fetch_user_object(ctx: &Ctx<'_>, username: &str) -> Result<Value> {
    let auth = twitter_auth(ctx).await?;
    let (operation, variables) = if let Some(rest_id) = username.strip_prefix("id:") {
        ("UserByRestId", serde_json::json!({ "userId": rest_id }))
    } else {
        (
            "UserByScreenName",
            serde_json::json!({ "screen_name": username, "withGrokTranslatedBio": false }),
        )
    };
    let query_id = default_query_id(operation).unwrap_or("ck5KkZ8t5cOmoLssopN99Q");
    let query = {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        serializer
            .append_pair("variables", &variables.to_string())
            .append_pair("features", &graphql_features());
        if operation == "UserByScreenName" {
            serializer.append_pair(
                "fieldToggles",
                &serde_json::json!({ "withAuxiliaryUserLabels": true }).to_string(),
            );
        }
        serializer.finish()
    };
    let endpoint = format!("https://x.com/i/api/graphql/{query_id}/{operation}?{query}");
    let headers = twitter_headers(&auth, "https://x.com/");
    let refs = header_refs(&headers);
    let data = ctx
        .client
        .get_json(&endpoint, &refs)
        .await
        .map_err(map_twitter_error)?;
    check_twitter_errors(&data)?;
    data.pointer("/data/user/result")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("twitter user {username} not found"))
}

async fn graphql_paginate_users(
    ctx: &Ctx<'_>,
    operation: &str,
    base_variables: Value,
    referer: &str,
) -> Result<Vec<String>> {
    let query_id = default_query_id(operation)
        .ok_or_else(|| anyhow::anyhow!("{operation} queryId not found"))?;
    let auth = twitter_auth(ctx).await?;
    let mut users = Vec::new();
    let mut cursor: Option<String> = None;
    let features = graphql_features();

    for _ in 0..50 {
        let mut variables = base_variables.clone();
        if let Some(c) = &cursor {
            variables["cursor"] = Value::String(c.clone());
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("variables", &variables.to_string())
            .append_pair("features", &features)
            .finish();
        let endpoint = format!("https://x.com/i/api/graphql/{query_id}/{operation}?{query}");
        let headers = twitter_headers(&auth, referer);
        let refs = header_refs(&headers);
        let data = ctx
            .client
            .get_json(&endpoint, &refs)
            .await
            .map_err(map_twitter_error)?;
        check_twitter_errors(&data)?;
        let (batch, next_cursor) = parse_user_entries(&data);
        for u in batch {
            if !users.contains(&u) {
                users.push(u);
            }
        }
        match next_cursor {
            Some(next) if Some(&next) != cursor.as_ref() && !next.is_empty() => cursor = Some(next),
            _ => break,
        }
    }
    Ok(users)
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

#[cfg(test)]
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

async fn fetch_tweet_result(ctx: &Ctx<'_>, tweet_id: &str) -> Result<Value> {
    let auth = twitter_auth(ctx).await?;
    let variables = serde_json::json!({
        "tweetId": tweet_id,
        "withCommunity": false,
        "includePromotedContent": false,
        "withVoice": false,
    });
    let field_toggles = serde_json::json!({
        "withArticleRichContentState": true,
        "withArticlePlainText": false,
        "withGrokAnalyze": false,
        "withDisallowedReplyControls": false,
    });
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("variables", &variables.to_string())
        .append_pair("features", &tweet_result_features())
        .append_pair("fieldToggles", &field_toggles.to_string())
        .finish();
    let query_id = default_query_id("TweetResultByRestId").unwrap_or("qxWQxcMLiTPcavz9Qy5hwQ");
    let endpoint =
        format!("https://x.com/i/api/graphql/{query_id}/TweetResultByRestId?{query}");
    let headers = twitter_headers(&auth, "https://x.com/");
    let refs = header_refs(&headers);
    let data = ctx
        .client
        .get_json(&endpoint, &refs)
        .await
        .map_err(map_twitter_error)?;
    check_twitter_errors(&data)?;
    let result = data
        .pointer("/data/tweetResult/result")
        .ok_or_else(|| anyhow::anyhow!("twitter tweet {tweet_id}: missing tweetResult"))?;
    let result = result.get("tweet").unwrap_or(result);
    if result.get("__typename").and_then(Value::as_str) == Some("TweetUnavailable") {
        let reason = result.get("reason").and_then(Value::as_str).unwrap_or("");
        return match reason {
            "NsfwViewerHasNoStatedAge" | "NsfwLoggedOut" => Err(anyhow::anyhow!(
                "twitter authentication required: NSFW Tweet ({reason}); pass --cookies-from-browser or --cookies with auth_token/ct0"
            )),
            "Protected" => Err(anyhow::anyhow!(
                "twitter authentication required: Protected Tweet; pass --cookies-from-browser or --cookies with auth_token/ct0"
            )),
            _ => Err(anyhow::anyhow!("twitter tweet unavailable ({reason})")),
        };
    }
    Ok(result.clone())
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
            Mode::User { username, kind } => {
                let mut graphql_err = None;
                let items = match graphql_user_timeline(ctx, username, *kind).await {
                    Ok(items) if !items.is_empty() => items,
                    Ok(_) => Vec::new(),
                    Err(err) => {
                        graphql_err = Some(err);
                        Vec::new()
                    }
                };
                let items = if !items.is_empty() {
                    items
                } else {
                    let page_url = match kind {
                        UserTimelineKind::Tweets => format!("https://x.com/{username}"),
                        UserTimelineKind::WithReplies => {
                            format!("https://x.com/{username}/with_replies")
                        }
                        UserTimelineKind::Likes => format!("https://x.com/{username}/likes"),
                        UserTimelineKind::Highlights => {
                            format!("https://x.com/{username}/highlights")
                        }
                        UserTimelineKind::Media => format!("https://x.com/{username}/media"),
                    };
                    scrape_timeline(ctx, &page_url, username).await
                };
                if items.is_empty() {
                    if let Some(err) = graphql_err {
                        return Err(err);
                    }
                    return Err(anyhow::anyhow!(
                        "twitter user timeline @{username} returned no items (check auth-token / --cookies-from-browser)"
                    ));
                }
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Search { query } => {
                let mut graphql_err = None;
                let items = match graphql_search_timeline(ctx, query).await {
                    Ok(items) if !items.is_empty() => items,
                    Ok(_) => Vec::new(),
                    Err(err) => {
                        graphql_err = Some(err);
                        Vec::new()
                    }
                };
                let items = if !items.is_empty() {
                    items
                } else {
                    let encoded = url::form_urlencoded::byte_serialize(query.as_bytes())
                        .collect::<String>();
                    scrape_timeline(
                        ctx,
                        &format!("https://x.com/search?q={encoded}&src=typed_query"),
                        "search",
                    )
                    .await
                };
                if items.is_empty() {
                    if let Some(err) = graphql_err {
                        return Err(err);
                    }
                    return Err(anyhow::anyhow!(
                        "twitter search {query:?} returned no items (check auth-token / --cookies-from-browser)"
                    ));
                }
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Hashtag { tag } => {
                let items = graphql_search_timeline(ctx, &format!("#{tag}")).await?;
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Quotes { id } => {
                let q = format!("quoted_tweet_id:{id}");
                let items = graphql_search_timeline(ctx, &q).await?;
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Home { following } => {
                let op = if *following { "HomeTimeline" } else { "HomeLatestTimeline" };
                let items = graphql_paginate(
                    ctx,
                    op,
                    serde_json::json!({ "count": 50, "includePromotedContent": false }),
                    "home",
                    "https://x.com/home",
                    "",
                )
                .await?;
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Notifications => {
                let auth = twitter_auth(ctx).await?;
                let headers = twitter_headers(&auth, "https://x.com/notifications");
                let refs = header_refs(&headers);
                let data = ctx
                    .client
                    .get_json(
                        "https://x.com/i/api/2/notifications/device_follow.json?count=50",
                        &refs,
                    )
                    .await
                    .map_err(map_twitter_error)?;
                check_twitter_errors(&data)?;
                let mut queue = Vec::new();
                if let Some(tweets) = data.pointer("/globalObjects/tweets").and_then(Value::as_object) {
                    for tid in tweets.keys() {
                        queue.push(format!("https://x.com/i/status/{tid}"));
                    }
                }
                return Ok(Extraction { items: Vec::new(), queue });
            }
            Mode::Bookmarks => {
                let items = graphql_paginate(
                    ctx,
                    "Bookmarks",
                    serde_json::json!({ "count": 50, "includePromotedContent": false }),
                    "bookmarks",
                    "https://x.com/i/bookmarks",
                    "",
                )
                .await?;
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::List { id } => {
                let items = graphql_paginate(
                    ctx,
                    "ListLatestTweetsTimeline",
                    serde_json::json!({ "listId": id, "count": 50 }),
                    id,
                    &format!("https://x.com/i/lists/{id}"),
                    "",
                )
                .await?;
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::ListMembers { id } => {
                let queue = graphql_paginate_users(
                    ctx,
                    "ListMembers",
                    serde_json::json!({ "listId": id, "count": 50 }),
                    &format!("https://x.com/i/lists/{id}/members"),
                )
                .await?;
                return Ok(Extraction { items: Vec::new(), queue });
            }
            Mode::Community { id } => {
                let items = graphql_paginate(
                    ctx,
                    "CommunityMediaTimeline",
                    serde_json::json!({ "communityId": id, "count": 50, "withCommunity": true }),
                    id,
                    &format!("https://x.com/i/communities/{id}"),
                    "",
                )
                .await?;
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Communities => {
                let items = graphql_paginate(
                    ctx,
                    "CommunitiesMainPageTimeline",
                    serde_json::json!({ "count": 50, "withCommunity": true }),
                    "communities",
                    "https://x.com/i/communities",
                    "",
                )
                .await?;
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Event { id } => {
                let auth = twitter_auth(ctx).await?;
                let referer = format!("https://x.com/i/events/{id}");
                let headers = twitter_headers(&auth, &referer);
                let refs = header_refs(&headers);
                let data = ctx
                    .client
                    .get_json(
                        &format!("https://x.com/i/api/2/live_event/timeline/{id}.json?count=50"),
                        &refs,
                    )
                    .await
                    .map_err(map_twitter_error)?;
                check_twitter_errors(&data)?;
                let mut queue = Vec::new();
                if let Some(tweets) = data.pointer("/globalObjects/tweets").and_then(Value::as_object) {
                    for tid in tweets.keys() {
                        queue.push(format!("https://x.com/i/status/{tid}"));
                    }
                }
                return Ok(Extraction { items: Vec::new(), queue });
            }
            Mode::Followers { username } => {
                let user_obj = fetch_user_object(ctx, username).await?;
                let user_id = user_obj
                    .get("rest_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("user id not found for {username}"))?;
                let queue = graphql_paginate_users(
                    ctx,
                    "Followers",
                    serde_json::json!({ "userId": user_id, "count": 100, "includePromotedContent": false, "withGrokTranslatedBio": false }),
                    &format!("https://x.com/{username}/followers"),
                )
                .await?;
                return Ok(Extraction { items: Vec::new(), queue });
            }
            Mode::Following { username } => {
                let user_obj = fetch_user_object(ctx, username).await?;
                let user_id = user_obj
                    .get("rest_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("user id not found for {username}"))?;
                let queue = graphql_paginate_users(
                    ctx,
                    "Following",
                    serde_json::json!({ "userId": user_id, "count": 100, "includePromotedContent": false, "withGrokTranslatedBio": false }),
                    &format!("https://x.com/{username}/following"),
                )
                .await?;
                return Ok(Extraction { items: Vec::new(), queue });
            }
            Mode::Info { username } => {
                let _ = fetch_user_object(ctx, username).await?;
                return Ok(Extraction::default());
            }
            Mode::Avatar { username } => {
                let user_obj = fetch_user_object(ctx, username).await?;
                let screen_name = user_obj
                    .pointer("/legacy/screen_name")
                    .and_then(Value::as_str)
                    .unwrap_or(username)
                    .to_string();
                let raw_url = user_obj
                    .pointer("/avatar/image_url")
                    .or_else(|| user_obj.pointer("/legacy/profile_image_url_https"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if raw_url.is_empty() || raw_url.ends_with("/default_profile_normal.png") {
                    return Ok(Extraction::default());
                }
                let media_url = raw_url.replace("_normal.", ".");
                let id_part = media_url.rsplit('/').nth(1).unwrap_or("avatar").to_string();
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "twitter".into());
                fields.insert("id".into(), id_part);
                fields.insert("user".into(), screen_name.clone());
                fields.insert("username".into(), screen_name);
                fields.insert("num".into(), "1".into());
                fields.insert("filename".into(), "avatar".into());
                fields.insert(
                    "extension".into(),
                    extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
                );
                return Ok(Extraction {
                    items: vec![MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(url.to_string()),
                    }],
                    queue: Vec::new(),
                });
            }
            Mode::Background { username } => {
                let user_obj = fetch_user_object(ctx, username).await?;
                let screen_name = user_obj
                    .pointer("/legacy/screen_name")
                    .and_then(Value::as_str)
                    .unwrap_or(username)
                    .to_string();
                let Some(banner_url) = user_obj
                    .pointer("/legacy/profile_banner_url")
                    .and_then(Value::as_str)
                else {
                    return Ok(Extraction::default());
                };
                let ts = banner_url.rsplit('/').next().unwrap_or("banner");
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "twitter".into());
                fields.insert("id".into(), ts.to_string());
                fields.insert("user".into(), screen_name.clone());
                fields.insert("username".into(), screen_name);
                fields.insert("num".into(), "1".into());
                fields.insert("filename".into(), format!("background_{ts}"));
                fields.insert(
                    "extension".into(),
                    extension_from_url(banner_url).unwrap_or_else(|| "jpg".into()),
                );
                return Ok(Extraction {
                    items: vec![MediaItem {
                        url: banner_url.to_string(),
                        fields,
                        referer: Some(url.to_string()),
                    }],
                    queue: Vec::new(),
                });
            }
            Mode::DirectImage { id, fmt } => {
                return Ok(Extraction {
                    items: vec![direct_image_item(id, fmt)],
                    queue: Vec::new(),
                });
            }
            Mode::Status { .. } => {}
        }
        let (username, id) = match mode {
            Mode::Status { username, id } => (username, id),
            _ => unreachable!(),
        };
        let tweet = fetch_tweet_result(ctx, &id).await?;
        let mut items = Vec::new();
        let mut twitpic_batches = Vec::new();
        push_tweet_result_inner(&tweet, &username, &mut items, &mut twitpic_batches);
        if ctx.config.extractor_bool("twitter", "twitpic", false) {
            for batch in twitpic_batches {
                append_twitpic_items(
                    ctx,
                    &batch.urls,
                    &batch.fields,
                    &batch.referer,
                    batch.start_num,
                    &mut items,
                )
                .await;
            }
        }
        if !ctx.config.extractor_bool("twitter", "text-tweets", false) && items.is_empty() {
            let has_text = tweet
                .pointer("/legacy/full_text")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty());
            if has_text {
                return Err(anyhow::anyhow!(
                    "twitter tweet {id}: no downloadable media found"
                ));
            }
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

fn direct_image_item(id: &str, fmt: &str) -> MediaItem {
    let base = format!("https://pbs.twimg.com/media/{id}?format={fmt}&name=");
    let fallbacks = ["4096x4096", "large", "medium", "small"]
        .into_iter()
        .map(|sz| format!("{base}{sz}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "twitter".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("num".into(), "1".into());
    fields.insert("filename".into(), id.to_string());
    fields.insert("extension".into(), fmt.to_string());
    fields.insert("_fallback".into(), fallbacks);
    MediaItem {
        url: format!("{base}orig"),
        fields,
        referer: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use crate::config::RuntimeConfig;
    use crate::http::{Client, HttpOptions, ReplayResponse, ReplayTransport};
    use clap::Parser;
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
        assert!(matches!(
            parse_mode(&Url::parse("https://x.com/home").unwrap()),
            Some(Mode::Home { following: false })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://x.com/alice/with_replies").unwrap()),
            Some(Mode::User { username, kind: UserTimelineKind::WithReplies }) if username == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://x.com/i/lists/12345/members").unwrap()),
            Some(Mode::ListMembers { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://x.com/i/bookmarks").unwrap()),
            Some(Mode::Bookmarks)
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://x.com/alice/photo").unwrap()),
            Some(Mode::Avatar { username }) if username == "alice"
        ));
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
        let (items, cursor, _) = parse_timeline_with_twitpic(&data, "alice");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://pbs.twimg.com/media/XYZ.jpg?name=orig");
        assert_eq!(items[0].fields.get("user").map(String::as_str), Some("alice"));
        assert_eq!(items[0].fields.get("text").map(String::as_str), Some("hello wolf"));
        assert_eq!(cursor.as_deref(), Some("CURSOR123"));
    }

    #[test]
    fn collects_twitpic_links_and_extracts_meta_image() {
        let tweet = json!({
            "entities": {
                "urls": [
                    {"expanded_url": "http://twitpic.com/abc123"},
                    {"expanded_url": "https://twitpic.com/photos/user"}
                ]
            }
        });
        let urls = collect_twitpic_urls(&tweet, "look https://twitpic.com/xyz789!");
        assert_eq!(
            urls,
            vec![
                "https://twitpic.com/abc123".to_string(),
                "https://twitpic.com/xyz789".to_string(),
            ]
        );
        let html = r#"<meta name="twitter:image" value="https://d3j5vwomefv46c.cloudfront.net/photos/large/abc.jpg">"#;
        assert_eq!(
            parse_twitpic_image(html).as_deref(),
            Some("https://d3j5vwomefv46c.cloudfront.net/photos/large/abc.jpg")
        );
    }

    #[test]
    fn parses_pbs_twimg_direct_image() {
        let u1 = Url::parse("https://pbs.twimg.com/media/ABCDE123?format=jpg&name=orig").unwrap();
        assert!(matches!(
            parse_mode(&u1),
            Some(Mode::DirectImage { id, fmt }) if id == "ABCDE123" && fmt == "jpg"
        ));
        let u2 = Url::parse("https://pbs.twimg.com/media/XYZ999.png").unwrap();
        assert!(matches!(
            parse_mode(&u2),
            Some(Mode::DirectImage { id, fmt }) if id == "XYZ999" && fmt == "png"
        ));
        let item = direct_image_item("ABCDE123", "jpg");
        assert_eq!(item.url, "https://pbs.twimg.com/media/ABCDE123?format=jpg&name=orig");
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("jpg"));
        assert!(item.fields.get("_fallback").is_some_and(|f| f.contains("name=4096x4096")));
    }
    fn replay_test_client(transport: ReplayTransport) -> Client {
        Client::with_replay(
            HttpOptions {
                retries: 0,
                ..Default::default()
            },
            transport,
        )
        .expect("replay client")
    }

    fn replay_test_config() -> RuntimeConfig {
        RuntimeConfig::from_cli(&Cli::parse_from([
            "ald",
            "--ignore-config",
            "--no-input",
            "-d",
            "/tmp/ald-twitter-test",
        ]))
        .expect("test configuration")
    }

    fn single_tweet_url(tweet_id: &str) -> String {
        let variables = json!({
            "tweetId": tweet_id,
            "withCommunity": false,
            "includePromotedContent": false,
            "withVoice": false,
        });
        let field_toggles = json!({
            "withArticleRichContentState": true,
            "withArticlePlainText": false,
            "withGrokAnalyze": false,
            "withDisallowedReplyControls": false,
        });
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("variables", &variables.to_string())
            .append_pair("features", &tweet_result_features())
            .append_pair("fieldToggles", &field_toggles.to_string())
            .finish();
        format!(
            "https://x.com/i/api/graphql/qxWQxcMLiTPcavz9Qy5hwQ/TweetResultByRestId?{query}"
        )
    }

    fn tweet_result_fixture(tweet_id: &str, screen_name: &str, media_url: &str) -> Value {
        json!({
            "data": {
                "tweetResult": {
                    "result": {
                        "__typename": "Tweet",
                        "rest_id": tweet_id,
                        "legacy": {
                            "id_str": tweet_id,
                            "created_at": "Wed Dec 16 00:00:00 +0000 2026",
                            "full_text": "hello wolf",
                            "extended_entities": {
                                "media": [{
                                    "type": "photo",
                                    "media_url_https": media_url
                                }]
                            }
                        },
                        "core": {
                            "user_results": {
                                "result": {
                                    "legacy": {"screen_name": screen_name}
                                }
                            }
                        }
                    }
                }
            }
        })
    }

    #[tokio::test]
    async fn guest_graphql_single_tweet_uses_pinned_bearer_and_guest_token() {
        let expected_url = single_tweet_url("12345");
        let mut transport = ReplayTransport::new();
        transport.insert(
            "POST",
            "https://api.x.com/1.1/guest/activate.json",
            ReplayResponse::new(200, json!({"guest_token": "gt-123"}).to_string()),
        );
        transport.insert(
            "GET",
            &expected_url,
            ReplayResponse::new(
                200,
                tweet_result_fixture("12345", "alice", "https://pbs.twimg.com/media/XYZ.jpg")
                    .to_string(),
            ),
        );
        let observed = transport.clone();
        let client = replay_test_client(transport);
        let config = replay_test_config();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let extraction = TwitterExtractor
            .extract(&ctx, Url::parse("https://x.com/alice/status/12345").unwrap())
            .await
            .expect("single tweet extraction");
        assert_eq!(extraction.items.len(), 1);
        assert_eq!(
            extraction.items[0].url,
            "https://pbs.twimg.com/media/XYZ.jpg?name=orig"
        );
        assert_eq!(
            extraction.items[0].fields.get("id").map(String::as_str),
            Some("12345")
        );
        assert_eq!(
            extraction.items[0].fields.get("user").map(String::as_str),
            Some("alice")
        );
        let requests = observed.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method(), "POST");
        assert_eq!(requests[0].url(), "https://api.x.com/1.1/guest/activate.json");
        let expected_auth = format!("Bearer {WEB_BEARER}");
        assert_eq!(
            requests[0].header("authorization"),
            Some(expected_auth.as_str())
        );
        assert!(requests[0].header("x-csrf-token").is_some());
        assert_eq!(requests[1].url(), expected_url);
        assert_eq!(requests[1].header("x-guest-token"), Some("gt-123"));
        assert_eq!(requests[1].header("x-twitter-auth-type"), None);
        assert_eq!(
            requests[1].header("authorization"),
            Some(expected_auth.as_str())
        );
    }

    #[tokio::test]
    async fn authenticated_session_tweet_skips_guest_activation() {
        let expected_url = single_tweet_url("12345");
        let mut transport = ReplayTransport::new();
        transport.insert(
            "GET",
            &expected_url,
            ReplayResponse::new(
                200,
                tweet_result_fixture("12345", "alice", "https://pbs.twimg.com/media/XYZ.jpg")
                    .to_string(),
            ),
        );
        let observed = transport.clone();
        let client = replay_test_client(transport);
        client.set_cookie("https://twitter.com", "auth_token=abc");
        client.set_cookie("https://twitter.com", "ct0=csrf123");
        let config = replay_test_config();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let extraction = TwitterExtractor
            .extract(&ctx, Url::parse("https://x.com/alice/status/12345").unwrap())
            .await
            .expect("session tweet extraction");
        assert_eq!(extraction.items.len(), 1);
        let requests = observed.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("x-twitter-auth-type"), Some("OAuth2Session"));
        assert_eq!(requests[0].header("x-csrf-token"), Some("csrf123"));
        assert_eq!(requests[0].header("x-guest-token"), None);
    }

    #[tokio::test]
    async fn guest_graphql_profile_timeline_extracts_media() {
        let variables = json!({
            "userId": "42",
            "count": 50,
            "includePromotedContent": false,
            "withVoice": true,
        });
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("variables", &variables.to_string())
            .append_pair("features", &graphql_features())
            .finish();
        let expected_url =
            format!("https://x.com/i/api/graphql/jCRhbOzdgOHp6u9H4g2tEg/UserMedia?{query}");
        let timeline = json!({
            "data": {
                "user": {
                    "result": {
                        "timeline_v2": {
                            "timeline": {
                                "instructions": [{
                                    "type": "TimelineAddEntries",
                                    "entries": [{
                                        "entryId": "tweet-123",
                                        "content": {
                                            "itemContent": {
                                                "tweet_results": {
                                                    "result": {
                                                        "__typename": "Tweet",
                                                        "legacy": {
                                                            "id_str": "123",
                                                            "created_at": "Wed Dec 16 00:00:00 +0000 2026",
                                                            "full_text": "profile wolf",
                                                            "extended_entities": {
                                                                "media": [{
                                                                    "type": "photo",
                                                                    "media_url_https": "https://pbs.twimg.com/media/PROFILE.jpg"
                                                                }]
                                                            }
                                                        },
                                                        "core": {
                                                            "user_results": {
                                                                "result": {
                                                                    "legacy": {"screen_name": "alice"}
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }]
                                }]
                            }
                        }
                    }
                }
            }
        });
        let mut transport = ReplayTransport::new();
        transport.insert(
            "GET",
            "https://x.com/alice",
            ReplayResponse::new(200, r#"<html>"rest_id":"42"</html>"#),
        );
        transport.insert(
            "POST",
            "https://api.x.com/1.1/guest/activate.json",
            ReplayResponse::new(200, json!({"guest_token": "gt-profile"}).to_string()),
        );
        transport.insert(
            "GET",
            &expected_url,
            ReplayResponse::new(200, timeline.to_string()),
        );
        let observed = transport.clone();
        let client = replay_test_client(transport);
        let config = replay_test_config();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let extraction = TwitterExtractor
            .extract(&ctx, Url::parse("https://x.com/alice/media").unwrap())
            .await
            .expect("profile timeline extraction");
        assert_eq!(extraction.items.len(), 1);
        assert_eq!(
            extraction.items[0].url,
            "https://pbs.twimg.com/media/PROFILE.jpg?name=orig"
        );
        let requests = observed.requests();
        assert!(requests.iter().any(|request| request.url() == expected_url
            && request.header("x-guest-token") == Some("gt-profile")));
    }

    #[tokio::test]
    async fn twitter_auth_failures_map_to_actionable_errors() {
        let expected_url = single_tweet_url("12345");
        let mut transport = ReplayTransport::new();
        transport.insert(
            "POST",
            "https://api.x.com/1.1/guest/activate.json",
            ReplayResponse::new(200, json!({"guest_token": "gt-123"}).to_string()),
        );
        transport.insert(
            "GET",
            &expected_url,
            ReplayResponse::new(403, r#"{"errors":[{"message":"Could not authenticate you"}]}"#),
        );
        let client = replay_test_client(transport);
        let config = replay_test_config();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let err = TwitterExtractor
            .extract(&ctx, Url::parse("https://x.com/alice/status/12345").unwrap())
            .await
            .expect_err("403 must fail");
        let message = err.to_string();
        assert!(message.contains("authentication required"), "{message}");
        assert!(message.contains("--cookies"), "{message}");
    }

}
