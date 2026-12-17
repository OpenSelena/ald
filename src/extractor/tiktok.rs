use anyhow::Result;
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

enum Mode {
    Post { user: String, id: String },
    User { user: String },
    ShortLink { url: String },
}

pub struct TiktokExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("tiktok.com")
            | Some("www.tiktok.com")
            | Some("vm.tiktok.com")
            | Some("vt.tiktok.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if matches!(host.as_str(), "vm.tiktok.com" | "vt.tiktok.com") {
        return match segments.as_slice() {
            [code, ..] if !code.is_empty() && !code.starts_with('@') => Some(Mode::ShortLink {
                url: url.to_string(),
            }),
            _ => None,
        };
    }
    match segments.as_slice() {
        ["t", code, ..] if !code.is_empty() => Some(Mode::ShortLink {
            url: url.to_string(),
        }),
        [user, kind, id]
            if (user.starts_with('@') || *user == "share")
                && matches!(*kind, "video" | "photo") =>
        {
            Some(Mode::Post {
                user: if *user == "share" {
                    String::new()
                } else {
                    user.trim_start_matches('@').to_string()
                },
                id: (*id).to_string(),
            })
        }
        [user] if user.starts_with('@') && user.len() > 1 => Some(Mode::User {
            user: user.trim_start_matches('@').to_string(),
        }),
        _ => None,
    }
}

fn play_addr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""(?:playAddr|downloadAddr)":"([^"]+)""#).unwrap())
}

fn image_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#""url":"(https://p16[^"]+\.(?:jpeg|jpg|png|webp)[^"]*)""#).unwrap()
    })
}

fn unescape_json(value: &str) -> String {
    value
        .replace("\\u002F", "/")
        .replace("\\/", "/")
        .replace("&amp;", "&")
}

fn parse_item_list(data: &serde_json::Value, user: &str) -> Vec<MediaItem> {
    use serde_json::Value;
    let mut items = Vec::new();
    let Some(list) = data.get("items").and_then(Value::as_array) else {
        return items;
    };
    for item in list {
        let id = item
            .get("id")
            .map(|v| v.to_string())
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let author = item
            .pointer("/author/uniqueId")
            .and_then(Value::as_str)
            .unwrap_or(user)
            .to_string();
        let created = item
            .get("createTime")
            .and_then(Value::as_str)
            .or_else(|| item.get("createTime").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let mut urls: Vec<String> = Vec::new();
        if let Some(play) = item.pointer("/video/playAddr").and_then(Value::as_str) {
            if !play.is_empty() {
                urls.push(play.to_string());
            }
        }
        if urls.is_empty() {
            if let Some(images) = item.pointer("/imagePost/images").and_then(Value::as_array) {
                for image in images {
                    if let Some(url) = image
                        .pointer("/imageURL/urlList")
                        .and_then(Value::as_array)
                        .and_then(|list| list.first())
                        .and_then(Value::as_str)
                    {
                        urls.push(url.to_string());
                    }
                }
            }
        }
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
            fields.insert("category".into(), "tiktok".into());
            fields.insert("id".into(), id.clone());
            fields.insert("user".into(), author.clone());
            fields.insert("username".into(), author.clone());
            fields.insert("date".into(), created.clone());
            fields.insert("num".into(), (index + 1).to_string());
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(media_url).unwrap_or_else(|| "mp4".into()),
            );
            items.push(MediaItem {
                url: media_url.clone(),
                fields,
                referer: Some(format!("https://www.tiktok.com/@{author}/video/{id}")),
            });
        }
    }
    items
}

