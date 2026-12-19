use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.imagepond.net";

enum Mode {
    File { path: String },
    Album { id: String },
    User { user: String },
}

pub struct ImagepondExtractor;

fn album_entry_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"'javascript:void\(0\)'\s*:\s*'([^']+)'").unwrap())
}

fn user_item_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"/i/([^/?#"]+)"#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("imagepond.net") | Some("www.imagepond.net")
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
        [kind, id, ..] if matches!(*kind, "i" | "img" | "image" | "video") && !id.is_empty() => {
            Some(Mode::File {
                path: format!("/{kind}/{id}"),
            })
        }
        ["a" | "album", id, ..] if !id.is_empty() => Some(Mode::Album {
            id: (*id).to_string(),
        }),
        ["user", user, ..] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
        }),
        [user]
            if !matches!(
                *user,
                "a" | "album" | "i" | "img" | "image" | "video" | "login" | "signup" | "explore" | "search"
            ) =>
        {
            Some(Mode::User {
                user: (*user).to_string(),
            })
        }
        _ => None,
    }
}

fn parse_file_html(path: &str, final_url: &Url, html: &str) -> Result<MediaItem> {
    let title = unescape_html(between(html, "property=\"og:title\" content=\"", "\"").trim());
    let og_type = between(html, "property=\"og:type\" content=\"", "\"");
    let raw_media = if og_type == "image" {
        between(html, "property=\"og:image\" content=\"", "\"")
    } else {
        let vid = between(html, "property=\"og:video\" content=\"", "\"");
        if vid.is_empty() {
            between(html, "property=\"og:image\" content=\"", "\"")
        } else {
            vid
        }
    };
    if raw_media.is_empty() {
        return Err(anyhow!("imagepond {path}: missing media URL"));
    }
    let media_url = join_url(ROOT, &unescape_html(raw_media));
    let id = final_url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("")
        .to_string();
    let user = between(html, "/user/", "\"").to_string();
    let ext = extension_from_url(&media_url).unwrap_or_else(|| {
        if og_type == "video" {
            "mp4".to_string()
        } else {
            "jpg".to_string()
        }
    });
    let stem = Url::parse(&media_url)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut segs| segs.next_back().map(str::to_string))
        })
        .and_then(|leaf| leaf.rsplit_once('.').map(|(s, _)| s.to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| id.clone());
    let album_id = between(html, "/a/", "\"").to_string();
    let album = if album_id.is_empty() {
        String::new()
    } else {
        let after = html
            .find("/a/")
            .map(|p| &html[p..])
            .unwrap_or("");
        let raw = between(after, "<span ", "<");
        let title_html = raw.split_once('>').map(|(_, r)| r).unwrap_or("");
        unescape_html(title_html).trim().to_string()
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "imagepond".into());
    fields.insert("id".into(), id.clone());
    fields.insert("title".into(), title);
    fields.insert("user".into(), user);
    fields.insert("album".into(), album);
    fields.insert("album_id".into(), album_id);
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}{path}")),
    })
}

fn find_next_url(html: &str) -> Option<String> {
    let pos = html.find(" rel=\"next\"")?;
    let before = &html[..pos];
    let start = before.rfind('<')?;
    let end = html[pos..].find('>')? + pos;
    let anchor = &html[start..end];
    let raw = between(anchor, "href=\"", "\"");
    (!raw.is_empty()).then(|| join_url(ROOT, &unescape_html(raw)))
}

#[async_trait]
impl Extractor for ImagepondExtractor {
    fn name(&self) -> &'static str {
        "ImagePond"
    }

    fn category(&self) -> &'static str {
        "imagepond"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}/{album}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imagepond URL"))?;
        match mode {
            Mode::File { path } => {
                let (html, final_url) = ctx.client.get_text_final(&format!("{ROOT}{path}"), &[]).await?;
                Ok(Extraction {
                    items: vec![parse_file_html(&path, &final_url, &html)?],
                    queue: Vec::new(),
                })
            }
            Mode::Album { id } => {
                let mut cur = format!("{ROOT}/a/{id}");
                let mut seen_pages = HashSet::new();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    if !seen_pages.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[]).await?;
                    for caps in album_entry_re().captures_iter(&html) {
                        queue.push(join_url(ROOT, &caps[1]));
                    }
                    let Some(next) = find_next_url(&html) else {
                        break;
                    };
                    cur = next;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::User { user } => {
                let mut cur = format!("{ROOT}/user/{user}");
                let mut seen_pages = HashSet::new();
                let mut seen_ids = HashSet::new();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    if !seen_pages.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[]).await?;
                    for caps in user_item_re().captures_iter(&html) {
                        if seen_ids.insert(caps[1].to_string()) {
                            queue.push(format!("{ROOT}/i/{}", &caps[1]));
                        }
                    }
                    let Some(next) = find_next_url(&html) else {
                        break;
                    };
                    cur = next;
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
    fn route_matching_and_html_parsing() {
        for raw in [
            "https://www.imagepond.net/i/abc123",
            "https://www.imagepond.net/video/vid1",
            "https://www.imagepond.net/a/alb1",
            "https://www.imagepond.net/user/alice",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let html = r#"
            <meta property="og:title" content="Sample">
            <meta property="og:type" content="image">
            <meta property="og:image" content="https://cdn.imagepond.net/abc123.webp">
            <a href="/user/alice">alice</a>
        "#;
        let item = parse_file_html(
            "/i/abc123",
            &Url::parse("https://www.imagepond.net/i/abc123").unwrap(),
            html,
        )
        .unwrap();
        assert_eq!(item.url, "https://cdn.imagepond.net/abc123.webp");
        assert_eq!(item.fields["user"], "alice");
        assert_eq!(item.fields["extension"], "webp");
    }
}
