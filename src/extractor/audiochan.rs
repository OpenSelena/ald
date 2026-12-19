use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://audiochan.com";
const API_ROOT: &str = "https://api.audiochan.com";

const API_HEADERS: &[(&str, &str)] = &[
    ("content-type", "application/json"),
    ("Origin", ROOT),
    ("Referer", "https://audiochan.com/"),
    ("Sec-Fetch-Dest", "empty"),
    ("Sec-Fetch-Mode", "cors"),
    ("Sec-Fetch-Site", "same-site"),
];

#[derive(Debug, Clone)]
enum Mode {
    Audio { slug: String },
    User { user: String },
    Collection { slug: String },
    Search { params: Vec<(String, String)> },
}

pub struct AudiochanExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "audiochan.com" && host != "www.audiochan.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["a", slug] if !slug.is_empty() => Some(Mode::Audio {
            slug: (*slug).to_string(),
        }),
        ["u", user] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
        }),
        ["c", slug] if !slug.is_empty() => Some(Mode::Collection {
            slug: (*slug).to_string(),
        }),
        ["search"] if matches!(url.query(), Some(q) if !q.is_empty()) => {
            let params = url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            Some(Mode::Search { params })
        }
        _ => None,
    }
}

fn value_str(value: Option<&Value>) -> String {
    value
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default()
}

fn collect_description_texts(value: &Value, out: &mut Vec<String>) {
    if let Some(s) = value.as_str() {
        if !s.is_empty() {
            out.push(s.to_string());
        }
        return;
    }
    if let Some(text) = value.get("text").and_then(Value::as_str) {
        out.push(text.to_string());
    } else if let Some(content) = value.get("content").and_then(Value::as_array) {
        for item in content {
            collect_description_texts(item, out);
        }
    }
}

fn extract_description(post: &Value) -> String {
    let Some(desc) = post.get("description") else {
        return String::new();
    };
    let mut parts = Vec::new();
    collect_description_texts(desc, &mut parts);
    parts.join("\n")
}

fn extract_tags(post: &Value) -> String {
    let Some(tags) = post.get("tags").and_then(Value::as_array) else {
        return String::new();
    };
    let mut out = Vec::new();
    for entry in tags {
        let tag = entry.get("tag").unwrap_or(entry);
        let cat = tag.get("category").and_then(Value::as_str).unwrap_or("");
        let name = tag.get("name").and_then(Value::as_str).unwrap_or("");
        if !name.is_empty() {
            out.push(format!("{cat}:{name}"));
        }
    }
    out.join(", ")
}

struct ItemContext<'a> {
    default_user: Option<&'a Value>,
    collection_title: Option<&'a str>,
    search_tags: Option<&'a str>,
    use_credits: bool,
}

