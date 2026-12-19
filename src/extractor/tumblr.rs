use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::oauth::{TUMBLR_DEFAULT_API_KEY, TUMBLR_DEFAULT_API_SECRET};
use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};
use crate::oauth::{oauth1_header_for_config, resolve_oauth1_tokens};

const PAGE_SIZE: usize = 50;

enum Mode {
    Blog { blog: String },
    Day { blog: String, day_start: i64 },
    Likes { blog: String },
    Following { blog: String },
    Followers { blog: String },
    Tag { blog: String, tag: String },
    Search {
        query: String,
        mode: String,
        post_type: Option<String>,
        params: Vec<(String, String)>,
    },
    Post { blog: String, id: String },
}

pub struct TumblrExtractor;

fn day_mode(blog: &str, y: &str, m: &str, d: &str) -> Option<Mode> {
    if y.len() != 4
        || m.len() != 2
        || d.len() != 2
        || !y.chars().chain(m.chars()).chain(d.chars()).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let yr = y.parse::<i32>().ok()?;
    let mo = m.parse::<u32>().ok()?;
    let da = d.parse::<u32>().ok()?;
    let day_start = crate::template::days_from_civil(yr, mo, da) * 86400;
    Some(Mode::Day {
        blog: blog.to_string(),
        day_start,
    })
}

fn resolve_blog(url: &Url) -> Option<(String, Mode)> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<String> = url
        .path_segments()?
        .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .collect();

    let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
    if host.ends_with(".tumblr.com") && host != "www.tumblr.com" {
        let blog = host.trim_end_matches(".tumblr.com").to_string();
        let mode = match refs.as_slice() {
            [] | ["archive"] | ["page", _] => Mode::Blog { blog: blog.clone() },
            ["archive", "tagged", tag] | ["tagged", tag] => Mode::Tag {
                blog: blog.clone(),
                tag: (*tag).to_string(),
            },
            ["day", y, m, d] => day_mode(&blog, y, m, d)?,
            ["likes"] => Mode::Likes { blog: blog.clone() },
            ["following"] => Mode::Following { blog: blog.clone() },
            ["followers"] => Mode::Followers { blog: blog.clone() },
            ["post", id, ..] | ["image", id, ..] => Mode::Post {
                blog: blog.clone(),
                id: (*id).to_string(),
            },
            [id] if id.chars().all(|c| c.is_ascii_digit()) => Mode::Post {
                blog: blog.clone(),
                id: (*id).to_string(),
            },
            _ => return None,
        };
        return Some((blog, mode));
    }
    if host == "tumblr.com" || host == "www.tumblr.com" {
        let query_pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if let Some(rest) = refs.strip_prefix(&["blog"][..]) {
            let rest = rest.strip_prefix(&["view"][..]).unwrap_or(rest);
            let (blog, tail) = rest.split_first()?;
            if blog.is_empty() {
                return None;
            }
            let mode = match tail {
                [] | ["archive"] | ["page", _] => Mode::Blog {
                    blog: (*blog).to_string(),
                },
                ["archive", "tagged", tag] | ["tagged", tag] => Mode::Tag {
                    blog: (*blog).to_string(),
                    tag: (*tag).to_string(),
                },
                ["day", y, m, d] => day_mode(blog, y, m, d)?,
                ["likes"] => Mode::Likes {
                    blog: (*blog).to_string(),
                },
                ["following"] => Mode::Following {
                    blog: (*blog).to_string(),
                },
                ["followers"] => Mode::Followers {
                    blog: (*blog).to_string(),
                },
                ["post", id, ..] | ["image", id, ..] => Mode::Post {
                    blog: (*blog).to_string(),
                    id: (*id).to_string(),
                },
                [id] if id.chars().all(|c| c.is_ascii_digit()) => Mode::Post {
                    blog: (*blog).to_string(),
                    id: (*id).to_string(),
                },
                _ => return None,
            };
            return Some(((*blog).to_string(), mode));
        }
        return match refs.as_slice() {
            [blog] if !matches!(*blog, "search" | "explore" | "tagged" | "trending") => {
                Some((blog.to_string(), Mode::Blog {
                    blog: blog.to_string(),
                }))
            }
            ["search", query] => Some((
                "www.tumblr.com".into(),
                Mode::Search {
                    query: (*query).to_string(),
                    mode: "top".into(),
                    post_type: None,
                    params: query_pairs,
                },
            )),
            ["search", query, smode] => Some((
                "www.tumblr.com".into(),
                Mode::Search {
                    query: (*query).to_string(),
                    mode: (*smode).to_string(),
                    post_type: None,
                    params: query_pairs,
                },
            )),
            ["search", query, smode, post_type] => Some((
                "www.tumblr.com".into(),
                Mode::Search {
                    query: (*query).to_string(),
                    mode: (*smode).to_string(),
                    post_type: Some((*post_type).to_string()),
                    params: query_pairs,
                },
            )),
            ["tagged", tag] => Some((
                "www.tumblr.com".into(),
                Mode::Tag {
                    blog: "www.tumblr.com".into(),
                    tag: (*tag).to_string(),
                },
            )),
            [blog, "day", y, m, d] => Some(((*blog).to_string(), day_mode(blog, y, m, d)?)),
            [blog, "likes"] => Some(((*blog).to_string(), Mode::Likes {
                blog: (*blog).to_string(),
            })),
            [blog, "following"] => Some(((*blog).to_string(), Mode::Following {
                blog: (*blog).to_string(),
            })),
            [blog, "followers"] => Some(((*blog).to_string(), Mode::Followers {
                blog: (*blog).to_string(),
            })),
            [blog, "post", id, ..] => Some(((*blog).to_string(), Mode::Post {
                blog: (*blog).to_string(),
                id: (*id).to_string(),
            })),
            [blog, "tagged", tag] => Some(((*blog).to_string(), Mode::Tag {
                blog: (*blog).to_string(),
                tag: (*tag).to_string(),
            })),
            [blog, id, ..] if id.chars().all(|c| c.is_ascii_digit()) => {
                Some(((*blog).to_string(), Mode::Post {
                    blog: (*blog).to_string(),
                    id: (*id).to_string(),
                }))
            }
            _ => None,
        };
    }
    None
}

