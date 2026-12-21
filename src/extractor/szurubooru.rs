use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};

const PER_PAGE: &str = "100";

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
    prefix: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "bcbnsfw", root: "https://booru.bcbnsfw.space", prefix: "" },
    Instance { category: "snootbooru", root: "https://snootbooru.com", prefix: "" },
    Instance { category: "visuabusters", root: "https://www.visuabusters.com", prefix: "/booru" },
];

enum Mode {
    Search { query: String },
    Post(String),
}

pub struct SzurubooruExtractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url
        .host_str()?
        .trim_start_matches("www.")
        .to_ascii_lowercase();
    INSTANCES
        .iter()
        .find(|inst| {
            Url::parse(inst.root)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
                .map(|h| h == host)
                .unwrap_or(false)
        })
        .copied()
}

fn strip_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() {
        Some(path)
    } else {
        path.strip_prefix(prefix)
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let inst = resolve(url)?;
    let path = strip_prefix(url.path(), inst.prefix)?;
    let segments: Vec<&str> = path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["posts"] => {
            let query = url
                .query_pairs()
                .find(|(k, _)| k == "query")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            Some(Mode::Search { query })
        }
        ["posts", rest] if rest.starts_with("query=") => Some(Mode::Search {
            query: rest["query=".len()..].replace('+', " "),
        }),
        ["post", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit() || c.is_ascii_hexdigit()) => {
            Some(Mode::Post((*id).to_string()))
        }
        _ => None,
    }
}