async fn fetch_user_api(ctx: &Ctx<'_>, user: &str) -> Result<Vec<MediaItem>> {
    let html = ctx
        .client
        .get_text(&format!("https://www.tiktok.com/@{user}"), &[])
        .await?;
    static SEC_UID_RE: OnceLock<Regex> = OnceLock::new();
    let re = SEC_UID_RE
        .get_or_init(|| Regex::new(r#""secUid":"([^"]+)""#).unwrap());
    let sec_uid = re
        .captures(&html)
        .map(|cap| cap[1].to_string())
        .ok_or_else(|| anyhow::anyhow!("secUid not found for @{user}"))?;
    let mut items = Vec::new();
    let mut cursor = 0u64;
    for _page in 0..100 {
        let endpoint = format!(
            "https://www.tiktok.com/api/post/item_list/?aid=1988&secUid={}&count=35&cursor={cursor}&publish_video_strategy_type=2",
            url::form_urlencoded::byte_serialize(sec_uid.as_bytes()).collect::<String>()
        );
        let data = ctx
            .client
            .get_json(&endpoint, &[("Accept", "application/json")])
            .await?;
        let mut page_items = parse_item_list(&data, user);
        if page_items.is_empty() {
            break;
        }
        items.append(&mut page_items);
        let next_cursor = data.get("cursor").and_then(serde_json::Value::as_u64);
        let has_more = data
            .get("hasMore")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        match next_cursor {
            Some(next) if has_more && next != cursor => cursor = next,
            _ => break,
        }
        if items.len() >= 10_000 {
            break;
        }
    }
    Ok(items)
}

fn extract_media(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen_play = std::collections::HashSet::new();
    for cap in play_addr_re().captures_iter(html) {
        let url = unescape_json(&cap[1]);
        if seen_play.insert(url.clone()) {
            urls.push(url);
        }
    }
    if !urls.is_empty() {
        return urls;
    }
    let mut seen = std::collections::HashSet::new();
    for cap in image_url_re().captures_iter(html) {
        let url = unescape_json(&cap[1]);
        if seen.insert(url.clone()) {
            urls.push(url);
        }
        if urls.len() >= 100 {
            break;
        }
    }
    urls
}

#[async_trait]
impl Extractor for TiktokExtractor {
    fn name(&self) -> &'static str {
        "TikTok (single posts)"
    }

    fn category(&self) -> &'static str {
        "tiktok"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported tiktok URL"))?;
        let (user, id) = match &mode {
            Mode::ShortLink { url: short_url } => {
                let target = match ctx
                    .client
                    .redirect_location(short_url, &[("User-Agent", "facebookexternalhit/1.1")])
                    .await
                {
                    Ok((_, Some(loc))) if loc.len() > 28 => loc,
                    _ => {
                        let (_, final_url) = ctx
                            .client
                            .get_text_final(short_url, &[("User-Agent", "facebookexternalhit/1.1")])
                            .await?;
                        final_url.to_string()
                    }
                };
                let clean = target.split('?').next().unwrap_or(&target).to_string();
                return Ok(Extraction {
                    items: Vec::new(),
                    queue: vec![clean],
                });
            }
            Mode::User { user } => (user.clone(), String::new()),
            Mode::Post { user, id } => (user.clone(), id.clone()),
        };
        if let Mode::User { user } = &mode {
            if let Ok(items) = fetch_user_api(ctx, user).await {
                if !items.is_empty() {
                    return Ok(Extraction { items, queue: Vec::new() });
                }
            }
        }
        let page_url = if matches!(mode, Mode::User { .. }) {
            format!("https://www.tiktok.com/@{user}")
        } else {
            url.to_string()
        };
        let html = ctx.client.get_text(&page_url, &[]).await?;
        let urls = extract_media(&html);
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
            fields.insert("category".into(), "tiktok".into());
            fields.insert(
                "id".into(),
                if id.is_empty() { stem.clone() } else { id.clone() },
            );
            fields.insert("user".into(), user.clone());
            fields.insert("username".into(), user.clone());
            fields.insert("num".into(), (index + 1).to_string());
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(media_url).unwrap_or_else(|| "mp4".into()),
            );
            items.push(MediaItem {
                url: media_url.clone(),
                fields,
                referer: Some(page_url.clone()),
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

    #[test]
    fn matches_post_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice/video/12345").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@bob/photo/999").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://vm.tiktok.com/ZMe12345").unwrap()),
            Some(Mode::ShortLink { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://vt.tiktok.com/ZSd99999").unwrap()),
            Some(Mode::ShortLink { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/t/ZT8abc123").unwrap()),
            Some(Mode::ShortLink { .. })
        ));
    }

    #[test]
    fn extracts_video_and_images() {
        let video_html = r#"{"playAddr":"https:\/\/v16.example.com\/video.mp4"}"#;
        assert_eq!(
            extract_media(video_html),
            vec!["https://v16.example.com/video.mp4".to_string()]
        );
        let photo_html = r#"{"url":"https://p16.example.com/a.jpeg?x=1","url":"https://p16.example.com/b.webp"}"#;
        let urls = extract_media(photo_html);
        assert_eq!(urls.len(), 2);
        assert!(urls[0].starts_with("https://p16.example.com/a.jpeg"));
    }

    #[test]
    fn parses_item_list_pages() {
        let data = serde_json::json!({
            "items": [
                {"id": "111", "createTime": "1700000000", "author": {"uniqueId": "alice"},
                 "video": {"playAddr": "https://v16.example.com/v.mp4"}},
                {"id": "222", "createTime": "1700000001", "author": {"uniqueId": "alice"},
                 "imagePost": {"images": [{"imageURL": {"urlList": ["https://p16.example.com/i.webp"]}}]}}
            ],
            "hasMore": true, "cursor": 35
        });
        let items = parse_item_list(&data, "alice");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("mp4"));
        assert_eq!(items[1].fields.get("extension").map(String::as_str), Some("webp"));
        assert_eq!(items[1].fields.get("user").map(String::as_str), Some("alice"));
    }
}