fn epoch_to_iso(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn parse_api_response(text: &str) -> Result<Value> {
    // The legacy read API wraps responses in `var tumblr_api_read = {...};`
    let start = text.find('{').ok_or_else(|| anyhow::anyhow!("no JSON found in tumblr response"))?;
    let end = text.rfind('}').ok_or_else(|| anyhow::anyhow!("truncated tumblr response"))?;
    Ok(serde_json::from_str(&text[start..=end])?)
}

fn photo_urls(post: &Value) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(photos) = post.get("photos").and_then(Value::as_array) {
        for photo in photos {
            for key in ["photo-url-1280", "photo-url-500", "photo-url-400", "photo-url-250"] {
                if let Some(url) = photo.get(key).and_then(Value::as_str) {
                    if !url.is_empty() {
                        urls.push(url.to_string());
                        break;
                    }
                }
            }
        }
    }
    if urls.is_empty() {
        for key in ["photo-url-1280", "photo-url-500", "photo-url-400"] {
            if let Some(url) = post.get(key).and_then(Value::as_str) {
                if !url.is_empty() {
                    urls.push(url.to_string());
                    break;
                }
            }
        }
    }
    urls
}

fn video_url(post: &Value) -> Option<String> {
    if let Some(url) = post.get("video-url").and_then(Value::as_str) {
        if !url.is_empty() {
            return Some(url.to_string());
        }
    }
    for key in ["video-player", "video_player"] {
        if let Some(html) = post.get(key).and_then(Value::as_str) {
            if let Some(pos) = html.find("src=\"") {
                let rest = &html[pos + 5..];
                if let Some(end) = rest.find('"') {
                    return Some(rest[..end].to_string());
                }
            }
        }
    }
    None
}

fn tumblr_post_allowed(ctx: &Ctx<'_>, post: &Value) -> bool {
    let Some(types) = ctx
        .config
        .extractor_value("tumblr", "posts")
        .and_then(Value::as_str)
    else {
        return true;
    };
    if types == "all" {
        return true;
    }
    if types.is_empty() {
        return false;
    }
    let post_type = post.get("type").and_then(Value::as_str).unwrap_or("");
    types.split(',').any(|item| item.trim() == post_type)
}

fn tumblr_reblog_allowed(ctx: &Ctx<'_>, post: &Value) -> bool {
    match ctx.config.extractor_value("tumblr", "reblogs") {
        Some(Value::Bool(false)) => {
            post.get("reblogged_from_id").is_none()
                && post.get("reblogged_root_id").is_none()
                && post.pointer("/reblogged_from_id").is_none()
                && post.get("reblog").is_none()
        }
        Some(Value::String(text)) if text == "false" => {
            post.get("reblogged_from_id").is_none()
                && post.get("reblogged_root_id").is_none()
        }
        _ => true,
    }
}

