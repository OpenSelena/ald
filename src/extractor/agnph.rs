use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://agn.ph";
const PAGE_START: usize = 1;
const MAX_PAGES: usize = 10_000;

enum Mode {
    Tag { params: Vec<(String, String)> },
    Post { id: String },
}

pub struct AgnphExtractor;

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="(.)typetag">([^<]+)"#).unwrap())
}

fn is_host(url: &Url) -> bool {
    url.host_str()
        .map(str::to_ascii_lowercase)
        .as_deref()
        == Some("agn.ph")
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["gallery", "post"] => {
            let params = url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            Some(Mode::Tag { params })
        }
        ["gallery", "post", "show", id]
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Post {
                id: (*id).to_string(),
            })
        }
        _ => None,
    }
}

fn tag_type_name(code: &str) -> Option<&'static str> {
    match code {
        "a" => Some("artist"),
        "b" => Some("copyright"),
        "c" => Some("character"),
        "d" => Some("species"),
        "m" => Some("general"),
        _ => None,
    }
}

fn format_unix_iso(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let hour = secs / 3_600;
    let minute = (secs % 3_600) / 60;
    let second = secs % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn xml_element_to_map(node: roxmltree::Node<'_, '_>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for child in node.children().filter(|n| n.is_element()) {
        let key = child.tag_name().name().to_string();
        let val = child.text().unwrap_or("").to_string();
        map.insert(key, val);
    }
    map
}

struct ParsedPostsXml {
    offset: usize,
    count: usize,
    posts: Vec<BTreeMap<String, String>>,
}

fn parse_posts_xml(xml: &str) -> Result<ParsedPostsXml> {
    let doc = roxmltree::Document::parse(xml)?;
    let root = doc.root_element();
    if root.tag_name().name() != "posts" {
        bail!("agnph: unexpected XML root <{}>", root.tag_name().name());
    }
    let offset = root
        .attribute("offset")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let count = root
        .attribute("count")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let posts = root
        .children()
        .filter(|n| n.is_element())
        .map(xml_element_to_map)
        .collect();
    Ok(ParsedPostsXml {
        offset,
        count,
        posts,
    })
}

fn parse_single_post_xml(xml: &str) -> Result<BTreeMap<String, String>> {
    let doc = roxmltree::Document::parse(xml)?;
    let root = doc.root_element();
    if root.tag_name().name() != "post" {
        bail!("agnph: unexpected XML root <{}>", root.tag_name().name());
    }
    Ok(xml_element_to_map(root))
}

fn parse_html_tags(page: &str, fields: &mut BTreeMap<String, String>) {
    let container = between(page, "<ul class=\"taglist\">", "<h3>Statistics</h3>");
    if container.is_empty() {
        return;
    }
    let mut grouped: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for cap in tag_re().captures_iter(container) {
        let Some(kind) = tag_type_name(&cap[1]) else {
            continue;
        };
        let decoded = percent_decode_str(&cap[2]).decode_utf8_lossy();
        let normalized = unescape_html(&decoded).replace(' ', "_");
        if !normalized.is_empty() {
            grouped.entry(kind).or_default().push(normalized);
        }
    }
    for (kind, list) in grouped {
        fields.insert(format!("tags_{kind}"), list.join(" "));
    }
}

fn select_file_url(post: &BTreeMap<String, String>, url_cfg: Option<&Value>) -> Option<String> {
    let pick = |key: &str| {
        post.get(key)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| join_url(ROOT, s))
            .map(|u| u.replacen("http://agn.ph/", "https://agn.ph/", 1))
    };
    match url_cfg {
        Some(Value::String(key)) => pick(key),
        Some(Value::Array(keys)) => keys.iter().filter_map(Value::as_str).find_map(pick),
        _ => pick("file_url"),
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

fn build_post_item(
    mut post: BTreeMap<String, String>,
    url_cfg: Option<&Value>,
    search_tags: Option<&str>,
    html: Option<&str>,
) -> Option<MediaItem> {
    let file_url = select_file_url(&post, url_cfg)?;
    let id = post.get("id").cloned().unwrap_or_default();

    if let Some(page) = html {
        parse_html_tags(page, &mut post);
    }

    let (stem, ext) = nameext_from_url(&file_url);
    post.entry("filename".to_string()).or_insert(stem);
    if !post.contains_key("extension") {
        let ext = if ext.is_empty() {
            extension_from_url(&file_url).unwrap_or_else(|| "jpg".to_string())
        } else {
            ext
        };
        post.insert("extension".into(), ext);
    }

    if let Some(created_raw) = post.get("created_at").cloned() {
        let date = match created_raw.trim().parse::<i64>() {
            Ok(ts) => format_unix_iso(ts),
            Err(_) => created_raw,
        };
        post.insert("date".into(), date);
    }
    if let Some(status) = post.get("status").map(|s| s.trim().to_string()) {
        post.insert("status".into(), status);
    }
    if let Some(has_children) = post.get("has_children").cloned() {
        let normalized = if has_children.contains("true") {
            "true"
        } else {
            "false"
        };
        post.insert("has_children".into(), normalized.to_string());
    }

    post.insert("category".into(), "agnph".into());
    if let Some(tags) = search_tags {
        post.insert("search_tags".into(), tags.to_string());
        post.insert("_directory_format".into(), "{category}/{search_tags}".into());
        post.insert("_archive_format".into(), "t_{search_tags}_{id}".into());
    }

    Some(MediaItem {
        url: file_url,
        fields: post,
        referer: Some(format!("{ROOT}/gallery/post/show/{id}/")),
    })
}

fn build_list_url(params: &[(String, String)], page: usize) -> String {
    let mut ser = Serializer::new(String::new());
    for (k, v) in params {
        if k != "api" && k != "page" {
            ser.append_pair(k, v);
        }
    }
    ser.append_pair("api", "xml");
    ser.append_pair("page", &page.to_string());
    format!("{ROOT}/gallery/post/?{}", ser.finish())
}

#[async_trait]
impl Extractor for AgnphExtractor {
    fn name(&self) -> &'static str {
        "AGNPH"
    }

    fn category(&self) -> &'static str {
        "agnph"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported agnph URL"))?;
        ctx.client
            .set_cookie(ROOT, "confirmed_age=true; Domain=agn.ph; Path=/");

        let fetch_tags = ctx
            .config
            .extractor_value("agnph", "tags")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let url_cfg = ctx.config.extractor_value("agnph", "url");

        let mut items = Vec::new();
        match mode {
            Mode::Post { id } => {
                let xml_url = format!("{ROOT}/gallery/post/show/{id}/?api=xml");
                let xml = ctx.client.get_text(&xml_url, &[]).await?;
                let post = parse_single_post_xml(&xml)?;
                let html = if fetch_tags {
                    let html_url = format!("{ROOT}/gallery/post/show/{id}/");
                    ctx.client.get_text(&html_url, &[]).await.ok()
                } else {
                    None
                };
                if let Some(item) = build_post_item(post, url_cfg, None, html.as_deref()) {
                    items.push(item);
                }
            }
            Mode::Tag { params } => {
                let search_tags = params
                    .iter()
                    .find(|(k, _)| k == "search")
                    .map(|(_, v)| v.as_str())
                    .unwrap_or("");
                let initial_page = params
                    .iter()
                    .find(|(k, _)| k == "page")
                    .and_then(|(_, v)| v.parse::<usize>().ok())
                    .unwrap_or(1);
                let start_page = PAGE_START + initial_page.saturating_sub(1);
                let mut seen_ids = HashSet::new();

                for page in (start_page..).take(MAX_PAGES) {
                    let api_url = build_list_url(&params, page);
                    let xml = ctx.client.get_text(&api_url, &[]).await?;
                    let ParsedPostsXml {
                        offset,
                        count: total_count,
                        posts,
                    } = parse_posts_xml(&xml)?;
                    let batch_len = posts.len();
                    let mut added = 0usize;

                    for post in posts {
                        let id = post.get("id").cloned().unwrap_or_default();
                        if !id.is_empty() && !seen_ids.insert(id.clone()) {
                            continue;
                        }
                        let html = if fetch_tags && !id.is_empty() {
                            let html_url = format!("{ROOT}/gallery/post/show/{id}/");
                            ctx.client.get_text(&html_url, &[]).await.ok()
                        } else {
                            None
                        };
                        if let Some(item) =
                            build_post_item(post, url_cfg, Some(search_tags), html.as_deref())
                        {
                            items.push(item);
                            added += 1;
                        }
                    }

                    if batch_len == 0
                        || added == 0
                        || (total_count > 0 && offset + batch_len >= total_count)
                    {
                        break;
                    }
                }
            }
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{md5}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(parse_mode(&Url::parse("https://agn.ph/gallery/post/?search=wolf").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://agn.ph/gallery/post/").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://agn.ph/gallery/post/show/12345/").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://agn.ph/gallery/post/edit/12345/").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.org/gallery/post/").unwrap()).is_none());
    }

    #[test]
    fn parses_posts_xml_and_tags() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <posts count="2" offset="0">
            <post>
                <id>12345</id>
                <md5>deadbeef</md5>
                <file_url>https://agn.ph/gallery/_images/deadbeef.png</file_url>
                <created_at>1700000000</created_at>
                <status> active </status>
                <has_children>true</has_children>
            </post>
        </posts>"#;
        let ParsedPostsXml {
            offset,
            count,
            posts,
        } = parse_posts_xml(xml).unwrap();
        assert_eq!(offset, 0);
        assert_eq!(count, 2);
        assert_eq!(posts.len(), 1);

        let html = r#"<ul class="taglist">
            <li><a class="atypetag">artist%20name</a></li>
            <li><a class="mtypetag">solo</a></li>
        </ul><h3>Statistics</h3>"#;
        let item =
            build_post_item(posts.into_iter().next().unwrap(), None, Some("solo"), Some(html))
                .unwrap();
        assert_eq!(item.url, "https://agn.ph/gallery/_images/deadbeef.png");
        assert_eq!(item.fields["date"], "2023-11-14T22:13:20Z");
        assert_eq!(item.fields["status"], "active");
        assert_eq!(item.fields["has_children"], "true");
        assert_eq!(item.fields["tags_artist"], "artist_name");
        assert_eq!(item.fields["tags_general"], "solo");
        assert_eq!(item.fields["search_tags"], "solo");
        assert_eq!(item.fields["extension"], "png");
    }

    #[test]
    #[test]
    fn upgrades_http_file_url_to_https() {
        let mut post = BTreeMap::new();
        post.insert("id".into(), "669520".into());
        post.insert("file_url".into(), "http://agn.ph/gallery/data/9e/cd/9ecd.jpg".into());
        let item = build_post_item(post, None, None, None).unwrap();
        assert_eq!(item.url, "https://agn.ph/gallery/data/9e/cd/9ecd.jpg");
    }

    #[test]
    fn unix_epoch_formats_iso() {
        assert_eq!(format_unix_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_iso(1_700_000_000), "2023-11-14T22:13:20Z");
    }
}
