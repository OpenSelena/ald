use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::mpsc;
use std::collections::{BTreeMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://blog.naver.com";

#[derive(Debug, Clone)]
enum Mode {
    Post { blog_id: String, post_id: String },
    Blog { blog_id: String },
}

pub struct NaverBlogExtractor;

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.is_empty())
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "blog.naver.com" && host != "m.blog.naver.com" {
        return None;
    }
    let path = url.path();
    if path == "/PostView.nhn" || path == "/PostView.naver" {
        let blog_id = query_param(url, "blogId")?;
        let post_id = query_param(url, "logNo")?;
        return Some(Mode::Post { blog_id, post_id });
    }
    if path == "/PostList.nhn" || path == "/PostList.naver" {
        let blog_id = query_param(url, "blogId")?;
        return Some(Mode::Blog { blog_id });
    }

    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [blog_id, post_id]
            if is_word(blog_id)
                && !post_id.is_empty()
                && post_id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Post {
                blog_id: (*blog_id).to_string(),
                post_id: (*post_id).to_string(),
            })
        }
        [blog_id] if is_word(blog_id) => Some(Mode::Blog {
            blog_id: (*blog_id).to_string(),
        }),
        _ => None,
    }
}

fn normalize_post_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains('전') {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        return crate::extractor::timestamp_to_iso(&Value::Number(secs.into()));
    }
    let parts: Vec<&str> = trimmed
        .split('.')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() >= 3 {
        let year = parts[0];
        if year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()) {
            if let (Ok(month), Ok(day)) = (parts[1].parse::<u32>(), parts[2].parse::<u32>()) {
                let (hour, minute) = parts
                    .get(3)
                    .and_then(|part| part.split_once(':'))
                    .and_then(|(h, m)| {
                        Some((h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?))
                    })
                    .unwrap_or((0, 0));
                return format!(
                    "{}-{:02}-{:02}T{:02}:{:02}:00",
                    year, month, day, hour, minute
                );
            }
        }
    }
    crate::extractor::timestamp_to_iso(&Value::String(trimmed.to_string()))
}

fn extract_post_image_urls(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for chunk in html.split(r#"data-lazy-src=""#).skip(1) {
        let raw = unescape_html(chunk.split('"').next().unwrap_or(""));
        if raw.is_empty() {
            continue;
        }
        let upgraded = raw.replacen("://post", "://blog", 1);
        let clean = upgraded.split('?').next().unwrap_or("").trim();
        if !clean.is_empty() {
            urls.push(clean.to_string());
        }
    }
    urls
}

