use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://yiffverse.com";
const CDN: &str = "https://furry34com.b-cdn.net";
const PER_PAGE: usize = 30;

#[derive(Debug, Clone)]
enum Mode {
    Post {
        id: String,
    },
    Playlist {
        id: String,
    },
    Tag {
        tags: Vec<String>,
        post_type: Option<u64>,
    },
}

pub struct YiffverseExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("yiffverse.com" | "www.yiffverse.com")
    )
}

fn parse_tag_query(url: &Url, initial_tag: Option<&str>) -> Mode {
    let mut tags = Vec::new();
    if let Some(raw_tag) = initial_tag {
        tags.push(percent_decode_str(raw_tag).decode_utf8_lossy().into_owned());
    }
    let mut post_type = None;
    for (k, v) in url.query_pairs() {
        if k == "tags" {
            tags.extend(v.split('|').filter(|s| !s.is_empty()).map(str::to_string));
        } else if k == "type" {
            post_type = match v.as_ref() {
                "video" => Some(1),
                "image" => Some(0),
                _ => None,
            };
        }
    }
    Mode::Tag { tags, post_type }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["post", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Post {
                id: (*id).to_string(),
            })
        }
        ["playlist", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Playlist {
                id: (*id).to_string(),
            })
        }
        ["tag", raw_tag] if !raw_tag.is_empty() => Some(parse_tag_query(url, Some(raw_tag))),
        [] if url.query().is_some_and(|q| !q.is_empty()) => Some(parse_tag_query(url, None)),
        _ => None,
    }
}

fn is_truthy(val: &Value) -> bool {
    match val {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_u64().unwrap_or(0) > 0,
        Value::String(s) => !s.is_empty() && s != "0" && s != "false",
        Value::Null => false,
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn select_format(post: &Value) -> Option<(&'static str, &'static str, &'static str, String)> {
    let files = post.get("files").and_then(Value::as_object)?;
    for (fmt, suffix, ext) in [
        ("100", "mov.mp4", "mp4"),
        ("101", "mov720.mp4", "mp4"),
        ("102", "mov480.mp4", "mp4"),
        ("10", "pic.jpg", "jpg"),
    ] {
        if let Some(entry) = files.get(fmt) {
            let flag = entry.as_array().and_then(|a| a.first()).unwrap_or(&Value::Null);
            let base = if is_truthy(flag) { CDN } else { ROOT };
            return Some((base, suffix, ext, fmt.to_string()));
        }
    }
    let (fmt, entry) = files.iter().next()?;
    let flag = entry.as_array().and_then(|a| a.first()).unwrap_or(&Value::Null);
    let base = if is_truthy(flag) { CDN } else { ROOT };
    let kind = post.get("type").and_then(Value::as_u64).unwrap_or(0);
    if kind == 1 {
        Some((base, "mov.mp4", "mp4", fmt.clone()))
    } else {
        Some((base, "pic.jpg", "jpg", fmt.clone()))
    }
}

fn tag_group_name(tag_type: Option<u64>) -> &'static str {
    match tag_type {
        None | Some(1) => "general",
        Some(2) => "copyright",
        Some(4) => "character",
        Some(8) => "artist",
        Some(16) => "system",
        Some(32) => "meta",
        _ => "general",
    }
}

struct SearchMeta<'a> {
    folder: &'a str,
    archive_prefix: &'a str,
    playlist_id: Option<&'a str>,
    search_tags: Option<&'a str>,
}

fn post_to_item(post: &Value, meta: &SearchMeta<'_>) -> Option<MediaItem> {
    let id = post.get("id").and_then(Value::as_u64)?;
    let (base, suffix, ext, fmt_id) = select_format(post)?;
    let bucket = id / 1000;
    let url = format!("{base}/posts/{bucket}/{id}/{id}.{suffix}");

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "yiffverse".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("format_id".into(), fmt_id);
    fields.insert(
        "format".into(),
        suffix.split('.').next().unwrap_or(suffix).to_string(),
    );
    fields.insert("folder".into(), meta.folder.to_string());
    if let Some(pid) = meta.playlist_id {
        fields.insert("playlist_id".into(), pid.to_string());
        fields.insert(
            "_directory_format".into(),
            "{category}/{playlist_id}".into(),
        );
        fields.insert(
            "_archive_format".into(),
            "p_{playlist_id}_{id}".into(),
        );
    }
    if let Some(st) = meta.search_tags {
        fields.insert("search_tags".into(), st.to_string());
        fields.insert(
            "_directory_format".into(),
            "{category}/{search_tags}".into(),
        );
        fields.insert(
            "_archive_format".into(),
            "t_{search_tags}_{id}".into(),
        );
    }
    let archive_id = if meta.archive_prefix.is_empty() {
        id.to_string()
    } else {
        format!("{}_{id}", meta.archive_prefix)
    };
    fields.insert("archive_id".into(), archive_id);
    if let Some(created) = post.get("created").and_then(Value::as_str) {
        fields.insert("date".into(), created.to_string());
    }
    if let Some(tags) = post.get("tags").and_then(Value::as_array) {
        let all_tags: Vec<&str> = tags
            .iter()
            .filter_map(|t| t.get("value").and_then(Value::as_str))
            .collect();
        fields.insert("tags".into(), all_tags.join(", "));

        let mut grouped: BTreeMap<&'static str, Vec<&str>> = BTreeMap::new();
        for t in tags {
            if let Some(val) = t.get("value").and_then(Value::as_str) {
                let grp = tag_group_name(t.get("type").and_then(Value::as_u64));
                grouped.entry(grp).or_default().push(val);
            }
        }
        for (grp, vals) in grouped {
            fields.insert(format!("tags_{grp}"), vals.join(", "));
        }
    }
    fields.insert("filename".into(), format!("yiffverse_{id}"));
    fields.insert("extension".into(), ext.into());

    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{ROOT}/post/{id}")),
    })
}

