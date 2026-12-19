use anyhow::{bail, Result};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::mpsc;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extractor, Extraction, MediaItem,
};

const PER_PAGE: usize = 100;

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
    api_root: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "rule34", root: "https://rule34.xxx", api_root: "https://api.rule34.xxx" },
    Instance { category: "safebooru", root: "https://safebooru.org", api_root: "https://safebooru.org" },
    Instance { category: "tbib", root: "https://tbib.org", api_root: "https://tbib.org" },
    Instance { category: "hypnohub", root: "https://hypnohub.net", api_root: "https://hypnohub.net" },
    Instance { category: "xbooru", root: "https://xbooru.com", api_root: "https://xbooru.com" },
];

enum Target {
    List { tags: String },
    View { id: String },
    Pool { id: String },
    Favorites { id: String },
}

pub struct GelbooruExtractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    INSTANCES.iter().find(|inst| {
        Url::parse(inst.root)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_string()))
            .map(|h| h == host)
            .unwrap_or(false)
    }).copied()
}

fn query_map(url: &Url) -> HashMap<String, String> {
    url.query_pairs().into_owned().collect()
}

fn parse_target(url: &Url) -> Option<Target> {
    resolve(url)?;
    let params = query_map(url);
    let page = params.get("page").map(String::as_str).unwrap_or("");
    let s = params.get("s").map(String::as_str).unwrap_or("");
    if page == "post" {
        match s {
            "list" => Some(Target::List {
                tags: params.get("tags").cloned().unwrap_or_default(),
            }),
            "view" => params
                .get("id")
                .filter(|id| !id.is_empty())
                .map(|id| Target::View { id: id.clone() }),
            _ => None,
        }
    } else if page == "pool" && s == "show" {
        params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| Target::Pool { id: id.clone() })
    } else if page == "favorites" && s == "view" {
        params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| Target::Favorites { id: id.clone() })
    } else if page == "dapi"
        && s == "post"
        && params.get("q").map(String::as_str) == Some("index")
    {
        Some(Target::List {
            tags: params.get("tags").cloned().unwrap_or_default(),
        })
    } else {
        None
    }
}

fn api_url(inst: &Instance, tags: &str, pid: usize) -> String {
    let query = Serializer::new(String::new())
        .append_pair("page", "dapi")
        .append_pair("s", "post")
        .append_pair("q", "index")
        .append_pair("tags", tags)
        .append_pair("pid", &pid.to_string())
        .append_pair("limit", &PER_PAGE.to_string())
        .finish();
    format!("{}/index.php?{query}", inst.api_root)
}

fn rewrite_file_url(inst: &Instance, url: &str) -> String {
    if inst.category == "rule34" {
        let ext = extension_from_url(url).unwrap_or_default();
        let is_video = matches!(
            ext.as_str(),
            "mp4" | "webm" | "mov" | "mkv" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" | "m4v" | "ogv"
        );
        if !is_video {
            if let Some(pos) = url.find('.') {
                let rest = &url[pos + 1..];
                return format!("https://wimg.{rest}");
            }
        }
    }
    url.to_string()
}

