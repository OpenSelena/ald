use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://everia.club";
const MAX_PAGES: usize = 10_000;

#[derive(Debug, Clone)]
enum Mode {
    Post { path: String },
    Tag { path: String },
    Category { path: String },
    Date { path: String },
    Search { query: String },
}

pub struct EveriaExtractor;

fn listing_post_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"thumbnail">\s*<a href="([^"]+)""#).unwrap())
}

fn lazy_img_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<img[^>]*?\b(?:data-lazy-src|lazy-src|src)="([^"]+)""#).unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("everia.club" | "www.everia.club")
    )
}

fn is_ndigits(s: &str, len: usize) -> bool {
    s.len() == len && s.chars().all(|c| c.is_ascii_digit())
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();

    if let Some(s_val) = url
        .query_pairs()
        .find(|(k, v)| k == "s" && !v.is_empty())
        .map(|(_, v)| v.into_owned())
    {
        let valid_search_path = segments.is_empty()
            || matches!(segments.as_slice(), ["page", p] if is_digits(p));
        if valid_search_path {
            return Some(Mode::Search { query: s_val });
        }
    }

    match segments.as_slice() {
        [y, m, d, "page", p]
            if is_ndigits(y, 4) && is_ndigits(m, 2) && is_ndigits(d, 2) && is_digits(p) =>
        {
            Some(Mode::Date {
                path: format!("/{y}/{m}/{d}"),
            })
        }
        [y, m, d, slug, ..]
            if is_ndigits(y, 4) && is_ndigits(m, 2) && is_ndigits(d, 2) && !slug.is_empty() =>
        {
            Some(Mode::Post {
                path: format!("/{y}/{m}/{d}/{slug}"),
            })
        }
        ["tag", slug, ..] if !slug.is_empty() => Some(Mode::Tag {
            path: format!("/tag/{slug}"),
        }),
        ["category", slug, ..] if !slug.is_empty() => Some(Mode::Category {
            path: format!("/category/{slug}"),
        }),
        [y] if is_ndigits(y, 4) => Some(Mode::Date {
            path: format!("/{y}"),
        }),
        [y, "page", p] if is_ndigits(y, 4) && is_digits(p) => Some(Mode::Date {
            path: format!("/{y}"),
        }),
        [y, m] if is_ndigits(y, 4) && is_ndigits(m, 2) => Some(Mode::Date {
            path: format!("/{y}/{m}"),
        }),
        [y, m, "page", p] if is_ndigits(y, 4) && is_ndigits(m, 2) && is_digits(p) => {
            Some(Mode::Date {
                path: format!("/{y}/{m}"),
            })
        }
        [y, m, d] if is_ndigits(y, 4) && is_ndigits(m, 2) && is_ndigits(d, 2) => {
            Some(Mode::Date {
                path: format!("/{y}/{m}/{d}"),
            })
        }
        _ => None,
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => {
            let head: String = first.to_uppercase().collect();
            let tail = chars.as_str().to_lowercase();
            format!("{head}{tail}")
        }
        None => String::new(),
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

fn parse_post_html(page: &str, post_url: &str) -> Vec<MediaItem> {
    let content = between(page, "itemprop=\"text\">", "<h3");
    let urls: Vec<String> = lazy_img_re()
        .captures_iter(content)
        .filter_map(|cap| {
            let raw = cap[1].trim();
            if raw.is_empty() || raw.starts_with("data:") {
                return None;
            }
            let decoded = percent_decode_str(raw).decode_utf8_lossy().into_owned();
            Some(join_url(ROOT, &decoded))
        })
        .collect();

    let title = unescape_html(between(page, "itemprop=\"headline\">", "</h").trim());
    let tags: Vec<String> = page
        .split("rel=\"tag\">")
        .skip(1)
        .filter_map(|chunk| chunk.split("</a>").next())
        .map(|t| unescape_html(t.trim()))
        .filter(|t| !t.is_empty())
        .collect();
    let tags_str = tags.join(", ");
    let decoded_post_url = percent_decode_str(post_url).decode_utf8_lossy().into_owned();
    let post_category = capitalize(between(page, "post-in-category-", " ").trim());
    let count = urls.len();

    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let (stem, ext) = nameext_from_url(&media_url);
        let ext = if ext.is_empty() {
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
        } else {
            ext
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "everia".into());
        fields.insert("title".into(), title.clone());
        fields.insert("tags".into(), tags_str.clone());
        fields.insert("post_url".into(), decoded_post_url.clone());
        fields.insert("post_category".into(), post_category.clone());
        fields.insert("count".into(), count.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(post_url.to_string()),
        });
    }
    items
}

