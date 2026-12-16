use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Post { root: String, id: String },
    Tag { root: String, path: String, tag: String },
    User { root: String, path: String },
    Search { root: String, path: String, query: String },
}

pub struct JoyreactorExtractor;

fn site_root(url: &Url) -> Option<&'static str> {
    match url.host_str()?.to_ascii_lowercase().as_str() {
        "joyreactor.com" | "www.joyreactor.com" => Some("https://joyreactor.com"),
        "joyreactor.cc" | "www.joyreactor.cc" => Some("https://joyreactor.cc"),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let root = site_root(url)?.to_string();
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let full_path = url.path().to_string();
    match segments.as_slice() {
        ["post", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Post {
                root,
                id: (*id).to_string(),
            })
        }
        ["tag", tag, ..] if !tag.is_empty() => Some(Mode::Tag {
            root,
            path: full_path,
            tag: percent_decode_str(tag).decode_utf8_lossy().into_owned(),
        }),
        ["user", user, ..] if !user.is_empty() => Some(Mode::User {
            root,
            path: full_path,
        }),
        ["search", query, ..] if !query.is_empty() => Some(Mode::Search {
            root,
            path: full_path,
            query: percent_decode_str(query).decode_utf8_lossy().into_owned(),
        }),
        _ => None,
    }
}

