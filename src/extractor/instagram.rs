use anyhow::Result;
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

enum Mode {
    Post { shortcode: String },
    User { username: String },
}

pub struct InstagramExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("instagram.com") | Some("www.instagram.com")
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
        ["p", code, ..] | ["reel", code, ..] | ["reels", code, ..] => {
            Some(Mode::Post { shortcode: (*code).to_string() })
        }
        [user] if !matches!(*user, "p" | "reel" | "reels" | "explore" | "accounts") => {
            Some(Mode::User { username: (*user).to_string() })
        }
        _ => None,
    }
}

fn epoch_to_iso(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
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

fn parse_profile_page(data: &serde_json::Value, username: &str) -> (Vec<MediaItem>, Option<String>) {
    use serde_json::Value;
    let media = data.pointer("/data/user/edge_owner_to_timeline_media");
    let Some(media) = media else {
        return (Vec::new(), None);
    };
    let mut items = Vec::new();
    if let Some(edges) = media.get("edges").and_then(Value::as_array) {
        for edge in edges {
            let Some(node) = edge.get("node") else { continue };
            let shortcode = node.get("shortcode").and_then(Value::as_str).unwrap_or("");
            if shortcode.is_empty() {
                continue;
            }
            let is_video = node.get("is_video").and_then(Value::as_bool).unwrap_or(false);
            let url = if is_video {
                node.get("video_url")
                    .and_then(Value::as_str)
                    .or_else(|| node.get("display_url").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string()
            } else {
                node.get("display_url").and_then(Value::as_str).unwrap_or("").to_string()
            };
            if url.is_empty() {
                continue;
            }
            let caption = node
                .pointer("/edge_media_to_caption/edges")
                .and_then(Value::as_array)
                .and_then(|list| list.first())
                .and_then(|e| e.pointer("/node/text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let date = node
                .get("taken_at_timestamp")
                .and_then(Value::as_i64)
                .map(epoch_to_iso)
                .unwrap_or_default();
            let stem = url
                .split('?')
                .next()
                .unwrap_or(&url)
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| shortcode.to_string());
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "instagram".into());
            fields.insert("id".into(), shortcode.to_string());
            fields.insert("shortcode".into(), shortcode.to_string());
            fields.insert("user".into(), username.to_string());
            fields.insert("username".into(), username.to_string());
            fields.insert("date".into(), date.clone());
            fields.insert("created_at".into(), date);
            fields.insert("description".into(), caption);
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
            );
            items.push(MediaItem {
                url,
                fields,
                referer: Some(format!("https://www.instagram.com/p/{shortcode}/")),
            });
        }
    }
    let cursor = media
        .pointer("/page_info/end_cursor")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let has_next = media
        .pointer("/page_info/has_next_page")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (items, if has_next { cursor } else { None })
}

async fn fetch_profile_api(ctx: &Ctx<'_>, username: &str) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut after: Option<String> = None;
    for _page in 0..100 {
        let encoded_user =
            url::form_urlencoded::byte_serialize(username.as_bytes()).collect::<String>();
        let mut endpoint =
            format!("https://www.instagram.com/api/v1/users/web_profile_info/?username={encoded_user}");
        if let Some(cursor) = &after {
            let encoded_cursor =
                url::form_urlencoded::byte_serialize(cursor.as_bytes()).collect::<String>();
            endpoint.push_str(&format!("&after={encoded_cursor}"));
        }
        let data = ctx
            .client
            .get_json(
                &endpoint,
                &[
                    ("Accept", "application/json"),
                    ("X-IG-App-ID", "936619743392459"),
                ],
            )
            .await?;
        let (mut page_items, next) = parse_profile_page(&data, username);
        if page_items.is_empty() {
            break;
        }
        items.append(&mut page_items);
        match next {
            Some(cursor) if Some(&cursor) != after.as_ref() => after = Some(cursor),
            _ => break,
        }
        if items.len() >= 10_000 {
            break;
        }
    }
    Ok(items)
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    let pos = html.find(&marker)?;
    let rest = &html[pos..];
    let content_pos = rest.find("content=")?;
    let after = &rest[content_pos + 8..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(after[..end].replace("&amp;", "&"))
}

#[async_trait]
impl Extractor for InstagramExtractor {
    fn name(&self) -> &'static str {
        "Instagram (single posts)"
    }

    fn category(&self) -> &'static str {
        "instagram"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported instagram URL"))?;
        if let Mode::User { username } = &mode {
            // Preferred: the web_profile_info API (needs session cookies for
            // full results). Falls back to shortcodes embedded in page data.
            if let Ok(items) = fetch_profile_api(ctx, username).await {
                if !items.is_empty() {
                    return Ok(Extraction { items, queue: Vec::new() });
                }
            }
            let html = ctx
                .client
                .get_text(&format!("https://www.instagram.com/{username}/"), &[])
                .await?;
            static SHORTCODE_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            let re = SHORTCODE_RE.get_or_init(|| {
                regex::Regex::new(r#""shortcode"\s*:\s*"([^"]+)""#).unwrap()
            });
            let mut seen = std::collections::HashSet::new();
            let mut queue = Vec::new();
            for cap in re.captures_iter(&html) {
                if seen.insert(cap[1].to_string()) {
                    queue.push(format!("https://www.instagram.com/p/{}/", &cap[1]));
                }
                if queue.len() >= 100 {
                    break;
                }
            }
            return Ok(Extraction { items: Vec::new(), queue });
        }
        let shortcode = match mode {
            Mode::Post { shortcode } => shortcode,
            Mode::User { .. } => unreachable!(),
        };
        let embed_url = format!("https://www.instagram.com/p/{shortcode}/embed/captioned/");
        let html = ctx.client.get_text(&embed_url, &[]).await?;
        let media_url = og_value(&html, "og:video")
            .or_else(|| og_value(&html, "og:image"));
        let Some(media_url) = media_url else {
            return Ok(Extraction::default());
        };
        let stem = media_url
            .split('?')
            .next()
            .unwrap_or(&media_url)
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| shortcode.clone());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "instagram".into());
        fields.insert("id".into(), shortcode.clone());
        fields.insert("shortcode".into(), shortcode.clone());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
        );
        fields.insert("description".into(), og_value(&html, "og:description").unwrap_or_default());
        Ok(Extraction {
            items: vec![MediaItem {
                url: media_url,
                fields,
                referer: Some(url.to_string()),
            }],
            queue: Vec::new(),
        })
    }

    fn filename_format(&self) -> &'static str {
        "{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_post_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/p/ABC123/").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/reel/XYZ/").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/alice/").unwrap()),
            Some(Mode::User { .. })
        ));
    }

    #[test]
    fn reads_og_tags() {
        let html = r#"<meta property="og:image" content="https://cdn.example/a.jpg?x=1&amp;y=2">"#;
        assert_eq!(
            og_value(html, "og:image").as_deref(),
            Some("https://cdn.example/a.jpg?x=1&y=2")
        );
    }

    #[test]
    fn parses_profile_api_pages() {
        let data = serde_json::json!({
            "data": {"user": {"edge_owner_to_timeline_media": {
                "edges": [
                    {"node": {"shortcode": "ABC", "id": "1", "is_video": false,
                              "display_url": "https://cdn.example/a.jpg",
                              "taken_at_timestamp": 0,
                              "edge_media_to_caption": {"edges": [{"node": {"text": "hi wolf"}}]}}}
                ],
                "page_info": {"has_next_page": true, "end_cursor": "CUR1"}
            }}}
        });
        let (items, cursor) = parse_profile_page(&data, "alice");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://cdn.example/a.jpg");
        assert_eq!(items[0].fields.get("date").map(String::as_str), Some("1970-01-01T00:00:00Z"));
        assert_eq!(items[0].fields.get("description").map(String::as_str), Some("hi wolf"));
        assert_eq!(cursor.as_deref(), Some("CUR1"));
    }
}
