use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, range_cap, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://tenor.com";
const API_URL: &str = "https://tenor.googleapis.com/v2/search";
const API_KEY: &str = "AIzaSyC-P6_qz3FzCoXGLk6tgitZo4jEJ5mLzD8";

#[derive(Debug, Clone)]
enum Mode {
    Image { id: String },
    Search { query: String, search_tags: Option<String> },
}

pub struct TenorExtractor;

fn is_locale_prefix(seg: &str) -> bool {
    let bytes = seg.as_bytes();
    (bytes.len() == 2 && bytes.iter().all(u8::is_ascii_alphabetic))
        || (bytes.len() == 5
            && bytes[2] == b'-'
            && bytes[..2].iter().all(u8::is_ascii_alphabetic)
            && bytes[3..].iter().all(u8::is_ascii_alphabetic))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "tenor.com" && host != "www.tenor.com" {
        return None;
    }
    let raw: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let segments = match raw.first() {
        Some(first) if is_locale_prefix(first) && raw.len() > 1 => &raw[1..],
        _ => raw.as_slice(),
    };
    match segments {
        ["view", slug] if !slug.is_empty() => {
            let id = slug.rsplit('-').next().unwrap_or(slug);
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                Some(Mode::Image { id: id.to_string() })
            } else {
                None
            }
        }
        ["search", raw_q] if !raw_q.is_empty() => {
            let decoded = percent_decode_str(raw_q).decode_utf8_lossy().into_owned();
            let stripped = match decoded.rsplit_once('-') {
                Some((rest, "gifs")) => rest,
                _ => decoded.as_str(),
            };
            let q = stripped.replace('-', " ");
            Some(Mode::Search {
                query: q.clone(),
                search_tags: Some(q),
            })
        }
        ["users" | "official", user] if !user.is_empty() => Some(Mode::Search {
            query: format!("@{user}"),
            search_tags: None,
        }),
        _ => None,
    }
}

fn select_gif_item(gif: &Value, formats: &[String], search_tags: Option<&str>) -> Option<MediaItem> {
    let id = gif.get("id").and_then(Value::as_str).unwrap_or("");
    let media_formats = gif.get("media_formats")?.as_object()?;
    let (fmt_name, media_obj) = formats
        .iter()
        .find_map(|f| media_formats.get(f).map(|v| (f.as_str(), v)))?;
    let media_url = media_obj.get("url").and_then(Value::as_str).filter(|s| !s.is_empty())?;

    let raw_title = gif.get("h1_title").and_then(Value::as_str).unwrap_or("");
    let title = raw_title.strip_suffix(" GIF").unwrap_or(raw_title);
    let user = gif
        .pointer("/user/username")
        .and_then(Value::as_str)
        .unwrap_or("");

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "tenor".into());
    if !id.is_empty() {
        fields.insert("id".into(), id.to_string());
    }
    if !title.is_empty() {
        fields.insert("title".into(), title.to_string());
    }
    if !user.is_empty() {
        fields.insert("user".into(), user.to_string());
    }
    if let Some(tags) = search_tags.filter(|s| !s.is_empty()) {
        fields.insert("search_tags".into(), tags.to_string());
    }
    fields.insert("format".into(), fmt_name.to_string());
    fields.insert(
        "filename".into(),
        if title.is_empty() {
            id.to_string()
        } else {
            format!("{id} {title}")
        },
    );
    if let Some(ext) = extension_from_url(media_url) {
        fields.insert("extension".into(), ext);
    }

    Some(MediaItem {
        url: media_url.to_string(),
        fields,
        referer: Some(format!("{ROOT}/")),
    })
}