fn post_to_item(post: &Value, item_ctx: &ItemContext<'_>) -> Option<MediaItem> {
    let file = post.get("audioFile")?;
    let file_url = file
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let stream_url = file
        .get("stream_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let raw_url = file_url.or(stream_url)?;
    let media_url = if file_url.is_none() && raw_url.contains(".m3u8") {
        format!("ytdl:{raw_url}")
    } else {
        raw_url.to_string()
    };

    let audio_file_id = value_str(file.get("id"));
    let post_id = {
        let pid = value_str(post.get("id"));
        if pid.is_empty() {
            audio_file_id.clone()
        } else {
            pid
        }
    };
    let slug = post.get("slug").and_then(Value::as_str).unwrap_or("");
    let title = post.get("title").and_then(Value::as_str).unwrap_or("");
    let raw_filename = file
        .get("filename")
        .and_then(Value::as_str)
        .unwrap_or("");
    let (stem, raw_ext) = raw_filename
        .rsplit_once('.')
        .unwrap_or((raw_filename, ""));
    let ext = if raw_ext.is_empty() {
        extension_from_url(raw_url).unwrap_or_else(|| "mp3".to_string())
    } else {
        raw_ext.to_ascii_lowercase()
    };

    let user = if item_ctx.use_credits {
        post.pointer("/credits/0/user")
            .or_else(|| post.get("user"))
    } else {
        item_ctx
            .default_user
            .or_else(|| post.get("user"))
            .or_else(|| post.pointer("/credits/0/user"))
    };
    let user_display_name = user
        .and_then(|u| u.get("display_name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            user.and_then(|u| u.get("username"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("unknown");

    let description = extract_description(post);
    let tags = extract_tags(post);
    let date = file
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("");
    let date_updated = file
        .get("updated_at")
        .and_then(Value::as_str)
        .unwrap_or("");

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "audiochan".into());
    fields.insert("id".into(), post_id);
    fields.insert("audio_file_id".into(), audio_file_id.clone());
    let mut audio_file_json = file.clone();
    if audio_file_json.get("id").is_none() {
        audio_file_json["id"] = Value::String(audio_file_id);
    }
    fields.insert("audioFile".into(), audio_file_json.to_string());
    if let Some(u) = user {
        fields.insert("user".into(), u.to_string());
    }
    fields.insert("slug".into(), slug.to_string());
    fields.insert(
        "title".into(),
        if title.is_empty() {
            slug.to_string()
        } else {
            title.to_string()
        },
    );
    fields.insert("user_display_name".into(), user_display_name.to_string());
    if !description.is_empty() {
        fields.insert("description".into(), description);
    }
    if !tags.is_empty() {
        fields.insert("tags".into(), tags);
    }
    if !date.is_empty() {
        fields.insert("date".into(), date.to_string());
    }
    if !date_updated.is_empty() {
        fields.insert("date_updated".into(), date_updated.to_string());
    }
    if let Some(col_title) = item_ctx.collection_title.filter(|s| !s.is_empty()) {
        fields.insert("collection".into(), col_title.to_string());
    }
    if let Some(q) = item_ctx.search_tags.filter(|s| !s.is_empty()) {
        fields.insert("search_tags".into(), q.to_string());
    }
    fields.insert(
        "filename".into(),
        if stem.is_empty() {
            slug.to_string()
        } else {
            stem.to_string()
        },
    );
    fields.insert("extension".into(), ext);

    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}/")),
    })
}

fn build_paginated_url(endpoint: &str, params: &[(String, String)], page: u32) -> String {
    let mut ser = Serializer::new(String::new());
    for (k, v) in params {
        if k != "page" && k != "limit" {
            ser.append_pair(k, v);
        }
    }
    ser.append_pair("page", &page.to_string());
    ser.append_pair("limit", "12");
    format!("{API_ROOT}{endpoint}?{}", ser.finish())
}

async fn paginate(
    ctx: &Ctx<'_>,
    endpoint: &str,
    params: &[(String, String)],
    outer_key: Option<&str>,
    item_ctx: &ItemContext<'_>,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut seen_ids = HashSet::new();

    for page in 1..=1000u32 {
        let url = build_paginated_url(endpoint, params, page);
        let resp = ctx.client.get_json(&url, API_HEADERS).await?;
        let container = match outer_key {
            Some(k) => resp.get(k).unwrap_or(&resp),
            None => &resp,
        };
        let Some(arr) = container.get("data").and_then(Value::as_array) else {
            break;
        };
        if arr.is_empty() {
            break;
        }
        let mut fresh = 0usize;
        for post in arr {
            if let Some(item) = post_to_item(post, item_ctx) {
                let id = item
                    .fields
                    .get("audio_file_id")
                    .cloned()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| item.url.clone());
                if seen_ids.insert(id) {
                    items.push(item);
                    fresh += 1;
                }
            }
        }
        let has_more = container
            .get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !has_more || fresh == 0 {
            break;
        }
    }

    Ok(items)
}