fn parse_post(
    post: &Value,
    inst: &Instance,
    extra: &BTreeMap<String, String>,
) -> Option<MediaItem> {
    let id = post
        .get("postId")
        .or_else(|| post.get("id"))
        .map(|v| match v {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => String::new(),
        })
        .unwrap_or_default();
    if id.is_empty() {
        return None;
    }
    let content = post
        .get("contentUrl")
        .or_else(|| post.get("content_url"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let url = join_url(inst.root, content);
    let version = post.get("version").map(|v| v.to_string()).unwrap_or_default();
    let checksum = post
        .get("checksumMD5")
        .or_else(|| post.pointer("/checksums/MD5"))
        .or_else(|| post.get("md5"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let extension = extension_from_url(&url).unwrap_or_else(|| "bin".into());
    let filename_base = if checksum.is_empty() {
        id.clone()
    } else {
        checksum.clone()
    };

    let mut tags: Vec<String> = Vec::new();
    let mut by_category: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(list) = post.get("tags").and_then(Value::as_array) {
        for tag in list {
            let name = match tag {
                Value::String(s) => Some(s.clone()),
                Value::Object(_) => tag
                    .get("names")
                    .and_then(Value::as_array)
                    .and_then(|names| names.first())
                    .and_then(Value::as_str)
                    .map(str::to_string),
                _ => None,
            };
            let Some(name) = name else { continue };
            tags.push(name.clone());
            let category = match tag {
                Value::Object(map) => map
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("general")
                    .rsplit('_')
                    .next()
                    .unwrap_or("general")
                    .to_string(),
                _ => "general".into(),
            };
            by_category.entry(category).or_default().push(name);
        }
    }

    let created = post
        .get("creationTime")
        .or_else(|| post.get("created_at"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), inst.category.to_string());
    fields.insert("id".into(), id);
    fields.insert("version".into(), version);
    fields.insert("checksumMD5".into(), checksum);
    fields.insert("md5".into(), fields.get("checksumMD5").cloned().unwrap_or_default());
    fields.insert("filename".into(), filename_base);
    fields.insert("extension".into(), extension);
    fields.insert("tags".into(), tags.join(" "));
    for (category, list) in by_category {
        fields.insert(format!("tags_{category}"), list.join(" "));
    }
    fields.insert("created_at".into(), created.clone());
    fields.insert("date".into(), created);
    fields.insert(
        "source".into(),
        post.get("source")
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
        referer: None,
    })
}

#[async_trait]
impl Extractor for SzurubooruExtractor {
    fn name(&self) -> &'static str {
        "Szurubooru sites"
    }

    fn category(&self) -> &'static str {
        "szurubooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_szurubooru_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_szurubooru_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{version}_{checksumMD5}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{version}"
    }
}

async fn extract_szurubooru_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported szurubooru host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported szurubooru URL"))?;
        let headers = [("Accept", "application/json")];
        let mut items = Vec::new();

        match mode {
            Mode::Post(id) => {
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), String::new());
                let data = ctx
                    .client
                    .get_json(&format!("{}/api/post/{id}", inst.root), &headers)
                    .await?;
                let post = data.get("post").unwrap_or(&data);
                if let Some(item) = parse_post(post, &inst, &extra) {
                    items.push(item);
                }
            }
            Mode::Search { query } => {
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), query.clone());
                extra.insert("_directory_format".into(), "{category}/{search_tags}".into());
                extra.insert("_archive_format".into(), "t_{search_tags}_{id}_{version}".into());
                let mut offset = 0usize;
                let mut page_num = 1u64;
                let mut produced = 0usize;
                loop {
                    let endpoint = {
                        let mut serializer = Serializer::new(String::new());
                        if !query.is_empty() {
                            serializer.append_pair("query", &query);
                        }
                        serializer.append_pair("offset", &offset.to_string());
                        serializer.append_pair("limit", PER_PAGE);
                        format!("{}/api/posts/?{}", inst.root, serializer.finish())
                    };
                    let data = match ctx.client.get_json(&endpoint, &headers).await {
                        Ok(data) => data,
                        Err(err) if tx.is_some() && produced > 0 => {
                            eprintln!(
                                "[{}] search page {page_num} failed ({err:#}), keeping {produced} emitted items",
                                inst.category
                            );
                            break;
                        }
                        Err(err) => return Err(err),
                    };
                    let results: Vec<Value> = data
                        .get("results")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if results.is_empty() {
                        break;
                    }
                    let count = results.len();
                    let mut batch = Vec::new();
                    for post in &results {
                        if let Some(item) = parse_post(post, &inst, &extra) {
                            batch.push(item);
                        }
                    }
                    if tx.is_some() {
                        let sent = batch.len();
                        produced += sent;
                        eprintln!(
                            "[{}] search page {page_num} (+{sent} items, {produced} total)",
                            inst.category
                        );
                        if let Some(sender) = tx {
                            for item in batch {
                                if sender.send(item).is_err() {
                                    return Ok(Extraction { items: Vec::new(), queue: Vec::new() });
                                }
                            }
                        }
                    } else {
                        items.extend(batch);
                    }
                    if count < 100 || offset > 1_000_000 {
                        break;
                    }
                    offset += count;
                    page_num += 1;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
        Ok(Extraction { items, queue: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_posts() {
        let inst = INSTANCES[0];
        let post = json!({
            "postId": "abc123",
            "version": 3,
            "type": "image",
            "contentUrl": "/content/abc.jpg",
            "creationTime": "2026-12-16T00:00:00.000Z",
            "checksumMD5": "deadbeef",
            "tags": [
                {"names": ["wolf"], "category": "tag_general"},
                {"names": ["someone"], "category": "tag_artist"}
            ]
        });
        let extra = BTreeMap::new();
        let item = parse_post(&post, &inst, &extra).unwrap();
        assert_eq!(item.url, "https://booru.bcbnsfw.space/content/abc.jpg");
        assert_eq!(item.fields.get("tags").map(String::as_str), Some("wolf someone"));
        assert_eq!(item.fields.get("tags_artist").map(String::as_str), Some("someone"));
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("jpg"));
    }

    #[test]
    fn matches_urls() {
        assert!(parse_mode(&Url::parse("https://snootbooru.com/posts?query=wolf").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://booru.bcbnsfw.space/post/123").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://www.visuabusters.com/booru/posts?query=x").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://example.org/posts?query=x").unwrap()).is_none());
    }
}
