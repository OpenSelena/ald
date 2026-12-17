use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.newgrounds.com";

enum Mode {
    Post { url: String, user: String },
    UserListing { user: String, kind: &'static str, start_page: u32 },
    Favorites { user: String, kind: Option<String>, start_page: u32 },
    Following { user: String, start_page: u32 },
    Search { path: String, query: String },
}

pub struct NewgroundsExtractor;

fn subdomain_user(host: &str) -> Option<&str> {
    let sub = host.strip_suffix(".newgrounds.com")?;
    if sub.is_empty() || matches!(sub, "www" | "art" | "uploads" | "audio" | "img") || sub.contains('.') {
        None
    } else {
        Some(sub)
    }
}

fn parse_page_num(segments: &[&str], url: &Url) -> u32 {
    if let Some(pos) = segments.iter().position(|&s| s == "page") {
        if let Some(p) = segments.get(pos + 1).and_then(|s| s.parse().ok()) {
            return p;
        }
    }
    url.query_pairs()
        .find(|(k, _)| k == "page")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(1)
}

fn ngfiles_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/images/\d+/\d+_([^_]+)_([^.]+)").unwrap())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();

    if host == "art.ngfiles.com" {
        if let Some(cap) = ngfiles_re().captures(url.path()) {
            let user = cap[1].to_string();
            let slug = cap[2].to_string();
            return Some(Mode::Post {
                url: format!("{ROOT}/art/view/{user}/{slug}"),
                user,
            });
        }
        return None;
    }

    if matches!(host.as_str(), "newgrounds.com" | "www.newgrounds.com") {
        return match segments.as_slice() {
            ["art", "view", user, slug] => Some(Mode::Post {
                url: format!("{ROOT}/art/view/{user}/{slug}"),
                user: (*user).to_string(),
            }),
            ["portal", "view", id] | ["audio", "listen", id] => {
                let kind = segments[0];
                let action = segments[1];
                Some(Mode::Post {
                    url: format!("{ROOT}/{kind}/{action}/{id}"),
                    user: String::new(),
                })
            }
            ["search", "conduct", kind] => Some(Mode::Search {
                path: format!("/search/conduct/{kind}"),
                query: url.query().unwrap_or("").to_string(),
            }),
            _ => None,
        };
    }

