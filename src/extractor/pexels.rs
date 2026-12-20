use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.pexels.com";
const API_ROOT: &str = "https://www.pexels.com/en-us/api";

enum Mode {
    Photo { slug: String },
    Collection { id: String, slug: String },
    Search { query: String },
    User { id: String },
}

pub struct PexelsExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("pexels.com") | Some("www.pexels.com")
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
        ["photo", slug] => Some(Mode::Photo {
            slug: (*slug).to_string(),
        }),
        ["collections", slug] => {
            let id = slug.rsplit('-').next().unwrap_or(slug).to_string();
            Some(Mode::Collection {
                id,
                slug: (*slug).to_string(),
            })
        }
        ["search", query] => Some(Mode::Search {
            query: (*query).to_string(),
        }),
        [at_user] if at_user.starts_with('@') => {
            let trimmed = &at_user[1..];
            let id = trimmed
                .rsplit('-')
                .next()
                .filter(|s| s.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or(at_user)
                .to_string();
            Some(Mode::User { id })
        }
        _ => None,
    }
}

fn api_headers() -> [(&'static str, &'static str); 7] {
    [
        ("Accept", "*/*"),
        ("Content-Type", "application/json"),
        ("secret-key", "H2jk9uKnhRmL6WPwh89zBezWvr"),
        ("X-Client-Type", "react"),
        ("Sec-Fetch-Dest", "empty"),
        ("Sec-Fetch-Mode", "cors"),
        ("Sec-Fetch-Site", "same-origin"),
    ]
}

fn nameext_from_name(raw: &str) -> (String, String) {
    let tail = raw.split(['?', '#']).next().unwrap_or(raw).rsplit('/').next().unwrap_or(raw);
    match tail.rsplit_once('.') {
        Some((stem, ext)) => (stem.to_string(), ext.to_ascii_lowercase()),
        None => (tail.to_string(), String::new()),
    }
}

fn post_to_item(raw: &Value, folder_hint: &str) -> Option<MediaItem> {
    let post = raw.get("attributes").unwrap_or(raw);
    let id = post
        .get("id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .or_else(|| raw.get("id").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();

    let (dl_url, filename, ext) = if let Some(img) = post.get("image") {
        let dl = img.get("download_link").and_then(Value::as_str)?;
        let clean = dl.split('?').next().unwrap_or(dl).to_string();
        let dl_name = Url::parse(dl)
            .ok()
            .and_then(|u| {
                u.query_pairs()
                    .find(|(k, _)| k == "dl")
                    .map(|(_, v)| v.into_owned())
            })
            .filter(|s| !s.is_empty());
        let (mut stem, mut e) = dl_name
            .as_deref()
            .map(nameext_from_name)
            .unwrap_or_else(|| nameext_from_name(&clean));
        if e.is_empty() {
            e = extension_from_url(&clean).unwrap_or_else(|| "jpg".into());
        }
        if stem.is_empty() {
            stem = id.clone();
        }
        (clean, stem, e)
    } else {
        let vid = post.get("video")?;
        let dl = vid.get("download_link").and_then(Value::as_str)?.to_string();
        let src = vid.get("src").and_then(Value::as_str).unwrap_or(&dl);
        let (mut stem, mut e) = nameext_from_name(src);
        if e.is_empty() {
            e = extension_from_url(src).unwrap_or_else(|| "mp4".into());
        }
        if stem.is_empty() {
            stem = id.clone();
        }
        (dl, stem, e)
    };

    let user = post
        .pointer("/user/slug")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(folder_hint)
        .to_string();
    let user_obj = post
        .get("user")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"slug": user}));
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "pexels".into());
    fields.insert("id".into(), id);
    fields.insert("user".into(), user_obj.to_string());
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), ext);
    Some(MediaItem {
        url: dl_url,
        fields,
        referer: Some(format!("{ROOT}/")),
    })
}

