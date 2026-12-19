use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://unsplash.com";

enum Mode {
    Image { id: String },
    User { user: String, likes: bool },
    Collection { id: String, title: String },
    Search { query: String, extra: Vec<(String, String)> },
}

pub struct UnsplashExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("unsplash.com") | Some("www.unsplash.com")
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
        ["photos", id] => Some(Mode::Image {
            id: (*id).to_string(),
        }),
        [at_user] if at_user.starts_with('@') => Some(Mode::User {
            user: at_user[1..].to_string(),
            likes: false,
        }),
        [at_user, "likes"] if at_user.starts_with('@') => Some(Mode::User {
            user: at_user[1..].to_string(),
            likes: true,
        }),
        ["collections", id] => Some(Mode::Collection {
            id: (*id).to_string(),
            title: String::new(),
        }),
        ["collections", id, title] => Some(Mode::Collection {
            id: (*id).to_string(),
            title: (*title).to_string(),
        }),
        ["s", "photos", query] => Some(Mode::Search {
            query: query.replace('-', " "),
            extra: url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        }),
        _ => None,
    }
}

fn photo_to_item(photo: &Value, fmt: &str, folder_hint: &str) -> Option<MediaItem> {
    let id = photo.get("id").and_then(Value::as_str)?.to_string();
    let img_url = photo
        .pointer(&format!("/urls/{fmt}"))
        .or_else(|| photo.pointer("/urls/raw"))
        .or_else(|| photo.pointer("/urls/full"))
        .and_then(Value::as_str)?
        .to_string();
    let username = photo
        .pointer("/user/username")
        .and_then(Value::as_str)
        .unwrap_or(folder_hint)
        .to_string();
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "unsplash".into());
    fields.insert("id".into(), id.clone());
    fields.insert(
        "user".into(),
        serde_json::json!({"username": username}).to_string(),
    );
    fields.insert("username".into(), username);
    fields.insert("filename".into(), id);
    fields.insert("extension".into(), "jpg".into());
    Some(MediaItem {
        url: img_url,
        fields,
        referer: Some(format!("{ROOT}/")),
    })
}

async fn paginate_photos(
    ctx: &Ctx<'_>,
    endpoint: &str,
    extra: &[(&str, &str)],
    wrapped_results: bool,
    fmt: &str,
    folder_hint: &str,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    for page in 1..=100u32 {
        let mut url = Url::parse(&format!("{ROOT}{endpoint}"))?;
        {
            let mut qp = url.query_pairs_mut();
            for (k, v) in extra {
                qp.append_pair(k, v);
            }
            qp.append_pair("per_page", "20");
            qp.append_pair("page", &page.to_string());
        }
        let resp = ctx.client.get_json(url.as_str(), &[]).await?;
        let arr_opt = if wrapped_results {
            resp.get("results").and_then(Value::as_array)
        } else {
            resp.as_array()
        };
        let Some(arr) = arr_opt else { break };
        for photo in arr {
            if let Some(item) = photo_to_item(photo, fmt, folder_hint) {
                items.push(item);
            }
        }
        if arr.len() < 20 {
            break;
        }
    }
    Ok(items)
}

#[async_trait]
impl Extractor for UnsplashExtractor {
    fn name(&self) -> &'static str {
        "Unsplash"
    }

    fn category(&self) -> &'static str {
        "unsplash"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported unsplash URL"))?;
        let fmt = ctx
            .config
            .extractor_value("unsplash", "format")
            .and_then(Value::as_str)
            .unwrap_or("raw");

        match mode {
            Mode::Image { id } => {
                let photo = ctx
                    .client
                    .get_json(&format!("{ROOT}/napi/photos/{id}"), &[])
                    .await?;
                let item = photo_to_item(&photo, fmt, "")
                    .ok_or_else(|| anyhow!("unsplash {id}: missing image URL"))?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::User { user, likes } => {
                let ep = if likes {
                    format!("/napi/users/{user}/likes")
                } else {
                    format!("/napi/users/{user}/photos")
                };
                let items = paginate_photos(ctx, &ep, &[("order_by", "latest")], false, fmt, &user).await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Collection { id, title } => {
                let hint = if title.is_empty() { id.clone() } else { title };
                let items = paginate_photos(
                    ctx,
                    &format!("/napi/collections/{id}/photos"),
                    &[("order_by", "latest")],
                    false,
                    fmt,
                    &hint,
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Search { query, extra } => {
                let mut params: Vec<(&str, &str)> = vec![("query", query.as_str())];
                for (k, v) in &extra {
                    if k != "page" && k != "per_page" {
                        params.push((k.as_str(), v.as_str()));
                    }
                }
                let items = paginate_photos(ctx, "/napi/search/photos", &params, true, fmt, &query).await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[username]}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}.{extension}"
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
    fn matches_unsplash_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://unsplash.com/photos/AbC123").unwrap()),
            Some(Mode::Image { id }) if id == "AbC123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://unsplash.com/@alice/likes").unwrap()),
            Some(Mode::User { user, likes: true }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://unsplash.com/s/photos/mountain-lake").unwrap()),
            Some(Mode::Search { query, .. }) if query == "mountain lake"
        ));
    }

    #[test]
    fn picks_raw_format() {
        let p = json!({
            "id": "x1",
            "user": { "username": "alice" },
            "urls": { "raw": "https://images.unsplash.com/photo-1" }
        });
        let item = photo_to_item(&p, "raw", "").unwrap();
        assert_eq!(item.url, "https://images.unsplash.com/photo-1");
    }
}
