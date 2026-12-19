use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.furaffinity.net";

enum Mode {
    Post { id: String },
    Listing { kind: &'static str, user: String, folder: Option<String> },
    Favorites { user: String, start_path: Option<String> },
    User { user: String },
    Following { user: String },
    Submissions { path: String },
    Search { query: Vec<(String, String)> },
}

pub struct FuraffinityExtractor;

fn is_host(url: &Url) -> bool {
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    let clean = host
        .trim_start_matches("www.")
        .trim_start_matches("sfw.");
    matches!(
        clean,
        "furaffinity.net"
            | "xfuraffinity.net"
            | "fxraffinity.net"
            | "fxfuraffinity.net"
            | "vxraffinity.net"
            | "fuxaffinity.net"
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
        ["view" | "full", id] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        ["gallery", user] => Some(Mode::Listing {
            kind: "gallery",
            user: (*user).to_string(),
            folder: None,
        }),
        ["gallery", user, "folder", fid, ..] => Some(Mode::Listing {
            kind: "gallery",
            user: (*user).to_string(),
            folder: Some((*fid).to_string()),
        }),
        ["scraps", user] => Some(Mode::Listing {
            kind: "scraps",
            user: (*user).to_string(),
            folder: None,
        }),
        ["favorites", user] => Some(Mode::Favorites {
            user: (*user).to_string(),
            start_path: None,
        }),
        ["favorites", user, fid, dir @ ("next" | "prev")] => Some(Mode::Favorites {
            user: (*user).to_string(),
            start_path: Some(format!("{fid}/{dir}")),
        }),
        ["user", user] => Some(Mode::User {
            user: (*user).to_string(),
        }),
        ["watchlist", "by", user] => Some(Mode::Following {
            user: (*user).to_string(),
        }),
        ["msg", "submissions", ..] => Some(Mode::Submissions {
            path: url.path().to_string(),
        }),
        ["search"] => Some(Mode::Search {
            query: url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        }),
        ["search", term] => {
            let mut query: Vec<(String, String)> = url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            if !query.iter().any(|(k, _)| k == "q") {
                query.push(("q".into(), (*term).to_string()));
            }
            Some(Mode::Search { query })
        }
        _ => None,
    }
}

fn between<'a>(text: &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = text.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &text[start..];
    match rest.find(end) {
        Some(stop) => &rest[..stop],
        None => "",
    }
}

fn sid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"id="sid-(\d+)""#).unwrap())
}

fn parse_submission_page(post_id: &str, html: &str) -> Option<MediaItem> {
    let path = between(html, "href=\"//d", "\"");
    if path.is_empty() {
        return None;
    }
    let dl_url = format!("https://d{path}");
    let title = between(html, "<h2><p>", "</p></h2>")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'");
    let title = if title.is_empty() {
        between(html, "<h2>", "</h2>")
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
    } else {
        title
    };
    let artist_chunk = between(html, "title=\"", "<");
    let artist = artist_chunk
        .split('>')
        .nth(1)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "furaffinity".into());
    fields.insert("id".into(), post_id.to_string());
    fields.insert("title".into(), title.clone());
    fields.insert("artist".into(), artist.clone());
    fields.insert("user".into(), artist);
    fields.insert(
        "filename".into(),
        if title.is_empty() {
            post_id.to_string()
        } else {
            format!("{post_id} {title}")
        },
    );
    fields.insert(
        "extension".into(),
        extension_from_url(&dl_url).unwrap_or_else(|| "png".into()),
    );
    Some(MediaItem {
        url: dl_url,
        fields,
        referer: Some(format!("{ROOT}/view/{post_id}/")),
    })
}

fn extract_sids(html: &str) -> Vec<String> {
    sid_re()
        .captures_iter(html)
        .map(|c| c[1].to_string())
        .collect()
}