async fn paginate_v3(
    ctx: &Ctx<'_>,
    endpoint: &str,
    extra: &[(&str, &str)],
    folder_hint: &str,
    meta_fields: &[(&str, &str)],
    directory_override: Option<&str>,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    for page in 1..=100u64 {
        let mut url = Url::parse(&format!("{API_ROOT}{endpoint}"))?;
        {
            let mut qp = url.query_pairs_mut();
            for (k, v) in extra {
                qp.append_pair(k, v);
            }
            qp.append_pair("page", &page.to_string());
            qp.append_pair("per_page", "24");
        }
        let resp = ctx.client.get_json(url.as_str(), &api_headers()).await?;
        if let Some(arr) = resp.get("data").and_then(Value::as_array) {
            for post in arr {
                if let Some(mut item) = post_to_item(post, folder_hint) {
                    for (k, v) in meta_fields {
                        item.fields.insert((*k).into(), (*v).to_string());
                    }
                    if let Some(dir) = directory_override {
                        item.fields.insert("_directory_format".into(), dir.to_string());
                    }
                    items.push(item);
                }
            }
        }
        let cur = resp
            .pointer("/pagination/current_page")
            .and_then(Value::as_u64)
            .unwrap_or(page);
        let total = resp
            .pointer("/pagination/total_pages")
            .and_then(Value::as_u64)
            .unwrap_or(cur);
        if cur >= total {
            break;
        }
    }
    Ok(items)
}

fn extract_next_data(html: &str) -> Option<Value> {
    let marker = "<script id=\"__NEXT_DATA__\" type=\"application/json\">";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find("</script>")?;
    serde_json::from_str(&rest[..end]).ok()
}

#[async_trait]
impl Extractor for PexelsExtractor {
    fn name(&self) -> &'static str {
        "Pexels"
    }

    fn category(&self) -> &'static str {
        "pexels"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported pexels URL"))?;
        match mode {
            Mode::Photo { slug } => {
                let html = ctx.client.get_text(&format!("{ROOT}/photo/{slug}/"), &[]).await?;
                let next = extract_next_data(&html)
                    .ok_or_else(|| anyhow!("pexels {slug}: missing __NEXT_DATA__"))?;
                let medium = next
                    .pointer("/props/pageProps/medium")
                    .ok_or_else(|| anyhow!("pexels {slug}: missing medium data"))?;
                let item = post_to_item(medium, "")
                    .ok_or_else(|| anyhow!("pexels {slug}: missing download link"))?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::Collection { id, slug } => {
                let items = paginate_v3(
                    ctx,
                    &format!("/v3/collections/{id}/media"),
                    &[],
                    &slug,
                    &[("collection", slug.as_str()), ("collection_id", id.as_str())],
                    Some("{category}/Collections/{collection}"),
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Search { query } => {
                let items = paginate_v3(
                    ctx,
                    "/v3/search/photos",
                    &[
                        ("query", &query),
                        ("orientation", "all"),
                        ("size", "all"),
                        ("color", "all"),
                        ("sort", "popular"),
                    ],
                    &query,
                    &[("search_tags", query.as_str())],
                    Some("{category}/Searches/{search_tags}"),
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::User { id } => {
                let items = paginate_v3(
                    ctx,
                    &format!("/v3/users/{id}/media/recent"),
                    &[],
                    &id,
                    &[],
                    Some("{category}/@{user[slug]}"),
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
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
    fn matches_pexels_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pexels.com/photo/sunset-12345/").unwrap()),
            Some(Mode::Photo { slug }) if slug == "sunset-12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pexels.com/collections/nature-a1b2c3/").unwrap()),
            Some(Mode::Collection { id, .. }) if id == "a1b2c3"
        ));
    }

    #[test]
    fn extracts_photo_download_url() {
        let raw = json!({
            "attributes": {
                "id": 999,
                "image": { "download_link": "https://images.pexels.com/photos/999/pexels-photo-999.jpeg?cs=srgb&dl=sunset.jpg" }
            }
        });
        let item = post_to_item(&raw, "alice").unwrap();
        assert_eq!(item.url, "https://images.pexels.com/photos/999/pexels-photo-999.jpeg");
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("jpg"));
        assert_eq!(item.fields.get("filename").map(String::as_str), Some("sunset"));
    }
}