    let user = subdomain_user(&host)?.to_string();
    let start_page = parse_page_num(&segments, url);
    match segments.first().copied() {
        None | Some("art") => Some(Mode::UserListing {
            user,
            kind: "art",
            start_page,
        }),
        Some("audio") => Some(Mode::UserListing {
            user,
            kind: "audio",
            start_page,
        }),
        Some("movies") => Some(Mode::UserListing {
            user,
            kind: "movies",
            start_page,
        }),
        Some("games") => Some(Mode::UserListing {
            user,
            kind: "games",
            start_page,
        }),
        Some("favorites") => {
            if segments.get(1).copied() == Some("following") {
                return Some(Mode::Following { user, start_page });
            }
            let kind = segments
                .get(1)
                .filter(|k| matches!(**k, "art" | "audio" | "movies"))
                .map(|s| (*s).to_string());
            Some(Mode::Favorites {
                user,
                kind,
                start_page,
            })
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

fn unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("\\/", "/")
}

fn pick_video_url(sources: &Value, preferred: &str) -> Option<String> {
    let map = sources.as_object()?;
    let order: &[&str] = match preferred {
        "720p" => &["720p", "1080p", "360p"],
        "360p" => &["360p", "720p", "1080p"],
        _ => &["1080p", "720p", "360p", "mp4"],
    };
    for key in order {
        if let Some(u) = map
            .get(*key)
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|o| o.get("src"))
            .and_then(Value::as_str)
        {
            return Some(u.to_string());
        }
    }
    map.values()
        .filter_map(|v| v.as_array()?.first()?.get("src")?.as_str())
        .next()
        .map(str::to_string)
}

async fn extract_single_post(ctx: &Ctx<'_>, post_url: &str, user_hint: &str) -> Result<Vec<MediaItem>> {
    let html = ctx.client.get_text(post_url, &[]).await?;
    if html.contains("id=\"adults_only\"") {
        return Err(anyhow!("newgrounds post requires login (adult content): {post_url}"));
    }
    let title = unescape(between(&html, "\"og:title\" content=\"", "\""));
    let artist = {
        let a = between(between(&html, "<div class=\"item-user\">", ">"), "//", ".");
        if a.is_empty() { user_hint.to_string() } else { a.to_string() }
    };

    let mut urls: Vec<String> = Vec::new();
    let index: String;

    if post_url.contains("/art/view/") {
        let full_raw = between(&html, "\"full_image_text\":", "});");
        let main_src = unescape(between(full_raw, "src=\\\"", "\\\""));
        let main_url = if main_src.is_empty() {
            unescape(between(&html, "<div class=\"image\">", "</div>"))
                .split("src=\"")
                .nth(1)
                .and_then(|s| s.split('"').next())
                .unwrap_or("")
                .to_string()
        } else {
            main_src
        };
        index = main_url
            .rsplit('/')
            .next()
            .and_then(|s| s.split('_').next())
            .filter(|s| !s.is_empty())
            .unwrap_or("0")
            .to_string();
        if !main_url.is_empty() {
            urls.push(main_url);
        }
        let multi = between(&html, "let imageData =", "\n];");
        if !multi.is_empty() {
            if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&format!("{multi}]")) {
                for entry in arr.into_iter().skip(1) {
                    if let Some(u) = entry.get("image").and_then(Value::as_str) {
                        urls.push(u.to_string());
                    }
                }
            }
        }
    } else if post_url.contains("/audio/listen/") {
        index = post_url.rsplit('/').next().unwrap_or("0").to_string();
        let src = unescape(between(&html, "{\"url\":\"", "\""));
        if !src.is_empty() {
            urls.push(src);
        }
    } else {
        index = post_url.rsplit('/').next().unwrap_or("0").to_string();
        let embedded = unescape(between(&html, "{\"url\":\"", "\""));
        if !embedded.is_empty() {
            urls.push(embedded);
        } else {
            let api_url = format!("{ROOT}/portal/video/{index}");
            let data = ctx
                .client
                .get_json(
                    &api_url,
                    &[
                        ("Accept", "application/json, text/javascript, */*; q=0.01"),
                        ("X-Requested-With", "XMLHttpRequest"),
                    ],
                )
                .await?;
            let pref = ctx
                .config
                .extractor_value("newgrounds", "format")
                .and_then(Value::as_str)
                .unwrap_or("1080p");
            if let Some(sources) = data.get("sources") {
                if let Some(vurl) = pick_video_url(sources, pref) {
                    urls.push(vurl);
                }
            }
        }
    }

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let id_str = if idx == 0 {
            index.clone()
        } else {
            format!("{index}_{num:02}")
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "newgrounds".into());
        fields.insert("id".into(), id_str.clone());
        fields.insert("index".into(), index.clone());
        fields.insert("artist".into(), artist.clone());
        fields.insert("user".into(), artist.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("newgrounds_{id_str}_{title}"));
        fields.insert(
            "extension".into(),
            extension_from_url(&media_url).unwrap_or_else(|| "png".into()),
        );
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(post_url.to_string()),
        });
    }
    Ok(items)
}

fn href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="([^"]+)""#).unwrap())
}

fn extract_following_users(comp: &str) -> Vec<String> {
    let mut users = Vec::new();
    let mut rest = comp;
    let marker = "class=\"item-user";
    while let Some(pos) = rest.find(marker) {
        let after = &rest[pos + marker.len()..];
        let Some(end) = after.find("\"><img") else {
            break;
        };
        let chunk = &after[..end];
        if let Some((_, raw_url)) = chunk.rsplit_once('"') {
            let normalized = if raw_url.starts_with("//") {
                format!("https:{raw_url}")
            } else if raw_url.starts_with("http") {
                raw_url.to_string()
            } else {
                String::new()
            };
            if !normalized.is_empty() && !users.contains(&normalized) {
                users.push(normalized);
            }
        }
        rest = &after[end..];
    }
    users
}

