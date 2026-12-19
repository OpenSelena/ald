use anyhow::{anyhow, Result};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const HOSTS: &[&str] = &[
    "nitter.net",
    "nitter.space",
    "nitter.tiekoetter.com",
    "xcancel.com",
    "lightbrd.com",
];

#[derive(Debug, Clone)]
enum UserTarget {
    Name(String),
    Id(String),
}

#[derive(Debug, Clone)]
enum Mode {
    Tweet {
        root: String,
        tweet_id: String,
    },
    Timeline {
        root: String,
        target: UserTarget,
        suffix: String,
        query: Option<String>,
    },
}

pub struct NitterExtractor;

fn nitter_root(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let bare = host.strip_prefix("www.").unwrap_or(&host);
    HOSTS
        .contains(&bare)
        .then(|| format!("https://{host}"))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let root = nitter_root(url)?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let query = url.query().filter(|q| !q.is_empty()).map(str::to_string);

    match segments.as_slice() {
        [_, "status", tweet_id]
        | ["i", "web", "status", tweet_id]
            if !tweet_id.is_empty() && tweet_id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Tweet {
                root,
                tweet_id: (*tweet_id).to_string(),
            })
        }
        ["i", "user", uid]
        | ["i", "user", uid, "tweets" | "with_replies" | "media" | "search"]
            if !uid.is_empty() && uid.chars().all(|c| c.is_ascii_digit()) =>
        {
            let suffix = match segments.get(3).copied() {
                Some("with_replies") => "/with_replies",
                Some("media") => "/media",
                Some("search") => "/search",
                _ => "",
            };
            Some(Mode::Timeline {
                root,
                target: UserTarget::Id((*uid).to_string()),
                suffix: suffix.to_string(),
                query,
            })
        }
        [seg] if seg.starts_with("id:") => {
            let uid = seg.strip_prefix("id:")?;
            (!uid.is_empty() && uid.chars().all(|c| c.is_ascii_digit())).then(|| Mode::Timeline {
                root,
                target: UserTarget::Id(uid.to_string()),
                suffix: String::new(),
                query,
            })
        }
        [seg, tab @ ("tweets" | "with_replies" | "media" | "search")] if seg.starts_with("id:") => {
            let uid = seg.strip_prefix("id:")?;
            let suffix = match *tab {
                "with_replies" => "/with_replies",
                "media" => "/media",
                "search" => "/search",
                _ => "",
            };
            (!uid.is_empty() && uid.chars().all(|c| c.is_ascii_digit())).then(|| Mode::Timeline {
                root,
                target: UserTarget::Id(uid.to_string()),
                suffix: suffix.to_string(),
                query,
            })
        }
        [user] if !user.is_empty() && *user != "i" => Some(Mode::Timeline {
            root,
            target: UserTarget::Name((*user).to_string()),
            suffix: String::new(),
            query,
        }),
        [user, tab @ ("tweets" | "with_replies" | "media" | "search")]
            if !user.is_empty() && *user != "i" =>
        {
            let suffix = match *tab {
                "with_replies" => "/with_replies",
                "media" => "/media",
                "search" => "/search",
                _ => "",
            };
            Some(Mode::Timeline {
                root,
                target: UserTarget::Name((*user).to_string()),
                suffix: suffix.to_string(),
                query,
            })
        }
        _ => None,
    }
}

fn decode_nitter_filename(raw_url: &str) -> (String, String) {
    let name = if raw_url.contains("/enc/") {
        let b64 = raw_url.rsplit('/').next().unwrap_or("");
        STANDARD
            .decode(b64)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|s| s.rsplit('/').next().map(str::to_string))
            .unwrap_or_default()
    } else {
        let tail = raw_url.rsplit("%2F").next().unwrap_or("");
        percent_decode_str(tail).decode_utf8_lossy().into_owned()
    };
    let clean = name.split('?').next().unwrap_or("");
    match clean.rsplit_once('.') {
        Some((stem, ext)) if !ext.is_empty() => (stem.to_string(), ext.to_ascii_lowercase()),
        _ => (clean.to_string(), String::new()),
    }
}

