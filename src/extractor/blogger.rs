use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const API_ROOT: &str = "https://www.googleapis.com/blogger/v3";
const DEFAULT_API_KEY: &str = "AIzaSyCN9ax34oMMyM07g_M-5pjeDp_312eITK8";

#[derive(Debug, Clone)]
enum Mode {
    Post { host: String, path: String },
    Blog { host: String },
    Search { host: String, query: String },
    Label { host: String, label: String },
}

pub struct BloggerExtractor;

fn orig_size_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(/|=)(?:[sw]\d+|w\d+-h\d+)(/|$)").unwrap())
}

fn image_src_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"src="(https?://(?:blogger\.googleusercontent\.com/img|lh\d+(?:-\w+)?\.googleusercontent\.com|\d+\.bp\.blogspot\.com)/[^"]+)""#,
        )
        .unwrap()
    })
}

fn video_src_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"src=["'](https?://www\.blogger\.com/video\.g\?token=[^"']+)["']"#).unwrap()
    })
}

fn is_blogspot_host(host: &str) -> bool {
    let Some(sub) = host.strip_suffix(".blogspot.com") else {
        return false;
    };
    !sub.is_empty()
        && sub != "www"
        && sub
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !is_blogspot_host(&host) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [] => Some(Mode::Blog { host }),
        [year, month, file]
            if year.len() == 4
                && year.chars().all(|c| c.is_ascii_digit())
                && month.len() == 2
                && month.chars().all(|c| c.is_ascii_digit())
                && file.ends_with(".html") =>
        {
            Some(Mode::Post {
                host,
                path: url.path().to_string(),
            })
        }
        ["search"] => {
            let q = url
                .query_pairs()
                .find(|(k, _)| k == "q")
                .map(|(_, v)| v.into_owned())
                .filter(|s| !s.is_empty())?;
            Some(Mode::Search { host, query: q })
        }
        ["search", "label", label] if !label.is_empty() => {
            let decoded = percent_decode_str(label).decode_utf8_lossy().into_owned();
            Some(Mode::Label {
                host,
                label: decoded,
            })
        }
        _ => None,
    }
}

fn rewrite_original_url(raw: &str) -> String {
    let resized = orig_size_re().replace_all(raw, "${1}s0${2}");
    if let Some(rest) = resized.strip_prefix("http:") {
        format!("https:{rest}")
    } else {
        resized.into_owned()
    }
}

fn build_api_url(endpoint: &str, params: &[(&str, &str)], api_key: &str) -> String {
    let mut ser = Serializer::new(String::new());
    for (k, v) in params {
        if !v.is_empty() {
            ser.append_pair(k, v);
        }
    }
    ser.append_pair("key", api_key);
    format!("{API_ROOT}{endpoint}?{}", ser.finish())
}

fn extract_post_images(content: &str) -> Vec<String> {
    image_src_re()
        .captures_iter(content)
        .filter_map(|cap| cap.get(1))
        .map(|m| rewrite_original_url(&unescape_html(m.as_str())))
        .collect()
}