#[async_trait]
impl Extractor for GelbooruExtractor {
    fn name(&self) -> &'static str {
        "Gelbooru v0.2 sites (Safebooru, Rule34, TBIB, HypnoHub, XBooru)"
    }

    fn category(&self) -> &'static str {
        "safebooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported gelbooru host"))?;
        let target = parse_target(&url).ok_or_else(|| anyhow::anyhow!("unsupported gelbooru URL"))?;
        let mut items = Vec::new();

        match target {
            Target::View { id } => {
                let tags = format!("id:{id}");
                let mut extra = BTreeMap::new();
                extra.insert("_archive_format".into(), "{id}".into());
                fetch_v02_paginated(ctx, &inst, &tags, true, &extra, &mut items).await?;
            }
            Target::List { tags } => {
                let raw = tags.replace('+', " ");
                let effective = if raw.trim() == "all" { String::new() } else { raw };
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), effective.clone());
                extra.insert("_directory_format".into(), "{category}/{search_tags}".into());
                extra.insert("_archive_format".into(), "t_{search_tags}_{id}".into());
                fetch_v02_paginated(ctx, &inst, &effective, false, &extra, &mut items).await?;
            }
            Target::Pool { id } => {
                let mut extra = BTreeMap::new();
                extra.insert("pool".into(), id.clone());
                extra.insert("_directory_format".into(), "{category}/pool/{pool}".into());
                extra.insert("_archive_format".into(), "p_{pool}_{id}".into());
                let mut seen = HashSet::new();
                if inst.category == "rule34" {
                    let mut offset = 0usize;
                    for _ in 0..200 {
                        let html = ctx
                            .client
                            .get_text(
                                &format!("{}/index.php?page=pool&s=show&id={id}&pid={offset}", inst.root),
                                &[],
                            )
                            .await?;
                        if offset == 0 {
                            let name = unescape_html(between(&html, "<h4>Pool: ", "</h4>").trim());
                            if !name.is_empty() {
                                extra.insert("pool_name".into(), name);
                            }
                        }
                        let pids = v02_thumb_ids(&html);
                        let count = pids.len();
                        fetch_v02_posts_by_ids(ctx, &inst, &pids, &extra, &mut items, &mut seen)
                            .await?;
                        if count < 45 {
                            break;
                        }
                        offset += 45;
                    }
                } else {
                    let html = ctx
                        .client
                        .get_text(&format!("{}/index.php?page=pool&s=show&id={id}", inst.root), &[])
                        .await?;
                    let name = unescape_html(between(&html, "<h4>Pool: ", "</h4>").trim());
                    if !name.is_empty() {
                        extra.insert("pool_name".into(), name);
                    }
                    let pids = v02_thumb_ids(&html);
                    fetch_v02_posts_by_ids(ctx, &inst, &pids, &extra, &mut items, &mut seen).await?;
                }
            }
            Target::Favorites { id } => {
                let mut extra = BTreeMap::new();
                extra.insert("favorite_id".into(), id.clone());
                extra.insert("_directory_format".into(), "{category}/favorites/{favorite_id}".into());
                extra.insert("_archive_format".into(), "f_{favorite_id}_{id}".into());
                let mut seen = HashSet::new();
                let mut offset = 0usize;
                for _ in 0..200 {
                    let html = ctx
                        .client
                        .get_text(
                            &format!(
                                "{}/index.php?page=favorites&s=view&id={id}&pid={offset}",
                                inst.root
                            ),
                            &[],
                        )
                        .await?;
                    let pids = v02_thumb_ids(&html);
                    let count = pids.len();
                    fetch_v02_posts_by_ids(ctx, &inst, &pids, &extra, &mut items, &mut seen)
                        .await?;
                    if count < 50 {
                        break;
                    }
                    offset += 50;
                }
            }
        }
        Ok(Extraction { items, queue: Vec::new() })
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

fn v02_thumb_ids(html: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"\sid="p(\d+)""#).unwrap());
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for cap in re.captures_iter(html) {
        let id = cap[1].to_string();
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }
    out
}