fn post_items(post: &Value, blog_name: &str) -> Vec<MediaItem> {
    let get_str = |key: &str| post.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let id = match post.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => get_str("id"),
    };
    if id.is_empty() {
        return Vec::new();
    }
    let date = post
        .get("timestamp")
        .and_then(Value::as_i64)
        .map(epoch_to_iso)
        .unwrap_or_else(|| get_str("date"));
    let tags: Vec<String> = post
        .get("tags")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut urls = photo_urls(post);
    if urls.is_empty() {
        if let Some(url) = video_url(post) {
            urls.push(url);
        }
    }
    if urls.is_empty() {
        let audio = get_str("audio-url");
        if !audio.is_empty() {
            urls.push(audio);
        }
    }

    let mut items = Vec::new();
    for (index, url) in urls.iter().enumerate() {
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "tumblr".into());
        fields.insert("blog_name".into(), blog_name.to_string());
        fields.insert("blog".into(), format!("{blog_name}.tumblr.com"));
        fields.insert("id".into(), id.clone());
        fields.insert("num".into(), (index + 1).to_string());
        fields.insert("slug".into(), get_str("slug"));
        fields.insert("type".into(), get_str("type"));
        fields.insert("date".into(), date.clone());
        fields.insert("created_at".into(), date.clone());
        fields.insert("tags".into(), tags.join(" "));
        fields.insert("title".into(), get_str("link-text"));
        fields.insert("source".into(), get_str("source-url"));
        let stem = url
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| id.clone());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(url).unwrap_or_else(|| "bin".into()),
        );
        items.push(MediaItem {
            url: url.clone(),
            fields,
            referer: None,
        });
    }
    items
}

fn v2_post_items(post: &Value, blog_name: &str) -> Vec<MediaItem> {
    let get_str = |key: &str| post.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let id = match post.get("id_string").or_else(|| post.get("id")) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    if id.is_empty() {
        return Vec::new();
    }
    let date = post
        .get("timestamp")
        .and_then(Value::as_i64)
        .map(epoch_to_iso)
        .unwrap_or_else(|| get_str("date"));
    let tags: Vec<String> = post
        .get("tags")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut urls: Vec<String> = Vec::new();
    if let Some(photos) = post.get("photos").and_then(Value::as_array) {
        for p in photos {
            if let Some(u) = p
                .pointer("/original_size/url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                urls.push(u.to_string());
            }
        }
    }
    if urls.is_empty() {
        if let Some(content) = post.get("content").and_then(Value::as_array) {
            for block in content {
                if let Some(media) = block.get("media") {
                    if let Some(arr) = media.as_array() {
                        if let Some(best) = arr.first().and_then(|m| m.get("url")).and_then(Value::as_str) {
                            urls.push(best.to_string());
                        }
                    } else if let Some(u) = media.get("url").and_then(Value::as_str) {
                        urls.push(u.to_string());
                    }
                }
            }
        }
    }
    if urls.is_empty() {
        if let Some(v) = post
            .get("video_url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            urls.push(v.to_string());
        }
    }

    let mut items = Vec::new();
    for (index, url) in urls.iter().enumerate() {
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "tumblr".into());
        fields.insert("blog_name".into(), blog_name.to_string());
        fields.insert("blog".into(), format!("{blog_name}.tumblr.com"));
        fields.insert("id".into(), id.clone());
        fields.insert("num".into(), (index + 1).to_string());
        fields.insert("slug".into(), get_str("slug"));
        fields.insert("type".into(), get_str("type"));
        fields.insert("date".into(), date.clone());
        fields.insert("created_at".into(), date.clone());
        fields.insert("tags".into(), tags.join(" "));
        fields.insert("title".into(), get_str("summary"));
        fields.insert("source".into(), get_str("source_url"));
        let stem = url
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| id.clone());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(url).unwrap_or_else(|| "bin".into()),
        );
        items.push(MediaItem {
            url: url.clone(),
            fields,
            referer: None,
        });
    }
    items
}