fn parse_video_config_best_stream(html: &str) -> Option<String> {
    let raw = between(html, "var VIDEO_CONFIG =", "\n").trim();
    if raw.is_empty() {
        return None;
    }
    let parsed: Value = serde_json::from_str(raw.trim_end_matches(';')).ok()?;
    let streams = parsed.get("streams")?.as_array()?;
    streams
        .iter()
        .max_by_key(|s| s.get("format_id").and_then(Value::as_u64).unwrap_or(0))
        .and_then(|s| s.get("play_url"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn extract_post_videos(ctx: &Ctx<'_>, blog_host: &str, post_id: &str) -> Vec<String> {
    let feed_url = format!(
        "https://{blog_host}/feeds/posts/default/{post_id}?alt=json&v=2&dynamicviews=1&rewriteforssl=true"
    );
    let Ok(feed) = ctx.client.get_json(&feed_url, &[]).await else {
        return Vec::new();
    };
    let Some(feed_html) = feed.pointer("/entry/content/$t").and_then(Value::as_str) else {
        return Vec::new();
    };
    let video_pages: Vec<String> = video_src_re()
        .captures_iter(feed_html)
        .filter_map(|cap| cap.get(1))
        .map(|m| unescape_html(m.as_str()))
        .collect();

    let mut out = Vec::new();
    for vurl in video_pages {
        if let Ok(page) = ctx.client.get_text(&vurl, &[]).await {
            if let Some(play) = parse_video_config_best_stream(&page) {
                out.push(play);
            }
        }
    }
    out
}

fn post_to_items(
    post: &Value,
    blog_json: &Value,
    blog_id: &str,
    blog_name: &str,
    blog_host: &str,
    media_urls: &[(String, bool)],
) -> Vec<MediaItem> {
    let post_id = post.get("id").and_then(Value::as_str).unwrap_or("");
    let title = post
        .get("title")
        .and_then(Value::as_str)
        .map(unescape_html)
        .unwrap_or_default();
    let author = post
        .pointer("/author/displayName")
        .and_then(Value::as_str)
        .unwrap_or("");
    let date = post.get("published").and_then(Value::as_str).unwrap_or("");
    let mut post_obj = post.clone();
    if !author.is_empty() {
        post_obj["author"] = Value::String(author.to_string());
    }
    if let Some(total) = post.pointer("/replies/totalItems") {
        post_obj["replies"] = total.clone();
    }
    if !date.is_empty() {
        post_obj["date"] = Value::String(date.to_string());
    }
    let post_json = post_obj.to_string();
    let mut blog_obj = blog_json.clone();
    if let Some(map) = blog_obj.as_object_mut() {
        map.remove("selfLink");
    }
    let blog_json_text = blog_obj.to_string();

    let mut items = Vec::new();
    for (idx, (media_url, is_video)) in media_urls.iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(media_url)
            .unwrap_or_else(|| if *is_video { "mp4" } else { "jpg" }.to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "blogger".into());
        fields.insert("blog_id".into(), blog_id.to_string());
        fields.insert("blog".into(), blog_json_text.clone());
        fields.insert(
            "blog_name".into(),
            if blog_name.is_empty() {
                blog_host.to_string()
            } else {
                blog_name.to_string()
            },
        );
        fields.insert("post".into(), post_json.clone());
        if !post_id.is_empty() {
            fields.insert("id".into(), post_id.to_string());
        }
        if !title.is_empty() {
            fields.insert("title".into(), title.clone());
        }
        if !author.is_empty() {
            fields.insert("author".into(), author.to_string());
        }
        if !date.is_empty() {
            fields.insert("date".into(), date.to_string());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{num:03}"));
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url.clone(),
            fields,
            referer: Some(format!("https://{blog_host}/")),
        });
    }
    items
}

#[async_trait]
impl Extractor for BloggerExtractor {
    fn name(&self) -> &'static str {
        "Blogger"
    }

    fn category(&self) -> &'static str {
        "blogger"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "blogger/{blog[name]}/{post[date]:%Y-%m-%d} {post[title]}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post[id]}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported Blogger URL: {url}"))?;
        let api_key = ctx
            .config
            .extractor_value("blogger", "api-key")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_API_KEY)
            .to_string();
        let include_videos = ctx
            .config
            .extractor_value("blogger", "videos")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let blog_host = match &mode {
            Mode::Post { host, .. }
            | Mode::Blog { host }
            | Mode::Search { host, .. }
            | Mode::Label { host, .. } => host.clone(),
        };

        let blog_url_param = format!("http://{blog_host}");
        let byurl = build_api_url("/blogs/byurl", &[("url", &blog_url_param)], &api_key);
        let blog_json = ctx.client.get_json(&byurl, &[]).await?;
        let blog_id = blog_json
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("blogger blog id missing for {blog_host}"))?
            .to_string();
        let blog_name = blog_json
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&blog_host)
            .to_string();

        let mut posts = Vec::new();
        match &mode {
            Mode::Post { path, .. } => {
                let endpoint = format!("/blogs/{blog_id}/posts/bypath");
                let api_url = build_api_url(&endpoint, &[("path", path)], &api_key);
                posts.push(ctx.client.get_json(&api_url, &[]).await?);
            }
            Mode::Blog { .. } | Mode::Search { .. } | Mode::Label { .. } => {
                let mut page_token = String::new();
                let mut seen_tokens = HashSet::new();
                loop {
                    let api_url = match &mode {
                        Mode::Search { query, .. } => {
                            let endpoint = format!("/blogs/{blog_id}/posts/search");
                            build_api_url(
                                &endpoint,
                                &[("q", query), ("pageToken", &page_token)],
                                &api_key,
                            )
                        }
                        Mode::Label { label, .. } => {
                            let endpoint = format!("/blogs/{blog_id}/posts");
                            build_api_url(
                                &endpoint,
                                &[("labels", label), ("pageToken", &page_token)],
                                &api_key,
                            )
                        }
                        Mode::Blog { .. } => {
                            let endpoint = format!("/blogs/{blog_id}/posts");
                            build_api_url(&endpoint, &[("pageToken", &page_token)], &api_key)
                        }
                        Mode::Post { .. } => unreachable!(),
                    };
                    let data = ctx.client.get_json(&api_url, &[]).await?;
                    if let Some(batch) = data.get("items").and_then(Value::as_array) {
                        posts.extend(batch.iter().cloned());
                    }
                    let Some(next) = data
                        .get("nextPageToken")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    else {
                        break;
                    };
                    if !seen_tokens.insert(next.to_string()) {
                        break;
                    }
                    page_token = next.to_string();
                }
            }
        }

        let mut items = Vec::new();
        for post in &posts {
            let content = post.get("content").and_then(Value::as_str).unwrap_or("");
            let post_id = post.get("id").and_then(Value::as_str).unwrap_or("");
            let mut media: Vec<(String, bool)> = extract_post_images(content)
                .into_iter()
                .map(|u| (u, false))
                .collect();

            if include_videos
                && !post_id.is_empty()
                && (content.contains(r#"id="BLOG_video-"#)
                    || content.contains(r#"class="BLOG_video_"#))
            {
                for vurl in extract_post_videos(ctx, &blog_host, post_id).await {
                    media.push((vurl, true));
                }
            }

            items.extend(post_to_items(
                post,
                &blog_json,
                &blog_id,
                &blog_name,
                &blog_host,
                &media,
            ));
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blogger_routes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://my-art.blogspot.com/").unwrap()),
            Some(Mode::Blog { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://my-art.blogspot.com/2024/05/sketch.html").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://my-art.blogspot.com/search?q=sketch").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://my-art.blogspot.com/search/label/Fan%20Art").unwrap()),
            Some(Mode::Label { label, .. }) if label == "Fan Art"
        ));
        assert!(parse_mode(&Url::parse("https://www.blogspot.com/").unwrap()).is_none());
    }

    #[test]
    fn rewrites_image_sizes_to_s0() {
        assert_eq!(
            rewrite_original_url("http://1.bp.blogspot.com/-abc/s1600/pic.jpg"),
            "https://1.bp.blogspot.com/-abc/s0/pic.jpg"
        );
        assert_eq!(
            rewrite_original_url("https://blogger.googleusercontent.com/img/a/b/w640-h480/img.png"),
            "https://blogger.googleusercontent.com/img/a/b/s0/img.png"
        );
        assert_eq!(
            rewrite_original_url("https://lh3.googleusercontent.com/xyz=w800"),
            "https://lh3.googleusercontent.com/xyz=s0"
        );
    }

    #[test]
    fn extracts_video_config_highest_format() {
        let html = r#"<script>var VIDEO_CONFIG = {"streams":[{"format_id":18,"play_url":"https://v.example/low.mp4"},{"format_id":22,"play_url":"https://v.example/hd.mp4"}]};
</script>"#;
        assert_eq!(
            parse_video_config_best_stream(html).as_deref(),
            Some("https://v.example/hd.mp4")
        );
    }
}