async fn fetch_v02_paginated(
    ctx: &Ctx<'_>,
    inst: &Instance,
    tags: &str,
    single: bool,
    extra: &BTreeMap<String, String>,
    items: &mut Vec<MediaItem>,
) -> Result<()> {
    let mut pid = 0usize;
    loop {
        let xml = ctx
            .client
            .get_text(&api_url(inst, tags, pid), &[])
            .await?;
        if xml.trim().is_empty() {
            break;
        }
        let (total, batch) = parse_posts_xml(&xml, inst, extra)?;
        let batch_len = batch.len();
        items.extend(batch);
        if single || batch_len < PER_PAGE {
            break;
        }
        if total > 0 && items.len() >= total {
            break;
        }
        pid += 1;
        if pid > 100_000 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(())
}

async fn fetch_v02_posts_by_ids(
    ctx: &Ctx<'_>,
    inst: &Instance,
    pids: &[String],
    extra: &BTreeMap<String, String>,
    items: &mut Vec<MediaItem>,
    seen: &mut HashSet<String>,
) -> Result<()> {
    for post_id in pids {
        if !seen.insert(post_id.clone()) {
            continue;
        }
        let xml = ctx
            .client
            .get_text(&api_url(inst, &format!("id:{post_id}"), 0), &[])
            .await?;
        if !xml.trim().is_empty() {
            if let Ok((_, batch)) = parse_posts_xml(&xml, inst, extra) {
                items.extend(batch);
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Ok(())
}

fn parse_posts_xml(
    xml: &str,
    inst: &Instance,
    extra: &BTreeMap<String, String>,
) -> Result<(usize, Vec<MediaItem>)> {
    let doc = roxmltree::Document::parse(xml)?;
    let root = doc.root_element();
    if root.tag_name().name() != "posts" {
        bail!("unexpected XML root <{}>", root.tag_name().name());
    }
    let total = root
        .attribute("count")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let mut items = Vec::new();
    for node in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "post")
    {
        let Some(raw_url) = node.attribute("file_url").filter(|s| !s.is_empty()) else {
            continue;
        };
        let url = rewrite_file_url(inst, &join_url(inst.root, raw_url));
        let id = node.attribute("id").unwrap_or("").to_string();
        let md5 = node.attribute("md5").unwrap_or("").to_string();
        let extension = extension_from_url(&url).unwrap_or_else(|| "jpg".to_string());
        let filename = if md5.is_empty() { id.clone() } else { md5.clone() };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), inst.category.to_string());
        fields.insert("id".into(), id.clone());
        fields.insert("md5".into(), md5);
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), extension);
        fields.insert(
            "tags".into(),
            node.attribute("tags").unwrap_or("").trim().to_string(),
        );
        fields.insert("rating".into(), node.attribute("rating").unwrap_or("").to_string());
        fields.insert("width".into(), node.attribute("width").unwrap_or("").to_string());
        fields.insert("height".into(), node.attribute("height").unwrap_or("").to_string());
        fields.insert(
            "created_at".into(),
            node.attribute("created_at").unwrap_or("").to_string(),
        );
        fields.insert("date".into(), node.attribute("created_at").unwrap_or("").to_string());
        fields.insert("source".into(), node.attribute("source").unwrap_or("").to_string());
        for (key, value) in extra {
            fields.insert(key.clone(), value.clone());
        }

        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{}/index.php?page=post&s=view&id={id}", inst.root)),
        });
    }
    Ok((total, items))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<posts count="2" offset="0">
