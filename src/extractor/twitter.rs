use anyhow::Result;
use async_trait::async_trait;
use base64::Engine as _;
use sha2::{Digest, Sha256};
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
        fields.insert("tweet_id".into(), stem.clone());
        fields.insert("retweet_id".into(), "0".into());
        fields.insert(
            "user".into(),
            serde_json::json!({"id": "", "name": user_label}).to_string(),
        );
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
    let csrf_setting = ctx
        .config
        .extractor_value("twitter", "csrf")
        .and_then(Value::as_str);
    let use_cookie = matches!(csrf_setting, None | Some("cookies"));
    if use_cookie {
        if let Some(ct0) = twitter_cookie_value(ctx, "ct0") {
            return ct0;
        }
    }
    let token = generate_twitter_token(32);
    ctx.client
        .set_cookie("https://twitter.com", &format!("ct0={token}"));
    token
}

#[derive(Clone)]
struct TwitterOptions {
    replies: String,
    retweets: bool,
    quoted: bool,
    pinned: bool,
    ads: bool,
    unique: bool,
    text_tweets: bool,
    twitpic: bool,
    unavailable: bool,
    videos: String,
    previews: bool,
    size: Vec<String>,
    cards: String,
    cards_blacklist: Vec<String>,
    articles: Vec<String>,
    limit: u64,
    search_results: String,
    search_limit: u64,
    search_stop: u64,
    cursor: Option<String>,
    strategy: Option<String>,
}

impl Default for TwitterOptions {
    fn default() -> Self {
        Self {
            replies: "true".into(),
            retweets: false,
            quoted: false,
            pinned: false,
            ads: false,
            unique: true,
            text_tweets: false,
            twitpic: false,
            unavailable: false,
            videos: "true".into(),
            previews: false,
            size: vec!["orig".into()],
            cards: "false".into(),
            cards_blacklist: Vec::new(),
            articles: vec!["meta".into(), "cover".into(), "media".into()],
            limit: 50,
            search_results: "Latest".into(),
            search_limit: 20,
            search_stop: 3,
            cursor: None,
            strategy: None,
        }
    }
}

fn twitter_string_list(value: &Value) -> Option<Vec<String>> {
    match value {
        Value::String(text) => Some(
            text.split(',')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect(),
        ),
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        ),
        Value::Bool(true) => Some(Vec::new()),
        _ => None,
    }
}

impl TwitterOptions {
    fn from_config(ctx: &Ctx<'_>) -> Self {
        let value = |key: &str| ctx.config.extractor_value("twitter", key);
        let mut options = Self::default();
        if let Some(replies) = value("replies") {
            options.replies = match replies {
                Value::Bool(true) => "true".into(),
                Value::Bool(false) => "false".into(),
                Value::String(text) => text.clone(),
                _ => options.replies,
            };
        }
        if let Some(retweets) = value("retweets") {
            options.retweets = match retweets {
                Value::Bool(flag) => *flag,
                Value::String(text) => !text.is_empty() && text != "false",
                _ => options.retweets,
            };
        }
        options.quoted = value("quoted").and_then(Value::as_bool).unwrap_or(options.quoted);
        options.pinned = value("pinned").and_then(Value::as_bool).unwrap_or(options.pinned);
        options.ads = value("ads").and_then(Value::as_bool).unwrap_or(options.ads);
        options.unique = value("unique").and_then(Value::as_bool).unwrap_or(options.unique);
        options.text_tweets = value("text-tweets").and_then(Value::as_bool).unwrap_or(options.text_tweets);
        options.twitpic = value("twitpic").and_then(Value::as_bool).unwrap_or(options.twitpic);
        options.unavailable = value("unavailable").and_then(Value::as_bool).unwrap_or(options.unavailable);
        if let Some(videos) = value("videos") {
            options.videos = match videos {
                Value::Bool(flag) => flag.to_string(),
                Value::String(text) => text.clone(),
                _ => options.videos,
            };
        }
        options.previews = value("previews").and_then(Value::as_bool).unwrap_or(options.previews);
        if let Some(size) = value("size").and_then(twitter_string_list) {
            if !size.is_empty() {
                options.size = size;
            } else if matches!(value("size"), Some(Value::Bool(true))) {
                options.size = vec!["orig".into()];
            }
        }
        if let Some(cards) = value("cards") {
            options.cards = match cards {
                Value::Bool(flag) => flag.to_string(),
                Value::String(text) => text.clone(),
                _ => options.cards,
            };
        }
        if let Some(blacklist) = value("cards-blacklist").and_then(twitter_string_list) {
            options.cards_blacklist = blacklist;
        }
        if let Some(articles) = value("articles") {
            match articles {
                Value::Bool(true) => {}
                Value::Bool(false) => options.articles.clear(),
                other => {
                    if let Some(list) = twitter_string_list(other) {
                        options.articles = if list.is_empty() {
                            vec!["meta".into(), "cover".into(), "media".into()]
                        } else {
                            list
                        };
                    }
                }
            }
        }
        options.limit = value("limit").and_then(Value::as_u64).unwrap_or(options.limit);
        if let Some(results) = value("search-results").and_then(Value::as_str) {
            options.search_results = match results.to_ascii_lowercase().as_str() {
                "top" => "Top",
                "live" => "Latest",
                "user" => "People",
                "media" => "Media",
                "list" => "Lists",
                _ => results,
            }
            .to_string();
        }
        options.search_limit = value("search-limit").and_then(Value::as_u64).unwrap_or(options.search_limit);
        options.search_stop = value("search-stop")
            .and_then(Value::as_u64)
            .unwrap_or(options.search_stop);
        options.cursor = value("cursor").and_then(|value| match value {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            _ => None,
        });
        options.strategy = value("strategy")
            .and_then(Value::as_str)
            .filter(|text| *text != "auto")
            .map(str::to_string);
        options
    }

