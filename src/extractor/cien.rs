use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Article { root: String, author_id: String, post_id: String },
    Creator { root: String, author_id: String, params: Vec<(String, String)> },
    Recent { root: String, params: Vec<(String, String)> },
    Following { root: String, subpath: String },
}

pub struct CienExtractor;

fn site_root(url: &Url) -> Option<&'static str> {
    match url.host_str()?.to_ascii_lowercase().as_str() {
        "ci-en.net" => Some("https://ci-en.net"),
        "ci-en.dlsite.com" => Some("https://ci-en.dlsite.com"),
        _ => None,
    }
}

fn collect_query(url: &Url) -> Vec<(String, String)> {
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let root = site_root(url)?.to_string();
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["creator", author_id, "article", post_id]
            if author_id.chars().all(|c| c.is_ascii_digit())
                && post_id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Article {
                root,
                author_id: (*author_id).to_string(),
                post_id: (*post_id).to_string(),
            })
        }
        ["creator", author_id] | ["creator", author_id, "article"]
            if !author_id.is_empty() && author_id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Creator {
                root,
                author_id: (*author_id).to_string(),
                params: collect_query(url),
            })
        }
        ["mypage", "recent"] => Some(Mode::Recent {
            root,
            params: collect_query(url),
        }),
        ["mypage", "subscription"] => Some(Mode::Following {
            root,
            subpath: "/mypage/subscription".to_string(),
        }),
        ["mypage", "subscription", "following"] => Some(Mode::Following {
            root,
            subpath: "/mypage/subscription/following".to_string(),
        }),
        _ => None,
    }
}

fn href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="([^"]+)""#).unwrap())
}

fn jsonld_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<script[^>]*type="application/ld\+json"[^>]*>([\s\S]*?)</script>"#).unwrap())
}