#[async_trait]
impl Extractor for TumblrExtractor {
    fn name(&self) -> &'static str {
        "Tumblr"
    }

    fn category(&self) -> &'static str {
        "tumblr"
    }

    fn matches(&self, url: &Url) -> bool {
        resolve_blog(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (host_for_api, mode) =
            resolve_blog(&url).ok_or_else(|| anyhow::anyhow!("unsupported tumblr URL"))?;
        let blog_name = match &mode {
            Mode::Blog { blog }
            | Mode::Day { blog, .. }
            | Mode::Likes { blog }
            | Mode::Following { blog }
            | Mode::Followers { blog }
            | Mode::Tag { blog, .. }
            | Mode::Post { blog, .. } => blog.clone(),
            Mode::Search { .. } => "www.tumblr.com".to_string(),
        };
        let api_host = if host_for_api == "www.tumblr.com" {
            "www.tumblr.com".to_string()
        } else {
            format!("{host_for_api}.tumblr.com")
        };

        let api_key = ctx
            .config
            .extractor_value("tumblr", "api-key")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(TUMBLR_DEFAULT_API_KEY);

        if let Mode::Likes { .. } = &mode {
            let mut items = Vec::new();
            let mut before: Option<i64> = None;
            loop {
                let endpoint = {
                    let mut serializer = Serializer::new(String::new());
                    serializer.append_pair("api_key", api_key);
                    serializer.append_pair("limit", "50");
                    serializer.append_pair("npf", "true");
                    if let Some(b) = before {
                        serializer.append_pair("before", &b.to_string());
                    }
                    format!(
                        "https://api.tumblr.com/v2/blog/{api_host}/likes?{}",
                        serializer.finish()
                    )
                };
                let auth = oauth1_header_for_config(
                    ctx.config,
                    "tumblr",
                    api_key,
                    TUMBLR_DEFAULT_API_KEY,
                    TUMBLR_DEFAULT_API_SECRET,
                    &endpoint,
                )?;
                let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
                if let Some(ref a) = auth {
                    headers.push(("Authorization", a.as_str()));
                }
                let data = ctx.client.get_json(&endpoint, &headers).await?;
                let posts = data
                    .pointer("/response/liked_posts")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if posts.is_empty() {
                    break;
                }
                for post in &posts {
                    items.extend(v2_post_items(post, &blog_name));
                }
                let next_before = posts
                    .last()
                    .and_then(|p| p.get("liked_timestamp"))
                    .and_then(Value::as_i64);
                match next_before {
                    Some(b) if Some(b) != before => before = Some(b),
                    _ => break,
                }
            }
            return Ok(Extraction {
                items,
                queue: Vec::new(),
            });
        }

        if let Mode::Following { .. } | Mode::Followers { .. } = &mode {
            let sub_ep = if matches!(mode, Mode::Following { .. }) {
                "following"
            } else {
                "followers"
            };
            let mut queue = Vec::new();
            let mut offset = 0usize;
            loop {
                let endpoint = {
                    let mut serializer = Serializer::new(String::new());
                    serializer.append_pair("api_key", api_key);
                    serializer.append_pair("limit", "20");
                    serializer.append_pair("offset", &offset.to_string());
                    format!(
                        "https://api.tumblr.com/v2/blog/{api_host}/{sub_ep}?{}",
                        serializer.finish()
                    )
                };
                let auth = oauth1_header_for_config(
                    ctx.config,
                    "tumblr",
                    api_key,
                    TUMBLR_DEFAULT_API_KEY,
                    TUMBLR_DEFAULT_API_SECRET,
                    &endpoint,
                )?;
                let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
                if let Some(ref a) = auth {
                    headers.push(("Authorization", a.as_str()));
                }
                let data = ctx.client.get_json(&endpoint, &headers).await?;
                let blogs = data
                    .pointer("/response/blogs")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if blogs.is_empty() {
                    break;
                }
                for b in &blogs {
                    if let Some(u) = b.get("url").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        queue.push(u.to_string());
                    } else if let Some(name) = b.get("name").and_then(Value::as_str) {
                        queue.push(format!("https://www.tumblr.com/{name}"));
                    }
                }
                offset += blogs.len();
                let total = data
                    .pointer("/response/total_blogs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if offset >= total || offset >= 100_000 {
                    break;
                }
            }
            return Ok(Extraction {
                items: Vec::new(),
                queue,
            });
        }

        if let Mode::Search {
            query,
            mode: smode,
            post_type,
            params,
        } = &mode
        {
            let mut items = Vec::new();
            let mut next_href: Option<String> = None;
            for _ in 0..100 {
                let endpoint = match &next_href {
                    Some(href) => format!("https://api.tumblr.com{href}"),
                    None => {
                        let mut serializer = Serializer::new(String::new());
                        serializer.append_pair("api_key", api_key);
                        serializer.append_pair("limit", "50");
                        serializer.append_pair("query", query);
                        serializer.append_pair("mode", smode);
                        serializer.append_pair("npf", "true");
                        if let Some(pt) = post_type {
                            serializer.append_pair("post_type_filter", pt);
                        }
                        for (k, v) in params {
                            if k == "t" {
                                serializer.append_pair("days", v);
                            } else if !matches!(k.as_str(), "query" | "mode" | "limit") {
                                serializer.append_pair(k, v);
                            }
                        }
                        format!(
                            "https://api.tumblr.com/v2/timeline/search?{}",
                            serializer.finish()
                        )
                    }
                };
                let auth = oauth1_header_for_config(
                    ctx.config,
                    "tumblr",
                    api_key,
                    TUMBLR_DEFAULT_API_KEY,
                    TUMBLR_DEFAULT_API_SECRET,
                    &endpoint,
                )?;
                let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
                if let Some(ref a) = auth {
                    headers.push(("Authorization", a.as_str()));
                }
                let data = ctx.client.get_json(&endpoint, &headers).await?;
                let tl = data
                    .pointer("/response/timeline")
                    .or_else(|| data.get("response"));
                let elements = tl
                    .and_then(|t| t.get("elements").or_else(|| t.get("posts")))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if elements.is_empty() {
                    break;
                }
                for post in &elements {
                    if tumblr_post_allowed(ctx, post) && tumblr_reblog_allowed(ctx, post) {
                        items.extend(v2_post_items(post, &blog_name));
                    }
                }
                next_href = tl
                    .and_then(|t| t.pointer("/_links/next/href"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if next_href.is_none() {
                    break;
                }
            }
            return Ok(Extraction {
                items,
                queue: Vec::new(),
            });
        }

        if resolve_oauth1_tokens(ctx.config, "tumblr", api_key).is_some() {
            let mut items = Vec::new();
            let mut offset = ctx
                .config
                .extractor_value("tumblr", "offset")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            loop {
                let endpoint = {
                    let mut serializer = Serializer::new(String::new());
                    serializer.append_pair("api_key", api_key);
                    serializer.append_pair("offset", &offset.to_string());
                    serializer.append_pair("limit", "20");
                    serializer.append_pair("npf", "true");
                    match &mode {
                        Mode::Post { id, .. } => {
                            serializer.append_pair("id", id);
                        }
                        Mode::Tag { tag, .. } => {
                            serializer.append_pair("tag", tag);
                        }
                        Mode::Day { day_start, .. } => {
                            serializer.append_pair("before", &(day_start + 86400).to_string());
                        }
                        _ => {}
                    }
                    format!(
                        "https://api.tumblr.com/v2/blog/{api_host}/posts?{}",
                        serializer.finish()
                    )
                };
                let auth = oauth1_header_for_config(
                    ctx.config,
                    "tumblr",
                    api_key,
                    TUMBLR_DEFAULT_API_KEY,
                    TUMBLR_DEFAULT_API_SECRET,
                    &endpoint,
                )?;
                let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
                if let Some(ref auth_hdr) = auth {
                    headers.push(("Authorization", auth_hdr.as_str()));
                }
                let data = ctx.client.get_json(&endpoint, &headers).await?;
                let posts = data
                    .pointer("/response/posts")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if posts.is_empty() {
                    break;
                }
                let count = posts.len();
                let mut past_day = false;
                for post in &posts {
                    if let Mode::Day { day_start, .. } = mode {
                        let ts = post.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
                        if ts < day_start {
                            past_day = true;
                            continue;
                        }
                        if ts >= day_start + 86400 {
                            continue;
                        }
                    }
                    if tumblr_post_allowed(ctx, post) && tumblr_reblog_allowed(ctx, post) {
                        items.extend(v2_post_items(post, &blog_name));
                    }
                }
                if past_day || matches!(mode, Mode::Post { .. }) || count < 20 {
                    break;
                }
                offset += count;
                if offset > 1_000_000 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            return Ok(Extraction {
                items,
                queue: Vec::new(),
            });
        }

        let mut items = Vec::new();
        let mut start = ctx
            .config
            .extractor_value("tumblr", "offset")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        loop {
            let endpoint = {
                let mut serializer = Serializer::new(String::new());
                serializer.append_pair("start", &start.to_string());
                serializer.append_pair("num", &PAGE_SIZE.to_string());
                match &mode {
                    Mode::Post { id, .. } => {
                        serializer.append_pair("id", id);
                    }
                    Mode::Tag { tag, .. } => {
                        serializer.append_pair("tagged", tag);
                    }
                    _ => {}
                }
                format!(
                    "https://{api_host}/api/read/json?{}",
                    serializer.finish()
                )
            };
            let text = ctx.client.get_text(&endpoint, &[]).await?;
            let data = parse_api_response(&text)?;
            let posts: Vec<Value> = data
                .get("posts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if posts.is_empty() {
                break;
            }
            let count = posts.len();
            let mut past_day = false;
            for post in &posts {
                if let Mode::Day { day_start, .. } = mode {
                    let ts = post
                        .get("unix-timestamp")
                        .or_else(|| post.get("timestamp"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    if ts < day_start {
                        past_day = true;
                        continue;
                    }
                    if ts >= day_start + 86400 {
                        continue;
                    }
                }
                if tumblr_post_allowed(ctx, post) && tumblr_reblog_allowed(ctx, post) {
                    items.extend(post_items(post, &blog_name));
                }
            }
            if past_day || matches!(mode, Mode::Post { .. }) || count < PAGE_SIZE {
                break;
            }
            start += count;
            if start > 1_000_000 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(Extraction { items, queue: Vec::new() })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{blog_name}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{blog_name}_{id}_{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_blog_post_tag_urls() {
        assert!(matches!(
            resolve_blog(&Url::parse("https://artist.tumblr.com/").unwrap()),
            Some((_, Mode::Blog { .. }))
        ));
        assert!(matches!(
            resolve_blog(&Url::parse("https://artist.tumblr.com/post/12345").unwrap()),
            Some((_, Mode::Post { .. }))
        ));
        assert!(matches!(
            resolve_blog(&Url::parse("https://www.tumblr.com/search/wolves").unwrap()),
            Some((_, Mode::Search { query, .. })) if query == "wolves"
        ));
        assert!(matches!(
            resolve_blog(&Url::parse("https://www.tumblr.com/artist/day/2026/01/02").unwrap()),
            Some((_, Mode::Day { blog, .. })) if blog == "artist"
        ));
        assert!(matches!(
            resolve_blog(&Url::parse("https://artist.tumblr.com/likes").unwrap()),
            Some((_, Mode::Likes { blog })) if blog == "artist"
        ));
        assert!(matches!(
            resolve_blog(&Url::parse("https://www.tumblr.com/artist/following").unwrap()),
            Some((_, Mode::Following { blog })) if blog == "artist"
        ));
        assert!(matches!(
            resolve_blog(&Url::parse("https://artist.tumblr.com/followers").unwrap()),
            Some((_, Mode::Followers { blog })) if blog == "artist"
        ));
        assert!(resolve_blog(&Url::parse("https://example.com/post/1").unwrap()).is_none());
    }

    #[test]
    fn parses_wrapped_json_and_photos() {
        let wrapped = "var tumblr_api_read = {\"posts\": []};";
        let data = parse_api_response(wrapped).unwrap();
        assert!(data.get("posts").unwrap().as_array().unwrap().is_empty());

        let post = json!({
            "id": 99,
            "type": "photo",
            "date": "2026-12-16 00:00:00 GMT",
            "timestamp": 0,
            "slug": "hello",
            "tags": ["a", "b"],
            "photos": [
                {"photo-url-1280": "https://64.media.tumblr.com/abc_1280.jpg", "photo-url-500": "https://64.media.tumblr.com/abc_500.jpg"},
                {"photo-url-500": "https://64.media.tumblr.com/def_500.jpg"}
            ]
        });
        let items = post_items(&post, "artist");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://64.media.tumblr.com/abc_1280.jpg");
        assert_eq!(items[0].fields.get("date").map(String::as_str), Some("1970-01-01T00:00:00Z"));
        assert_eq!(items[0].fields.get("tags").map(String::as_str), Some("a b"));
    }

    #[test]
    fn parses_v2_oauth_posts() {
        let post = json!({
            "id_string": "555",
            "type": "photo",
            "timestamp": 0,
            "slug": "npf-post",
            "tags": ["sky"],
            "photos": [
                {"original_size": {"url": "https://64.media.tumblr.com/orig.png"}}
            ]
        });
        let items = v2_post_items(&post, "alice");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://64.media.tumblr.com/orig.png");
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("555"));
        assert_eq!(items[0].fields.get("blog_name").map(String::as_str), Some("alice"));
    }
}