<post height="900" file_url="https://safebooru.org/images/1/abc.jpg" tags=" 1girl solo " id="42" width="600" md5="deadbeef" created_at="Wed Dec 16 13:30:25 +0100 2026"/>
<post height="100" file_url="https://safebooru.org/images/1/def.png" tags="landscape" id="43" width="200" md5="" created_at=""/>
</posts>"#;

    #[test]
    fn parses_posts_xml() {
        let inst = INSTANCES.iter().find(|i| i.category == "safebooru").unwrap();
        let extra = BTreeMap::new();
        let (total, items) = parse_posts_xml(SAMPLE, inst, &extra).unwrap();
        assert_eq!(total, 2);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields.get("category").map(String::as_str), Some("safebooru"));
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("deadbeef"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("jpg"));
    }

    #[test]
    fn rule34_image_urls_use_wimg() {
        let inst = INSTANCES.iter().find(|i| i.category == "rule34").unwrap();
        assert_eq!(
            rewrite_file_url(inst, "https://rule34.xxx/images/1/abc.jpg"),
            "https://wimg.xxx/images/1/abc.jpg"
        );
        assert_eq!(
            rewrite_file_url(inst, "https://rule34.xxx/images/1/abc.mp4"),
            "https://rule34.xxx/images/1/abc.mp4"
        );
    }

    #[test]
    fn matches_list_and_view_urls() {
        let list = Url::parse("https://safebooru.org/index.php?page=post&s=list&tags=hololive").unwrap();
        let view = Url::parse("https://tbib.org/index.php?page=post&s=view&id=42").unwrap();
        let pool = Url::parse("https://rule34.xxx/index.php?page=pool&s=show&id=1").unwrap();
        let fav = Url::parse("https://safebooru.org/index.php?page=favorites&s=view&id=9").unwrap();
        assert!(matches!(parse_target(&list), Some(Target::List { .. })));
        assert!(matches!(parse_target(&view), Some(Target::View { id }) if id == "42"));
        assert!(matches!(parse_target(&pool), Some(Target::Pool { id }) if id == "1"));
        assert!(matches!(parse_target(&fav), Some(Target::Favorites { id }) if id == "9"));
        assert_eq!(
            v02_thumb_ids(r#"<span class="thumb" id="p101"></span><a id="p202"></a>"#),
            vec!["101", "202"]
        );
        assert!(resolve(&Url::parse("https://example.org/index.php?page=post&s=list").unwrap()).is_none());
    }

    #[test]
    fn parses_gelbooru_com_routes_and_json() {
        assert!(matches!(
            parse_com_target(&Url::parse("https://gelbooru.com/index.php?page=post&s=list&tags=wolf").unwrap()),
            Some(ComTarget::List { .. })
        ));
        assert!(matches!(
            parse_com_target(&Url::parse("https://www.gelbooru.com/index.php?page=post&s=view&id=12345").unwrap()),
            Some(ComTarget::Post { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_com_target(&Url::parse("https://gelbooru.com/index.php?page=pool&s=show&id=99").unwrap()),
            Some(ComTarget::Pool { id }) if id == "99"
        ));
        assert!(matches!(
            parse_com_target(&Url::parse("https://gelbooru.com/index.php?page=favorites&s=view&id=7").unwrap()),
            Some(ComTarget::Favorites { id }) if id == "7"
        ));
        assert!(matches!(
            parse_com_target(&Url::parse("https://gelbooru.com/redirect.php?s=aHR0cHM6Ly9nZWxib29ydS5jb20vaW5kZXgucGhwP3BhZ2U9cG9zdCZzPXZpZXcmaWQ9MQ==").unwrap()),
            Some(ComTarget::Redirect { .. })
        ));

        let payload = serde_json::json!({
            "post": [{
                "id": 987,
                "md5": "0123456789abcdef0123456789abcdef",
                "file_url": "https://img3.gelbooru.com/images/01/23/0123456789abcdef0123456789abcdef.png",
                "tags": "wolf solo",
                "rating": "general",
                "width": 1200,
                "height": 800,
                "created_at": "Wed Dec 16 10:00:00 -0600 2026"
            }]
        });
        let items = parse_com_json_posts(&payload, &BTreeMap::new());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].fields["category"], "gelbooru");
        assert_eq!(items[0].fields["extension"], "png");
    }
}

const COM_ROOT: &str = "https://gelbooru.com";

#[derive(Debug, Clone)]
enum ComTarget {
    List { tags: String },
    Post { id: String },
    Pool { id: String },
    Favorites { id: String },
    Redirect { b64: String },
}

pub struct GelbooruComExtractor;

fn is_gelbooru_com(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("gelbooru.com") | Some("www.gelbooru.com")
    )
}

fn parse_com_target(url: &Url) -> Option<ComTarget> {
    if !is_gelbooru_com(url) {
        return None;
    }
    let params = query_map(url);
    if url.path().ends_with("/redirect.php") {
        let s = params.get("s").filter(|v| !v.is_empty())?.clone();
        return Some(ComTarget::Redirect { b64: s });
    }
    let page = params.get("page").map(String::as_str).unwrap_or("");
    let s = params.get("s").map(String::as_str).unwrap_or("");
    match (page, s) {
        ("post", "list") => Some(ComTarget::List {
            tags: params.get("tags").cloned().unwrap_or_default(),
        }),
        ("post", "view") => params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| ComTarget::Post { id: id.clone() }),
        ("pool", "show") => params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| ComTarget::Pool { id: id.clone() }),
        ("favorites", "view") => params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| ComTarget::Favorites { id: id.clone() }),
        ("dapi", "post") if params.get("q").map(String::as_str) == Some("index") => {
            Some(ComTarget::List {
                tags: params.get("tags").cloned().unwrap_or_default(),
            })
        }
        _ => None,
    }
}

