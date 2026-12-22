use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://imgpile.com";

enum Mode {
    Post { slug: String },
    User { username: String },
}

pub struct ImgpileExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("imgpile.com") | Some("www.imgpile.com")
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
        ["p", slug, ..] if !slug.is_empty() && slug.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Some(Mode::Post {
                slug: (*slug).to_string(),
            })
        }
        ["u", user, ..] if !user.is_empty() => Some(Mode::User {
            username: (*user).to_string(),
        }),
        _ => None,
    }
}

fn nameext_from_url(raw_url: &str) -> (String, String) {
    let parsed = Url::parse(raw_url).ok();
    let leaf = parsed
        .as_ref()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut segs| segs.next_back().map(str::to_string))
        })
        .unwrap_or_default();
    match leaf.rsplit_once('.') {
        Some((stem, ext)) => (stem.to_string(), ext.to_ascii_lowercase()),
        None => (leaf, String::new()),
    }
}

fn parse_post_html(slug: &str, html: &str) -> Result<Vec<MediaItem>> {
    let title = unescape_html(between(html, "<title>", " - imgpile<").trim());
    let post_id = between(html, "data-post-id=\"", "\"").to_string();
    let author = between(html, "/u/", "\"").to_string();

    let mut urls = Vec::new();
    for chunk in html.split("class=\"post-media").skip(1) {
        let block = chunk.split("</div>").next().unwrap_or("");
        let media_id = between(block, "data-media-id=\"", "\"").to_string();
        let rest_url = between(block, "<a href=\"http", "\"");
        if !rest_url.is_empty() {
            urls.push((media_id, format!("http{rest_url}")));
        }
    }
    if urls.is_empty() {
        // Fallback for current layout: direct CDN anchors
        // (<a href="https://cdn.imgpile.com/f/..._xl.jpg">) without
        // the legacy post-media wrapper.
        let mut seen = HashSet::new();
        for chunk in html.split("<a href=\"http").skip(1) {
            let rest = between(chunk, "", "\"");
            let url = format!("http{rest}");
            if url.contains("cdn.imgpile.com") && seen.insert(url.clone()) {
                urls.push((String::new(), url));
            }
        }
    }
    if urls.is_empty() {
        return Err(anyhow!("imgpile {slug}: no media found"));
    }

    let count = urls.len();
    let post_json = serde_json::json!({
        "id_slug": slug,
        "title": title.clone(),
        "id": post_id.clone(),
        "author": author.clone(),
        "count": count,
    })
    .to_string();
    let mut items = Vec::with_capacity(count);
    for (idx, (media_id, media_url)) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let (stem, url_ext) = nameext_from_url(&media_url);
        let ext = if url_ext.is_empty() {
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
        } else {
            url_ext
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "imgpile".into());
        fields.insert("id".into(), if media_id.is_empty() { post_id.clone() } else { media_id });
        fields.insert("post".into(), post_json.clone());
        fields.insert("post_slug".into(), slug.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("user".into(), author.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/p/{slug}")),
        });
    }
    Ok(items)
}

#[async_trait]
impl Extractor for ImgpileExtractor {
    fn name(&self) -> &'static str {
        "Imgpile"
    }

    fn category(&self) -> &'static str {
        "imgpile"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{post[author]}/{post[title]} ({post[id_slug]})"
    }

    fn archive_format(&self) -> &'static str {
        "{post[id_slug]}_{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imgpile URL"))?;
        match mode {
            Mode::Post { slug } => {
                let html = ctx.client.get_text(&format!("{ROOT}/p/{slug}"), &[]).await?;
                Ok(Extraction {
                    items: parse_post_html(&slug, &html)?,
                    queue: Vec::new(),
                })
            }
            Mode::User { username } => {
                let enc = utf8_percent_encode(&username, NON_ALPHANUMERIC).to_string();
                let mut cur = format!(
                    "{ROOT}/api/v1/posts?limit=100&sort=latest&period=all&visibility=public&username={enc}"
                );
                let mut queue = Vec::new();
                for _ in 0..100 {
                    let resp = ctx
                        .client
                        .get_json(&cur, &[("Accept", "application/json")])
                        .await?;
                    if let Some(arr) = resp.get("data").and_then(Value::as_array) {
                        for item in arr {
                            if let Some(slug) = item.get("slug").and_then(Value::as_str) {
                                queue.push(format!("{ROOT}/p/{slug}"));
                            }
                        }
                    }
                    let Some(next) = resp
                        .pointer("/links/next")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    else {
                        break;
                    };
                    cur = if next.starts_with("http") {
                        next.to_string()
                    } else {
                        format!("{ROOT}{next}")
                    };
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_post_parsing() {
        assert!(parse_mode(&Url::parse("https://imgpile.com/p/AbCdEfG").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://imgpile.com/u/alice").unwrap()).is_some());

        let html = r#"
            <title>My Set - imgpile</title>
            <div data-post-id="42"><a href="/u/alice">alice</a></div>
            <div class="post-media" data-id="m1" data-media-id="1001"><a href="https://cdn.imgpile.com/a.png"></a></div>
            <div class="post-media" data-id="m2" data-media-id="1002"><a href="https://cdn.imgpile.com/b.jpg"></a></div>
        "#;
        let items = parse_post_html("AbCdEfG", html).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.imgpile.com/a.png");
        assert_eq!(items[0].fields["user"], "alice");
        assert_eq!(items[1].fields["extension"], "jpg");
    }
}
