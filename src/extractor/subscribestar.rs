use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, range_cap, Ctx, Extraction, Extractor, MediaItem};

enum Mode {
    Post { root: String, id: String },
    User { root: String, user: String, query: String },
}

pub struct SubscribestarExtractor;

fn root_for_host(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let clean = host.trim_start_matches("www.");
    match clean {
        "subscribestar.com" => Some("https://www.subscribestar.com".into()),
        "subscribestar.adult" => Some("https://subscribestar.adult".into()),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let root = root_for_host(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    let query = url.query().unwrap_or("").to_string();
    match segments.as_slice() {
        ["posts", id] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Post {
            root,
            id: (*id).to_string(),
        }),
        [user] if !matches!(*user, "posts" | "login" | "signup" | "feed" | "explore") => {
            Some(Mode::User {
                root,
                user: (*user).to_string(),
                query,
            })
        }
        _ => None,
    }
}

fn unescape_html(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn between<'a>(text: &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = text.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &text[start..];
    match rest.find(end) {
        Some(stop) => &rest[..stop],
        None => "",
    }
}

fn doc_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="doc_preview[" ]"#).unwrap())
}

fn audio_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="audio_preview-data[" ]"#).unwrap())
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn extract_post_items(root: &str, post_html: &str, fallback_author: &str, out: &mut Vec<MediaItem>) {
    let post_id = between(post_html, "data-id=\"", "\"").to_string();
    let raw_author = unescape_html(between(post_html, "class=\"star_link\" href=\"/", "\""));
    let author = if raw_author.is_empty() {
        let alt = unescape_html(between(post_html, "href=\"/", "\""));
        if alt.is_empty() { fallback_author.to_string() } else { alt }
    } else {
        raw_author
    };

    let mut media_entries: Vec<(String, String, String)> = Vec::new();
    let gallery_raw = between(post_html, "data-gallery=\"", "\"");
    if !gallery_raw.is_empty() {
        let decoded = unescape_html(gallery_raw);
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&decoded) {
            for item in arr {
                let Some(u) = item.get("url").and_then(Value::as_str) else { continue };
                if u.contains("/previews") {
                    continue;
                }
                let id = str_val(item.get("id"));
                let name = item
                    .get("name")
                    .or_else(|| item.get("original_filename"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                media_entries.push((id, u.to_string(), name));
            }
        }
    }

    let docs = between(post_html, "class=\"uploads-docs\"", "class=\"post-edit_form\"");
    if !docs.is_empty() {
        for att in doc_split_re().split(docs).skip(1) {
            let id = between(att, "data-upload-id=\"", "\"").to_string();
            let name = unescape_html(between(att, "doc_preview-title\">", "<"));
            let u = unescape_html(between(att, "href=\"", "\""));
            if !u.is_empty() {
                media_entries.push((id, u, name));
            }
        }
    }

    let audios = between(post_html, "class=\"uploads-audios\"", "class=\"post-edit_form\"");
    if !audios.is_empty() {
        for aud in audio_split_re().split(audios).skip(1) {
            let id = between(aud, "data-upload-id=\"", "\"").to_string();
            let name = unescape_html(between(aud, "audio_preview-title\">", "<"));
            let u = unescape_html(between(aud, "src=\"", "\""));
            if !u.is_empty() {
                media_entries.push((id, u, name));
            }
        }
    }

    let count = media_entries.len();
    for (idx, (mid, raw_url, name)) in media_entries.into_iter().enumerate() {
        let abs_url = if raw_url.starts_with('/') {
            format!("{root}{raw_url}")
        } else {
            raw_url
        };
        let ext = if !name.is_empty() {
            name.rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .or_else(|| extension_from_url(&abs_url))
                .unwrap_or_else(|| "jpg".into())
        } else {
            extension_from_url(&abs_url).unwrap_or_else(|| "jpg".into())
        };
        let id_part = if mid.is_empty() { (idx + 1).to_string() } else { mid };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "subscribestar".into());
        fields.insert("id".into(), id_part.clone());
        fields.insert("post_id".into(), post_id.clone());
        fields.insert("author_name".into(), author.clone());
        fields.insert("user".into(), author.clone());
        fields.insert("num".into(), (idx + 1).to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("{post_id}_{id_part}"));
        fields.insert("extension".into(), ext);
        out.push(MediaItem {
            url: abs_url,
            fields,
            referer: Some(format!("{root}/")),
        });
    }
}

#[async_trait]
impl Extractor for SubscribestarExtractor {
    fn name(&self) -> &'static str {
        "SubscribeStar"
    }

    fn category(&self) -> &'static str {
        "subscribestar"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported subscribestar URL"))?;
        match mode {
            Mode::Post { root, id } => {
                let html = ctx.client.get_text(&format!("{root}/posts/{id}"), &[]).await?;
                let mut items = Vec::new();
                extract_post_items(&root, &html, "", &mut items);
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::User { root, user, query } => {
                let first_url = if query.is_empty() {
                    format!("{root}/{user}")
                } else {
                    format!("{root}/{user}?{query}")
                };
                let mut page_html = ctx.client.get_text(&first_url, &[]).await?;
                let cap = range_cap(ctx);
                let mut items = Vec::new();
                for _ in 0..200 {
                    let posts: Vec<&str> = page_html.split("<div class=\"post ").skip(1).collect();
                    if posts.is_empty() {
                        break;
                    }
                    for post in &posts {
                        extract_post_items(&root, post, &user, &mut items);
                    }
                    if cap.is_some_and(|cap| items.len() >= cap) {
                        break;
                    }
                    let next = between(
                        posts.last().copied().unwrap_or(""),
                        "data-role=\"infinite_scroll-next_page\" href=\"",
                        "\"",
                    );
                    if next.is_empty() {
                        break;
                    }
                    let next_url = format!("{root}{}", unescape_html(next));
                    let resp = ctx.client.get_json(&next_url, &[]).await?;
                    let Some(html) = resp.get("html").and_then(Value::as_str) else {
                        break;
                    };
                    page_html = html.to_string();
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{author_name}"
    }

    fn filename_format(&self) -> &'static str {
        "{post_id}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_subscribestar_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.subscribestar.com/posts/12345").unwrap()),
            Some(Mode::Post { id, .. }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://subscribestar.adult/alice?tag=art").unwrap()),
            Some(Mode::User { user, .. }) if user == "alice"
        ));
    }

    #[test]
    fn extracts_gallery_and_docs_from_post() {
        let html = r#"data-id="77" data-gallery="[&quot;bad&quot;, {&quot;id&quot;: 1, &quot;url&quot;: &quot;/uploads/img.png&quot;}, {&quot;id&quot;: 2, &quot;url&quot;: &quot;/previews/p.jpg&quot;}]" class="star_link" href="/alice">"#;
        let mut items = Vec::new();
        extract_post_items("https://www.subscribestar.com", html, "alice", &mut items);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://www.subscribestar.com/uploads/img.png");
    }
}
