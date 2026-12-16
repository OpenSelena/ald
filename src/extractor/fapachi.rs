use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://fapachi.com";
const MAX_PAGES: usize = 10_000;

enum Mode {
    Post { user: String, id: String },
    User { user: String, page: usize },
}

pub struct FapachiExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("fapachi.com" | "www.fapachi.com")
    )
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [user, "media", id] if *user != "search" && !user.is_empty() && is_digits(id) => {
            Some(Mode::Post {
                user: (*user).to_string(),
                id: (*id).to_string(),
            })
        }
        [user] if *user != "search" && !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
            page: 1,
        }),
        [user, "page", p] if *user != "search" && !user.is_empty() && is_digits(p) => {
            Some(Mode::User {
                user: (*user).to_string(),
                page: p.parse::<usize>().unwrap_or(1).max(1),
            })
        }
        _ => None,
    }
}

fn nameext_from_url(url: &str) -> (String, String) {
    let path_part = url.split(['?', '#']).next().unwrap_or(url);
    let seg = path_part.rsplit('/').next().unwrap_or("");
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (decoded.into_owned(), String::new()),
    }
}

fn parse_post_html(page: &str, user: &str, id: &str, page_url: &str) -> Result<MediaItem> {
    let pos = page
        .find("class=\"media-img")
        .ok_or_else(|| anyhow!("fapachi {user}/{id}: media-img not found"))?;
    let raw_src = between(&page[pos..], "data-src=\"", "\"");
    if raw_src.is_empty() {
        bail!("fapachi {user}/{id}: media data-src not found");
    }
    let media_url = join_url(ROOT, &unescape_html(raw_src));
    let (stem, ext) = nameext_from_url(&media_url);
    let ext = if ext.is_empty() {
        extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
    } else {
        ext
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "fapachi".into());
    fields.insert("user".into(), user.to_string());
    fields.insert("id".into(), id.to_string());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);

    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(page_url.to_string()),
    })
}

fn parse_user_page(page: &str) -> (Vec<String>, bool) {
    let urls = page
        .split("model-media-prew\">")
        .skip(1)
        .filter_map(|chunk| chunk.split('>').next())
        .map(|tag| between(tag, "<a href=\"", "\""))
        .filter(|path| !path.is_empty())
        .map(|path| join_url(ROOT, &unescape_html(path)))
        .collect();
    let has_next = page.contains("\">Next page</a>");
    (urls, has_next)
}

#[async_trait]
impl Extractor for FapachiExtractor {
    fn name(&self) -> &'static str {
        "Fapachi"
    }

    fn category(&self) -> &'static str {
        "fapachi"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported fapachi URL"))?;
        match mode {
            Mode::Post { user, id } => {
                let page_url = format!("{ROOT}/{user}/media/{id}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let item = parse_post_html(&page, &user, &id, &page_url)?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::User { user, page } => {
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                let mut pnum = page;
                for _ in 0..MAX_PAGES {
                    let page_url = format!("{ROOT}/{user}/page/{pnum}");
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    let (urls, has_next) = parse_user_page(&html);
                    let mut added = 0usize;
                    for post_url in urls {
                        if seen.insert(post_url.clone()) {
                            queue.push(post_url);
                            added += 1;
                        }
                    }
                    if !has_next || added == 0 {
                        break;
                    }
                    pnum += 1;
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
        "{user}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{user}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(parse_mode(&Url::parse("https://fapachi.com/model/media/12345").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://fapachi.com/model").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://www.fapachi.com/model/page/2").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://fapachi.com/search/test").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://fapachi.com/search").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.com/model").unwrap()).is_none());
    }

    #[test]
    fn parses_post_and_user_pages() {
        let post_html = r#"<img class="media-img-full" data-src="/content/12345.jpg" alt="x">"#;
        let item =
            parse_post_html(post_html, "alice", "12345", "https://fapachi.com/alice/media/12345")
                .unwrap();
        assert_eq!(item.url, "https://fapachi.com/content/12345.jpg");
        assert_eq!(item.fields["user"], "alice");
        assert_eq!(item.fields["id"], "12345");
        assert_eq!(item.fields["extension"], "jpg");

        let user_html = r#"
            <div class="model-media-prew"><a href="/alice/media/101"></a></div>
            <div class="model-media-prew"><a href="/alice/media/102"></a></div>
            <a href="/alice/page/2">Next page</a>
        "#;
        let (urls, has_next) = parse_user_page(user_html);
        assert_eq!(
            urls,
            vec![
                "https://fapachi.com/alice/media/101",
                "https://fapachi.com/alice/media/102",
            ]
        );
        assert!(has_next);
    }
}
