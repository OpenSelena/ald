use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const API_ROOT: &str = "https://api.lofter.com";
const PRODUCT_QS: &str = "product=lofter-android-7.9.10";

#[derive(Debug, Clone)]
enum Mode {
    Post { blog_id: u64, post_id: u64 },
    Blog { blog_name: String },
}

pub struct LofterExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();

    if host == "www.lofter.com" {
        return match segments.as_slice() {
            ["front", "blog", "home-page", blog_name] if !blog_name.is_empty() => {
                Some(Mode::Blog {
                    blog_name: (*blog_name).to_string(),
                })
            }
            _ => None,
        };
    }

    let blog_name = host.strip_suffix(".lofter.com")?;
    if blog_name.is_empty() || blog_name == "www" || blog_name == "api" {
        return None;
    }

    match segments.as_slice() {
        ["post", slug] => {
            let (b_hex, p_hex) = slug.split_once('_')?;
            let blog_id = u64::from_str_radix(b_hex, 16).ok()?;
            let post_id = u64::from_str_radix(p_hex, 16).ok()?;
            Some(Mode::Post { blog_id, post_id })
        }
        [] => Some(Mode::Blog {
            blog_name: blog_name.to_string(),
        }),
        _ => None,
    }
}

fn post_to_items(raw_post: &Value) -> Vec<MediaItem> {
    let post = raw_post.get("post").unwrap_or(raw_post);
    let id = post
        .get("id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();
    let blog_name = post
        .pointer("/blogInfo/blogName")
        .and_then(Value::as_str)
        .unwrap_or("");
    let post_type = post.get("type").and_then(Value::as_u64).unwrap_or(0);

    let mut urls = Vec::new();
    match post_type {
        1 => {
            let content = post.get("content").and_then(Value::as_str).unwrap_or("");
            for chunk in content.split(r#"<img src=""#).skip(1) {
                let raw = unescape_html(chunk.split('"').next().unwrap_or(""));
                let clean = raw.split('?').next().unwrap_or("");
                if !clean.is_empty() {
                    urls.push(clean.to_string());
                }
            }
        }
        2 => {
            if let Some(raw_links) = post.get("photoLinks").and_then(Value::as_str) {
                if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(raw_links) {
                    for entry in arr {
                        if let Some(orign) = entry.get("orign").and_then(Value::as_str) {
                            let clean = orign.split('?').next().unwrap_or("");
                            if !clean.is_empty() {
                                urls.push(clean.to_string());
                            }
                        }
                    }
                }
            }
        }
        4 => {
            if let Some(raw_embed) = post.get("embed").and_then(Value::as_str) {
                if let Ok(val) = serde_json::from_str::<Value>(raw_embed) {
                    if let Some(u) = val.get("originUrl").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        urls.push(u.to_string());
                    }
                }
            }
        }
        5 => {
            if let Some(raw_imgs) = post.get("images").and_then(Value::as_str) {
                if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(raw_imgs) {
                    for entry in arr {
                        if let Some(orign) = entry.get("orign").and_then(Value::as_str) {
                            let clean = orign.split('?').next().unwrap_or("");
                            if !clean.is_empty() {
                                urls.push(clean.to_string());
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }

    let count = urls.len();
    let mut items = Vec::new();
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "lofter".into());
        if !blog_name.is_empty() {
            fields.insert("blog_name".into(), blog_name.to_string());
        }
        if !id.is_empty() {
            fields.insert("id".into(), id.clone());
        }
        fields.insert("count".into(), count.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{id}_{num}"));
        if let Some(ext) = extension_from_url(&media_url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some("https://www.lofter.com/".to_string()),
        });
    }
    items
}

async fn api_call(ctx: &Ctx<'_>, endpoint: &str, form: &[(&str, &str)]) -> Result<Value> {
    let url = format!("{API_ROOT}{endpoint}?{PRODUCT_QS}");
    let bytes = ctx.client.post_form(&url, form, &[]).await?;
    let info: Value = serde_json::from_slice(&bytes)?;
    let status = info.pointer("/meta/status").and_then(Value::as_i64).unwrap_or(0);
    if status == 4200 {
        bail!("lofter blog not found");
    }
    if status != 200 {
        bail!("lofter API failed with status {status}");
    }
    Ok(info.get("response").cloned().unwrap_or(Value::Null))
}

#[async_trait]
impl Extractor for LofterExtractor {
    fn name(&self) -> &'static str {
        "LOFTER"
    }

    fn category(&self) -> &'static str {
        "lofter"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{blog_name}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Lofter URL"))?;
        let mut items = Vec::new();

        match mode {
            Mode::Post { blog_id, post_id } => {
                let bid = blog_id.to_string();
                let pid = post_id.to_string();
                let resp = api_call(
                    ctx,
                    "/oldapi/post/detail.api",
                    &[("targetblogid", &bid), ("postid", &pid)],
                )
                .await?;
                if let Some(post) = resp.pointer("/posts/0") {
                    items.extend(post_to_items(post));
                }
            }
            Mode::Blog { blog_name } => {
                let domain = format!("{blog_name}.lofter.com");
                let mut offset = 0i64;
                for _ in 0..200 {
                    let off_str = offset.to_string();
                    let resp = api_call(
                        ctx,
                        "/v2.0/blogHomePage.api",
                        &[
                            ("method", "getPostLists"),
                            ("offset", &off_str),
                            ("limit", "200"),
                            ("blogdomain", &domain),
                        ],
                    )
                    .await?;
                    let Some(posts) = resp.get("posts").and_then(Value::as_array) else {
                        break;
                    };
                    for post in posts {
                        items.extend(post_to_items(post));
                    }
                    let next_offset = resp.get("offset").and_then(Value::as_i64).unwrap_or(-1);
                    if next_offset < 0 || offset + (posts.len() as i64) < next_offset || posts.is_empty() {
                        break;
                    }
                    offset = next_offset;
                }
            }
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
    use serde_json::json;

    #[test]
    fn route_matching() {
        for raw in [
            "https://alice.lofter.com/post/1a2b_3c4d",
            "https://alice.lofter.com/",
            "https://www.lofter.com/front/blog/home-page/alice",
        ] {
            assert!(LofterExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_photo_and_article_posts() {
        let post = json!({
            "id": 999,
            "type": 2,
            "blogInfo": { "blogName": "alice" },
            "photoLinks": r#"[{"orign":"https://imglf.nosdn.127.net/img/a.jpg?imageView=1"}]"#
        });
        let items = post_to_items(&post);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://imglf.nosdn.127.net/img/a.jpg");
    }
}