fn build_search_url(query: &str, pos: Option<&str>) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("appversion", "browser-r20250225-1");
    ser.append_pair("prettyPrint", "false");
    ser.append_pair("key", API_KEY);
    ser.append_pair("client_key", "tenor_web");
    ser.append_pair("locale", "en");
    ser.append_pair("q", query);
    ser.append_pair("limit", "50");
    ser.append_pair("contentfilter", "low");
    ser.append_pair(
        "media_filter",
        "gif,gif_transparent,mediumgif,tinygif,tinygif_transparent,webp,webp_transparent,tinywebp,tinywebp_transparent,tinymp4,mp4,webm,originalgif,gifpreview",
    );
    ser.append_pair("component", "web_desktop");
    if let Some(p) = pos.filter(|s| !s.is_empty()) {
        ser.append_pair("pos", p);
    }
    format!("{API_URL}?{}", ser.finish())
}

#[async_trait]
impl Extractor for TenorExtractor {
    fn name(&self) -> &'static str {
        "Tenor"
    }

    fn category(&self) -> &'static str {
        "tenor"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Tenor URL"))?;
        let formats: Vec<String> = ctx
            .config
            .extractor_value("tenor", "format")
            .and_then(|v| {
                v.as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .or_else(|| {
                        v.as_str().map(|s| {
                            s.split(',')
                                .map(|p| p.trim().to_string())
                                .filter(|p| !p.is_empty())
                                .collect()
                        })
                    })
            })
            .unwrap_or_else(|| {
                vec![
                    "gif".to_string(),
                    "mp4".to_string(),
                    "webm".to_string(),
                    "webp".to_string(),
                ]
            });

        let mut items = Vec::new();
        match mode {
            Mode::Image { id } => {
                let page_url = format!("{ROOT}/view/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let after = html
                    .split_once(r#"id="store-cache""#)
                    .map(|(_, r)| r)
                    .unwrap_or("");
                let json_raw = between(after, ">", "</script>");
                let data: Value = serde_json::from_str(json_raw)?;
                if let Some(by_id) = data.pointer("/gifs/byId").and_then(Value::as_object) {
                    if let Some((_, entry)) = by_id.iter().next() {
                        if let Some(gif) = entry.pointer("/results/0") {
                            if let Some(item) = select_gif_item(gif, &formats, None) {
                                items.push(item);
                            }
                        }
                    }
                }
            }
            Mode::Search { query, search_tags } => {
                let headers = [("Referer", "https://tenor.com/"), ("Origin", ROOT)];
                let cap = range_cap(ctx);
                let mut pos: Option<String> = None;
                for _ in 0..100 {
                    let api_url = build_search_url(&query, pos.as_deref());
                    let resp = ctx.client.get_json(&api_url, &headers).await?;
                    if let Some(results) = resp.get("results").and_then(Value::as_array) {
                        for gif in results {
                            if let Some(item) = select_gif_item(gif, &formats, search_tags.as_deref()) {
                                items.push(item);
                            }
                        }
                    }
                    if cap.is_some_and(|cap| items.len() >= cap) {
                        break;
                    }
                    let next = resp
                        .get("next")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if next.is_none() {
                        break;
                    }
                    pos = next;
                }
            }
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
    fn filename_format(&self) -> &'static str {
        "{id}{title:? //}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        for raw in [
            "https://tenor.com/view/happy-cat-12345678",
            "https://tenor.com/en-GB/search/cute-cats-gifs",
            "https://tenor.com/users/alice",
        ] {
            assert!(TenorExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn picks_preferred_format() {
        let gif = json!({
            "id": "12345678",
            "h1_title": "Happy Cat GIF",
            "media_formats": {
                "gif": { "url": "https://media.tenor.com/a/cat.gif" },
                "mp4": { "url": "https://media.tenor.com/a/cat.mp4" }
            }
        });
        let item = select_gif_item(&gif, &["mp4".into(), "gif".into()], None).unwrap();
        assert_eq!(item.url, "https://media.tenor.com/a/cat.mp4");
        assert_eq!(item.fields.get("title").map(String::as_str), Some("Happy Cat"));
    }
}
