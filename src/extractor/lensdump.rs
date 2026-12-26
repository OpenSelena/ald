use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://lensdump.com";

#[derive(Debug, Clone)]
enum Mode {
    Album { id: String, query: Option<String> },
    Image { key: String },
    UserAlbums { user: String, query: Option<String> },
}

pub struct LensdumpExtractor;

fn img_host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:(?:i\d?\.)?lensdump\.com|[a-z0-9]+\.l3n\.co)$").unwrap())
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !img_host_re().is_match(&host) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let query = url.query().filter(|q| !q.is_empty()).map(str::to_string);

    if host == "lensdump.com" {
        match segments.as_slice() {
            ["a", id] if is_word(id) => Some(Mode::Album {
                id: (*id).to_string(),
                query,
            }),
            ["i", key] if is_word(key) => Some(Mode::Image {
                key: (*key).to_string(),
            }),
            [user] | [user, "albums"]
                if *user != "a" && *user != "i" && !user.contains('.') =>
            {
                Some(Mode::UserAlbums {
                    user: (*user).to_string(),
                    query,
                })
            }
            _ => None,
        }
    } else {
        let key = match segments.as_slice() {
            ["i", key] | [key] => key.split('.').next().unwrap_or(key),
            _ => return None,
        };
        is_word(key).then(|| Mode::Image {
            key: key.to_string(),
        })
    }
}