fn extract_meta(html: &str) -> (String, String) {
    for caps in jsonld_re().captures_iter(html) {
        if let Some(raw) = caps.get(1) {
            if let Ok(val) = serde_json::from_str::<Value>(raw.as_str().trim()) {
                let author = val
                    .pointer("/author/name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let name = val
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !author.is_empty() || !name.is_empty() {
                    return (author, name);
                }
            }
        }
    }
    (String::new(), String::new())
}

fn parse_static_files(html: &str, root: &str, wanted: Option<&HashSet<String>>) -> Vec<(String, String, Option<String>)> {
    let want = |k: &str| wanted.is_none_or(|set| set.contains(k));
    let mut files = Vec::new();

    if wanted.is_some_and(|set| set.contains("cover")) {
        let after = between(html, r#"property="og:image""#, ">");
        let cover = unescape_html(between(after, r#"content=""#, "\""));
        if !cover.is_empty() {
            files.push((join_url(root, &cover), "cover".to_string(), None));
        }
    }

    if want("image") {
        let mut rest = html;
        while let Some(pos) = rest.find(r#"class="file-player-image""#) {
            rest = &rest[pos + 1..];
            let block = match rest.find("</figure>") {
                Some(end) => &rest[..end],
                None => rest,
            };
            let raw = unescape_html(between(block, r#" data-raw=""#, "\""));
            if !raw.is_empty() {
                files.push((join_url(root, &raw), "image".to_string(), None));
            }
        }
    }

    if want("video") {
        let mut rest = html;
        while let Some(pos) = rest.find("<vue-file-player") {
            rest = &rest[pos + 1..];
            let block = match rest.find("</vue-file-player>") {
                Some(end) => &rest[..end],
                None => rest,
            };
            let base_path = unescape_html(between(block, r#" base-path=""#, "\""));
            let file_name = unescape_html(between(block, r#" file-name=""#, "\""));
            let auth_key = unescape_html(between(block, r#" auth-key=""#, "\""));
            if !base_path.is_empty() {
                let url = format!("{base_path}video-web.mp4?{auth_key}");
                let stem = file_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&file_name);
                files.push((url, "video".to_string(), (!stem.is_empty()).then(|| stem.to_string())));
            }
        }
    }

    if want("download") {
        let mut rest = html;
        while let Some(pos) = rest.find(r#"class="downloadBlock"#) {
            rest = &rest[pos + 1..];
            let block = match rest.find("</div>") {
                Some(end) => &rest[..end],
                None => rest,
            };
            let dl_url = unescape_html(between(block, r#" href=""#, "\""));
            let label = unescape_html(between(block, "<p>", "<"));
            let name_part = label.rsplit_once(' ').map(|(n, _)| n).unwrap_or("");
            let stem = name_part.rsplit_once('.').map(|(s, _)| s).unwrap_or(name_part);
            if !dl_url.is_empty() {
                files.push((
                    join_url(root, &dl_url),
                    "download".to_string(),
                    (!stem.is_empty()).then(|| stem.to_string()),
                ));
            }
        }
    }

    files
}

async fn extract_gallery_files(
    ctx: &Ctx<'_>,
    html: &str,
    root: &str,
) -> Result<Vec<(String, String, Option<String>)>> {
    let mut files = Vec::new();
    let mut blocks = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<vue-image-gallery") {
        rest = &rest[pos + 1..];
        let block = match rest.find("</vue-image-gallery>") {
            Some(end) => &rest[..end],
            None => rest,
        };
        let hash = unescape_html(between(block, r#" hash=""#, "\""));
        let gallery_id = unescape_html(between(block, r#" gallery-id=""#, "\""));
        let time = unescape_html(between(block, r#" time=""#, "\""));
        if !gallery_id.is_empty() {
            blocks.push((hash, gallery_id, time));
        }
    }

    for (hash, gallery_id, time) in blocks {
        let query = Serializer::new(String::new())
            .append_pair("hash", &hash)
            .append_pair("gallery_id", &gallery_id)
            .append_pair("time", &time)
            .finish();
        let list_url = format!("{root}/api/creator/gallery/images?{query}");
        let list_resp = ctx.client.get_json(&list_url, &[]).await?;
        let Some(img_list) = list_resp.get("imgList").and_then(Value::as_array) else {
            continue;
        };

        for (page_idx, file_id_val) in img_list.iter().enumerate() {
            let file_id = file_id_val
                .as_u64()
                .map(|n| n.to_string())
                .or_else(|| file_id_val.as_str().map(str::to_string))
                .unwrap_or_default();
            if file_id.is_empty() {
                continue;
            }
            let page_str = page_idx.to_string();
            let img_query = Serializer::new(String::new())
                .append_pair("hash", &hash)
                .append_pair("gallery_id", &gallery_id)
                .append_pair("time", &time)
                .append_pair("page", &page_str)
                .append_pair("file_id", &file_id)
                .finish();
            let path_url = format!("{root}/api/creator/gallery/imagePath?{img_query}");
            let path_resp = ctx.client.get_json(&path_url, &[]).await?;
            if let Some(path) = path_resp.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                files.push((join_url(root, path), "gallery".to_string(), None));
            }
        }
    }

    Ok(files)
}

fn parse_listing_cards(html: &str, marker: &str, root: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(pos) = rest.find(marker) {
        rest = &rest[pos + 1..];
        let block = match rest.find("</figure>") {
            Some(end) => &rest[..end],
            None => rest,
        };
        if let Some(raw) = href_re().captures(block).and_then(|c| c.get(1)) {
            let link = join_url(root, &unescape_html(raw.as_str()));
            if seen.insert(link.clone()) {
                urls.push(link);
            }
        }
    }
    urls
}

fn build_paginated_url(base: &str, params: &[(String, String)], page: u32) -> String {
    let page_str = page.to_string();
    let mut ser = Serializer::new(String::new());
    for (k, v) in params {
        if k != "page" {
            ser.append_pair(k, v);
        }
    }
    ser.append_pair("page", &page_str);
    format!("{base}?{}", ser.finish())
}

async fn collect_paginated_articles(
    ctx: &Ctx<'_>,
    base: &str,
    params: &[(String, String)],
    root: &str,
) -> Result<Vec<String>> {
    let start_page = params
        .iter()
        .find(|(k, _)| k == "page")
        .and_then(|(_, v)| v.parse::<u32>().ok())
        .unwrap_or(1);
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for page in (start_page..).take(200) {
        let page_url = build_paginated_url(base, params, page);
        let html = ctx.client.get_text(&page_url, &[]).await?;
        for link in parse_listing_cards(&html, r#"class="c-cardCase-item"#, root) {
            if seen.insert(link.clone()) {
                queue.push(link);
            }
        }
        if !html.contains(r#" rel="next""#) {
            break;
        }
    }
    Ok(queue)
}

#[async_trait]
impl Extractor for CienExtractor {
    fn name(&self) -> &'static str {
        "Ci-en"
    }

    fn category(&self) -> &'static str {
        "cien"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Ci-en URL"))?;
        ctx.client
            .set_cookie("https://ci-en.dlsite.com", "accepted_rating=r18g; Domain=ci-en.dlsite.com; Path=/");
        ctx.client
            .set_cookie("https://ci-en.net", "accepted_rating=r18g; Domain=ci-en.net; Path=/");

        match mode {
            Mode::Article {
                root,
                author_id,
                post_id,
            } => {
                let page_url = format!("{root}/creator/{author_id}/article/{post_id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let (author, title) = extract_meta(&html);

                let wanted: Option<HashSet<String>> = ctx
                    .config
                    .extractor_value("cien", "files")
                    .and_then(|v| {
                        v.as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(|s| s.trim_end_matches('s').to_string())
                                    .collect()
                            })
                            .or_else(|| {
                                v.as_str().map(|s| {
                                    s.split(',')
                                        .map(|p| p.trim().trim_end_matches('s').to_string())
                                        .filter(|p| !p.is_empty())
                                        .collect()
                                })
                            })
                    });

                let mut files = parse_static_files(&html, &root, wanted.as_ref());
                if wanted.as_ref().is_none_or(|s| s.contains("gallery") || s.contains("gallerie")) {
                    files.extend(extract_gallery_files(ctx, &html, &root).await?);
                }

                let mut items = Vec::new();
                for (idx, (media_url, kind, stem_hint)) in files.into_iter().enumerate() {
                    let num = idx + 1;
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "cien".into());
                    fields.insert(
                        "author".into(),
                        serde_json::json!({"name": author, "id": author_id}).to_string(),
                    );
                    fields.insert("author_name".into(), author.clone());
                    fields.insert("name".into(), title.clone());
                    fields.insert("author_id".into(), author_id.clone());
                    fields.insert("post_id".into(), post_id.clone());
                    if !title.is_empty() {
                        fields.insert("title".into(), title.clone());
                    }
                    fields.insert("type".into(), kind);
                    fields.insert("num".into(), num.to_string());
                    let fname = stem_hint.unwrap_or_else(|| format!("{post_id}_{num:02}"));
                    fields.insert("filename".into(), fname);
                    if let Some(ext) = extension_from_url(&media_url) {
                        fields.insert("extension".into(), ext);
                    }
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
            Mode::Creator {
                root,
                author_id,
                mut params,
            } => {
                if !params.iter().any(|(k, _)| k == "mode") {
                    params.push(("mode".into(), "list".into()));
                }
                let queue = collect_paginated_articles(
                    ctx,
                    &format!("{root}/creator/{author_id}/article"),
                    &params,
                    &root,
                )
                .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Recent { root, params } => {
                let queue = collect_paginated_articles(
                    ctx,
                    &format!("{root}/mypage/recent"),
                    &params,
                    &root,
                )
                .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Following { root, subpath } => {
                let html = ctx.client.get_text(&format!("{root}{subpath}"), &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_listing_cards(&html, r#"class="c-grid-subscriptionInfo"#, &root),
                })
            }
        }
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{author[name]}/{post_id} {name}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>02} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post_id}_{num}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://ci-en.net/creator/123/article/4567",
            "https://ci-en.dlsite.com/creator/123",
            "https://ci-en.net/mypage/recent",
            "https://ci-en.net/mypage/subscription/following",
        ] {
            assert!(CienExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn extracts_images_and_videos() {
        let html = r#"
            <figure><div class="file-player-image" data-raw="https://cdn.ci-en.net/pic1.png"></div></figure>
            <vue-file-player base-path="https://cdn.ci-en.net/v/" file-name="clip.mp4" auth-key="tok=1"></vue-file-player>
        "#;
        let files = parse_static_files(html, "https://ci-en.net", None);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "https://cdn.ci-en.net/pic1.png");
        assert_eq!(files[1].0, "https://cdn.ci-en.net/v/video-web.mp4?tok=1");
    }
}
