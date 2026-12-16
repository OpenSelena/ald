use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

#[derive(Debug, Clone)]
struct Instance {
    category: String,
    root: String,
    custom_scheme: bool,
}

#[derive(Debug, Clone)]
enum Mode {
    Post {
        inst: Instance,
        forum: String,
        post_id: String,
    },
    ShortUrl {
        inst: Instance,
        path: String,
    },
    Listing {
        inst: Instance,
        base: String,
        sorting: String,
        query: Vec<(String, String)>,
    },
}

pub struct PostmillExtractor;

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(s: &'a str) -> Self {
        Self { rest: s }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let start = if begin.is_empty() {
            0
        } else if let Some(pos) = self.rest.find(begin) {
            pos + begin.len()
        } else {
            return "";
        };
        let after = &self.rest[start..];
        if end.is_empty() {
            self.rest = after;
            return "";
        }
        if let Some(stop) = after.find(end) {
            self.rest = &after[stop + end.len()..];
            &after[..stop]
        } else {
            ""
        }
    }
}

fn extract_iter<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after = &text[pos + begin.len()..];
        let Some(stop) = after.find(end) else {
            break;
        };
        out.push(&after[..stop]);
        text = &after[stop + end.len()..];
    }
    out
}

fn post_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/f/(\w+)/(\d+)(?:/|$)").unwrap())
}

fn canonical_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/f/(\w+)/(\d+)/").unwrap())
}

fn image_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<a href="[^"]+"\s+class="submission__image-link""#).unwrap())
}

fn short_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(/\d+)$").unwrap())
}

fn user_sub_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(/user/\w+/submissions)$").unwrap())
}

fn forum_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(/f/\w+)(/(?:hot|new|active|top|controversial|most_commented))?$").unwrap()
    })
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(/tag/\w+)(/(?:hot|new|active|top|controversial|most_commented))?$").unwrap()
    })
}

fn home_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(/(?:featured|subscribed|all)?|)(/(?:hot|new|active|top|controversial|most_commented))?$",
        )
        .unwrap()
    })
}

fn resolve_instance(url: &Url) -> Option<(Instance, Url)> {
    if url.scheme() == "postmill" {
        let inner_raw = url.as_str().strip_prefix("postmill:")?;
        let inner = Url::parse(inner_raw).ok()?;
        let host = inner.host_str()?.to_ascii_lowercase();
        let root = match inner.port() {
            Some(port) => format!("{}://{host}:{port}", inner.scheme()),
            None => format!("{}://{host}", inner.scheme()),
        };
        return Some((
            Instance {
                category: host,
                root,
                custom_scheme: true,
            },
            inner,
        ));
    }

    let host = url.host_str()?.to_ascii_lowercase();
    if host == "raddle.me" || host == "c32zjeghcp5tj3kb72pltz56piei66drc63vkhn5yixiyk4cmerrjtid.onion"
    {
        let scheme = if url.scheme() == "http" {
            "http"
        } else {
            "https"
        };
        return Some((
            Instance {
                category: "raddle".to_string(),
                root: format!("{scheme}://{host}"),
                custom_scheme: false,
            },
            url.clone(),
        ));
    }
    None
}

