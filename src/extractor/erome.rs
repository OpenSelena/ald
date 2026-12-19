use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.erome.com";

enum Mode {
    Album { id: String },
    User { user: String, query: String },
    Search { query: String },
}

pub struct EromeExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("erome.com") | Some("www.erome.com")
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
    let query = url.query().unwrap_or("").to_string();
    match segments.as_slice() {
        ["a", id] => Some(Mode::Album {
            id: (*id).to_string(),
        }),
        ["search"] if query.contains("q=") => Some(Mode::Search { query }),
        [user] if !matches!(*user, "a" | "search" | "explore" | "login") => Some(Mode::User {
            user: (*user).to_string(),
            query,
        }),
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

fn album_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?:https?://)?(?:www\.)?erome\.com/a/(\w+)"#).unwrap())
}

async fn fetch_html_with_wait(ctx: &Ctx<'_>, url: &str) -> Result<String> {
    let headers = [
        (
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8",
        ),
        ("Sec-Fetch-Dest", "document"),
        ("Sec-Fetch-Mode", "navigate"),
        ("Sec-Fetch-Site", "same-origin"),
    ];
    for attempt in 0..5 {
        let html = ctx.client.get_text(url, &headers).await?;
        let head: String = html.chars().take(600).collect();
        if !head.contains("<title>Please wait a few moments</title>") || attempt == 4 {
            return Ok(html);
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    unreachable!()
}

fn parse_album_html(html: &str) -> (String, String, Vec<String>) {
    let title = between(html, "property=\"og:title\" content=\"", "\"")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .trim()
        .to_string();
    let profile_block = html
        .split("<div class=\"user-profile")
        .nth(1)
        .unwrap_or("");
    let raw_user = between(profile_block, "href=\"https://www.erome.com/", "\"");
    let user = percent_decode_str(raw_user)
        .decode_utf8_lossy()
        .into_owned();

    let mut urls = Vec::new();
    for group in html.split("<div class=\"media-group\"").skip(1) {
        let media = between(group, "<source src=\"", "\"");
        let media = if media.is_empty() {
            between(group, "data-src=\"", "\"")
        } else {
            media
        };
        if !media.is_empty() {
            urls.push(media.replace("&amp;", "&"));
        }
    }
    (title, user, urls)
}

#[async_trait]
impl Extractor for EromeExtractor {
    fn name(&self) -> &'static str {
        "Erome"
    }

    fn category(&self) -> &'static str {
        "erome"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported erome URL"))?;
        match mode {
            Mode::Album { id } => {
                let page_url = format!("{ROOT}/a/{id}");
                let html = fetch_html_with_wait(ctx, &page_url).await?;
                let (title, user, urls) = parse_album_html(&html);
                let count = urls.len();
                let mut items = Vec::with_capacity(count);
                for (idx, media_url) in urls.into_iter().enumerate() {
                    let num = idx + 1;
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "erome".into());
                    fields.insert("album_id".into(), id.clone());
                    fields.insert("id".into(), format!("{id}_{num}"));
                    fields.insert("title".into(), title.clone());
                    fields.insert("user".into(), user.clone());
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("filename".into(), format!("{id} {title} {num:02}"));
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&media_url).unwrap_or_else(|| "mp4".into()),
                    );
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
            Mode::User { user, query } => {
                let reposts = ctx
                    .config
                    .extractor_value("erome", "reposts")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut base = Url::parse(&format!("{ROOT}/{user}"))?;
                if !query.is_empty() {
                    base.set_query(Some(&query));
                }
                let has_t = base.query_pairs().any(|(k, _)| k == "t");
                if !has_t && !reposts {
                    base.query_pairs_mut().append_pair("t", "posts");
                }
                let queue = paginate_albums(ctx, base).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { query } => {
                let mut base = Url::parse(&format!("{ROOT}/search"))?;
                base.set_query(Some(&query));
                let queue = paginate_albums(ctx, base).await?;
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
        "{album_id} {title} {num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{album_id}_{num}"
    }
}

async fn paginate_albums(ctx: &Ctx<'_>, base: Url) -> Result<Vec<String>> {
    let start_page = base
        .query_pairs()
        .find(|(k, _)| k == "page")
        .and_then(|(_, v)| v.parse::<u32>().ok())
        .unwrap_or(1);
    let mut queue = Vec::new();
    for page in (start_page..).take(100) {
        let mut page_url = base.clone();
        let pairs: Vec<(String, String)> = page_url
            .query_pairs()
            .filter(|(k, _)| k != "page")
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        {
            let mut qp = page_url.query_pairs_mut();
            qp.clear();
            for (k, v) in &pairs {
                qp.append_pair(k, v);
            }
            qp.append_pair("page", &page.to_string());
        }
        let html = fetch_html_with_wait(ctx, page_url.as_str()).await?;
        let mut found_in_page = 0usize;
        for cap in album_id_re().captures_iter(&html) {
            let u = format!("{ROOT}/a/{}", &cap[1]);
            if !queue.contains(&u) {
                queue.push(u);
                found_in_page += 1;
            }
        }
        if found_in_page < 36 {
            break;
        }
    }
    Ok(queue)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_erome_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.erome.com/a/AbCd1234").unwrap()),
            Some(Mode::Album { id }) if id == "AbCd1234"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.erome.com/alice").unwrap()),
            Some(Mode::User { user, .. }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.erome.com/search?q=art").unwrap()),
            Some(Mode::Search { .. })
        ));
    }

    #[test]
    fn parses_album_html_media() {
        let html = r#"
            <meta property="og:title" content="Test Album">
            <div class="user-profile"><a href="https://www.erome.com/alice">alice</a></div>
            <div class="media-group"><video><source src="https://v1.erome.com/1/a.mp4"></video></div>
            <div class="media-group"><img data-src="https://s1.erome.com/1/b.jpg"></div>
        "#;
        let (title, user, urls) = parse_album_html(html);
        assert_eq!(title, "Test Album");
        assert_eq!(user, "alice");
        assert_eq!(urls, vec!["https://v1.erome.com/1/a.mp4", "https://s1.erome.com/1/b.jpg"]);
    }
}
