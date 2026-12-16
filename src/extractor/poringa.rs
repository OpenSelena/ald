use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "http://www.poringa.net";

pub struct PoringaExtractor;

enum Mode {
    Post { post_id: String },
    User { user: String },
    Search { query: String },
}

fn post_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/posts/imagenes/(\d+)").unwrap())
}

fn user_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/(\w+)$").unwrap())
}

fn post_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:https?://)?(?:www\.)?poringa\.net/posts/imagenes/(\d+)").unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("poringa.net") | Some("www.poringa.net")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if let Some(caps) = post_path_re().captures(path) {
        return Some(Mode::Post {
            post_id: caps[1].to_string(),
        });
    }
    if path == "/buscar/" || path == "/buscar" {
        let query = url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.into_owned())
            .filter(|q| !q.is_empty())?;
        return Some(Mode::Search { query });
    }
    if let Some(caps) = user_path_re().captures(path) {
        let user = caps[1].to_string();
        if user != "buscar" {
            return Some(Mode::User { user });
        }
    }
    None
}

fn build_search_url(query: &str, page: usize) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("q", query);
    ser.append_pair("p", &page.to_string());
    format!("{ROOT}/buscar/?{}", ser.finish())
}

fn extract_all_between<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    if begin.is_empty() || end.is_empty() {
        return Vec::new();
    }
    let mut results = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after_begin = &text[pos + begin.len()..];
        let Some(stop) = after_begin.find(end) else {
            break;
        };
        results.push(&after_begin[..stop]);
        text = &after_begin[stop + end.len()..];
    }
    results
}

fn nameext_from_url(raw_url: &str, default_ext: &str) -> (String, String) {
    let without_frag = raw_url.split('#').next().unwrap_or(raw_url);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let last_seg = without_query.rsplit('/').next().unwrap_or("");
    let cleaned_seg = last_seg.split(':').next().unwrap_or(last_seg);
    let decoded = percent_decode_str(cleaned_seg).decode_utf8_lossy();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    (decoded.into_owned(), default_ext.to_string())
}