fn extract_video_modules(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for chunk in html.split(" data-module='").skip(1) {
        let module = chunk.split('\'').next().unwrap_or("");
        if !module.contains("\"v2_video\"") {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(module) else {
            continue;
        };
        let Some(data) = parsed.get("data") else {
            continue;
        };
        let Some(vid) = data.get("vid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(inkey) = data.get("inkey").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        out.push((vid.to_string(), inkey.to_string()));
    }
    out
}

fn build_vod_url(vid: &str, inkey: &str) -> String {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .to_string();
    let mut ser = Serializer::new(String::new());
    ser.append_pair("key", inkey);
    ser.append_pair("sid", "2");
    ser.append_pair("nonce", &nonce);
    ser.append_pair("devt", "html5_pc");
    ser.append_pair("prv", "N");
    ser.append_pair("aup", "N");
    ser.append_pair("stpb", "N");
    ser.append_pair("cpl", "ko_KR");
    ser.append_pair("providerEnv", "real");
    ser.append_pair("adt", "glad");
    ser.append_pair("lc", "ko_KR");
    format!(
        "https://apis.naver.com/rmcnmv/rmcnmv/vod/play/v2.0/{vid}?{}",
        ser.finish()
    )
}

fn build_post_list_url(blog_id: &str, log_no: &str, sort_date: &str) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("blogId", blog_id);
    ser.append_pair("logNo", log_no);
    ser.append_pair("viewDate", "");
    ser.append_pair("categoryNo", "");
    ser.append_pair("parentCategoryNo", "");
    ser.append_pair("showNextPage", "true");
    ser.append_pair("showPreviousPage", "false");
    ser.append_pair("sortDateInMilli", sort_date);
    ser.append_pair("isThumbnailViewType", "false");
    ser.append_pair("countPerPage", "");
    format!("{ROOT}/PostViewBottomTitleListAsync.nhn?{}", ser.finish())
}

fn best_vod_source(data: &Value) -> Option<String> {
    let list = data.pointer("/videos/list")?.as_array()?;
    list.iter()
        .max_by_key(|v| v.get("size").and_then(Value::as_u64).unwrap_or(0))
        .and_then(|v| v.get("source"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[async_trait]
impl Extractor for NaverBlogExtractor {
    fn name(&self) -> &'static str {
        "Naver Blog"
    }

    fn category(&self) -> &'static str {
        "naver-blog"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported Naver Blog URL: {url}"))?;
        match mode {
            Mode::Post { .. } => {
                let out = self.extract(ctx, url).await?;
                for item in out.items {
                    if tx.send(item).is_err() {
                        break;
                    }
                }
                Ok(out.queue)
            }
            Mode::Blog { blog_id } => {
                let first_url = format!("{ROOT}/PostList.nhn?blogId={blog_id}");
                let html = ctx.client.get_text(&first_url, &[]).await?;
                let first_log_no = between(&html, r#"gnFirstLogNo = ""#, "\"");
                let mut log_no = if first_log_no.is_empty() {
                    "0".to_string()
                } else {
                    first_log_no.to_string()
                };
                let mut sort_date = String::new();
                let mut seen_posts = HashSet::new();
                let mut seen_cursors = HashSet::new();
                loop {
                    if !seen_cursors.insert(format!("{log_no}:{sort_date}")) {
                        break;
                    }
                    let api_url = build_post_list_url(&blog_id, &log_no, &sort_date);
                    let data = ctx
                        .client
                        .get_json(&api_url, &[("Referer", &first_url)])
                        .await?;
                    if let Some(list) = data.get("postList").and_then(Value::as_array) {
                        for post in list {
                            let no = post
                                .get("logNo")
                                .and_then(|v| {
                                    v.as_u64()
                                        .map(|n| n.to_string())
                                        .or_else(|| v.as_str().map(str::to_string))
                                })
                                .unwrap_or_default();
                            if !no.is_empty() && seen_posts.insert(no.clone()) {
                                let items = fetch_post_items(ctx, &blog_id, &no).await?;
                                for item in items {
                                    if tx.send(item).is_err() {
                                        return Ok(Vec::new());
                                    }
                                }
                            }
                        }
                    }
                    if !data
                        .get("hasNextPage")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        break;
                    }
                    let next_log = data
                        .get("nextIndexLogNo")
                        .and_then(|v| {
                            v.as_u64()
                                .map(|n| n.to_string())
                                .or_else(|| v.as_str().map(str::to_string))
                        })
                        .unwrap_or_default();
                    let next_sort = data
                        .get("nextIndexSortDate")
                        .and_then(|v| {
                            v.as_u64()
                                .map(|n| n.to_string())
                                .or_else(|| v.as_str().map(str::to_string))
                        })
                        .unwrap_or_default();
                    if next_log.is_empty() {
                        break;
                    }
                    log_no = next_log;
                    sort_date = next_sort;
                }
                Ok(Vec::new())
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{blog[user]} {blog[id]}/{post[date]:%Y-%m-%d} {post[title]}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{blog[id]}_{post[num]}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported Naver Blog URL: {url}"))?;

        match mode {
            Mode::Post { blog_id, post_id } => {
                let page_url = format!("{ROOT}/PostView.nhn?blogId={blog_id}&logNo={post_id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;

                let title = unescape_html(between(&html, r#""og:title" content=""#, "\""));
                let description = unescape_html(between(&html, r#""og:description" content=""#, "\""))
                    .replace("&nbsp;", " ");
                let blog_num = between(&html, "var blogNo = '", "'").to_string();
                let user = between(&html, "var nickName = '", "'").to_string();
                let user = if user.is_empty() {
                    blog_id.clone()
                } else {
                    user
                };
                let raw_date = {
                    let d = between(&html, r#"se_publishDate pcol2">"#, "<");
                    if !d.is_empty() {
                        d.trim().to_string()
                    } else {
                        between(&html, r#"_postAddDate">"#, "<").trim().to_string()
                    }
                };
                let date = normalize_post_date(&raw_date);

                let mut media: Vec<(String, bool)> = extract_post_image_urls(&html)
                    .into_iter()
                    .map(|u| (u, false))
                    .collect();

                let include_videos = ctx
                    .config
                    .extractor_value("naver-blog", "videos")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if include_videos {
                    for (vid, inkey) in extract_video_modules(&html) {
                        let vod_url = build_vod_url(&vid, &inkey);
                        if let Ok(vod_json) = ctx.client.get_json(&vod_url, &[]).await {
                            if let Some(src) = best_vod_source(&vod_json) {
                                media.push((src, true));
                            }
                        }
                    }
                }

                let mut items = Vec::new();
                for (idx, (media_url, is_video)) in media.into_iter().enumerate() {
                    let num = idx + 1;
                    let ext = extension_from_url(&media_url)
                        .unwrap_or_else(|| if is_video { "mp4" } else { "jpg" }.to_string());
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "naver-blog".into());
                    fields.insert("blog_id".into(), blog_id.clone());
                    fields.insert("post_id".into(), post_id.clone());
                    if !blog_num.is_empty() {
                        fields.insert("blog_num".into(), blog_num.clone());
                    }
                    fields.insert("user".into(), user.clone());
                    if !title.is_empty() {
                        fields.insert("title".into(), title.clone());
                    }
                    if !description.is_empty() {
                        fields.insert("description".into(), description.clone());
                    }
                    if !date.is_empty() {
                        fields.insert("date".into(), date.clone());
                    }
                    fields.insert(
                        "blog".into(),
                        serde_json::json!({
                            "id": &blog_id,
                            "num": &blog_num,
                            "user": &user,
                        })
                        .to_string(),
                    );
                    fields.insert(
                        "post".into(),
                        serde_json::json!({
                            "title": &title,
                            "description": &description,
                            "num": &post_id,
                            "date": &date,
                        })
                        .to_string(),
                    );
                    fields.insert("num".into(), num.to_string());
                    fields.insert("filename".into(), format!("{num:03}"));
                    fields.insert("extension".into(), ext);

                    items.push(MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(page_url.clone()),
                    });
                }

                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Blog { blog_id } => {
                let first_url = format!("{ROOT}/PostList.nhn?blogId={blog_id}");
                let html = ctx.client.get_text(&first_url, &[]).await?;
                let first_log_no = between(&html, r#"gnFirstLogNo = ""#, "\"");
                let mut log_no = if first_log_no.is_empty() {
                    "0".to_string()
                } else {
                    first_log_no.to_string()
                };
                let mut sort_date = String::new();
                let mut queue = Vec::new();
                let mut seen_posts = HashSet::new();
                let mut seen_cursors = HashSet::new();

                loop {
                    let cursor_key = format!("{log_no}:{sort_date}");
                    if !seen_cursors.insert(cursor_key) {
                        break;
                    }
                    let api_url = build_post_list_url(&blog_id, &log_no, &sort_date);
                    let data = ctx
                        .client
                        .get_json(&api_url, &[("Referer", &first_url)])
                        .await?;
                    if let Some(list) = data.get("postList").and_then(Value::as_array) {
                        for post in list {
                            let no = post
                                .get("logNo")
                                .and_then(|v| {
                                    v.as_u64()
                                        .map(|n| n.to_string())
                                        .or_else(|| v.as_str().map(str::to_string))
                                })
                                .unwrap_or_default();
                            if !no.is_empty() && seen_posts.insert(no.clone()) {
                                queue.push(format!("{ROOT}/PostView.nhn?blogId={blog_id}&logNo={no}"));
                            }
                        }
                    }
                    if !data
                        .get("hasNextPage")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        break;
                    }
                    let next_log = data
                        .get("nextIndexLogNo")
                        .and_then(|v| {
                            v.as_u64()
                                .map(|n| n.to_string())
                                .or_else(|| v.as_str().map(str::to_string))
                        })
                        .unwrap_or_default();
                    let next_sort = data
                        .get("nextIndexSortDate")
                        .and_then(|v| {
                            v.as_u64()
                                .map(|n| n.to_string())
                                .or_else(|| v.as_str().map(str::to_string))
                        })
                        .unwrap_or_default();
                    if next_log.is_empty() {
                        break;
                    }
                    log_no = next_log;
                    sort_date = next_sort;
                }

                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }
}

async fn fetch_post_items(
    ctx: &Ctx<'_>,
    blog_id: &str,
    post_id: &str,
) -> Result<Vec<MediaItem>> {
    let page_url = format!("{ROOT}/PostView.nhn?blogId={blog_id}&logNo={post_id}");
    let html = ctx.client.get_text(&page_url, &[]).await?;

    let title = unescape_html(between(&html, r#""og:title" content=""#, "\""));
    let description = unescape_html(between(&html, r#""og:description" content=""#, "\""))
        .replace("&nbsp;", " ");
    let blog_num = between(&html, "var blogNo = '", "'").to_string();
    let user = between(&html, "var nickName = '", "'").to_string();
    let user = if user.is_empty() {
        blog_id.to_string()
    } else {
        user
    };
    let raw_date = {
        let d = between(&html, r#"se_publishDate pcol2">"#, "<");
        if !d.is_empty() {
            d.trim().to_string()
        } else {
            between(&html, r#"_postAddDate">"#, "<").trim().to_string()
        }
    };
    let date = normalize_post_date(&raw_date);

    let mut media: Vec<(String, bool)> = extract_post_image_urls(&html)
        .into_iter()
        .map(|u| (u, false))
        .collect();

    let include_videos = ctx
        .config
        .extractor_value("naver-blog", "videos")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if include_videos {
        for (vid, inkey) in extract_video_modules(&html) {
            let vod_url = build_vod_url(&vid, &inkey);
            if let Ok(vod_json) = ctx.client.get_json(&vod_url, &[]).await {
                if let Some(src) = best_vod_source(&vod_json) {
                    media.push((src, true));
                }
            }
        }
    }

    let mut items = Vec::new();
    for (idx, (media_url, is_video)) in media.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url)
            .unwrap_or_else(|| if is_video { "mp4" } else { "jpg" }.to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "naver-blog".into());
        fields.insert("blog_id".into(), blog_id.to_string());
        fields.insert("post_id".into(), post_id.to_string());
        if !blog_num.is_empty() {
            fields.insert("blog_num".into(), blog_num.clone());
        }
        fields.insert("user".into(), user.clone());
        if !title.is_empty() {
            fields.insert("title".into(), title.clone());
        }
        if !description.is_empty() {
            fields.insert("description".into(), description.clone());
        }
        if !date.is_empty() {
            fields.insert("date".into(), date.clone());
        }
        fields.insert(
            "blog".into(),
            serde_json::json!({
                "id": blog_id,
                "num": &blog_num,
                "user": &user,
            })
            .to_string(),
        );
        fields.insert(
            "post".into(),
            serde_json::json!({
                "title": &title,
                "description": &description,
                "num": post_id,
                "date": &date,
            })
            .to_string(),
        );
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{num:03}"));
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.clone()),
        });
    }
    Ok(items)
}

async fn fetch_post_items(
    ctx: &Ctx<'_>,
    blog_id: &str,
    post_id: &str,
) -> Result<Vec<MediaItem>> {
    let page_url = format!("{ROOT}/PostView.nhn?blogId={blog_id}&logNo={post_id}");
    let html = ctx.client.get_text(&page_url, &[]).await?;

    let title = unescape_html(between(&html, r#""og:title" content=""#, "\""));
    let description = unescape_html(between(&html, r#""og:description" content=""#, "\""))
        .replace("&nbsp;", " ");
    let blog_num = between(&html, "var blogNo = '", "'").to_string();
    let user = between(&html, "var nickName = '", "'").to_string();
    let user = if user.is_empty() {
        blog_id.to_string()
    } else {
        user
    };
    let raw_date = {
        let d = between(&html, r#"se_publishDate pcol2">"#, "<");
        if !d.is_empty() {
            d.trim().to_string()
        } else {
            between(&html, r#"_postAddDate">"#, "<").trim().to_string()
        }
    };
    let date = normalize_post_date(&raw_date);

    let mut media: Vec<(String, bool)> = extract_post_image_urls(&html)
        .into_iter()
        .map(|u| (u, false))
        .collect();

    let include_videos = ctx
        .config
        .extractor_value("naver-blog", "videos")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if include_videos {
        for (vid, inkey) in extract_video_modules(&html) {
            let vod_url = build_vod_url(&vid, &inkey);
            if let Ok(vod_json) = ctx.client.get_json(&vod_url, &[]).await {
                if let Some(src) = best_vod_source(&vod_json) {
                    media.push((src, true));
                }
            }
        }
    }

    let mut items = Vec::new();
    for (idx, (media_url, is_video)) in media.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url)
            .unwrap_or_else(|| if is_video { "mp4" } else { "jpg" }.to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "naver-blog".into());
        fields.insert("blog_id".into(), blog_id.to_string());
        fields.insert("post_id".into(), post_id.to_string());
        if !blog_num.is_empty() {
            fields.insert("blog_num".into(), blog_num.clone());
        }
        fields.insert("user".into(), user.clone());
        if !title.is_empty() {
            fields.insert("title".into(), title.clone());
        }
        if !description.is_empty() {
            fields.insert("description".into(), description.clone());
        }
        if !date.is_empty() {
            fields.insert("date".into(), date.clone());
        }
        fields.insert(
            "blog".into(),
            serde_json::json!({
                "id": blog_id,
                "num": &blog_num,
                "user": &user,
            })
            .to_string(),
        );
        fields.insert(
            "post".into(),
            serde_json::json!({
                "title": &title,
                "description": &description,
                "num": post_id,
                "date": &date,
            })
            .to_string(),
        );
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{num:03}"));
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.clone()),
        });
    }
    Ok(items)
}

async fn fetch_post_items(
    ctx: &Ctx<'_>,
    blog_id: &str,
    post_id: &str,
) -> Result<Vec<MediaItem>> {
    let page_url = format!("{ROOT}/PostView.nhn?blogId={blog_id}&logNo={post_id}");
    let html = ctx.client.get_text(&page_url, &[]).await?;
    let title = unescape_html(between(&html, r#""og:title" content=""#, "\""));
    let description = unescape_html(between(&html, r#""og:description" content=""#, "\""))
        .replace("&nbsp;", " ");
    let blog_num = between(&html, "var blogNo = '", "'").to_string();
    let user = between(&html, "var nickName = '", "'").to_string();
    let user = if user.is_empty() { blog_id.to_string() } else { user };
    let raw_date = {
        let d = between(&html, r#"se_publishDate pcol2">"#, "<");
        if !d.is_empty() { d.trim().to_string() } else { between(&html, r#"_postAddDate">"#, "<").trim().to_string() }
    };
    let date = normalize_post_date(&raw_date);
    let mut media: Vec<(String, bool)> = extract_post_image_urls(&html).into_iter().map(|u| (u, false)).collect();
    let include_videos = ctx.config.extractor_value("naver-blog", "videos").and_then(Value::as_bool).unwrap_or(true);
    if include_videos {
        for (vid, inkey) in extract_video_modules(&html) {
            let vod_url = build_vod_url(&vid, &inkey);
            if let Ok(vod_json) = ctx.client.get_json(&vod_url, &[]).await {
                if let Some(src) = best_vod_source(&vod_json) { media.push((src, true)); }
            }
        }
    }
    let mut items = Vec::new();
    for (idx, (media_url, is_video)) in media.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| if is_video { "mp4" } else { "jpg" }.to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "naver-blog".into());
        fields.insert("blog_id".into(), blog_id.to_string());
        fields.insert("post_id".into(), post_id.to_string());
        if !blog_num.is_empty() { fields.insert("blog_num".into(), blog_num.clone()); }
        fields.insert("user".into(), user.clone());
        if !title.is_empty() { fields.insert("title".into(), title.clone()); }
        if !description.is_empty() { fields.insert("description".into(), description.clone()); }
        if !date.is_empty() { fields.insert("date".into(), date.clone()); }
        fields.insert("blog".into(), serde_json::json!({"id": blog_id, "num": &blog_num, "user": &user}).to_string());
        fields.insert("post".into(), serde_json::json!({"title": &title, "description": &description, "num": post_id, "date": &date}).to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem { url: media_url, fields, referer: Some(page_url.clone()) });
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_naver_blog_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://blog.naver.com/PostView.nhn?blogId=myid&logNo=12345").unwrap()),
            Some(Mode::Post { blog_id, post_id }) if blog_id == "myid" && post_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://blog.naver.com/myid/67890").unwrap()),
            Some(Mode::Post { blog_id, post_id }) if blog_id == "myid" && post_id == "67890"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://blog.naver.com/myid").unwrap()),
            Some(Mode::Blog { blog_id }) if blog_id == "myid"
        ));
    }

    #[test]
    fn extracts_and_normalizes_post_images() {
        let html = r#"
<img src="https://postfiles.pstatic.net/thumb.jpg?type=w80_blur" data-lazy-src="https://postfiles.pstatic.net/MjAyNC/image1.png?type=w966">
<img data-lazy-src="https://postfiles.pstatic.net/MjAyNC/image2.jpg">
"#;
        let urls = extract_post_image_urls(html);
        assert_eq!(
            urls,
            vec![
                "https://blogfiles.pstatic.net/MjAyNC/image1.png",
                "https://blogfiles.pstatic.net/MjAyNC/image2.jpg",
            ]
        );
    }

    #[test]
    fn selects_largest_vod_stream() {
        let vod = json!({
            "videos": {
                "list": [
                    {"size": 1000, "source": "https://cdn.naver/480.mp4"},
                    {"size": 5000, "source": "https://cdn.naver/1080.mp4"}
                ]
            }
        });
        assert_eq!(
            best_vod_source(&vod).as_deref(),
            Some("https://cdn.naver/1080.mp4")
        );
    }
}