#[async_trait]
impl Extractor for FuraffinityExtractor {
    fn name(&self) -> &'static str {
        "FurAffinity"
    }

    fn category(&self) -> &'static str {
        "furaffinity"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported furaffinity URL"))?;
        match mode {
            Mode::Post { id } => {
                let html = ctx.client.get_text(&format!("{ROOT}/view/{id}/"), &[]).await?;
                let item = parse_submission_page(&id, &html)
                    .ok_or_else(|| anyhow!("furaffinity view {id}: download URL not found (may require login cookies)"))?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::User { user } => Ok(Extraction {
                items: Vec::new(),
                queue: vec![format!("{ROOT}/gallery/{user}/")],
            }),
            Mode::Following { user } => {
                let mut cur_url = format!("{ROOT}/watchlist/by/{user}/");
                let mut queue = Vec::new();
                let mut seen_pages = std::collections::HashSet::new();
                for _ in 0..100 {
                    if !seen_pages.insert(cur_url.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur_url, &[]).await?;
                    for u in extract_watchlist_users(&html) {
                        if !queue.contains(&u) {
                            queue.push(u);
                        }
                    }
                    let next_path = extract_last_action(&html);
                    if next_path.is_empty() || cur_url.ends_with(&next_path) {
                        break;
                    }
                    cur_url = if next_path.starts_with("http://") || next_path.starts_with("https://") {
                        next_path
                    } else {
                        format!("{ROOT}{next_path}")
                    };
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Listing { kind, user, folder } => {
                let folder_part = folder
                    .map(|f| format!("/folder/{f}/a"))
                    .unwrap_or_default();
                let mut queue = Vec::new();
                for page in 1..=200u32 {
                    let html = ctx
                        .client
                        .get_text(&format!("{ROOT}/{kind}/{user}{folder_part}/{page}/"), &[])
                        .await?;
                    let ids = extract_sids(&html);
                    if ids.is_empty() {
                        break;
                    }
                    for id in ids {
                        let u = format!("{ROOT}/view/{id}/");
                        if !queue.contains(&u) {
                            queue.push(u);
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Favorites { user, start_path } => {
                let mut path = format!("/favorites/{user}/{}", start_path.unwrap_or_default());
                let mut queue = Vec::new();
                for _ in 0..200 {
                    let html = ctx.client.get_text(&format!("{ROOT}{path}"), &[]).await?;
                    let ids = extract_sids(&html);
                    if ids.is_empty() {
                        break;
                    }
                    for id in ids {
                        let u = format!("{ROOT}/view/{id}/");
                        if !queue.contains(&u) {
                            queue.push(u);
                        }
                    }
                    let next = between(&html, "right\" href=\"", "\"");
                    if next.is_empty() {
                        break;
                    }
                    path = next.to_string();
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Submissions { path } => {
                let mut cur_url = format!("{ROOT}{path}");
                let mut queue = Vec::new();
                for _ in 0..100 {
                    let html = ctx.client.get_text(&cur_url, &[]).await?;
                    for id in extract_sids(&html) {
                        let u = format!("{ROOT}/view/{id}/");
                        if !queue.contains(&u) {
                            queue.push(u);
                        }
                    }
                    let marker = ">Next 48</a>";
                    let Some(pos) = html.find(marker) else { break };
                    let before = &html[..pos];
                    let Some(href_pos) = before.rfind("href=\"") else { break };
                    let raw = &before[href_pos + 6..];
                    let next_path = raw.split('"').next().unwrap_or("").replace("&amp;", "&");
                    if next_path.is_empty() {
                        break;
                    }
                    cur_url = format!("{ROOT}{next_path}");
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { query } => {
                let mut q_val = String::new();
                let mut start_page = 1u32;
                for (k, v) in &query {
                    if k == "q" {
                        q_val = v.clone();
                    } else if k == "page" {
                        start_page = v.parse().unwrap_or(1);
                    }
                }
                let mut queue = Vec::new();
                for page in (start_page..).take(50) {
                    let p_str = page.to_string();
                    let mut form = vec![
                        ("page", p_str.as_str()),
                        ("q", q_val.as_str()),
                        ("order-by", "relevancy"),
                        ("order-direction", "desc"),
                        ("range", "all"),
                        ("rating-general", "1"),
                        ("rating-mature", "1"),
                        ("rating-adult", "1"),
                        ("type-art", "1"),
                        ("type-music", "1"),
                        ("type-flash", "1"),
                        ("type-story", "1"),
                        ("type-photo", "1"),
                        ("type-poetry", "1"),
                        ("mode", "extended"),
                    ];
                    if page > start_page {
                        form.push(("next_page", "Next"));
                    }
                    let raw = ctx.client.post_form(&format!("{ROOT}/search/"), &form, &[]).await?;
                    let html = String::from_utf8_lossy(&raw);
                    let ids = extract_sids(&html);
                    if ids.is_empty() {
                        break;
                    }
                    for id in ids {
                        let u = format!("{ROOT}/view/{id}/");
                        if !queue.contains(&u) {
                            queue.push(u);
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

fn extract_watchlist_users(html: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"<a href="(/user/[^"/?#]+/?)""#).unwrap());
    let mut out = Vec::new();
    for cap in re.captures_iter(html) {
        let mut path = cap[1].to_string();
        if !path.ends_with('/') {
            path.push('/');
        }
        let abs = format!("{ROOT}{path}");
        if !out.contains(&abs) {
            out.push(abs);
        }
    }
    out
}

fn extract_last_action(html: &str) -> String {
    let Some(pos) = html.rfind("action=\"") else {
        return String::new();
    };
    let rest = &html[pos + "action=\"".len()..];
    rest.split('"').next().unwrap_or("").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_furaffinity_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.furaffinity.net/view/123456/").unwrap()),
            Some(Mode::Post { id }) if id == "123456"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fxfuraffinity.net/gallery/alice/folder/77/art").unwrap()),
            Some(Mode::Listing { kind: "gallery", user, folder: Some(f) }) if user == "alice" && f == "77"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.furaffinity.net/watchlist/by/alice/").unwrap()),
            Some(Mode::Following { user }) if user == "alice"
        ));
    }

    #[test]
    fn parses_watchlist_users_and_next_action() {
        let html = r#"
            <a href="/user/bob/">bob</a>
            <a href="/user/carol">carol</a>
            <form action="/watchlist/by/alice/2/" method="post"></form>
        "#;
        assert_eq!(
            extract_watchlist_users(html),
            vec![
                "https://www.furaffinity.net/user/bob/",
                "https://www.furaffinity.net/user/carol/",
            ]
        );
        assert_eq!(extract_last_action(html), "/watchlist/by/alice/2/");
    }

    #[test]
    fn parses_submission_download_url() {
        let html = r#"<h2><p>Wolf Art</p></h2><a title="alice" href="/user/alice">alice</a><a href="//d.furaffinity.net/art/alice/1700/1700.alice_art.png">Download</a>"#;
        let item = parse_submission_page("555", html).unwrap();
        assert_eq!(item.url, "https://d.furaffinity.net/art/alice/1700/1700.alice_art.png");
        assert_eq!(item.fields.get("artist").map(String::as_str), Some("alice"));
    }
}