fn next_pagination_url(html: &str) -> Option<String> {
    let tag = between(html, r#" data-pagination="next""#, ">");
    if tag.is_empty() {
        return None;
    }
    let href = unescape_html(between(tag, r#"href=""#, "\""));
    (!href.is_empty()).then(|| join_url(ROOT, &href))
}

fn parse_album_page(html: &str, album_id: &str) -> Vec<MediaItem> {
    let album_title = unescape_html(between(html, r#"property="og:title" content=""#, "\""))
        .trim()
        .to_string();
    let mut items = Vec::new();
    for block in html.split(r#" class="list-item "#).skip(1) {
        let tag = block.split('>').next().unwrap_or("");
        let raw_obj = {
            let single = between(tag, "data-object='", "'");
            if !single.is_empty() {
                single
            } else {
                between(tag, r#"data-object=""#, "\"")
            }
        };
        if raw_obj.is_empty() {
            continue;
        }
        let decoded = percent_decode_str(raw_obj).decode_utf8_lossy();
        let Ok(data) = serde_json::from_str::<Value>(&decoded) else {
            continue;
        };
        let Some(img_url) = data.get("url").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let image_id = data.get("name").and_then(Value::as_str).unwrap_or("");
        let img_title = data
            .get("title")
            .and_then(Value::as_str)
            .map(unescape_html)
            .unwrap_or_default();
        let ext = data
            .get("extension")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| extension_from_url(img_url));

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "lensdump".into());
        fields.insert("gallery_id".into(), album_id.to_string());
        if !album_title.is_empty() {
            fields.insert("album_title".into(), album_title.clone());
        }
        if !image_id.is_empty() {
            fields.insert("id".into(), image_id.to_string());
        }
        if !img_title.is_empty() {
            fields.insert("image_title".into(), img_title);
        }
        if !album_title.is_empty() {
            fields.insert("title".into(), album_title.clone());
        }
        fields.insert(
            "filename".into(),
            if image_id.is_empty() {
                format!("lensdump_{album_id}")
            } else {
                image_id.to_string()
            },
        );
        if let Some(e) = ext {
            fields.insert("extension".into(), e);
        }

        items.push(MediaItem {
            url: img_url.to_string(),
            fields,
            referer: Some(format!("{ROOT}/a/{album_id}")),
        });
    }
    items
}

fn parse_single_image_html(html: &str, key: &str) -> Option<MediaItem> {
    let title = unescape_html(between(html, r#"property="og:title" content=""#, "\""));
    let img_url = unescape_html(between(html, r#"property="og:image" content=""#, "\""));
    if img_url.is_empty() {
        return None;
    }
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "lensdump".into());
    fields.insert("id".into(), key.to_string());
    if !title.is_empty() {
        fields.insert("title".into(), title.clone());
    }
    fields.insert("filename".into(), key.to_string());
    if let Some(ext) = extension_from_url(&img_url) {
        fields.insert("extension".into(), ext);
    }
    Some(MediaItem {
        url: img_url,
        fields,
        referer: Some(format!("{ROOT}/i/{key}")),
    })
}

#[async_trait]
impl Extractor for LensdumpExtractor {
    fn name(&self) -> &'static str {
        "Lensdump"
    }

    fn category(&self) -> &'static str {
        "lensdump"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        // gallery-dl sets this so adult images are rendered instead of the
        // "This file is marked as adult content" placeholder.
        ctx.client
            .set_cookie(ROOT, "ld_nsfw_ok=1; Domain=lensdump.com; Path=/");
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Lensdump URL"))?;
        match mode {
            Mode::Image { key } => {
                let page_url = format!("{ROOT}/i/{key}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut item = parse_single_image_html(&html, &key)
                    .ok_or_else(|| anyhow!("lensdump {key}: image not found"))?;
                item.fields.insert("_directory_format".into(), "{category}".into());
                item.fields.insert(
                    "_filename_format".into(),
                    "{category}_{id}{title:?_//}.{extension}".into(),
                );
                item.fields.insert("_archive_format".into(), "{id}".into());
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::Album { id, query } => {
                let start = match query {
                    Some(q) => format!("{ROOT}/a/{id}/?{q}"),
                    None => format!("{ROOT}/a/{id}"),
                };
                let mut curr = Some(start);
                let mut visited = HashSet::new();
                let mut items = Vec::new();
                while let Some(page_url) = curr {
                    if !visited.insert(page_url.clone()) || visited.len() > 200 {
                        break;
                    }
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    items.extend(parse_album_page(&html, &id));
                    curr = next_pagination_url(&html);
                }
                let count = items.len();
                for (idx, item) in items.iter_mut().enumerate() {
                    item.fields.insert("num".into(), (idx + 1).to_string());
                    item.fields.insert("count".into(), count.to_string());
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::UserAlbums { user, query } => {
                let start = match query {
                    Some(q) => format!("{ROOT}/{user}/?{q}"),
                    None => format!("{ROOT}/{user}/?sort=date_asc&page=1"),
                };
                let mut curr = Some(start);
                let mut visited = HashSet::new();
                let mut queue = Vec::new();
                let mut seen_albums = HashSet::new();
                while let Some(page_url) = curr {
                    if !visited.insert(page_url.clone()) || visited.len() > 200 {
                        break;
                    }
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    for chunk in html.split(r#"data-url-short=""#).skip(1) {
                        let path = unescape_html(chunk.split('"').next().unwrap_or(""));
                        if !path.is_empty() {
                            let album_url = join_url(ROOT, &path);
                            if seen_albums.insert(album_url.clone()) {
                                queue.push(album_url);
                            }
                        }
                    }
                    curr = next_pagination_url(&html);
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://lensdump.com/a/abc12",
            "https://lensdump.com/i/xyz99",
            "https://a.l3n.co/xyz99",
            "https://lensdump.com/alice",
            "https://i.lensdump.com/i/xyz99.png",
        ] {
            assert!(LensdumpExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_album_object() {
        let html = r#"
            <meta property="og:title" content="Sample Album">
            <div class="list-item " data-object='{"name":"xyz","url":"https://i.lensdump.com/i/xyz.png","title":"Pic","extension":"png"}'></div>
        "#;
        let items = parse_album_page(html, "alb1");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://i.lensdump.com/i/xyz.png");
        assert_eq!(items[0].fields.get("album_title").map(String::as_str), Some("Sample Album"));
    }
}