fn extract_quote(html: &str) -> (String, Option<String>) {
    if let Some((head, quote_part)) = html.split_once(r#"class="quote"#) {
        if let Some((quote, tail)) = quote_part.split_once(r#"class="tweet-published"#) {
            return (format!("{head}{tail}"), Some(quote.to_string()));
        }
        return (head.to_string(), Some(quote_part.to_string()));
    }
    (html.to_string(), None)
}

struct ParsedTweet {
    author_name: String,
    author_nick: String,
    date: String,
    tweet_id: String,
    retweet: bool,
    quoted: bool,
    attachments: String,
}

fn parse_tweet_block(html: &str, quoted: bool) -> ParsedTweet {
    let author_name = between(html, r#"class="fullname" href="/"#, "\"").to_string();
    let after_fullname = html
        .split_once(r#"class="fullname" href="/"#)
        .map(|(_, r)| r)
        .unwrap_or(html);
    let author_nick = unescape_html(between(after_fullname, r#"title=""#, "\""));

    let after_date = html
        .split_once(r#"<span class="tweet-date"#)
        .map(|(_, r)| r)
        .unwrap_or(html);
    let link = between(after_date, r#"href=""#, "\"");
    let tweet_id = link
        .rsplit('/')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("")
        .to_string();
    let date = between(after_date, r#"title=""#, "\"").to_string();

    let attachments = if quoted {
        let a = between(html, r#"class="attachments"#, "</div>\n");
        if !a.is_empty() {
            a.to_string()
        } else {
            between(html, r#"class="attachments"#, "</div>").to_string()
        }
    } else {
        between(html, r#"class="attachments"#, r#"class="tweet-stats"#).to_string()
    };

    ParsedTweet {
        author_name,
        author_nick,
        date,
        tweet_id,
        retweet: !quoted && html.contains(r#"class="retweet-header"#),
        quoted,
        attachments,
    }
}

#[derive(Clone, Copy)]
enum VideoMode {
    Disabled,
    Direct,
    Ytdl,
}

fn collect_tweet_items(
    tweet: &ParsedTweet,
    root: &str,
    timeline_user: Option<&str>,
    video_mode: VideoMode,
) -> Vec<MediaItem> {
    if tweet.tweet_id.is_empty() || tweet.attachments.is_empty() {
        return Vec::new();
    }

    let mut files: Vec<(String, String, String)> = Vec::new();
    for chunk in tweet.attachments.split(r#"href=""#).skip(1) {
        let raw = unescape_html(chunk.split('"').next().unwrap_or(""));
        if raw.is_empty() || raw.contains("/i/broadcasts/") {
            continue;
        }
        let (stem, ext) = decode_nitter_filename(&raw);
        let full = if raw.starts_with('/') {
            format!("{root}{raw}")
        } else {
            raw
        };
        files.push((
            full,
            stem,
            if ext.is_empty() { "jpg".to_string() } else { ext },
        ));
    }

    if files.is_empty() && !matches!(video_mode, VideoMode::Disabled) {
        if matches!(video_mode, VideoMode::Ytdl) {
            files.push((
                format!("ytdl:{root}/i/status/{}", tweet.tweet_id),
                tweet.tweet_id.clone(),
                "mp4".to_string(),
            ));
        } else {
            for chunk in tweet.attachments.split(r#"data-url=""#).skip(1) {
                let raw = unescape_html(chunk.split('"').next().unwrap_or(""));
                if raw.is_empty() {
                    continue;
                }
                let (stem, _) = decode_nitter_filename(&raw);
                let full = if raw.starts_with('/') {
                    format!("{root}{raw}")
                } else {
                    raw
                };
                files.push((format!("ytdl:{full}"), stem, "mp4".to_string()));
            }
            for chunk in tweet.attachments.split(r#"<source src=""#).skip(1) {
                let raw = unescape_html(chunk.split('"').next().unwrap_or(""));
                if raw.is_empty() {
                    continue;
                }
                let full = if raw.starts_with('/') {
                    format!("{root}{raw}")
                } else {
                    raw
                };
                let ext = extension_from_url(&full).unwrap_or_else(|| "mp4".to_string());
                files.push((full, tweet.tweet_id.clone(), ext));
            }
        }
    }

    let user_val = timeline_user
        .filter(|s| !s.is_empty())
        .unwrap_or(&tweet.author_name);

    let mut items = Vec::new();
    for (idx, (media_url, stem, ext)) in files.into_iter().enumerate() {
        let num = idx + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "nitter".into());
        fields.insert("tweet_id".into(), tweet.tweet_id.clone());
        fields.insert("id".into(), tweet.tweet_id.clone());
        if !user_val.is_empty() {
            fields.insert(
                "user".into(),
                serde_json::json!({"name": user_val}).to_string(),
            );
            fields.insert("username".into(), user_val.to_string());
        }
        if !tweet.author_name.is_empty() {
            fields.insert("author".into(), tweet.author_name.clone());
        }
        if !tweet.author_nick.is_empty() {
            fields.insert("author_nick".into(), tweet.author_nick.clone());
        }
        if !tweet.date.is_empty() {
            fields.insert("date".into(), tweet.date.clone());
        }
        fields.insert("quoted".into(), tweet.quoted.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert(
            "filename".into(),
            if stem.is_empty() {
                format!("{}_{num}", tweet.tweet_id)
            } else {
                stem.clone()
            },
        );
        fields.insert("orig_filename".into(), stem);
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{root}/i/status/{}", tweet.tweet_id)),
        });
    }
    items
}

fn configured_video_mode(ctx: &Ctx<'_>) -> VideoMode {
    match ctx.config.extractor_value("nitter", "videos") {
        Some(Value::Bool(false)) => VideoMode::Disabled,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("ytdl") => VideoMode::Ytdl,
        _ => VideoMode::Direct,
    }
}

#[async_trait]
impl Extractor for NitterExtractor {
    fn name(&self) -> &'static str {
        "Nitter"
    }

    fn category(&self) -> &'static str {
        "nitter"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "nitter/{user[name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{tweet_id}_{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{tweet_id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Nitter URL: {url}"))?;
        let retweets = ctx
            .config
            .extractor_value("nitter", "retweets")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let quoted = ctx
            .config
            .extractor_value("nitter", "quoted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let video_mode = configured_video_mode(ctx);

        match mode {
            Mode::Tweet { root, tweet_id } => {
                if !matches!(video_mode, VideoMode::Disabled) {
                    ctx.client.set_cookie(&root, "hlsPlayback=on; Path=/");
                }
                let page_url = format!("{root}/i/status/{tweet_id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let main_slice = html
                    .split_once(r#"class="main-tweet"#)
                    .map(|(_, r)| r)
                    .unwrap_or("");
                let end = main_slice
                    .find(r#"<div id="r"#)
                    .or_else(|| main_slice.find(r#"<div class="after-tweet"#))
                    .or_else(|| main_slice.find(r#"<div class="replies"#))
                    .unwrap_or(main_slice.len());
                let main_block = &main_slice[..end];
                let (clean_main, quote_opt) = extract_quote(main_block);
                let tweet = parse_tweet_block(&clean_main, false);
                let mut items = collect_tweet_items(&tweet, &root, None, video_mode);

                if let Some(q_html) = quote_opt.filter(|_| quoted) {
                    let q_tweet = parse_tweet_block(&q_html, true);
                    let owner = (!tweet.author_name.is_empty()).then_some(tweet.author_name.as_str());
                    items.extend(collect_tweet_items(&q_tweet, &root, owner, video_mode));
                }

                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Timeline {
                root,
                target,
                suffix,
                query,
            } => {
                if !matches!(video_mode, VideoMode::Disabled) {
                    ctx.client.set_cookie(&root, "hlsPlayback=on; Path=/");
                }
                let username = match target {
                    UserTarget::Name(n) => n,
                    UserTarget::Id(uid) => {
                        let redir_url = format!("{root}/i/user/{uid}");
                        let (_, loc_opt) = ctx.client.redirect_location(&redir_url, &[]).await?;
                        let loc = loc_opt
                            .ok_or_else(|| anyhow!("nitter user id {uid} redirect missing"))?;
                        loc.trim_end_matches('/')
                            .rsplit('/')
                            .next()
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| anyhow!("nitter user id {uid} redirect invalid: {loc}"))?
                            .to_string()
                    }
                };

                let base_url = format!("{root}/{username}{suffix}");
                let mut page_url = match query {
                    Some(q) => format!("{base_url}?{q}"),
                    None => base_url.clone(),
                };
                let mut seen_urls = HashSet::new();
                let mut items = Vec::new();
                let mut timeline_user: Option<String> = None;

                while seen_urls.insert(page_url.clone()) {
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    let chunks: Vec<&str> = html.split(r#"<div class="timeline-item"#).collect();
                    if chunks.len() <= 1 {
                        break;
                    }
                    if timeline_user.is_none() {
                        let parsed_u = between(chunks[0], r#"title="@"#, "\"");
                        timeline_user = Some(if parsed_u.is_empty() {
                            username.clone()
                        } else {
                            parsed_u.to_string()
                        });
                    }
                    for raw_item in &chunks[1..] {
                        let (clean, quote_opt) = extract_quote(raw_item);
                        let tweet = parse_tweet_block(&clean, false);
                        if tweet.date.is_empty() {
                            continue;
                        }
                        if !retweets && tweet.retweet {
                            continue;
                        }
                        items.extend(collect_tweet_items(
                            &tweet,
                            &root,
                            timeline_user.as_deref(),
                            video_mode,
                        ));
                        if let Some(q_html) = quote_opt.filter(|_| quoted) {
                            let q_tweet = parse_tweet_block(&q_html, true);
                            items.extend(collect_tweet_items(
                                &q_tweet,
                                &root,
                                timeline_user.as_deref(),
                                video_mode,
                            ));
                        }
                    }

                    let more = between(chunks[chunks.len() - 1], r#"<div class="show-more"><a href="?"#, "\"");
                    if more.is_empty() {
                        break;
                    }
                    page_url = format!("{base_url}?{}", unescape_html(more));
                }

                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nitter_routes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://nitter.net/rustlang/status/1234567890").unwrap()),
            Some(Mode::Tweet { tweet_id, .. }) if tweet_id == "1234567890"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://xcancel.com/rustlang/media").unwrap()),
            Some(Mode::Timeline { target: UserTarget::Name(n), suffix, .. })
                if n == "rustlang" && suffix == "/media"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://nitter.net/i/user/42").unwrap()),
            Some(Mode::Timeline { target: UserTarget::Id(id), .. }) if id == "42"
        ));
    }

    #[test]
    fn decodes_enc_and_percent_filenames() {
        let b64 = STANDARD.encode("https://pbs.twimg.com/media/AbCdEf.png");
        let (stem, ext) = decode_nitter_filename(&format!("/pic/enc/{b64}"));
        assert_eq!(stem, "AbCdEf");
        assert_eq!(ext, "png");

        let (stem2, ext2) = decode_nitter_filename("/pic/orig/media%2FXyz123.jpg");
        assert_eq!(stem2, "Xyz123");
        assert_eq!(ext2, "jpg");
    }

    #[test]
    fn parses_tweet_attachments_and_quotes() {
        let html = r#"
<div class="tweet-body">
  <a class="fullname" href="/alice" title="Alice">Alice</a>
  <span class="tweet-date"><a href="/alice/status/999#m" title="Jan 1, 2025 · 12:00 PM UTC">Jan 1</a></span>
  <div class="attachments"><a class="still-image" href="/pic/orig/media%2Fpic1.png"><img src="/pic/pic1.png"></a></div>
  <div class="tweet-stats"></div>
</div>
"#;
        let tweet = parse_tweet_block(html, false);
        let items = collect_tweet_items(&tweet, "https://nitter.net", Some("alice"), VideoMode::Direct);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://nitter.net/pic/orig/media%2Fpic1.png");
        assert_eq!(items[0].fields["tweet_id"], "999");
        assert_eq!(items[0].fields["extension"], "png");
    }
}