fn str_field(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn parse_com_json_posts(data: &Value, extra: &BTreeMap<String, String>) -> Vec<MediaItem> {
    let posts: Vec<&Value> = match data.get("post") {
        Some(Value::Array(list)) => list.iter().collect(),
        Some(obj @ Value::Object(_)) => vec![obj],
        _ => return Vec::new(),
    };
    let mut items = Vec::new();
    for post in posts {
        let raw_url = post.get("file_url").and_then(Value::as_str).unwrap_or("");
        if raw_url.is_empty() {
            continue;
        }
        let url = join_url(COM_ROOT, raw_url);
        let id = str_field(post.get("id"));
        let md5 = str_field(post.get("md5"));
        let ext = extension_from_url(&url).unwrap_or_else(|| "jpg".to_string());
        let filename = if md5.is_empty() { id.clone() } else { md5.clone() };
        let created = str_field(post.get("created_at"));

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "gelbooru".into());
        fields.insert("id".into(), id.clone());
        fields.insert("md5".into(), md5);
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), ext);
        fields.insert("tags".into(), unescape_html(str_field(post.get("tags")).trim()));
        fields.insert("rating".into(), str_field(post.get("rating")));
        fields.insert("width".into(), str_field(post.get("width")));
        fields.insert("height".into(), str_field(post.get("height")));
        fields.insert("created_at".into(), created.clone());
        fields.insert("date".into(), created);
        fields.insert("source".into(), str_field(post.get("source")));
        for (k, v) in extra {
            fields.insert(k.clone(), v.clone());
        }
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{COM_ROOT}/index.php?page=post&s=view&id={id}")),
        });
    }
    items
}

fn com_thumb_post_ids(html: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"\bid="p(\d+)""#).unwrap());
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for cap in re.captures_iter(html) {
        let id = cap[1].to_string();
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }
    out
}