fn filter_query(url: &Url, whitelist_q: bool) -> Vec<(String, String)> {
    url.query_pairs()
        .filter(|(k, _)| {
            (whitelist_q && k == "q")
                || k == "t"
                || (k.starts_with("next[") && k.ends_with(']'))
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (inst, inner) = resolve_instance(url)?;
    let raw_path = inner.path();
    let path = raw_path
        .strip_suffix('/')
        .filter(|p| !p.is_empty())
        .unwrap_or(raw_path);

    if let Some(cap) = post_re().captures(path) {
        return Some(Mode::Post {
            inst,
            forum: cap[1].to_string(),
            post_id: cap[2].to_string(),
        });
    }
    if let Some(cap) = short_re().captures(path) {
        return Some(Mode::ShortUrl {
            inst,
            path: cap[1].to_string(),
        });
    }
    if let Some(cap) = user_sub_re().captures(path) {
        return Some(Mode::Listing {
            inst,
            base: cap[1].to_string(),
            sorting: String::new(),
            query: filter_query(&inner, false),
        });
    }
    if path == "/search" && inner.query_pairs().any(|(k, v)| k == "q" && !v.is_empty()) {
        return Some(Mode::Listing {
            inst,
            base: "/search".to_string(),
            sorting: String::new(),
            query: filter_query(&inner, true),
        });
    }
    if let Some(cap) = forum_re().captures(path) {
        return Some(Mode::Listing {
            inst,
            base: cap[1].to_string(),
            sorting: cap.get(2).map(|m| m.as_str().to_string()).unwrap_or_default(),
            query: filter_query(&inner, false),
        });
    }
    if let Some(cap) = tag_re().captures(path) {
        return Some(Mode::Listing {
            inst,
            base: cap[1].to_string(),
            sorting: cap.get(2).map(|m| m.as_str().to_string()).unwrap_or_default(),
            query: filter_query(&inner, false),
        });
    }
    if let Some(cap) = home_re().captures(path) {
        return Some(Mode::Listing {
            inst,
            base: cap[1].to_string(),
            sorting: cap.get(2).map(|m| m.as_str().to_string()).unwrap_or_default(),
            query: filter_query(&inner, false),
        });
    }
    None
}

fn build_listing_url(
    root: &str,
    base: &str,
    sorting: &str,
    query: &[(String, String)],
) -> String {
    let base_url = format!("{root}{base}{sorting}");
    if query.is_empty() {
        return base_url;
    }
    let mut ser = Serializer::new(String::new());
    for (k, v) in query {
        ser.append_pair(k, v);
    }
    format!("{base_url}?{}", ser.finish())
}

fn wrap_queue_url(raw: &str, custom_scheme: bool) -> String {
    if custom_scheme {
        format!("postmill:{raw}")
    } else {
        raw.to_string()
    }
}

fn parse_post_html(
    html: &str,
    inst: &Instance,
    fallback_forum: &str,
    fallback_id: &str,
    save_link_post_body: bool,
) -> (Vec<MediaItem>, Vec<String>) {
    let mut cur = Cursor::new(html);
    let title = unescape_html(cur.extr(r#"<meta property="og:title" content=""#, "\">"));
    let date = cur
        .extr(r#"<meta property="og:article:published_time" content=""#, "\">")
        .to_string();
    let username = cur
        .extr(r#"<meta property="og:article:author" content=""#, "\">")
        .to_string();
    let canonical = unescape_html(cur.extr(r#"<link rel="canonical" href=""#, "\">"));
    let link_url = unescape_html(cur.extr(
        r#"<h1 class="submission__title unheaderize inline"><a href=""#,
        "\"",
    ));
    let body = cur
        .extr(
            r#"<div class="submission__body break-text text-flow">"#,
            "</div>",
        )
        .to_string();

    let (forum, id) = match canonical_re().captures(&canonical) {
        Some(cap) => (cap[1].to_string(), cap[2].to_string()),
        None => (fallback_forum.to_string(), fallback_id.to_string()),
    };

    let flairs: Vec<String> = extract_iter(html, r#"<span class="flair__label">"#, "</span>")
        .into_iter()
        .map(unescape_html)
        .filter(|s| !s.is_empty())
        .collect();
    let flair = flairs.join(", ");
    let instance_host = inst
        .root
        .split_once("://")
        .map(|(_, h)| h)
        .unwrap_or(&inst.category)
        .to_string();

    let is_text_post = link_url.starts_with('/');
    let is_image_post = image_tag_re().is_match(html);

    let mut targets: Vec<String> = Vec::new();
    if is_text_post || save_link_post_body {
        targets.push(format!("text:{body}"));
    }
    if is_image_post && !link_url.is_empty() {
        targets.push(join_url(&inst.root, &link_url));
    }

    let mut queue = Vec::new();
    if !is_image_post && !is_text_post && !link_url.is_empty() {
        queue.push(link_url);
    }

    let count = targets.len();
    let referer = format!("{}/f/{forum}/{id}", inst.root);
    let mut items = Vec::new();

    for (idx, media_url) in targets.into_iter().enumerate() {
        let num = idx + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), inst.category.clone());
        fields.insert("instance".into(), instance_host.clone());
        fields.insert("forum".into(), forum.clone());
        fields.insert("id".into(), id.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("username".into(), username.clone());
        if !date.is_empty() {
            fields.insert("date".into(), date.clone());
        }
        if !flair.is_empty() {
            fields.insert("flair".into(), flair.clone());
        }
        fields.insert("count".into(), count.to_string());
        fields.insert("num".into(), num.to_string());

        if media_url.starts_with("text:") {
            fields.insert("filename".into(), String::new());
            fields.insert("extension".into(), "htm".into());
        } else {
            let tail = media_url
                .split(['?', '#'])
                .next()
                .unwrap_or(&media_url)
                .rsplit('/')
                .next()
                .unwrap_or("");
            let stem = tail.rsplit_once('.').map(|(s, _)| s).unwrap_or(tail);
            let ext = extension_from_url(&media_url).unwrap_or_default();
            fields.insert("filename".into(), stem.to_string());
            if !ext.is_empty() {
                fields.insert("extension".into(), ext);
            }
        }

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.clone()),
        });
    }

    (items, queue)
}

fn parse_listing_page(html: &str, page_url: &str, custom_scheme: bool) -> (Vec<String>, Option<String>) {
    let base_parsed = Url::parse(page_url).ok();
    let resolve = |raw: &str| -> Option<String> {
        let decoded = unescape_html(raw);
        if decoded.is_empty() {
            return None;
        }
        match &base_parsed {
            Some(base) => base.join(&decoded).ok().map(|u| u.to_string()),
            None => Some(decoded),
        }
    };

    let mut posts = Vec::new();
    for nav in extract_iter(html, r#"<nav class="submission__nav">"#, "</nav>") {
        let href = between(nav, r#"<a href=""#, "\"");
        if let Some(abs) = resolve(href) {
            posts.push(wrap_queue_url(&abs, custom_scheme));
        }
    }

    let next_raw = between(between(html, r#"<link rel="next""#, ">"), r#"href=""#, "\"");
    let next_url = resolve(next_raw);
    (posts, next_url)
}

#[async_trait]
impl Extractor for PostmillExtractor {
    fn name(&self) -> &'static str {
        "Postmill"
    }

    fn category(&self) -> &'static str {
        "postmill"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{instance}/{forum}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{title[:220]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}_{num}_{filename}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Postmill URL: {url}"))?;
        match mode {
            Mode::Post {
                inst,
                forum,
                post_id,
            } => {
                let save_link_post_body = ctx
                    .config
                    .extractor_value(&inst.category, "save-link-post-body")
                    .or_else(|| {
                        ctx.config
                            .extractor_value("postmill", "save-link-post-body")
                    })
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let post_url = format!("{}/f/{forum}/{post_id}", inst.root);
                let html = ctx.client.get_text(&post_url, &[]).await?;
                let (items, queue) =
                    parse_post_html(&html, &inst, &forum, &post_id, save_link_post_body);
                Ok(Extraction { items, queue })
            }
            Mode::ShortUrl { inst, path } => {
                let short_url = format!("{}{path}", inst.root);
                let (status, location) = ctx.client.redirect_location(&short_url, &[]).await?;
                if status >= 400 {
                    bail!("redirect check for {short_url} returned {status}");
                }
                let loc = location
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("missing redirect location for {short_url}"))?;
                let full = Url::parse(&short_url)?
                    .join(&loc)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|_| join_url(&inst.root, &loc));
                Ok(Extraction {
                    items: Vec::new(),
                    queue: vec![wrap_queue_url(&full, inst.custom_scheme)],
                })
            }
            Mode::Listing {
                inst,
                base,
                sorting,
                query,
            } => {
                let mut current = Some(build_listing_url(&inst.root, &base, &sorting, &query));
                let mut seen_pages = HashSet::new();
                let mut seen_posts = HashSet::new();
                let mut queue = Vec::new();

                for _ in 0..500usize {
                    let Some(page_url) = current.take() else {
                        break;
                    };
                    if !seen_pages.insert(page_url.clone()) {
                        break;
                    }
                    let (html, final_url) = ctx.client.get_text_final(&page_url, &[]).await?;
                    if final_url.path() == "/login" {
                        bail!("HTTP redirect to login page ({final_url})");
                    }
                    let (posts, next_url) =
                        parse_listing_page(&html, &page_url, inst.custom_scheme);
                    for p in posts {
                        if seen_posts.insert(p.clone()) {
                            queue.push(p);
                        }
                    }
                    current = next_url;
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
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://raddle.me/f/FORUM/123/title").unwrap()),
            Some(Mode::Post { inst, forum, post_id })
            if inst.category == "raddle" && forum == "FORUM" && post_id == "123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://raddle.me/123").unwrap()),
            Some(Mode::ShortUrl { path, .. }) if path == "/123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://raddle.me/").unwrap()),
            Some(Mode::Listing { base, sorting, .. }) if base == "/" && sorting.is_empty()
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://raddle.me/f/art/top?t=week").unwrap()),
            Some(Mode::Listing { base, sorting, query, .. })
            if base == "/f/art" && sorting == "/top" && query == vec![("t".into(), "week".into())]
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://raddle.me/user/alice/submissions").unwrap()),
            Some(Mode::Listing { base, .. }) if base == "/user/alice/submissions"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://raddle.me/tag/music/new").unwrap()),
            Some(Mode::Listing { base, sorting, .. }) if base == "/tag/music" && sorting == "/new"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://raddle.me/search?q=rust&page=2").unwrap()),
            Some(Mode::Listing { base, query, .. })
            if base == "/search" && query == vec![("q".into(), "rust".into())]
        ));
        assert!(matches!(
            parse_mode(&Url::parse("postmill:https://postmill.example/f/test/42").unwrap()),
            Some(Mode::Post { inst, forum, post_id })
            if inst.custom_scheme && inst.category == "postmill.example" && forum == "test" && post_id == "42"
        ));
    }

    #[test]
    fn parses_post_and_listing_html() {
        let inst = Instance {
            category: "raddle".into(),
            root: "https://raddle.me".into(),
            custom_scheme: false,
        };
        let html = r#"
            <meta property="og:title" content="Cool &amp; Pic">
            <meta property="og:article:published_time" content="2024-05-01T10:00:00Z">
            <meta property="og:article:author" content="alice">
            <link rel="canonical" href="https://raddle.me/f/art/123/cool-pic">
            <h1 class="submission__title unheaderize inline"><a href="https://raddle.me/submission_images/abc.png">Cool</a></h1>
            <a href="https://raddle.me/submission_images/abc.png"
               class="submission__image-link">img</a>
            <span class="flair__label">OC</span>
            <div class="submission__body break-text text-flow"><p>Desc</p></div>
        "#;
        let (items, queue) = parse_post_html(html, &inst, "art", "123", false);
        assert!(queue.is_empty());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://raddle.me/submission_images/abc.png");
        assert_eq!(items[0].fields.get("forum").map(String::as_str), Some("art"));
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("123"));
        assert_eq!(items[0].fields.get("flair").map(String::as_str), Some("OC"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("png"));

        let listing_html = r#"
            <nav class="submission__nav"><a href="/f/art/123/cool-pic">Comments</a></nav>
            <link rel="next" href="/f/art?next[id]=122">
        "#;
        let (posts, next) = parse_listing_page(listing_html, "https://raddle.me/f/art", false);
        assert_eq!(posts, vec!["https://raddle.me/f/art/123/cool-pic"]);
        assert_eq!(next.as_deref(), Some("https://raddle.me/f/art?next[id]=122"));
    }
}