    fn allow_tweet(&self, result: &Value) -> bool {
        let legacy = result.get("legacy").unwrap_or(result);
        let is_retweet = legacy.get("retweeted_status_id_str").is_some()
            || result.get("retweeted_status_result").is_some()
            || legacy.get("retweeted_status_result").is_some();
        if is_retweet && !self.retweets {
            return false;
        }
        if legacy.get("quoted_by_id_str").is_some() && !self.quoted {
            return false;
        }
        let is_reply = legacy.get("in_reply_to_user_id_str").is_some()
            || legacy.get("in_reply_to_status_id_str").is_some();
        if is_reply {
            match self.replies.as_str() {
                "false" => return false,
                "self" => {
                    let author_id = result
                        .get("rest_id")
                        .and_then(Value::as_str)
                        .or_else(|| result.pointer("/core/user_results/result/rest_id").and_then(Value::as_str))
                        .or_else(|| legacy.get("user_id_str").and_then(Value::as_str));
                    let reply_id = legacy.get("in_reply_to_user_id_str").and_then(Value::as_str);
                    if author_id.is_some() && reply_id.is_some() && author_id != reply_id {
                        return false;
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn allow_media(&self, media: &Value) -> bool {
        if self.unavailable {
            return true;
        }
        let unavailable = media
            .pointer("/ext_media_availability/status")
            .and_then(Value::as_str)
            == Some("Unavailable");
        !unavailable
    }

    fn cards_enabled(&self) -> bool {
        !matches!(self.cards.as_str(), "" | "false")
    }

    fn article_enabled(&self, part: &str) -> bool {
        self.articles.iter().any(|item| {
            item == part
                || (part == "meta" && item == "metadata")
                || (part == "doc" && item == "document")
        })
    }

    fn adjust_items(&self, items: &mut Vec<MediaItem>) {
        let size = self.size.first().map(String::as_str).unwrap_or("orig");
        let fallbacks = self.size.iter().skip(1).cloned().collect::<Vec<_>>();
        let mut adjusted = Vec::with_capacity(items.len());
        for mut item in items.drain(..) {
            let ext = item.fields.get("extension").cloned().unwrap_or_default();
            let is_video = matches!(ext.as_str(), "mp4" | "m3u8" | "mov" | "webm");
            if is_video {
                if self.videos == "false" || self.videos.is_empty() {
                    continue;
                }
                if self.videos == "ytdl" && !item.url.starts_with("ytdl:") {
                    let status_url = item
                        .fields
                        .get("id")
                        .and_then(|id| item.fields.get("username").map(|user| (id, user)))
                        .map(|(id, user)| format!("https://x.com/{user}/status/{id}"))
                        .unwrap_or_else(|| item.url.clone());
                    item.url = format!("ytdl:{status_url}");
                }
            } else if item.url.contains("pbs.twimg.com/media/") {
                if let Ok(mut parsed) = Url::parse(&item.url) {
                    let pairs: Vec<(String, String)> = parsed
                        .query_pairs()
                        .map(|(key, value)| {
                            if key == "name" {
                                (key.into_owned(), size.to_string())
                            } else {
                                (key.into_owned(), value.into_owned())
                            }
                        })
                        .collect();
                    parsed.query_pairs_mut().clear();
                    for (key, value) in pairs {
                        parsed.query_pairs_mut().append_pair(&key, &value);
                    }
                    if !item.url.contains("name=") {
                        parsed.query_pairs_mut().append_pair("name", size);
                    }
                    if !fallbacks.is_empty() {
                        let fallback_urls: Vec<String> = fallbacks
                            .iter()
                            .map(|fallback| {
                                let mut url = parsed.clone();
                                let pairs: Vec<(String, String)> = url
                                    .query_pairs()
                                    .map(|(key, value)| {
                                        if key == "name" {
                                            (key.into_owned(), fallback.clone())
                                        } else {
                                            (key.into_owned(), value.into_owned())
                                        }
                                    })
                                    .collect();
                                url.query_pairs_mut().clear();
                                for (key, value) in pairs {
                                    url.query_pairs_mut().append_pair(&key, &value);
                                }
                                url.to_string()
                            })
                            .collect();
                        item.fields.insert(
                            "_fallback".into(),
                            serde_json::to_string(&fallback_urls).unwrap_or_default(),
                        );
                    }
                    item.url = parsed.to_string();
                }
            }
            adjusted.push(item);
        }
        *items = adjusted;
    }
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


#[derive(Clone)]
struct ClientTransaction {
    key_bytes: Vec<u8>,
    animation_key: String,
}

impl ClientTransaction {
    async fn load(ctx: &Ctx<'_>, homepage_html: Option<&str>) -> Option<Self> {
        if let Some(cached) = ctx.cache_get("twitter:client-transaction") {
            if let Some((b64, anim)) = cached.split_once('|') {
                if let Ok(key_bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                    if !key_bytes.is_empty() && !anim.is_empty() {
                        return Some(Self {
                            key_bytes,
                            animation_key: anim.to_string(),
                        });
                    }
                }
            }
        }
        let homepage = homepage_html.filter(|h| !h.is_empty()).map(str::to_string);
        let mut tx = match &homepage {
            Some(html) => Self::build(ctx, html).await,
            None => None,
        };
        if tx.is_none() {
            if let Ok(html) = ctx.client.get_text("https://x.com/", &[]).await {
                tx = Self::build(ctx, &html).await;
            }
        }
        if let Some(tx) = &tx {
            ctx.cache_set(
                "twitter:client-transaction",
                &format!(
                    "{}|{}",
                    base64::engine::general_purpose::STANDARD.encode(&tx.key_bytes),
                    tx.animation_key
                ),
                Some(10_800),
            );
        }
        tx
    }

    async fn build(ctx: &Ctx<'_>, homepage: &str) -> Option<Self> {
        let key_b64 = extract_twitter_verification_key(homepage)?;
        let key_bytes = base64::engine::general_purpose::STANDARD
            .decode(key_b64.trim())
            .ok()?;
        if key_bytes.len() <= 5 {
            return None;
        }
        let ondemand_s = extract_ondemand_s(homepage)?;
        let js_url = format!(
            "https://abs.twimg.com/responsive-web/client-web/ondemand.s.{ondemand_s}a.js"
        );
        let js = ctx.client.get_text(&js_url, &[]).await.ok()?;
        let indices = extract_ondemand_indices(&js);
        if indices.len() < 2 {
            eprintln!("[twitter] failed to extract client transaction indices");
            return None;
        }
        let frames = extract_twitter_frames(homepage);
        if frames.is_empty() {
            eprintln!("[twitter] failed to extract animation frame data");
            return None;
        }
        let animation_key =
            calculate_animation_key(&frames, indices[0], &key_bytes, &indices[1..])?;
        Some(Self {
            key_bytes,
            animation_key,
        })
    }

    fn generate(&self, method: &str, path: &str) -> String {
        let nowf = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let rnd = ((nanos >> 32) ^ nanos ^ (std::process::id() as u64)) & 0xF;
        let frac = ((nowf - nowf.trunc()) * 16.0) as u64;
        let num = ((rnd as u8) << 4) + frac as u8;
        self.generate_at(method, path, nowf, num)
    }

    fn generate_at(&self, method: &str, path: &str, nowf: f64, num: u8) -> String {
        let nowi = nowf as i64;
        let now = nowi - 1_682_924_400;
        let now_u = now as u64;
        let time_bytes = [now_u as u8, (now_u >> 8) as u8, (now_u >> 16) as u8, (now_u >> 24) as u8];
        let payload = format!("{method}!{path}!{now}obfiowerehiring{}", self.animation_key);
        let hash = Sha256::digest(payload.as_bytes());
        let mut result: Vec<u8> = Vec::with_capacity(1 + self.key_bytes.len() + 4 + 16 + 1);
        result.push(0);
        result.extend_from_slice(&self.key_bytes);
        result.extend_from_slice(&time_bytes);
        result.extend_from_slice(&hash[..16]);
        result.push(3);
        for byte in result.iter_mut() {
            *byte ^= num;
        }
        base64::engine::general_purpose::STANDARD
            .encode(&result)
            .trim_end_matches('=')
            .to_string()
    }
}

fn transaction_path(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let mut path = parsed.path().to_string();
    if let Some(query) = parsed.query() {
        path.push('?');
        path.push_str(query);
    }
    Some(path)
}

async fn transaction_header(
    ctx: &Ctx<'_>,
    auth: &TwitterAuth,
    homepage_html: Option<&str>,
    method: &str,
    url: &str,
) -> Option<(String, String)> {
    if !auth.authenticated {
        return None;
    }
    let tx = ClientTransaction::load(ctx, homepage_html).await?;
    let path = transaction_path(url)?;
    Some((
        "x-client-transaction-id".into(),
        tx.generate(method, &path),
    ))
}

fn extract_twitter_verification_key(homepage: &str) -> Option<String> {
    let pos = homepage.find("name=\"twitter-site-verification\"")?;
    let beg = homepage[..pos].rfind('<')?;
    let end_rel = homepage[pos..].find('>')?;
    let segment = &homepage[beg..pos + end_rel];
    let value = between(segment, "content=\"", "\"");
    if value.is_empty() { None } else { Some(value.to_string()) }
}

fn extract_ondemand_s(homepage: &str) -> Option<String> {
    // Port of gallery-dl: rextr(homepage, ",", ":", '"ondemand.s"') then
    // extract(homepage, key + ':"', '"', pos).
    let pos = homepage.find("\"ondemand.s\"")?;
    let comma = homepage[..pos].rfind(',')?;
    let colon_rel = homepage[comma..].find(':')?;
    let key = homepage[comma + 1..comma + colon_rel].trim().trim_matches('"');
    if key.is_empty() {
        // Fallback: bundle URL may be referenced directly in the page.
        let re = regex::Regex::new(r"ondemand\.s\.([0-9A-Za-z]+)a\.js").ok()?;
        return re.captures(homepage).and_then(|c| c.get(1)).map(|m| m.as_str().to_string());
    }
    let needle = format!("{key}:\"");
    let start_rel = homepage[pos..].find(&needle)?;
    let s_start = pos + start_rel + needle.len();
    let s_end_rel = homepage[s_start..].find('"')?;
    Some(homepage[s_start..s_start + s_end_rel].to_string())
}

fn extract_ondemand_indices(js: &str) -> Vec<usize> {
    let re = regex::Regex::new(r"\(\w\[(\d\d?)\],\s*16\)").expect("ondemand indices regex");
    re.captures_iter(js)
        .filter_map(|c| c.get(1).and_then(|m| m.as_str().parse::<usize>().ok()))
        .collect()
}

fn extract_twitter_frames(homepage: &str) -> Vec<String> {
    let mut frames = Vec::new();
    let mut rest = homepage;
    while let Some(start) = rest.find("id=\"loading-x-anim-") {
        let after = &rest[start..];
        match after.find("</svg>") {
            Some(end) => {
                frames.push(after[..end].to_string());
                rest = &after[end..];
            }
            None => break,
        }
    }
    frames
}

fn generate_frame_2d_array(frame: &str) -> Vec<Vec<i64>> {
    let path_d = between(frame, "</path><path d=\"", "\"");
    let sliced = path_d.get(9..).unwrap_or("");
    sliced
        .split('C')
        .map(|part| {
            part.split(|c: char| !c.is_ascii_digit())
                .filter(|x| !x.is_empty())
                .filter_map(|x| x.parse::<i64>().ok())
                .collect()
        })
        .collect()
}

fn calculate_animation_key(
    frames: &[String],
    row_index: usize,
    key_bytes: &[u8],
    key_bytes_indices: &[usize],
) -> Option<String> {
    if key_bytes.len() <= 5 || row_index >= key_bytes.len() {
        return None;
    }
    let frame = frames.get((key_bytes[5] % 4) as usize)?;
    let array = generate_frame_2d_array(frame);
    let frame_row = array.get((key_bytes[row_index] % 16) as usize)?;
    if frame_row.len() < 11 {
        return None;
    }
    let mut frame_time: i64 = 1;
    for &index in key_bytes_indices {
        let byte = *key_bytes.get(index)?;
        frame_time *= (byte % 16) as i64;
    }
    let frame_time = (round_js(frame_time as f64 / 10.0) * 10.0) as i64;
    let target_time = frame_time as f64 / 4096.0;
    Some(animate_frame_row(frame_row, target_time))
}

fn animate_frame_row(frames: &[i64], target_time: f64) -> String {
    let curve: [f64; 4] = {
        let mut c = [0.0; 4];
        for (i, frame) in frames.iter().skip(7).take(4).enumerate() {
            c[i] = scale_value(*frame as f64, is_odd(i), 1.0, false);
        }
        c
    };
    let cubic = cubic_value(curve, target_time);
    let color_a = [frames[0] as f64, frames[1] as f64, frames[2] as f64];
    let color_b = [frames[3] as f64, frames[4] as f64, frames[5] as f64];
    let mut color = interpolate_list(cubic, color_a, color_b);
    for c in color.iter_mut() {
        *c = (*c).clamp(0.0, 255.0);
    }
    let rotation_b = scale_value(frames[6] as f64, 60.0, 360.0, true);
    let rotation = interpolate_value(cubic, 0.0, rotation_b);
    let matrix = rotation_matrix_2d(rotation);
    let mut result = String::new();
    result.push_str(&format!("{:x}", color[0].round_ties_even() as i64));
    result.push_str(&format!("{:x}", color[1].round_ties_even() as i64));
    result.push_str(&format!("{:x}", color[2].round_ties_even() as i64));
    for value in &matrix {
        result.push_str(&float_to_hex(round2(*value).abs()));
    }
    result.push_str("00");
    result.replace(['.', '-'], "")
}

fn cubic_value(curve: [f64; 4], t: f64) -> f64 {
    if t <= 0.0 {
        let value = if curve[0] > 0.0 {
            curve[1] / curve[0]
        } else if curve[1] == 0.0 && curve[2] > 0.0 {
            curve[3] / curve[2]
        } else {
            0.0
        };
        return value * t;
    }
    if t >= 1.0 {
        let value = if curve[2] < 1.0 {
            (curve[3] - 1.0) / (curve[2] - 1.0)
        } else {
            0.0
        };
        return 1.0 + value * (t - 1.0);
    }
    let mut start = 0.0;
    let mut end = 1.0;
    let mut mid = 0.5;
    for _ in 0..200 {
        mid = (start + end) / 2.0;
        let est = cubic_calculate(curve[0], curve[2], mid);
        if (t - est).abs() < 0.00001 {
            return cubic_calculate(curve[1], curve[3], mid);
        }
        if est < t {
            start = mid;
        } else {
            end = mid;
        }
        if end - start < 1e-12 {
            break;
        }
    }
    cubic_calculate(curve[1], curve[3], mid)
}

fn cubic_calculate(a: f64, b: f64, m: f64) -> f64 {
    let m1 = 1.0 - m;
    3.0 * a * m1 * m1 * m + 3.0 * b * m1 * m * m + m * m * m
}

fn interpolate_list(x: f64, a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [interpolate_value(x, a[0], b[0]), interpolate_value(x, a[1], b[1]), interpolate_value(x, a[2], b[2])]
}

fn interpolate_value(x: f64, a: f64, b: f64) -> f64 {
    a * (1.0 - x) + b * x
}

fn rotation_matrix_2d(deg: f64) -> [f64; 4] {
    let rad = deg.to_radians();
    let (sin, cos) = rad.sin_cos();
    [cos, -sin, sin, cos]
}

fn float_to_hex(numf: f64) -> String {
    let numi = numf.trunc() as i64;
    let mut fraction = numf - numi as f64;
    if fraction == 0.0 {
        return format!("{numi:x}");
    }
    let mut result = String::from(".");
    for _ in 0..64 {
        if fraction <= 0.0 {
            break;
        }
        fraction *= 16.0;
        let integer = fraction.trunc() as i64;
        fraction -= integer as f64;
        result.push(char::from_digit(integer as u32, 36).unwrap_or('0'));
    }
    format!("{numi:x}{result}")
}

fn is_odd(num: usize) -> f64 {
    if num % 2 == 1 { -1.0 } else { 0.0 }
}

fn round_js(num: f64) -> f64 {
    let floor = num.floor();
    if num - floor < 0.5 { floor } else { num.ceil() }
}

fn round2(num: f64) -> f64 {
    (num * 100.0).round_ties_even() / 100.0
}

fn scale_value(value: f64, value_min: f64, value_max: f64, rounding: bool) -> f64 {
    let result = value * (value_max - value_min) / 255.0 + value_min;
    if rounding {
        result.floor()
    } else {
        (result * 100.0).round_ties_even() / 100.0
    }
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

fn gql_media_urls(result: &Value, options: &TwitterOptions) -> Vec<String> {
    let result = unwrap_tweet(result);
    let Some(media_list) = result
        .pointer("/legacy/extended_entities/media")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut urls = Vec::new();
    for media in media_list {
        if !options.allow_media(media) {
            continue;
        }
        let mtype = media.get("type").and_then(Value::as_str).unwrap_or("");
        if mtype == "video" || mtype == "animated_gif" {
            if let Some(best) = best_video_variant(media) {
                if options.videos != "false" && !options.videos.is_empty() {
                    urls.push(best);
                }
            }
            if options.previews {
                if let Some(url) = media.get("media_url_https").and_then(Value::as_str) {
                    urls.push(format!("{url}?name=orig"));
                }
            }
            continue;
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

fn card_binding<'a>(card: &'a Value, key: &str) -> Option<&'a Value> {
    let values = card.get("binding_values")?;
    if let Some(list) = values.as_array() {
        for entry in list {
            if entry.get("key").and_then(Value::as_str) == Some(key) {
                return entry.get("value");
            }
        }
        return None;
    }
    values.get(key)
}

fn card_image_url(card: &Value) -> Option<String> {
    for prefix in [
        "photo_image_full_size_",
        "summary_photo_image_",
        "thumbnail_image_",
    ] {
        for size in ["original", "x_large", "large", "small"] {
            let key = format!("{prefix}{size}");
            if let Some(url) = card_binding(card, &key)
                .and_then(|value| value.pointer("/image_value/url"))
                .and_then(Value::as_str)
            {
                return Some(url.to_string());
            }
        }
    }
    None
}

fn push_tweet_media_item(
    items: &mut Vec<MediaItem>,
    base: &BTreeMap<String, String>,
    url: &str,
    num: usize,
    media_type: Option<&str>,
    referer: &str,
) {
    let stem = url
        .split('?')
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| {
            base.get("tweet_id")
                .cloned()
                .unwrap_or_else(|| format!("media_{num}"))
        });
    let mut fields = base.clone();
    fields.insert("num".into(), num.to_string());
    fields.insert("filename".into(), stem);
    if let Some(media_type) = media_type {
        fields.insert("type".into(), media_type.to_string());
    }
    fields.insert(
        "extension".into(),
        extension_from_url(url).unwrap_or_else(|| {
            if url.starts_with("text:") {
                "html".into()
            } else {
                "jpg".into()
            }
        }),
    );
    items.push(MediaItem {
        url: url.to_string(),
        fields,
        referer: Some(referer.to_string()),
    });
}

fn push_tweet_result_inner(
    result: &Value,
    user_label: &str,
    items: &mut Vec<MediaItem>,
    twitpic_batches: &mut Vec<TwitpicBatchItem>,
    options: &TwitterOptions,
) {
    let result = unwrap_tweet(result);
    if !options.allow_tweet(result) {
        return;
    }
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
    let referer = format!("https://x.com/{screen_name}/status/{tweet_id}");
    let author_result = result.pointer("/core/user_results/result");
    let author_id = author_result
        .and_then(|u| u.get("rest_id"))
        .and_then(Value::as_str)
        .or_else(|| legacy.and_then(|l| l.get("user_id_str")).and_then(Value::as_str))
        .or_else(|| result.get("rest_id").and_then(Value::as_str))
        .unwrap_or("");
    let author_nick = author_result
        .and_then(|u| u.pointer("/legacy/name").or_else(|| u.pointer("/core/name")))
        .and_then(Value::as_str)
        .unwrap_or(&screen_name)
        .to_string();
    let user_json = serde_json::json!({
        "id": author_id,
        "name": screen_name.clone(),
        "nick": author_nick,
    })
    .to_string();
    let mut base_fields = BTreeMap::new();
    base_fields.insert("category".into(), "twitter".into());
    base_fields.insert("id".into(), tweet_id.clone());
    base_fields.insert("tweet_id".into(), tweet_id.clone());
    base_fields.insert("retweet_id".into(), "0".into());
    base_fields.insert("user".into(), user_json.clone());
    base_fields.insert("author".into(), user_json);
    base_fields.insert("username".into(), screen_name.clone());
    base_fields.insert("date".into(), created.clone());
    base_fields.insert("created_at".into(), created.clone());
    base_fields.insert("text".into(), text.clone());
    if !author_id.is_empty() {
        base_fields.insert("author_id".into(), author_id.to_string());
    }
    if let Some(legacy) = legacy {
        if let Some(id) = legacy
            .get("retweeted_status_id_str")
            .and_then(Value::as_str)
            .or_else(|| {
                result
                    .pointer("/retweeted_status_result/result/rest_id")
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                legacy
                    .pointer("/retweeted_status_result/result/rest_id")
                    .and_then(Value::as_str)
            })
        {
            base_fields.insert("retweet_id".into(), id.to_string());
        }
        if let Some(id) = legacy
            .get("in_reply_to_status_id_str")
            .and_then(Value::as_str)
        {
            base_fields.insert("reply_id".into(), id.to_string());
        }
        if let Some(name) = legacy
            .get("in_reply_to_screen_name")
            .and_then(Value::as_str)
        {
            base_fields.insert("reply_to".into(), name.to_string());
        }
        if let Some(id) = legacy
            .get("in_reply_to_user_id_str")
            .and_then(Value::as_str)
        {
            base_fields.insert("reply_user_id".into(), id.to_string());
        }
        if let Some(id) = legacy.get("quoted_by_id_str").and_then(Value::as_str) {
            base_fields.insert("quote_by".into(), id.to_string());
        }
        if let Some(id) = legacy
            .get("quoted_status_id_str")
            .and_then(Value::as_str)
        {
            base_fields.insert("quote_id".into(), id.to_string());
        }
        if let Some(hash_tags) = legacy
            .pointer("/entities/hashtags")
            .and_then(Value::as_array)
        {
            let tags: Vec<Value> = hash_tags
                .iter()
                .filter_map(|tag| tag.get("text").and_then(Value::as_str))
                .map(|tag| Value::String(tag.to_string()))
                .collect();
            if !tags.is_empty() {
                base_fields.insert("hashtags".into(), Value::Array(tags).to_string());
            }
        }
    }
    if result.get("pinned").and_then(Value::as_bool) == Some(true) {
        base_fields.insert("pinned".into(), "true".into());
    }

    let media = gql_media_urls(result, options);
    let mut num = 0usize;
    for media_url in media {
        num += 1;
        push_tweet_media_item(items, &base_fields, &media_url, num, None, &referer);
    }

    if options.cards_enabled() {
        let card = result
            .get("card")
            .or_else(|| result.pointer("/legacy/card"));
        if let Some(card) = card {
            let card = card.get("legacy").unwrap_or(card);
            let name = card
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .rsplit(':')
                .next()
                .unwrap_or("")
                .to_string();
            let vanity = card_binding(card, "vanity_url")
                .and_then(|value| value.get("string_value"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let blacklisted = options.cards_blacklist.iter().any(|entry| {
                entry == &name
                    || (!vanity.is_empty()
                        && (entry == vanity || entry == &format!("{name}:{vanity}")))
            });
            if !blacklisted {
                if name == "summary" || name == "summary_large_image" {
                    if let Some(url) = card_image_url(card) {
                        let base = url
                            .rsplit_once("&name=")
                            .map(|(base, _)| format!("{base}&name="))
                            .unwrap_or_else(|| {
                                let mut value = url.clone();
                                if let Some((base, fmt)) = url.rsplit_once('.') {
                                    value = format!("{base}?format={fmt}&name=");
                                }
                                value
                            });
                        let size = options.size.first().map(String::as_str).unwrap_or("orig");
                        num += 1;
                        push_tweet_media_item(
                            items,
                            &base_fields,
                            &format!("{base}{size}"),
                            num,
                            Some("card"),
                            &referer,
                        );
                    } else if options.cards == "ytdl" {
                        num += 1;
                        let url = format!("ytdl:https://x.com/i/web/status/{tweet_id}");
                        push_tweet_media_item(items, &base_fields, &url, num, Some("card"), &referer);
                    }
                } else if options.cards == "ytdl" {
                    num += 1;
                    let url = format!("ytdl:https://x.com/i/web/status/{tweet_id}");
                    push_tweet_media_item(items, &base_fields, &url, num, Some("card"), &referer);
                }
            }
        }
    }

    if !options.articles.is_empty() {
        if let Some(article) = result.pointer("/article/article_results/result") {
            let size = options.size.first().map(String::as_str).unwrap_or("orig");
            let mut article_media = Vec::new();
            if options.article_enabled("cover") {
                if let Some(cover) = article.get("cover_media") {
                    article_media.push((cover, "article:cover"));
                }
            }
            if options.article_enabled("media") {
                if let Some(entities) = article.get("media_entities").and_then(Value::as_array) {
                    for media in entities {
                        article_media.push((media, "article:image"));
                    }
                }
            }
            if options.article_enabled("doc") || options.article_enabled("html") {
                let text = article
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !text.is_empty() {
                    num += 1;
                    let mut fields = base_fields.clone();
                    fields.insert("num".into(), num.to_string());
                    fields.insert("filename".into(), tweet_id.clone());
                    fields.insert("extension".into(), "html".into());
                    fields.insert("type".into(), "article:html".into());
                    items.push(MediaItem {
                        url: format!("text:{}", text),
                        fields,
                        referer: Some(referer.clone()),
                    });
                }
            }
            for (media, media_type) in article_media {
                let Some(info) = media.get("media_info") else {
                    continue;
                };
                let Some(raw_url) = info.get("original_img_url").and_then(Value::as_str) else {
                    continue;
                };
                let url = if raw_url.len() >= 4 && raw_url.as_bytes()[raw_url.len() - 4] == b'.' {
                    let (base, fmt) = raw_url.rsplit_once('.').unwrap_or((raw_url, "jpg"));
                    format!("{base}?format={fmt}&name={size}")
                } else {
                    format!("{}={size}", raw_url.rsplit_once('=').map(|(base, _)| base).unwrap_or(raw_url))
                };
                num += 1;
                let mut fields = base_fields.clone();
                fields.insert("num".into(), num.to_string());
                fields.insert("filename".into(), tweet_id.clone());
                fields.insert("extension".into(), extension_from_url(&url).unwrap_or_else(|| "jpg".into()));
                fields.insert("type".into(), media_type.into());
                if let Some(width) = info.get("original_img_width").and_then(Value::as_u64) {
                    fields.insert("width".into(), width.to_string());
                }
                if let Some(height) = info.get("original_img_height").and_then(Value::as_u64) {
                    fields.insert("height".into(), height.to_string());
                }
                if let Some(media_id) = media.get("media_id").and_then(Value::as_str) {
                    fields.insert("media_id".into(), media_id.to_string());
                }
                if let Some(media_key) = media.get("media_key").and_then(Value::as_str) {
                    fields.insert("media_key".into(), media_key.to_string());
                }
                items.push(MediaItem {
                    url,
                    fields,
                    referer: Some(referer.clone()),
                });
            }
        }
    }

    let tp_urls = collect_twitpic_urls(result, &text);
    if !tp_urls.is_empty() {
        twitpic_batches.push(TwitpicBatchItem {
            urls: tp_urls,
            fields: base_fields,
            referer,
            start_num: num + 1,
        });
    }
}

fn parse_timeline_with_options(
    data: &Value,
    user_label: &str,
    options: &TwitterOptions,
) -> (Vec<MediaItem>, Option<String>, Vec<TwitpicBatchItem>) {
    let Some(instructions) = timeline_instructions(data) else {
        return (Vec::new(), None, Vec::new());
    };
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    let mut twitpic_batches = Vec::new();
    let mut process_entry = |entry: &Value,
                             items: &mut Vec<MediaItem>,
                             batches: &mut Vec<TwitpicBatchItem>| {
        if !options.ads
            && entry
                .pointer("/content/itemContent/promotedMetadata")
                .is_some()
        {
            return;
        }
        let entry_id = entry.get("entryId").and_then(Value::as_str).unwrap_or("");
        if entry_id.starts_with("cursor-bottom") {
            if let Some(value) = entry.pointer("/content/value").and_then(Value::as_str) {
                cursor = Some(value.to_string());
            }
            return;
        }
        if let Some(result) = entry.pointer("/content/itemContent/tweet_results/result") {
            push_tweet_result_inner(result, user_label, items, batches, options);
        } else if let Some(sub_items) = entry.pointer("/content/items").and_then(Value::as_array) {
            for sub in sub_items {
                if !options.ads
                    && sub
                        .pointer("/item/itemContent/promotedMetadata")
                        .is_some()
                {
                    continue;
                }
                if let Some(result) = sub.pointer("/item/itemContent/tweet_results/result") {
                    push_tweet_result_inner(result, user_label, items, batches, options);
                }
            }
        }
    };
    for instruction in instructions {
        let instruction_type = instruction.get("type").and_then(Value::as_str).unwrap_or("");
        if instruction_type == "TimelinePinEntry" {
            if options.pinned {
                if let Some(entry) = instruction.get("entry") {
                    process_entry(entry, &mut items, &mut twitpic_batches);
                }
            }
            continue;
        }
        if let Some(entries) = instruction.get("entries").and_then(Value::as_array) {
            for entry in entries {
                process_entry(entry, &mut items, &mut twitpic_batches);
            }
        }
        if let Some(module_items) = instruction.get("moduleItems").and_then(Value::as_array) {
            for sub in module_items {
                if !options.ads
                    && sub
                        .pointer("/item/itemContent/promotedMetadata")
                        .is_some()
                {
                    continue;
                }
                if let Some(result) = sub.pointer("/item/itemContent/tweet_results/result") {
                    push_tweet_result_inner(
                        result,
                        user_label,
                        &mut items,
                        &mut twitpic_batches,
                        options,
                    );
                }
            }
        }
    }
    (items, cursor, twitpic_batches)
}

#[cfg(test)]
fn parse_timeline_with_twitpic(
    data: &Value,
    user_label: &str,
) -> (Vec<MediaItem>, Option<String>, Vec<TwitpicBatchItem>) {
    parse_timeline_with_options(data, user_label, &TwitterOptions::default())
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
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Vec<MediaItem>> {
    let query_id = find_query_id(ctx, page_html, operation)
        .await
        .ok_or_else(|| anyhow::anyhow!("{operation} queryId not found"))?;
    let auth = twitter_auth(ctx).await?;
    let options = TwitterOptions::from_config(ctx);
    let mut items = Vec::new();
    let mut cursor: Option<String> = options.cursor.clone();
    let mut seen_tweets: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut empty_pages = 0u64;
    let mut produced = 0usize;
    let features = graphql_features();
    for page_idx in 0..20 {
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
        let mut headers = twitter_headers(&auth, referer);
        if let Some(tx_header) =
            transaction_header(ctx, &auth, Some(page_html), "GET", &endpoint).await
        {
            headers.push(tx_header);
        }
        let refs = header_refs(&headers);
        let data = match ctx
            .client
            .get_json(&endpoint, &refs)
            .await
            .map_err(map_twitter_error)
        {
            Ok(d) => d,
            Err(err) if tx.is_some() && produced > 0 => {
                eprintln!("[twitter] {user_label}: page {} failed ({err:#}), keeping {produced} emitted items", page_idx + 1);
                break;
            }
            Err(err) => return Err(err),
        };
        if let Err(err) = check_twitter_errors(&data) {
            if tx.is_some() && produced > 0 {
                eprintln!("[twitter] {user_label}: page {} failed ({err:#}), keeping {produced} emitted items", page_idx + 1);
                break;
            }
            return Err(err);
        }
        if data
            .pointer("/data/user")
            .is_some_and(|u| u.as_object().is_some_and(|o| o.is_empty()))
        {
            return Err(anyhow::anyhow!(
                "twitter authentication required: session treated as logged out (empty user in {operation} response); re-login in the browser or pass --cookies-from-browser"
            ));
        }
        let (mut page_items, next_cursor, tp_batches) =
            parse_timeline_with_options(&data, user_label, &options);
        let mut page_seen = std::collections::HashSet::new();
        let before_len = page_items.len();
        if options.unique {
            page_items.retain(|item| {
                let id = item.fields.get("id").cloned().unwrap_or_default();
                if seen_tweets.contains(&id) {
                    return false;
                }
                page_seen.insert(id);
                true
            });
        }
        options.adjust_items(&mut page_items);
        let added = page_items.len();
        if options.unique {
            seen_tweets.extend(page_seen);
        }
        if tx.is_some() {
            produced += added;
            eprintln!("[twitter] {user_label}: fetched page {} (+{added} items, {produced} total)", page_idx + 1);
            let mut batch = page_items;
            if options.twitpic {
                for tp in tp_batches {
                    append_twitpic_items(
                        ctx,
                        &tp.urls,
                        &tp.fields,
                        &tp.referer,
                        tp.start_num,
                        &mut batch,
                    )
                    .await;
                }
            }
            if let Some(sender) = tx {
                for item in batch {
                    if sender.send(item).is_err() {
                        return Ok(Vec::new());
                    }
                }
            }
        } else {
            items.append(&mut page_items);
            if options.twitpic {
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
        }
        if added == 0 && before_len == 0 {
            empty_pages += 1;
            if empty_pages >= options.search_stop.max(1) {
                break;
            }
        } else {
            empty_pages = 0;
        }
        match next_cursor {
            Some(next) if Some(&next) != cursor.as_ref() && !next.is_empty() => {
                cursor = Some(next);
            }
            _ => break,
        }
        if produced >= 10_000 || items.len() >= 10_000 {
            break;
        }
    }
    Ok(items)
}

async fn graphql_user_timeline(
    ctx: &Ctx<'_>,
    username: &str,
    kind: UserTimelineKind,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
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
        let from_api = match fetch_user_object(ctx, username).await {
            Ok(user_obj) => user_obj
                .get("rest_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            Err(_) => None,
        };
        match from_api {
            Some(id) => id,
            None => {
                static REST_ID_RE: std::sync::OnceLock<regex::Regex> =
                    std::sync::OnceLock::new();
                let re =
                    REST_ID_RE.get_or_init(|| regex::Regex::new(r#""rest_id":"(\d+)""#).unwrap());
                if let Some(cap) = re.captures(&html) {
                    cap[1].to_string()
                } else {
                    anyhow::bail!("user id not found for {username}");
                }
            }
        }
    };
    let options = TwitterOptions::from_config(ctx);
    let operation = if let Some(strategy) = options.strategy.as_deref() {
        match strategy {
            "tweets" => "UserTweets",
            "media" => "UserMedia",
            "with_replies" | "replies" => "UserTweetsAndReplies",
            _ => match kind {
                UserTimelineKind::Media => "UserMedia",
                UserTimelineKind::Tweets => "UserTweets",
                UserTimelineKind::WithReplies => "UserTweetsAndReplies",
                UserTimelineKind::Likes => "Likes",
                UserTimelineKind::Highlights => "UserHighlightsTweets",
            },
        }
    } else {
        match kind {
            UserTimelineKind::Media
                if options.retweets || options.text_tweets => "UserTweets",
            UserTimelineKind::Media => "UserMedia",
            UserTimelineKind::Tweets => "UserTweets",
            UserTimelineKind::WithReplies => "UserTweetsAndReplies",
            UserTimelineKind::Likes => "Likes",
            UserTimelineKind::Highlights => "UserHighlightsTweets",
        }
    };
    let variables = serde_json::json!({
        "userId": user_id,
        "count": options.limit,
        "includePromotedContent": false,
        "withVoice": true,
    });
    graphql_paginate(ctx, operation, variables, username, &page_url, &html, tx).await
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
    let mut headers = twitter_headers(&auth, "https://x.com/");
    if let Some(tx_header) = transaction_header(ctx, &auth, None, "GET", &endpoint).await {
        headers.push(tx_header);
    }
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
        let mut headers = twitter_headers(&auth, referer);
        if let Some(tx_header) = transaction_header(ctx, &auth, None, "GET", &endpoint).await {
            headers.push(tx_header);
        }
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

async fn graphql_search_timeline(
    ctx: &Ctx<'_>,
    query: &str,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Vec<MediaItem>> {
    let encoded = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
    let page_url = format!("https://x.com/search?q={encoded}");
    let html = ctx.client.get_text(&page_url, &[]).await?;
    let options = TwitterOptions::from_config(ctx);
    let variables = serde_json::json!({
        "rawQuery": query,
        "count": options.search_limit,
        "querySource": "typed_query",
        "product": options.search_results,
        "withGrokTranslatedBio": false
    });
    graphql_paginate(ctx, "SearchTimeline", variables, "search", &page_url, &html, tx).await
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
    let mut headers = twitter_headers(&auth, "https://x.com/");
    if let Some(tx_header) = transaction_header(ctx, &auth, None, "GET", &endpoint).await {
        headers.push(tx_header);
    }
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
        extract_twitter_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_twitter_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{tweet_id}_{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{tweet_id}_{retweet_id}_{num}"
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
    fields.insert("tweet_id".into(), id.to_string());
    fields.insert("retweet_id".into(), "0".into());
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

async fn extract_twitter_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported twitter URL"))?;
        match &mode {
            Mode::User { username, kind } => {
                let mut graphql_err = None;
                let items = match graphql_user_timeline(ctx, username, *kind, tx).await {
                    Ok(items) if tx.is_some() => {
                        return Ok(Extraction {
                            items,
                            queue: Vec::new(),
                        });
                    }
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
                let items = match graphql_search_timeline(ctx, query, tx).await {
                    Ok(items) if tx.is_some() => {
                        return Ok(Extraction {
                            items,
                            queue: Vec::new(),
                        });
                    }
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
                let items = graphql_search_timeline(ctx, &format!("#{tag}"), tx).await?;
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Quotes { id } => {
                let q = format!("quoted_tweet_id:{id}");
                let items = graphql_search_timeline(ctx, &q, tx).await?;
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
                    tx,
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
                    tx,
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
                    tx,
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
                    tx,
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
                    tx,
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
                let author_id = user_obj.get("rest_id").and_then(Value::as_str).unwrap_or("");
                let user_json = serde_json::json!({"id": author_id, "name": screen_name}).to_string();
                fields.insert("category".into(), "twitter".into());
                fields.insert("id".into(), id_part);
                fields.insert("tweet_id".into(), "avatar".into());
                fields.insert("retweet_id".into(), "0".into());
                fields.insert("user".into(), user_json);
                fields.insert("username".into(), screen_name);
                fields.insert("num".into(), "1".into());
                fields.insert("filename".into(), "avatar".into());
                fields.insert("date".into(), String::new());
                fields.insert("_filename_format".into(), "avatar {date}.{extension}".into());
                fields.insert("_archive_format".into(), "AV_{user[id]}_{date}".into());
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
                let author_id = user_obj.get("rest_id").and_then(Value::as_str).unwrap_or("");
                let user_json = serde_json::json!({"id": author_id, "name": screen_name}).to_string();
                fields.insert("category".into(), "twitter".into());
                fields.insert("id".into(), ts.to_string());
                fields.insert("tweet_id".into(), ts.to_string());
                fields.insert("retweet_id".into(), "0".into());
                fields.insert("user".into(), user_json);
                fields.insert("username".into(), screen_name);
                fields.insert("num".into(), "1".into());
                fields.insert("filename".into(), format!("background_{ts}"));
                fields.insert("date".into(), String::new());
                fields.insert("_filename_format".into(), "background {date}.{extension}".into());
                fields.insert("_archive_format".into(), "BG_{user[id]}_{date}".into());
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
        let options = TwitterOptions::from_config(ctx);
        let mut items = Vec::new();
        let mut twitpic_batches = Vec::new();
        push_tweet_result_inner(&tweet, &username, &mut items, &mut twitpic_batches, &options);
        options.adjust_items(&mut items);
        if options.twitpic {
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
        Ok(Extraction { items, queue: Vec::new() })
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
    fn client_transaction_math_matches_gallery_dl_helpers() {
        assert_eq!(float_to_hex(0.5), "0.8");
        assert_eq!(float_to_hex(255.0), "ff");
        assert_eq!(cubic_value([0.0, 0.0, 0.0, 0.0], 0.0), 0.0);
        assert_eq!(cubic_value([1.0, 1.0, 1.0, 1.0], 1.0), 1.0);
        assert_eq!(round_js(2.5), 3.0);
        assert_eq!(round_js(2.49), 2.0);
        assert_eq!(
            transaction_path("https://x.com/i/api/graphql/abc/UserMedia?variables=%7B%7D&features=%7B%7D")
                .as_deref(),
            Some("/i/api/graphql/abc/UserMedia?variables=%7B%7D&features=%7B%7D")
        );
        assert_eq!(
            transaction_path("https://x.com/i/api/graphql/abc/UserMedia").as_deref(),
            Some("/i/api/graphql/abc/UserMedia")
        );
    }

    #[test]
    fn client_transaction_id_structure_is_deterministic() {
        use base64::Engine as _;
        let key_bytes: Vec<u8> = (0..32u8).collect();
        let tx = ClientTransaction {
            key_bytes: key_bytes.clone(),
            animation_key: "aabbcc".into(),
        };
        let nowf = 1_700_000_000.5;
        let id = tx.generate_at("GET", "/alice/media", nowf, 0xAB);
        let padding = (4 - id.len() % 4) % 4;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(format!("{id}{}", "=".repeat(padding)))
            .unwrap();
        assert_eq!(raw.len(), 1 + 32 + 4 + 16 + 1);
        assert_eq!(raw[0], 0xAB);
        let expected_key: Vec<u8> = key_bytes.iter().map(|b| b ^ 0xAB).collect();
        assert_eq!(&raw[1..33], expected_key.as_slice());
        let now = (nowf as i64) - 1_682_924_400;
        let expected_time: Vec<u8> = (now as u64).to_le_bytes()[..4]
            .iter()
            .map(|b| b ^ 0xAB)
            .collect();
        assert_eq!(&raw[33..37], expected_time.as_slice());
        assert_eq!(raw[53], 3 ^ 0xAB);
        assert!(!id.contains('='));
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
        assert_eq!(items[0].fields.get("username").map(String::as_str), Some("alice"));
        assert!(items[0].fields.get("user").is_some_and(|v| v.contains("\"name\":\"alice\"")));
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
            extraction.items[0].fields.get("username").map(String::as_str),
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
        assert_eq!(requests.len(), 2);
        let tweet_req = &requests[1];
        assert_eq!(tweet_req.header("x-twitter-auth-type"), Some("OAuth2Session"));
        assert_eq!(tweet_req.header("x-csrf-token"), Some("csrf123"));
        assert_eq!(tweet_req.header("x-guest-token"), None);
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

    #[test]
    fn tweet_options_filter_replies_retweets_and_size_videos() {
        let data = json!({
            "data": {
                "user": {
                    "result": {
                        "timeline_v2": {
                            "timeline": {
                                "instructions": [{
                                    "type": "TimelineAddEntries",
                                    "entries": [{
                                        "entryId": "tweet-1",
                                        "content": {
                                            "itemContent": {
                                                "tweet_results": {
                                                    "result": {
                                                        "__typename": "Tweet",
                                                        "legacy": {
                                                            "id_str": "1",
                                                            "created_at": "Wed Dec 16 00:00:00 +0000 2026",
                                                            "full_text": "reply",
                                                            "in_reply_to_status_id_str": "99",
                                                            "in_reply_to_user_id_str": "77",
                                                            "extended_entities": {
                                                                "media": [{
                                                                    "type": "photo",
                                                                    "media_url_https": "https://pbs.twimg.com/media/A.jpg"
                                                                }]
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
        let options = TwitterOptions {
            replies: "false".into(),
            ..Default::default()
        };
        let (items, _, _) = parse_timeline_with_options(&data, "alice", &options);
        assert!(items.is_empty());
        let options = TwitterOptions {
            size: vec!["large".into(), "medium".into()],
            ..Default::default()
        };
        let (mut items, _, _) = parse_timeline_with_options(&data, "alice", &options);
        options.adjust_items(&mut items);
        assert_eq!(items.len(), 1);
        assert!(items[0].url.contains("name=large"));
        assert!(items[0].fields.get("_fallback").is_some_and(|f| f.contains("name=medium")));
    }

}
