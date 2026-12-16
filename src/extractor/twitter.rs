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
                let items = scrape_timeline(
                    ctx,
                    &format!("https://x.com/{username}"),
                    username,
                )
                .await;
                return Ok(Extraction { items, queue: Vec::new() });
            }
            Mode::Search { query } => {
                let encoded =
                    url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
                let items = scrape_timeline(
                    ctx,
                    &format!("https://x.com/search?q={encoded}&src=typed_query"),
                    "search",
                )
                .await;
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
}