fn parse_listing_posts(page: &str) -> Vec<String> {
    listing_post_re()
        .captures_iter(page)
        .map(|cap| join_url(ROOT, &unescape_html(&cap[1])))
        .collect()
}

fn build_listing_url(path: &str, query: Option<&str>, pnum: usize) -> String {
    let base = if pnum == 1 {
        format!("{ROOT}{path}/")
    } else {
        format!("{ROOT}{path}/page/{pnum}/")
    };
    match query {
        Some(q) => {
            let qs = Serializer::new(String::new()).append_pair("s", q).finish();
            format!("{base}?{qs}")
        }
        None => base,
    }
}

async fn paginate_posts(ctx: &Ctx<'_>, path: &str, query: Option<&str>) -> Result<Vec<String>> {
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for pnum in 1..=MAX_PAGES {
        let page_url = build_listing_url(path, query, pnum);
        let (redir_status, _) = ctx.client.redirect_location(&page_url, &[]).await?;
        if redir_status >= 300 {
            break;
        }
        let (status, body) = ctx.client.get_text_status(&page_url, &[]).await?;
        if status >= 300 {
            break;
        }
        let mut added = 0usize;
        for post_url in parse_listing_posts(&body) {
            if seen.insert(post_url.clone()) {
                queue.push(post_url);
                added += 1;
            }
        }
        if added == 0 {
            break;
        }
    }
    Ok(queue)
}

#[async_trait]
impl Extractor for EveriaExtractor {
    fn name(&self) -> &'static str {
        "Everia"
    }

    fn category(&self) -> &'static str {
        "everia"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported everia URL"))?;
        match mode {
            Mode::Post { path } => {
                let post_url = format!("{ROOT}{path}/");
                let page = ctx.client.get_text(&post_url, &[]).await?;
                Ok(Extraction {
                    items: parse_post_html(&page, &post_url),
                    queue: Vec::new(),
                })
            }
            Mode::Tag { path } | Mode::Category { path } | Mode::Date { path } => {
                let queue = paginate_posts(ctx, &path, None).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { query } => {
                let queue = paginate_posts(ctx, "", Some(&query)).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post_url}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://everia.club/2024/01/15/sample-title/",
            "https://everia.club/tag/cosplay",
            "https://everia.club/category/gravure",
            "https://everia.club/2024/01",
            "https://everia.club/2024/01/15/page/2/",
            "https://everia.club/?s=search+term",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "failed {raw}");
        }
        assert!(parse_mode(&Url::parse("https://everia.club/about").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.com/tag/cosplay").unwrap()).is_none());
    }

    #[test]
    fn parses_post_and_listing() {
        let post_html = r#"
            <article class="post-in-category-gravure other">
            <h1 itemprop="headline">Sample &amp; Set</h1>
            <div itemprop="text">
                <img class="lazy" lazy-src="https://img.everia.club/01.jpg">
                <img class="lazy" lazy-src="https://img.everia.club/02%20copy.png">
            </div>
            <h3>Related</h3>
            <img class="lazy" lazy-src="https://img.everia.club/related.jpg">
            <a rel="tag">tag1</a><a rel="tag">tag2</a>
        "#;
        let items = parse_post_html(post_html, "https://everia.club/2024/01/15/sample-set/");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://img.everia.club/01.jpg");
        assert_eq!(items[1].url, "https://img.everia.club/02 copy.png");
        assert_eq!(items[0].fields["title"], "Sample & Set");
        assert_eq!(items[0].fields["post_category"], "Gravure");
        assert_eq!(items[0].fields["tags"], "tag1, tag2");
        assert_eq!(items[0].fields["count"], "2");

        let list_html = r#"<div class="thumbnail"><a href="https://everia.club/2024/01/15/a/">A</a></div>"#;
        assert_eq!(
            parse_listing_posts(list_html),
            vec!["https://everia.club/2024/01/15/a/"]
        );
    }
}