#[async_trait]
impl Extractor for AudiochanExtractor {
    fn name(&self) -> &'static str {
        "Audiochan"
    }

    fn category(&self) -> &'static str {
        "audiochan"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[display_name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{title} ({slug}).{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{audioFile[id]}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Audiochan URL: {url}"))?;
        match mode {
            Mode::Audio { slug } => {
                let api_url = format!("{API_ROOT}/audios/slug/{slug}");
                let audio = ctx.client.get_json(&api_url, API_HEADERS).await?;
                let item_ctx = ItemContext {
                    default_user: None,
                    collection_title: None,
                    search_tags: None,
                    use_credits: true,
                };
                let items = post_to_item(&audio, &item_ctx).into_iter().collect();
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::User { user } => {
                let endpoint = format!("/users/{user}");
                let user_resp = ctx
                    .client
                    .get_json(&format!("{API_ROOT}{endpoint}"), API_HEADERS)
                    .await?;
                let user_data = user_resp.get("data").or(Some(&user_resp));
                let params = vec![
                    ("sfw_only".into(), "false".into()),
                    ("sort".into(), "new".into()),
                ];
                let item_ctx = ItemContext {
                    default_user: user_data,
                    collection_title: None,
                    search_tags: None,
                    use_credits: false,
                };
                let items = paginate(
                    ctx,
                    &format!("{endpoint}/audios"),
                    &params,
                    None,
                    &item_ctx,
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Collection { slug } => {
                let col_resp = ctx
                    .client
                    .get_json(&format!("{API_ROOT}/collections/{slug}"), API_HEADERS)
                    .await?;
                let col_title = col_resp
                    .get("title")
                    .or_else(|| col_resp.get("name"))
                    .or_else(|| col_resp.pointer("/data/title"))
                    .and_then(Value::as_str);
                let item_ctx = ItemContext {
                    default_user: None,
                    collection_title: col_title,
                    search_tags: None,
                    use_credits: false,
                };
                let items = paginate(
                    ctx,
                    &format!("/collections/slug/{slug}/items"),
                    &[],
                    None,
                    &item_ctx,
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Search { mut params } => {
                params.retain(|(k, _)| k != "sfw_only");
                params.push(("sfw_only".into(), "false".into()));
                let search_tags = params
                    .iter()
                    .find(|(k, _)| k == "q")
                    .map(|(_, v)| v.clone());
                let item_ctx = ItemContext {
                    default_user: None,
                    collection_title: None,
                    search_tags: search_tags.as_deref(),
                    use_credits: true,
                };
                let items = paginate(ctx, "/search", &params, Some("audios"), &item_ctx).await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://audiochan.com/a/my-slug").unwrap()),
            Some(Mode::Audio { slug }) if slug == "my-slug"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.audiochan.com/u/alice").unwrap()),
            Some(Mode::User { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://audiochan.com/c/col-1").unwrap()),
            Some(Mode::Collection { slug }) if slug == "col-1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://audiochan.com/search?q=asmr").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(parse_mode(&Url::parse("https://audiochan.com/search").unwrap()).is_none());
    }

    #[test]
    fn parses_audio_json() {
        let post = json!({
            "id": 99,
            "slug": "rain-sounds",
            "title": "Rain Sounds",
            "description": {
                "type": "doc",
                "content": [
                    { "type": "paragraph", "content": [{ "type": "text", "text": "Line 1" }] },
                    { "type": "paragraph", "content": [{ "type": "text", "text": "Line 2" }] }
                ]
            },
            "tags": [
                { "tag": { "category": "mood", "name": "chill" } },
                { "category": "sfx", "name": "rain" }
            ],
            "credits": [
                { "user": { "display_name": "Alice" } }
            ],
            "audioFile": {
                "id": "af_123",
                "filename": "rain.flac",
                "url": "",
                "stream_url": "https://cdn.audiochan.com/stream/rain.m3u8",
                "created_at": "2025-01-01T00:00:00Z",
                "updated_at": "2025-01-02T00:00:00Z"
            }
        });
        let item_ctx = ItemContext {
            default_user: None,
            collection_title: None,
            search_tags: None,
            use_credits: true,
        };
        let item = post_to_item(&post, &item_ctx).unwrap();
        assert_eq!(item.url, "ytdl:https://cdn.audiochan.com/stream/rain.m3u8");
        assert_eq!(
            item.fields.get("user_display_name").map(String::as_str),
            Some("Alice")
        );
        assert_eq!(
            item.fields.get("description").map(String::as_str),
            Some("Line 1\nLine 2")
        );
        assert_eq!(
            item.fields.get("tags").map(String::as_str),
            Some("mood:chill, sfx:rain")
        );
        assert_eq!(
            item.fields.get("audio_file_id").map(String::as_str),
            Some("af_123")
        );
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("flac"));
    }
}