fn src_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"src="([^"]+)""#).unwrap())
}

fn parse_post_block(
    block: &str,
    root: &str,
    embeds: bool,
    videos: bool,
    formats: Option<&[String]>,
    search_tag: Option<&str>,
) -> Vec<MediaItem> {
    let mut seen = HashSet::new();
    let mut file_urls: Vec<String> = Vec::new();
    for caps in src_re().captures_iter(block) {
        let Some(m) = caps.get(1) else {
            continue;
        };
        let raw_src = unescape_html(m.as_str());
        if raw_src.contains("/avatar/") || !seen.insert(raw_src.clone()) {
            continue;
        }
        if !raw_src.contains(".joyreactor.c") {
            if embeds {
                file_urls.push(format!("ytdl:{raw_src}"));
            }
        } else if let Some((lhs, rhs)) = raw_src.rsplit_once("/webm/") {
            if !videos {
                continue;
            }
            if let Some(fmts) = formats {
                let stem = rhs.split('.').next().unwrap_or(rhs);
                for fmt in fmts {
                    file_urls.push(format!("{lhs}/{fmt}/{stem}.{fmt}"));
                }
            } else {
                file_urls.push(raw_src);
            }
        } else if let Some((lhs, rhs)) = raw_src.rsplit_once('/') {
            file_urls.push(format!("{lhs}/full/{rhs}"));
        }
    }

    let user = unescape_html(between(block, r#" alt=""#, "\""));
    let post_id = between(block, r#""/post/"#, "\"");

    let mut items = Vec::new();
    for (idx, media_url) in file_urls.into_iter().enumerate() {
        let num = idx + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "joyreactor".into());
        if !post_id.is_empty() {
            fields.insert("post_id".into(), post_id.to_string());
        }
        if !user.is_empty() {
            fields.insert("user".into(), user.clone());
        }
        if let Some(tag) = search_tag {
            fields.insert("search_tags".into(), tag.to_string());
        }
        fields.insert("num".into(), num.to_string());
        let stem = Url::parse(&media_url)
            .ok()
            .and_then(|u| u.path_segments()?.next_back().map(str::to_string))
            .and_then(|seg| seg.rsplit_once('.').map(|(s, _)| s.to_string()))
            .unwrap_or_default();
        let file_id = stem.rsplit_once('-').map(|(_, id)| id).unwrap_or(&stem);
        fields.insert(
            "filename".into(),
            if post_id.is_empty() {
                format!("{num:02}_{file_id}")
            } else {
                format!("{post_id}_{num:02}_{file_id}")
            },
        );
        if let Some(ext) = extension_from_url(&media_url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{root}/")),
        });
    }
    items
}

fn next_page_url(html: &str, root: &str) -> Option<String> {
    let pgn = between(html, "ant-pagination-next", "</li>");
    if pgn.is_empty() || pgn.contains(r#"aria-disabled="true""#) {
        return None;
    }
    let href = unescape_html(between(pgn, r#"href=""#, "\""));
    if href.is_empty() {
        None
    } else {
        Some(join_url(root, &href))
    }
}

async fn collect_listing_items(
    ctx: &Ctx<'_>,
    root: &str,
    path: &str,
    search_tag: Option<&str>,
    embeds: bool,
    videos: bool,
    formats: Option<&[String]>,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut curr = Some(format!("{root}{path}"));
    let mut visited = HashSet::new();
    while let Some(page_url) = curr {
        if !visited.insert(page_url.clone()) || visited.len() > 200 {
            break;
        }
        let html = ctx.client.get_text(&page_url, &[]).await?;
        for (idx, block) in html.split(r#"class="content""#).skip(1).enumerate() {
            if visited.len() == 1
                && idx == 0
                && block.contains(r#"class="expand-wrapper relative"><div class="absolute"#)
            {
                continue;
            }
            items.extend(parse_post_block(
                block,
                root,
                embeds,
                videos,
                formats,
                search_tag,
            ));
        }
        curr = next_page_url(&html, root).filter(|n| n.ends_with("/1/rev"));
    }
    Ok(items)
}

#[async_trait]
impl Extractor for JoyreactorExtractor {
    fn name(&self) -> &'static str {
        "JoyReactor"
    }

    fn category(&self) -> &'static str {
        "joyreactor"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported JoyReactor URL"))?;
        let embeds = ctx
            .config
            .extractor_value("joyreactor", "embeds")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let videos = ctx
            .config
            .extractor_value("joyreactor", "videos")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let formats: Option<Vec<String>> = ctx
            .config
            .extractor_value("joyreactor", "format")
            .and_then(|v| {
                v.as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .or_else(|| {
                        v.as_str().map(|s| {
                            s.split(',')
                                .map(|p| p.trim().to_string())
                                .filter(|p| !p.is_empty())
                                .collect()
                        })
                    })
            });

        let items = match mode {
            Mode::Post { root, id } => {
                let page_url = format!("{root}/post/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let block = between(&html, r#"class="content""#, r#"class="comment""#);
                let scope = if block.is_empty() { &html } else { block };
                parse_post_block(scope, &root, embeds, videos, formats.as_deref(), None)
            }
            Mode::Tag { root, path, tag } => {
                collect_listing_items(
                    ctx,
                    &root,
                    &path,
                    Some(&tag),
                    embeds,
                    videos,
                    formats.as_deref(),
                )
                .await?
            }
            Mode::Search { root, path, query } => {
                collect_listing_items(
                    ctx,
                    &root,
                    &path,
                    Some(&query),
                    embeds,
                    videos,
                    formats.as_deref(),
                )
                .await?
            }
            Mode::User { root, path } => {
                collect_listing_items(ctx, &root, &path, None, embeds, videos, formats.as_deref())
                    .await?
            }
        };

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
    fn route_matching() {
        for raw in [
            "https://joyreactor.com/post/123456",
            "https://joyreactor.cc/tag/art",
            "https://joyreactor.com/user/alice",
            "https://joyreactor.com/search/cyberpunk",
        ] {
            assert!(JoyreactorExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_post_images_and_webm() {
        let block = r#"
            <img alt="alice" src="https://img10.joyreactor.cc/pics/avatar/user/1.jpg">
            <img src="https://img10.joyreactor.cc/pics/post/test-12345.jpeg">
            <source src="https://img10.joyreactor.cc/pics/post/webm/clip-999.webm">
            <a href="/post/777">link</a>
        "#;
        let items = parse_post_block(block, "https://joyreactor.cc", false, true, None, None);
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://img10.joyreactor.cc/pics/post/full/test-12345.jpeg"
        );
        assert_eq!(
            items[1].url,
            "https://img10.joyreactor.cc/pics/post/webm/clip-999.webm"
        );
    }
}