async fn fetch_post(ctx: &Ctx<'_>, post_id: &str) -> Result<Value> {
    ctx.client
        .get_json(&format!("{ROOT}/api/v2/post/{post_id}"), &[])
        .await
}

async fn paginate_posts(
    ctx: &Ctx<'_>,
    endpoint: &str,
    mut body: Value,
    meta: &SearchMeta<'_>,
) -> Result<Vec<MediaItem>> {
    let fetch_tags = ctx
        .config
        .extractor_value("yiffverse", "tags")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut items = Vec::new();
    let mut cursor: Option<Value> = None;
    let mut seen_cursors = HashSet::new();

    for _ in 0..500 {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("sortOrder".into(), json!(1));
            obj.insert("status".into(), json!(2));
            obj.insert("take".into(), json!(PER_PAGE));
            if let Some(c) = cursor.clone() {
                obj.insert("cursor".into(), c);
            }
        }

        let resp = ctx
            .client
            .post_json(&format!("{ROOT}/api{endpoint}"), &body, &[])
            .await?;
        let Some(arr) = resp.get("items").and_then(Value::as_array) else {
            break;
        };

        for raw_post in arr {
            let mut post = raw_post.clone();
            if fetch_tags && matches!(post.get("tags"), None | Some(Value::Null)) {
                if let Some(id) = post.get("id").and_then(Value::as_u64) {
                    if let Ok(full) = fetch_post(ctx, &id.to_string()).await {
                        if let (Some(dst), Some(src)) = (post.as_object_mut(), full.as_object()) {
                            for (k, v) in src {
                                dst.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
            }
            if let Some(item) = post_to_item(&post, meta) {
                items.push(item);
            }
        }

        if arr.len() < PER_PAGE {
            break;
        }
        let next_cursor = resp.get("cursor").cloned().filter(|v| !v.is_null());
        let Some(c) = next_cursor else {
            break;
        };
        if !seen_cursors.insert(c.to_string()) {
            break;
        }
        cursor = Some(c);
    }

    Ok(items)
}

#[async_trait]
impl Extractor for YiffverseExtractor {
    fn name(&self) -> &'static str {
        "Yiffverse"
    }

    fn category(&self) -> &'static str {
        "yiffverse"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported yiffverse URL"))?;
        let items = match mode {
            Mode::Post { id } => {
                let post = fetch_post(ctx, &id).await?;
                let meta = SearchMeta {
                    folder: "",
                    archive_prefix: "",
                    playlist_id: None,
                    search_tags: None,
                };
                post_to_item(&post, &meta).into_iter().collect()
            }
            Mode::Playlist { id } => {
                let prefix = format!("p_{id}");
                let meta = SearchMeta {
                    folder: &id,
                    archive_prefix: &prefix,
                    playlist_id: Some(&id),
                    search_tags: None,
                };
                paginate_posts(
                    ctx,
                    &format!("/v2/post/search/playlist/{id}"),
                    json!({}),
                    &meta,
                )
                .await?
            }
            Mode::Tag { tags, post_type } => {
                let search_tags = tags.join(" ");
                let include_tags: Vec<String> =
                    tags.iter().map(|t| t.replace('_', " ")).collect();
                let mut payload = json!({
                    "includeTags": include_tags,
                });
                if let (Some(t), Some(obj)) = (post_type, payload.as_object_mut()) {
                    obj.insert("type".into(), json!(t));
                }
                let prefix = format!("t_{search_tags}");
                let meta = SearchMeta {
                    folder: &search_tags,
                    archive_prefix: &prefix,
                    playlist_id: None,
                    search_tags: Some(&search_tags),
                };
                paginate_posts(ctx, "/v2/post/search/root", payload, &meta).await?
            }
        };

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://yiffverse.com/post/12345").unwrap()),
            Some(Mode::Post { ref id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.yiffverse.com/playlist/77").unwrap()),
            Some(Mode::Playlist { ref id }) if id == "77"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://yiffverse.com/tag/wolf_art?type=video").unwrap()),
            Some(Mode::Tag { ref tags, post_type: Some(1) }) if tags == &vec!["wolf_art".to_string()]
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://yiffverse.com/?tags=fox|canine&type=image").unwrap()),
            Some(Mode::Tag { ref tags, post_type: Some(0) }) if tags == &vec!["fox".to_string(), "canine".to_string()]
        ));
        assert!(parse_mode(&Url::parse("https://yiffverse.com/").unwrap()).is_none());
    }

    #[test]
    fn selects_format_and_parses_tags() {
        let post = json!({
            "id": 12345,
            "created": "2025-01-02T03:04:05Z",
            "files": {
                "10": [false],
                "100": [true]
            },
            "tags": [
                {"type": 8, "value": "artist_name"},
                {"type": 1, "value": "fox"}
            ]
        });
        let meta = SearchMeta {
            folder: "fox",
            archive_prefix: "t_fox",
            playlist_id: None,
            search_tags: Some("fox"),
        };
        let item = post_to_item(&post, &meta).unwrap();
        assert_eq!(
            item.url,
            "https://furry34com.b-cdn.net/posts/12/12345/12345.mov.mp4"
        );
        assert_eq!(item.fields["extension"], "mp4");
        assert_eq!(item.fields["tags_artist"], "artist_name");
        assert_eq!(item.fields["tags_general"], "fox");
        assert_eq!(item.fields["archive_id"], "t_fox_12345");
    }
}