#[async_trait]
impl Extractor for NewgroundsExtractor {
    fn name(&self) -> &'static str {
        "Newgrounds"
    }

    fn category(&self) -> &'static str {
        "newgrounds"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported newgrounds URL"))?;
        match mode {
            Mode::Post { url, user } => Ok(Extraction {
                items: extract_single_post(ctx, &url, &user).await?,
                queue: Vec::new(),
            }),
            Mode::UserListing {
                user,
                kind,
                start_page,
            } => {
                let base = format!("https://{user}.newgrounds.com/{kind}");
                let mut queue = Vec::new();
                for page in (start_page..).take(100) {
                    let resp = ctx
                        .client
                        .get_json(
                            &format!("{base}?page={page}&isAjaxRequest=1"),
                            &[("Referer", &base), ("X-Requested-With", "XMLHttpRequest")],
                        )
                        .await;
                    let Ok(data) = resp else { break };
                    let Some(years) = data.get("items").and_then(Value::as_object) else {
                        break;
                    };
                    if years.is_empty() {
                        break;
                    }
                    for arr in years.values() {
                        if let Some(entries) = arr.as_array() {
                            for html_frag in entries {
                                if let Some(s) = html_frag.as_str() {
                                    let href = between(s, "href=\"", "\"");
                                    if !href.is_empty() {
                                        let abs = if href.starts_with('/') {
                                            format!("{ROOT}{href}")
                                        } else {
                                            href.to_string()
                                        };
                                        queue.push(abs);
                                    }
                                }
                            }
                        }
                    }
                    let more = data
                        .get("load_more")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if more.len() < 8 {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Following { user, start_page } => {
                let base = format!("https://{user}.newgrounds.com/favorites/following");
                let mut queue = Vec::new();
                for page in (start_page..).take(100) {
                    let Ok(data) = ctx
                        .client
                        .get_json(
                            &format!("{base}?page={page}&isAjaxRequest=1"),
                            &[("Referer", &base), ("X-Requested-With", "XMLHttpRequest")],
                        )
                        .await
                    else {
                        break;
                    };
                    let comp = data.get("component").and_then(Value::as_str).unwrap_or("");
                    let found = extract_following_users(comp);
                    let count = found.len();
                    for u in found {
                        if !queue.contains(&u) {
                            queue.push(u);
                        }
                    }
                    if count < 24 {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Favorites {
                user,
                kind,
                start_page,
            } => {
                let kinds: Vec<String> = match kind {
                    Some(k) => vec![k],
                    None => vec!["art".into(), "audio".into(), "movies".into()],
                };
                let mut queue = Vec::new();
                for k in kinds {
                    let base = format!("https://{user}.newgrounds.com/favorites/{k}");
                    for page in (start_page..).take(100) {
                        let Ok(data) = ctx
                            .client
                            .get_json(
                                &format!("{base}?page={page}&isAjaxRequest=1"),
                                &[("Referer", &base), ("X-Requested-With", "XMLHttpRequest")],
                            )
                            .await
                        else {
                            break;
                        };
                        let comp = data.get("component").and_then(Value::as_str).unwrap_or("");
                        let mut found = 0usize;
                        for cap in href_re().captures_iter(comp) {
                            let href = &cap[1];
                            if href.starts_with(ROOT) {
                                queue.push(href.to_string());
                                found += 1;
                            }
                        }
                        if found < 24 {
                            break;
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Following { user, start_page } => {
                let base = format!("https://{user}.newgrounds.com/favorites/following");
                let mut queue = Vec::new();
                for page in (start_page..).take(100) {
                    let Ok(data) = ctx
                        .client
                        .get_json(
                            &format!("{base}?page={page}&isAjaxRequest=1"),
                            &[("Referer", &base), ("X-Requested-With", "XMLHttpRequest")],
                        )
                        .await
                    else {
                        break;
                    };
                    let comp = data.get("component").and_then(Value::as_str).unwrap_or("");
                    let found = extract_following_users(comp);
                    let count = found.len();
                    for u in found {
                        if !queue.contains(&u) {
                            queue.push(u);
                        }
                    }
                    if count < 24 {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { path, query } => {
                let mut queue = Vec::new();
                let base_pairs: Vec<(String, String)> = Url::parse(&format!("{ROOT}{path}?{query}"))?
                    .query_pairs()
                    .filter(|(k, _)| k != "page" && k != "inner")
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                for page in 1..=50u32 {
                    let mut req_url = Url::parse(&format!("{ROOT}{path}"))?;
                    {
                        let mut qp = req_url.query_pairs_mut();
                        for (k, v) in &base_pairs {
                            qp.append_pair(k, v);
                        }
                        qp.append_pair("inner", "1");
                        qp.append_pair("page", &page.to_string());
                    }
                    let data = ctx
                        .client
                        .get_json(
                            req_url.as_str(),
                            &[
                                ("Accept", "application/json, text/javascript, */*; q=0.01"),
                                ("X-Requested-With", "XMLHttpRequest"),
                            ],
                        )
                        .await?;
                    let content = data.get("content").and_then(Value::as_str).unwrap_or("");
                    let mut found = 0usize;
                    for cap in href_re().captures_iter(content) {
                        let href = &cap[1];
                        if !href.starts_with("/search/") {
                            let abs = if href.starts_with('/') {
                                format!("{ROOT}{href}")
                            } else {
                                href.to_string()
                            };
                            if !queue.contains(&abs) {
                                queue.push(abs);
                                found += 1;
                            }
                        }
                    }
                    if found == 0 {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Following { user, start_page } => {
                let base = format!("https://{user}.newgrounds.com/favorites/following");
                let mut queue = Vec::new();
                for page in (start_page..).take(100) {
                    let Ok(data) = ctx
                        .client
                        .get_json(
                            &format!("{base}?page={page}&isAjaxRequest=1"),
                            &[("Referer", &base), ("X-Requested-With", "XMLHttpRequest")],
                        )
                        .await
                    else {
                        break;
                    };
                    let comp = data.get("component").and_then(Value::as_str).unwrap_or("");
                    let found = extract_following_users(comp);
                    let count = found.len();
                    for u in found {
                        if !queue.contains(&u) {
                            queue.push(u);
                        }
                    }
                    if count < 24 {
                        break;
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
        "{category}/{artist}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_newgrounds_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.newgrounds.com/art/view/alice/sketch").unwrap()),
            Some(Mode::Post { user, .. }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.newgrounds.com/art/page/2").unwrap()),
            Some(Mode::UserListing { user, kind: "art", start_page: 2 }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.newgrounds.com/favorites/following").unwrap()),
            Some(Mode::Following { user, start_page: 1 }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.newgrounds.com/favorites/following/page/3").unwrap()),
            Some(Mode::Following { user, start_page: 3 }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://art.ngfiles.com/images/100/12345_alice_sketch.png").unwrap()),
            Some(Mode::Post { user, .. }) if user == "alice"
        ));
    }

    #[test]
    fn picks_preferred_video_quality() {
        let sources = json!({
            "360p": [{ "src": "https://uploads.ungrounded.net/360.mp4" }],
            "1080p": [{ "src": "https://uploads.ungrounded.net/1080.mp4" }]
        });
        assert_eq!(
            pick_video_url(&sources, "1080p").as_deref(),
            Some("https://uploads.ungrounded.net/1080.mp4")
        );
    }

    #[test]
    fn extracts_following_user_urls() {
        let html = r#"<div class="item-user"><a href="//bob.newgrounds.com"><img src="a.png"/></a></div><div class="item-user"><a href="https://carol.newgrounds.com"><img src="b.png"/></a></div>"#;
        assert_eq!(
            extract_following_users(html),
            vec![
                "https://bob.newgrounds.com".to_string(),
                "https://carol.newgrounds.com".to_string(),
            ]
        );
    }
}
