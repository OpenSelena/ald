use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://imgchest.com";
const API_ROOT: &str = "https://api.imgchest.com";

enum Mode {
    Gallery { id: String },
    User { user: String },
}

pub struct ImagechestExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("imgchest.com") | Some("www.imgchest.com")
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
        ["p", id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Some(Mode::Gallery {
                id: (*id).to_string(),
            })
        }
        ["u", user, ..] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
        }),
        _ => None,
    }
}

fn items_from_post_value(id: &str, post: &Value, files_key: &str) -> Vec<MediaItem> {
    let title = post
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = post
        .get("username")
        .or_else(|| post.pointer("/user/name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let files = post
        .get(files_key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let count = files.len();
    let mut items = Vec::with_capacity(count);
    for (idx, f) in files.iter().enumerate() {
        let Some(link) = f.get("link").and_then(Value::as_str) else {
            continue;
        };
        let num = idx + 1;
        let ext = extension_from_url(link).unwrap_or_else(|| "jpg".to_string());
        let file_id = f
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "imagechest".into());
        fields.insert("id".into(), id.to_string());
        fields.insert("gallery_id".into(), id.to_string());
        fields.insert("file_id".into(), file_id);
        fields.insert("title".into(), title.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("imagechest_{id}_{num:02}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: link.to_string(),
            fields,
            referer: Some(format!("{ROOT}/p/{id}")),
        });
    }
    items
}

fn parse_data_page(id: &str, html: &str) -> Result<Vec<MediaItem>> {
    if html.contains("<title>Not Found</title>") {
        return Err(anyhow!("imgchest {id}: gallery not found"));
    }
    let raw = between(html, "data-page=\"", "\"");
    if raw.is_empty() {
        return Err(anyhow!("imgchest {id}: missing data-page JSON"));
    }
    let decoded = unescape_html(raw);
    let val: Value = serde_json::from_str(&decoded)
        .map_err(|e| anyhow!("imgchest {id}: invalid data-page JSON: {e}"))?;
    let post = val
        .pointer("/props/post")
        .ok_or_else(|| anyhow!("imgchest {id}: missing props.post"))?;
    Ok(items_from_post_value(id, post, "files"))
}

#[async_trait]
impl Extractor for ImagechestExtractor {
    fn name(&self) -> &'static str {
        "ImageChest"
    }

    fn category(&self) -> &'static str {
        "imagechest"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imagechest URL"))?;
        match mode {
            Mode::Gallery { id } => {
                if let Some(token) = ctx
                    .config
                    .extractor_value("imagechest", "access-token")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let bearer = format!("Bearer {token}");
                    let resp = ctx
                        .client
                        .get_json(
                            &format!("{API_ROOT}/v1/post/{id}"),
                            &[("Authorization", &bearer)],
                        )
                        .await?;
                    let post = resp
                        .get("data")
                        .ok_or_else(|| anyhow!("imgchest API {id}: missing data"))?;
                    return Ok(Extraction {
                        items: items_from_post_value(&id, post, "images"),
                        queue: Vec::new(),
                    });
                }

                let html = ctx.client.get_text(&format!("{ROOT}/p/{id}"), &[]).await?;
                Ok(Extraction {
                    items: parse_data_page(&id, &html)?,
                    queue: Vec::new(),
                })
            }
            Mode::User { user } => {
                let enc = utf8_percent_encode(&user, NON_ALPHANUMERIC).to_string();
                let mut queue = Vec::new();
                for page in 1..=200 {
                    let api_url = format!(
                        "{ROOT}/api/posts?page={page}&sort=new&tag=&q=&username={enc}&nsfw=true"
                    );
                    let resp = ctx.client.get_json(&api_url, &[]).await?;
                    let arr = resp
                        .get("data")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if arr.is_empty() {
                        break;
                    }
                    for entry in arr {
                        if let Some(link) = entry.get("link").and_then(Value::as_str) {
                            queue.push(link.to_string());
                        }
                    }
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
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://imgchest.com/p/abcdefghijk").unwrap()),
            Some(Mode::Gallery { id }) if id == "abcdefghijk"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://imgchest.com/u/alice").unwrap()),
            Some(Mode::User { user }) if user == "alice"
        ));
    }

    #[test]
    fn inertia_and_api_parsing() {
        let html = r#"<div id="app" data-page="{&quot;props&quot;:{&quot;post&quot;:{&quot;title&quot;:&quot;Set 1&quot;,&quot;username&quot;:&quot;alice&quot;,&quot;files&quot;:[{&quot;id&quot;:&quot;f1&quot;,&quot;link&quot;:&quot;https://cdn.imgchest.com/files/a.png&quot;}]}}}"></div>"#;
        let items = parse_data_page("abcdefghijk", html).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://cdn.imgchest.com/files/a.png");
        assert_eq!(items[0].fields["title"], "Set 1");

        let api_post = json!({
            "title": "API Set",
            "images": [{ "id": "f2", "link": "https://cdn.imgchest.com/files/b.jpg" }]
        });
        let api_items = items_from_post_value("xyz123", &api_post, "images");
        assert_eq!(api_items[0].url, "https://cdn.imgchest.com/files/b.jpg");
    }
}
