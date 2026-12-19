use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://twibooru.org";
const API: &str = "https://twibooru.org/api";

enum Mode {
    Post { id: String },
    Search { query: String },
    Gallery { id: String },
}

pub struct TwibooruExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("twibooru.org") | Some("www.twibooru.org")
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
        [id] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Post { id: (*id).to_string() })
        }
        ["search"] => url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| Mode::Search { query: v.into_owned() })
            .or_else(|| Some(Mode::Search { query: String::new() })),
        ["tags", tag] => Some(Mode::Search { query: (*tag).to_string() }),
        ["galleries", id] => Some(Mode::Gallery { id: (*id).to_string() }),
        _ => None,
    }
}

fn parse_post(
    post: &Value,
    extra: &BTreeMap<String, String>,
) -> Option<MediaItem> {
    let id = match post.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    let mut url = post
        .get("file_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| post.get("view_url").and_then(Value::as_str))
        .filter(|s| !s.is_empty())?
        .to_string();
    if let Some(ext) = extension_from_url(&url) {
        if ext == "svg" {
            // upstream replaces the extension of svg view URLs
            if let Some(pos) = url.rfind('.') {
                url.truncate(pos);
                url.push_str(".svg");
            }
        }
    }
    let md5 = post.get("md5").and_then(Value::as_str).unwrap_or("").to_string();
    let tags: Vec<String> = post
        .get("tags")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| match t {
                    Value::String(s) => Some(s.clone()),
                    Value::Object(_) => t
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let created = post
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "twibooru".into());
    fields.insert("id".into(), id.clone());
    fields.insert("md5".into(), md5.clone());
    let url_stem = url
        .split(['?', '#'])
        .next()
        .unwrap_or(&url)
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| id.clone());
    fields.insert("filename".into(), url_stem);
    fields.insert(
        "extension".into(),
        extension_from_url(&url).unwrap_or_else(|| "bin".into()),
    );
    fields.insert("tags".into(), tags.join(" "));
    fields.insert("created_at".into(), created.clone());
    fields.insert("date".into(), created);
    fields.insert(
        "width".into(),
        post.get("width").map(|v| v.to_string()).unwrap_or_default(),
    );
    fields.insert(
        "height".into(),
        post.get("height").map(|v| v.to_string()).unwrap_or_default(),
    );
    fields.insert(
        "author".into(),
        post.get("author")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    fields.insert(
        "source".into(),
        post.get("source_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    for (key, value) in extra {
        fields.insert(key.clone(), value.clone());
    }

    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{ROOT}/{id}")),
    })
}

#[async_trait]
impl Extractor for TwibooruExtractor {
    fn name(&self) -> &'static str {
        "Twibooru"
    }

    fn category(&self) -> &'static str {
        "twibooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported twibooru URL"))?;
        let headers = [("Accept", "application/json")];
        let mut items = Vec::new();
        let mut extra = BTreeMap::new();

        let posts: Vec<Value> = match mode {
            Mode::Post { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{API}/v3/posts/{id}"), &headers)
                    .await?;
                vec![data.get("post").cloned().unwrap_or(data)]
            }
            Mode::Gallery { id } => {
                extra.insert("gallery_id".into(), id.clone());
                extra.insert(
                    "gallery".into(),
                    serde_json::json!({"id": id.clone(), "title": ""}).to_string(),
                );
                extra.insert("_directory_format".into(), "{category}/galleries/{gallery[id]} {gallery[title]}".into());
                extra.insert("search_tags".into(), format!("gallery_id:{id}"));
                search_posts(ctx, &format!("gallery_id:{id}"), &headers).await?
            }
            Mode::Search { query } => {
                extra.insert("search_tags".into(), query.clone());
                extra.insert("_directory_format".into(), "{category}/{search_tags}".into());
                search_posts(ctx, &query, &headers).await?
            }
        };
        for post in &posts {
            if let Some(item) = parse_post(post, &extra) {
                items.push(item);
            }
        }
        Ok(Extraction { items, queue: Vec::new() })
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

async fn search_posts(
    ctx: &Ctx<'_>,
    query: &str,
    headers: &[(&str, &str)],
) -> Result<Vec<Value>> {
    let mut all = Vec::new();
    let mut page = 1u64;
    loop {
        let query_string = {
            let mut serializer = Serializer::new(String::new());
            serializer.append_pair("q", query);
            serializer.append_pair("page", &page.to_string());
            serializer.append_pair("per_page", "50");
            serializer.append_pair("filter_id", "2");
            serializer.finish()
        };
        let data = ctx
            .client
            .get_json(&format!("{API}/v3/search/posts?{query_string}"), headers)
            .await?;
        let posts: Vec<Value> = data
            .get("posts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if posts.is_empty() {
            break;
        }
        let count = posts.len();
        all.extend(posts);
        if count < 50 || page >= 100_000 {
            break;
        }
        page += 1;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://twibooru.org/12345").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://twibooru.org/tags/wolf").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://twibooru.org/search/?q=wolf").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://twibooru.org/galleries/9").unwrap()),
            Some(Mode::Gallery { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/123").unwrap()).is_none());
    }

    #[test]
    fn parses_posts() {
        let post = json!({
            "id": 42,
            "file_url": "https://static.twibooru.org/img/view/2026/1/2/42__wolf.jpg",
            "view_url": "https://static.twibooru.org/img/view/2026/1/2/42__wolf.jpg",
            "md5": "deadbeef",
            "tags": ["wolf", "safe"],
            "created_at": "2026-12-16T00:00:00Z",
            "width": 100,
            "height": 200,
            "author": "someone"
        });
        let extra = BTreeMap::new();
        let item = parse_post(&post, &extra).unwrap();
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("jpg"));
        assert_eq!(item.fields.get("tags").map(String::as_str), Some("wolf safe"));
    }
}