fn scrape_com_single_html(html: &str, id: &str, extra: &BTreeMap<String, String>) -> Option<MediaItem> {
    static IMAGE_RE: OnceLock<Regex> = OnceLock::new();
    let media_url = IMAGE_RE
        .get_or_init(|| {
            Regex::new(r#"<a[^>]+href="(https?://[^"]+)"[^>]*>\s*Original image\s*</a>"#).unwrap()
        })
        .captures(html)
        .map(|c| unescape_html(&c[1]))
        .or_else(|| {
            let img = between(html, r#"id="image""#, ">");
            let src = between(img, r#"src=""#, "\"");
            (!src.is_empty()).then(|| unescape_html(src))
        })
        .or_else(|| {
            let src = between(html, r#"<source src=""#, "\"");
            (!src.is_empty()).then(|| unescape_html(src))
        })?;
    let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
    let stem = media_url
        .rsplit('/')
        .next()
        .and_then(|s| s.rsplit_once('.'))
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| id.to_string());
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "gelbooru".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("md5".into(), stem.clone());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    for (k, v) in extra {
        fields.insert(k.clone(), v.clone());
    }
    Some(MediaItem {
        url: join_url(COM_ROOT, &media_url),
        fields,
        referer: Some(format!("{COM_ROOT}/index.php?page=post&s=view&id={id}")),
    })
}

async fn fetch_com_dapi(
    ctx: &Ctx<'_>,
    pairs: &[(&str, &str)],
) -> Result<Value> {
    let q = {
        let mut ser = Serializer::new(String::new());
        ser.append_pair("page", "dapi");
        ser.append_pair("q", "index");
        ser.append_pair("json", "1");
        for (k, v) in pairs {
            ser.append_pair(k, v);
        }
        if let Some(api_key) = ctx.config.extractor_value("gelbooru", "api-key").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            ser.append_pair("api_key", api_key);
        }
        if let Some(user_id) = ctx.config.extractor_value("gelbooru", "user-id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            ser.append_pair("user_id", user_id);
        }
        ser.finish()
    };
    let endpoint = format!("{COM_ROOT}/index.php?{q}");
    ctx.client.get_json(&endpoint, &[("Accept", "application/json")]).await
}

#[async_trait]
impl Extractor for GelbooruComExtractor {
    fn name(&self) -> &'static str {
        "Gelbooru (gelbooru.com)"
    }

    fn category(&self) -> &'static str {
        "gelbooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_com_target(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_com_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_com_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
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

async fn extract_com_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let target = parse_com_target(&url)
        .ok_or_else(|| anyhow::anyhow!("unsupported gelbooru.com URL"))?;
    match target {
        ComTarget::Redirect { b64 } => {
            let decoded = STANDARD.decode(b64.trim())?;
            let raw = String::from_utf8(decoded)?;
            let target_url = if raw.starts_with("http://") || raw.starts_with("https://") {
                raw
            } else {
                format!("https://{}", raw.trim_start_matches('/'))
            };
            Ok(Extraction {
                items: Vec::new(),
                queue: vec![target_url],
            })
        }
        ComTarget::Post { id } => {
            let mut extra = BTreeMap::new();
            extra.insert("_archive_format".into(), "{id}".into());
            if let Ok(data) = fetch_com_dapi(ctx, &[("s", "post"), ("id", &id)]).await {
                let items = parse_com_json_posts(&data, &extra);
                if !items.is_empty() {
                    return Ok(Extraction { items, queue: Vec::new() });
                }
            }
            let html = ctx
                .client
                .get_text(&format!("{COM_ROOT}/index.php?page=post&s=view&id={id}"), &[])
                .await?;
            let items = scrape_com_single_html(&html, &id, &extra).into_iter().collect();
            Ok(Extraction { items, queue: Vec::new() })
        }
        ComTarget::List { tags } => {
            let clean_tags = tags.replace('+', " ");
            let effective = if clean_tags.trim() == "all" {
                String::new()
            } else {
                clean_tags.clone()
            };
            let mut extra = BTreeMap::new();
            extra.insert("search_tags".into(), effective.clone());
            extra.insert("_directory_format".into(), "{category}/{search_tags}".into());
            extra.insert("_archive_format".into(), "t_{search_tags}_{id}".into());
            let mut items = Vec::new();
            let mut pid = 0usize;
            let mut api_failed = false;
            for _ in 0..200 {
                let pid_str = pid.to_string();
                let limit_str = PER_PAGE.to_string();
                match fetch_com_dapi(
                    ctx,
                    &[
                        ("s", "post"),
                        ("tags", &effective),
                        ("pid", &pid_str),
                        ("limit", &limit_str),
                    ],
                )
                .await
                {
                    Ok(data) => {
                        let batch = parse_com_json_posts(&data, &extra);
                        let len = batch.len();
                        if let Some(sender) = tx {
                            let mut closed = false;
                            for item in batch {
                                if sender.send(item).is_err() {
                                    closed = true;
                                    break;
                                }
                            }
                            if closed {
                                return Ok(Extraction::default());
                            }
                        } else {
                            items.extend(batch);
                        }
                        if len < PER_PAGE / 2 {
                            break;
                        }
                        pid += 1;
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    Err(_) => {
                        api_failed = pid == 0;
                        break;
                    }
                }
            }
            let mut queue = Vec::new();
            if api_failed {
                let mut offset = 0usize;
                for _ in 0..100 {
                    let query = Serializer::new(String::new())
                        .append_pair("page", "post")
                        .append_pair("s", "list")
                        .append_pair("tags", &effective)
                        .append_pair("pid", &offset.to_string())
                        .finish();
                    let html = ctx.client.get_text(&format!("{COM_ROOT}/index.php?{query}"), &[]).await?;
                    let ids = com_thumb_post_ids(&html);
                    let count = ids.len();
                    for id in ids {
                        queue.push(format!("{COM_ROOT}/index.php?page=post&s=view&id={id}"));
                    }
                    if count < 42 {
                        break;
                    }
                    offset += count;
                }
            }
            Ok(Extraction { items, queue })
        }
        ComTarget::Pool { id } => {
            let mut extra = BTreeMap::new();
            extra.insert("pool".into(), id.clone());
            extra.insert("_directory_format".into(), "{category}/pool/{pool}".into());
            extra.insert("_archive_format".into(), "p_{pool}_{id}".into());
            let mut items = Vec::new();
            let mut queue = Vec::new();
            let mut offset = 0usize;
            for _ in 0..100 {
                let html = ctx
                    .client
                    .get_text(
                        &format!("{COM_ROOT}/index.php?page=pool&s=show&id={id}&pid={offset}"),
                        &[],
                    )
                    .await?;
                if offset == 0 {
                    let name = unescape_html(between(&html, "<h3>Now Viewing: ", "</h3>").trim());
                    if !name.is_empty() {
                        extra.insert("pool_name".into(), name);
                    }
                }
                let ids = com_thumb_post_ids(&html);
                let count = ids.len();
                if count == 0 {
                    break;
                }
                for pid in ids {
                    if let Ok(data) = fetch_com_dapi(ctx, &[("s", "post"), ("id", &pid)]).await {
                        let parsed = parse_com_json_posts(&data, &extra);
                        if !parsed.is_empty() {
                            if let Some(sender) = tx {
                                for item in parsed {
                                    if sender.send(item).is_err() {
                                        return Ok(Extraction { items: Vec::new(), queue });
                                    }
                                }
                            } else {
                                items.extend(parsed);
                            }
                            continue;
                        }
                    }
                    queue.push(format!("{COM_ROOT}/index.php?page=post&s=view&id={pid}"));
                }
                if count < 45 {
                    break;
                }
                offset += 45;
            }
            Ok(Extraction { items, queue })
        }
        ComTarget::Favorites { id } => {
            let mut extra = BTreeMap::new();
            extra.insert("favorite_id".into(), id.clone());
            extra.insert("_directory_format".into(), "{category}/favorites/{favorite_id}".into());
            extra.insert("_archive_format".into(), "f_{favorite_id}_{id}".into());
            let mut items = Vec::new();
            let mut pid = 0usize;
            for _ in 0..100 {
                let pid_str = pid.to_string();
                let Ok(data) = fetch_com_dapi(
                    ctx,
                    &[("s", "favorite"), ("id", &id), ("pid", &pid_str), ("limit", "100")],
                )
                .await
                else {
                    break;
                };
                let Some(favs) = data.get("favorite").and_then(Value::as_array) else {
                    break;
                };
                if favs.is_empty() {
                    break;
                }
                for fav in favs {
                    let post_id = str_field(fav.get("favorite"));
                    if post_id.is_empty() {
                        continue;
                    }
                    if let Ok(post_data) =
                        fetch_com_dapi(ctx, &[("s", "post"), ("id", &post_id)]).await
                    {
                        let parsed = parse_com_json_posts(&post_data, &extra);
                        if let Some(sender) = tx {
                            for item in parsed {
                                if sender.send(item).is_err() {
                                    return Ok(Extraction::default());
                                }
                            }
                        } else {
                            items.extend(parsed);
                        }
                    }
                }
                if favs.len() < 100 {
                    break;
                }
                pid += 1;
            }
            Ok(Extraction { items, queue: Vec::new() })
        }
    }
}

#[cfg(test)]
mod com_thumb_tests {
    use super::*;

    #[test]
    fn parses_com_thumb_post_ids_with_word_boundary() {
        let html = r#"<a id="p731545" href="index.php?page=post&s=view&id=731545"><span id="p99"></span></a>"#;
        assert_eq!(com_thumb_post_ids(html), vec!["731545".to_string(), "99".to_string()]);
    }
}