fn extract_page_post_ids(html: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for caps in post_url_re().captures_iter(html) {
        let id = caps[1].to_string();
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    ids
}

fn parse_post_html(post_id: &str, post_url: &str, html: &str) -> Vec<MediaItem> {
    let (raw_title, after_title) = if let Some(start) = html.find("property=\"og:title\" content=\"")
    {
        let rest = &html[start + "property=\"og:title\" content=\"".len()..];
        if let Some(end) = rest.find('"') {
            (&rest[..end], &rest[end + 1..])
        } else {
            ("", html)
        }
    } else {
        ("", html)
    };
    let title = unescape_html(raw_title.trim());

    let raw_user = if let Some(info_pos) = after_title.find("<div class=\"main-info") {
        let info = &after_title[info_pos..];
        let u = between(info, "href=\"http://www.poringa.net/", "\"");
        if u.is_empty() {
            between(info, "href=\"https://www.poringa.net/", "\"")
        } else {
            u
        }
    } else {
        ""
    };
    let user = if raw_user.is_empty() {
        "poringa".to_string()
    } else {
        percent_decode_str(raw_user).decode_utf8_lossy().into_owned()
    };

    let main_post = between(html, "property=\"dc:content\" role=\"main\">", "</div>");
    let urls: Vec<String> =
        extract_all_between(main_post, "<img class=\"imagen\" border=\"0\" src=\"", "\"")
            .into_iter()
            .filter(|s| !s.is_empty())
            .map(|raw| join_url(ROOT, raw))
            .collect();

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let (stem, ext) = nameext_from_url(&media_url, "jpg");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "poringa".into());
        fields.insert("post_id".into(), post_id.to_string());
        fields.insert("id".into(), format!("{post_id}_{num}"));
        fields.insert("title".into(), title.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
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

async fn fetch_final_with_wait(ctx: &Ctx<'_>, url: &str) -> Result<(String, Url)> {
    for attempt in 0..5 {
        let (html, final_url) = ctx.client.get_text_final(url, &[]).await?;
        let head: String = html.chars().take(600).collect();
        if !head.contains("<title>Please wait a few moments</title>") || attempt == 4 {
            return Ok((html, final_url));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    unreachable!()
}

#[async_trait]
impl Extractor for PoringaExtractor {
    fn name(&self) -> &'static str {
        "Poringa"
    }

    fn category(&self) -> &'static str {
        "poringa"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}/{post_id}"
    }

    fn filename_format(&self) -> &'static str {
        "{post_id}_{title}_{num:>03}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{post_id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported poringa URL: {url}"))?;
        let post_ids = match mode {
            Mode::Post { post_id } => vec![post_id],
            Mode::User { user: query } | Mode::Search { query } => {
                collect_paginated_posts(ctx, &query).await?
            }
        };

        let mut items = Vec::new();
        for post_id in post_ids {
            let post_url = format!("{ROOT}/posts/imagenes/{post_id}");
            let (html, final_url) = match fetch_final_with_wait(ctx, &post_url).await {
                Ok(pair) => pair,
                Err(err) => {
                    eprintln!("warning: poringa unable to fetch post '{post_id}': {err:#}");
                    continue;
                }
            };
            if final_url.as_str().contains("/registro-login?") {
                eprintln!("warning: poringa private post '{post_id}'");
                continue;
            }
            items.extend(parse_post_html(&post_id, &post_url, &html));
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

async fn collect_paginated_posts(ctx: &Ctx<'_>, query: &str) -> Result<Vec<String>> {
    let mut seen_ids = HashSet::new();
    let mut all_ids = Vec::new();
    for page in 1..=200 {
        let search_url = build_search_url(query, page);
        let (html, _) = fetch_final_with_wait(ctx, &search_url).await?;
        let page_ids = extract_page_post_ids(&html);
        let page_len = page_ids.len();
        let mut any_new = false;
        for id in page_ids {
            if seen_ids.insert(id.clone()) {
                all_ids.push(id);
                any_new = true;
            }
        }
        if page_len < 19 || !any_new {
            break;
        }
    }
    Ok(all_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("http://www.poringa.net/posts/imagenes/12345/TITLE.html").unwrap()),
            Some(Mode::Post { post_id }) if post_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("http://www.poringa.net/USER_1").unwrap()),
            Some(Mode::User { user }) if user == "USER_1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("http://www.poringa.net/buscar/?q=demo+tag").unwrap()),
            Some(Mode::Search { query }) if query == "demo tag"
        ));
        assert!(parse_mode(&Url::parse("http://www.poringa.net/buscar/").unwrap()).is_none());
    }

    #[test]
    fn parses_post_and_search_html() {
        let html = r#"
            <meta property="og:title" content="Sample &amp; Post">
            <div class="main-info"><a href="http://www.poringa.net/alice_99">alice</a></div>
            <div property="dc:content" role="main">
                <img class="imagen" border="0" src="https://img.poringa.net/a.jpg">
                <img class="imagen" border="0" src="/b.png">
            </div>
        "#;
        let items = parse_post_html("12345", "http://www.poringa.net/posts/imagenes/12345", html);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["title"], "Sample & Post");
        assert_eq!(items[0].fields["user"], "alice_99");
        assert_eq!(items[0].url, "https://img.poringa.net/a.jpg");
        assert_eq!(items[1].url, "http://www.poringa.net/b.png");

        let search_html = r#"
            <a href="http://www.poringa.net/posts/imagenes/100/a.html">1</a>
            <a href="https://poringa.net/posts/imagenes/100/a.html">dup</a>
            <a href="http://www.poringa.net/posts/imagenes/200/b.html">2</a>
        "#;
        assert_eq!(extract_page_post_ids(search_html), vec!["100", "200"]);
    }
}
