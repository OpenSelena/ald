use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.sex.com";
const SEARCH_IMG_ROOT: &str = "https://imagex1.sx.cdn.live";

pub struct SexcomExtractor;

enum Mode {
    RelatedPin { pin_id: String },
    Pin { path: String },
    Pins { user: String },
    Likes { user: String },
    Board { user: String, board: String },
    Feed,
    Search { media_type: String, search_alt: String, query: Vec<(String, String)> },
}

fn related_pin_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/[a-z]{2})?/pin/(\d+)").unwrap())
}

fn pin_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/[a-z]{2})?(/(?:\w\w/(?:pic|gif|video)s|pin)/\d+/?)").unwrap())
}

fn pins_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/[a-z]{2})?/user/([^/?#]+)/pins/?$").unwrap())
}

fn likes_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/[a-z]{2})?/user/([^/?#]+)/likes/?$").unwrap())
}

fn board_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/[a-z]{2})?/user/([^/?#]+)/([^/?#]+)/?$").unwrap())
}

fn feed_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/[a-z]{2})?/feed/?$").unwrap())
}

fn search_media_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/[a-z]{2})?/(pic|gif|video)s(?:/([^/?#]*))?/?$").unwrap())
}

fn search_explicit_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/[a-z]{2})?/search/(pic|gif|video)s/?$").unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("sex.com") | Some("www.sex.com")
    )
}

fn is_related_fragment(url: &Url) -> bool {
    match url.fragment() {
        Some(f) => f == "related" || f.ends_with("#related"),
        None => false,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if is_related_fragment(url) {
        if let Some(caps) = related_pin_path_re().captures(path) {
            return Some(Mode::RelatedPin {
                pin_id: caps[1].to_string(),
            });
        }
    }
    if let Some(caps) = pin_path_re().captures(path) {
        return Some(Mode::Pin {
            path: caps[1].to_string(),
        });
    }
    if let Some(caps) = pins_path_re().captures(path) {
        return Some(Mode::Pins {
            user: caps[1].to_string(),
        });
    }
    if let Some(caps) = likes_path_re().captures(path) {
        return Some(Mode::Likes {
            user: caps[1].to_string(),
        });
    }
    if let Some(caps) = board_path_re().captures(path) {
        let board = &caps[2];
        if !matches!(board, "following" | "pins" | "repins" | "likes") {
            return Some(Mode::Board {
                user: caps[1].to_string(),
                board: board.to_string(),
            });
        }
    }
    if feed_path_re().is_match(path) {
        return Some(Mode::Feed);
    }
    if let Some(caps) = search_explicit_path_re().captures(path) {
        let query: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        return Some(Mode::Search {
            media_type: caps[1].to_string(),
            search_alt: String::new(),
            query,
        });
    }
    if let Some(caps) = search_media_path_re().captures(path) {
        let query: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let has_slash_segment = caps.get(2).is_some();
        let has_search_param = query.iter().any(|(k, _)| k == "search");
        if has_slash_segment || has_search_param {
            let search_alt = caps.get(2).map_or_else(String::new, |m| m.as_str().to_string());
            return Some(Mode::Search {
                media_type: caps[1].to_string(),
                search_alt,
                query,
            });
        }
    }
    None
}

struct Cursor<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let rest = &self.text[self.pos..];
        let Some(rel_start) = rest.find(begin) else {
            return "";
        };
        let after_begin_idx = self.pos + rel_start + begin.len();
        let after_begin = &self.text[after_begin_idx..];
        let Some(rel_end) = after_begin.find(end) else {
            return "";
        };
        self.pos = after_begin_idx + rel_end + end.len();
        &after_begin[..rel_end]
    }
}

fn rextr<'a>(text: &'a str, begin: &str, end: &str, limit: usize) -> &'a str {
    let prefix = &text[..limit.min(text.len())];
    let Some(start) = prefix.rfind(begin) else {
        return "";
    };
    let after = &text[start + begin.len()..];
    match after.find(end) {
        Some(stop) => &after[..stop],
        None => "",
    }
}

fn split_html(html: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            let text_part = unescape_html(rest[..lt].trim());
            let trimmed = text_part.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            let after_lt = &rest[lt + 1..];
            if let Some(gt) = after_lt.find('>') {
                rest = &after_lt[gt + 1..];
            } else {
                break;
            }
        } else {
            let text_part = unescape_html(rest.trim());
            let trimmed = text_part.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            break;
        }
    }
    parts
}

fn clean_tags(raw_tags: Vec<String>) -> String {
    raw_tags
        .into_iter()
        .map(|t| t.strip_prefix('@').unwrap_or(&t).trim().to_string())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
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

fn parse_date_from_url(url_str: &str) -> Option<String> {
    let path_only = url_str.split('?').next().unwrap_or(url_str);
    let parts: Vec<&str> = path_only.rsplitn(5, '/').collect();
    if parts.len() < 4 {
        return None;
    }
    let day: u32 = parts[1].parse().ok()?;
    let month: u32 = parts[2].parse().ok()?;
    let year: u32 = parts[3].parse().ok()?;
    if parts[3].len() == 4 && (1..=12).contains(&month) && (1..=31).contains(&day) {
        Some(format!("{year:04}-{month:02}-{day:02}T00:00:00"))
    } else {
        None
    }
}

fn json_scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn make_filename(pin_id: &str, title: &str, fallback_stem: &str) -> String {
    let clean_title = title.replace('/', "_");
    if !pin_id.is_empty() && !clean_title.is_empty() {
        format!("{pin_id} {clean_title}")
    } else if !pin_id.is_empty() {
        pin_id.to_string()
    } else if !clean_title.is_empty() {
        clean_title
    } else {
        fallback_stem.to_string()
    }
}

fn parse_pin_legacy(final_url: &str, html: &str) -> Option<MediaItem> {
    let mut cur = Cursor::new(html);
    let thumbnail = cur.extr("itemprop=\"thumbnail\" content=\"", "\"").to_string();
    let pin_type = cur
        .extr("<h1>", "<")
        .trim_end_matches([' ', '-'])
        .trim()
        .to_ascii_lowercase();
    let title = unescape_html(cur.extr("itemprop=\"name\">", "<").trim());
    let repins_block = cur.extr("\"btn-group\"", "</div>");
    let repins = between(repins_block, "\"btn btn-primary\">", "<")
        .trim()
        .parse::<i64>()
        .unwrap_or(0);
    let likes_block = cur.extr("\"btn-group\"", "</div>");
    let likes = between(likes_block, "\"btn btn-default\">", "<")
        .trim()
        .parse::<i64>()
        .unwrap_or(0);
    let pin_id = cur.extr("data-id=\"", "\"").to_string();

    let (media_url, stem, ext) = if pin_type == "video" {
        let info = cur.extr("player.updateSrc(", ");");
        if !info.is_empty() {
            let path = if let Some(hd_pos) = info.find("label: 'HD'") {
                rextr(info, "src: '", "'", hd_pos)
            } else {
                between(info, "src: '", "'")
            };
            if path.is_empty() {
                return None;
            }
            let (s, e) = nameext_from_url(path, "mp4");
            (path.to_string(), s, e)
        } else {
            let iframe = cur.extr("<iframe", ">");
            let mut src = between(iframe, " src=\"", "\"");
            if src.is_empty() {
                src = between(iframe, " src='", "'");
            }
            if src.is_empty() {
                eprintln!("warning: sexcom unable to fetch media from {final_url}");
                return None;
            }
            (format!("ytdl:{src}"), pin_id.clone(), "mp4".to_string())
        }
    } else {
        let raw_url = unescape_html(cur.extr(" src=\"", "\""));
        let clean_url = raw_url.split('?').next().unwrap_or(&raw_url).to_string();
        if clean_url.is_empty() {
            return None;
        }
        let (s, e) = nameext_from_url(&clean_url, "jpg");
        (clean_url, s, e)
    };

    let uploader = unescape_html(cur.extr("itemprop=\"author\">", "<").trim());
    let date_iso = cur.extr("datetime=\"", "\"").trim().to_string();
    let tags = clean_tags(split_html(cur.extr("class=\"tags\"> Tags", "</div>")));
    let comments = cur
        .extr("Comments (", ")")
        .trim()
        .parse::<i64>()
        .unwrap_or(0);

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "sexcom".into());
    fields.insert("thumbnail".into(), thumbnail);
    fields.insert("type".into(), pin_type);
    fields.insert("title".into(), title.clone());
    fields.insert("repins".into(), repins.to_string());
    fields.insert("likes".into(), likes.to_string());
    fields.insert("pin_id".into(), pin_id.clone());
    fields.insert("id".into(), pin_id.clone());
    fields.insert("uploader".into(), uploader);
    fields.insert("tags".into(), tags);
    fields.insert("comments".into(), comments.to_string());
    if let Some(d_url) = parse_date_from_url(&media_url) {
        fields.insert("date_url".into(), d_url.clone());
        if date_iso.is_empty() {
            fields.insert("date".into(), d_url);
        } else {
            fields.insert("date".into(), date_iso);
        }
    } else if !date_iso.is_empty() {
        fields.insert("date".into(), date_iso);
    }
    fields.insert("filename".into(), make_filename(&pin_id, &title, &stem));
    fields.insert("extension".into(), ext);

    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(final_url.to_string()),
    })
}

fn parse_pin_image(final_url: &str, html: &str, gifs: bool) -> Option<MediaItem> {
    let mut cur = Cursor::new(html);
    let raw_href = cur.extr(" href=\"", "\"");
    let href = unescape_html(raw_href.split('?').next().unwrap_or(raw_href));
    if href.is_empty() {
        return None;
    }
    let title_type = cur.extr("<title>", " | ");
    let (title_part, type_word) = title_type.rsplit_once(' ').unwrap_or((title_type, ""));
    let title = unescape_html(title_part.trim());
    let canonical = cur.extr("rel=\"canonical\" href=\"", "\"");
    let pin_id = canonical
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let tags = clean_tags(split_html(cur.extr("</h1>", "</section>")));

    let (stem, mut ext) = nameext_from_url(&href, "jpg");
    let (pin_type, media_url) = if type_word.eq_ignore_ascii_case("pic") {
        ("picture", href)
    } else if gifs && ext == "webp" {
        ext = "gif".to_string();
        let gif_url = href
            .strip_suffix("webp")
            .map_or_else(|| href.clone(), |prefix| format!("{prefix}gif"));
        ("gif", gif_url)
    } else {
        ("gif", href)
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "sexcom".into());
    fields.insert("type".into(), pin_type.into());
    fields.insert("title".into(), title.clone());
    fields.insert("pin_id".into(), pin_id.clone());
    fields.insert("id".into(), pin_id.clone());
    fields.insert("tags".into(), tags);
    if let Some(d_url) = parse_date_from_url(&media_url) {
        fields.insert("date_url".into(), d_url.clone());
        fields.insert("date".into(), d_url);
    }
    fields.insert("filename".into(), make_filename(&pin_id, &title, &stem));
    fields.insert("extension".into(), ext);

    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(final_url.to_string()),
    })
}

fn parse_pin_video(
    has_cloudfront: bool,
    final_url: &str,
    html: &str,
) -> Option<MediaItem> {
    if !has_cloudfront {
        eprintln!("warning: sexcom: CloudFront cookies required for video downloads");
    }
    let mut cur = Cursor::new(html);
    let title = unescape_html(cur.extr("<title>", " | Sex.com<").trim());
    let canonical = cur.extr("rel=\"canonical\" href=\"", "\"");
    let pin_id = canonical
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let tags_block = cur.extr("event_name=\"video_tags_click\"", "<div data-testid=");
    let tags_inner = tags_block.split_once('>').map_or("", |(_, tail)| tail);
    let tags = clean_tags(split_html(tags_inner));
    let src = unescape_html(cur.extr("<source src=\"", "\""));
    if src.is_empty() {
        return None;
    }

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "sexcom".into());
    fields.insert("type".into(), "video".into());
    fields.insert("title".into(), title.clone());
    fields.insert("pin_id".into(), pin_id.clone());
    fields.insert("id".into(), pin_id.clone());
    fields.insert("tags".into(), tags);
    fields.insert("_ytdl_manifest".into(), "hls".into());
    fields.insert("filename".into(), make_filename(&pin_id, &title, &pin_id));
    fields.insert("extension".into(), "mp4".into());

    Some(MediaItem {
        url: format!("ytdl:{src}"),
        fields,
        referer: Some(final_url.to_string()),
    })
}

fn parse_listing_page(html: &str) -> (Vec<String>, Option<String>) {
    let mut cur = Cursor::new(html);
    let next_raw = cur.extr("<link rel=\"next\" href=\"", "\"");
    let mut pins = Vec::new();
    loop {
        let href = cur.extr("<a class=\"image_wrapper\" href=\"", "\"");
        if href.is_empty() {
            break;
        }
        pins.push(join_url(ROOT, href));
    }
    let next = if next_raw.is_empty() {
        None
    } else {
        Some(join_url(ROOT, &unescape_html(next_raw)))
    };
    (pins, next)
}

async fn collect_paginated_pins(ctx: &Ctx<'_>, start_url: &str) -> Result<Vec<String>> {
    let mut cur = start_url.to_string();
    let mut seen_pages = HashSet::new();
    let mut seen_pins = HashSet::new();
    let mut pin_urls = Vec::new();

    for _ in 0..500 {
        if !seen_pages.insert(cur.clone()) {
            break;
        }
        let html = ctx.client.get_text(&cur, &[]).await?;
        let (pins, next) = parse_listing_page(&html);
        for u in pins {
            if seen_pins.insert(u.clone()) {
                pin_urls.push(u);
            }
        }
        let Some(next_url) = next else {
            break;
        };
        cur = next_url;
    }

    Ok(pin_urls)
}

async fn resolve_and_parse_pin(
    ctx: &Ctx<'_>,
    raw_pin_url: &str,
    gifs: bool,
) -> Option<MediaItem> {
    let norm_url = if raw_pin_url.contains("/pin/") {
        if raw_pin_url.ends_with('/') {
            raw_pin_url.to_string()
        } else {
            format!("{raw_pin_url}/")
        }
    } else {
        raw_pin_url.trim_end_matches('/').to_string()
    };

    let fetch_url = match ctx.client.redirect_location(&norm_url, &[]).await {
        Ok((status, Some(loc))) if (300..400).contains(&status) => {
            let resolved = join_url(ROOT, &loc);
            if resolved.len() <= 25 {
                eprintln!("warning: sexcom unable to fetch {norm_url}: redirect to homepage");
                return None;
            }
            resolved
        }
        Ok((status, _)) if status >= 400 => {
            eprintln!("warning: sexcom unable to fetch {norm_url}: HTTP {status}");
            return None;
        }
        Ok(_) => norm_url.clone(),
        Err(err) => {
            eprintln!("warning: sexcom unable to fetch {norm_url}: {err:#}");
            return None;
        }
    };

    let (html, final_url) = match ctx.client.get_text_final(&fetch_url, &[]).await {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("warning: sexcom unable to fetch {fetch_url}: {err:#}");
            return None;
        }
    };

    let final_str = final_url.as_str();
    let has_cf = ctx
        .client
        .cookie_value(ROOT, "CloudFront-Key-Pair-Id")
        .is_some();
    if final_str.contains("/pin/") {
        parse_pin_legacy(final_str, &html)
    } else if final_str.contains("/videos/") {
        parse_pin_video(has_cf, final_str, &html)
    } else {
        parse_pin_image(final_str, &html, gifs)
    }
}

fn build_search_api_url(
    endpoint_type: &str,
    params: &BTreeMap<String, String>,
    page: usize,
) -> String {
    let mut ser = Serializer::new(String::new());
    for (k, v) in params {
        if k != "page" && k != "limit" {
            ser.append_pair(k, v);
        }
    }
    ser.append_pair("page", &page.to_string());
    ser.append_pair("limit", "40");
    format!("{ROOT}/portal/api/{endpoint_type}s/search?{}", ser.finish())
}

fn parse_search_json_items(
    data: &Value,
    media_type: &str,
    gifs: bool,
    folder: &str,
    seen_ids: &mut HashSet<String>,
) -> (Vec<MediaItem>, bool) {
    let Some(entries) = data.get("data").and_then(Value::as_array) else {
        return (Vec::new(), false);
    };
    let mut items = Vec::new();
    let mut any_new = false;

    for pin in entries {
        let Some(raw_path) = pin.get("uri").and_then(Value::as_str) else {
            continue;
        };
        if raw_path.is_empty() {
            continue;
        }
        let pin_id = pin.get("id").and_then(json_scalar).unwrap_or_default();
        if !pin_id.is_empty() && !seen_ids.insert(pin_id.clone()) {
            continue;
        }
        any_new = true;

        let mut path = raw_path.to_string();
        let (stem, mut ext) = nameext_from_url(&path, "jpg");
        let pin_type = if media_type == "pic" {
            "picture"
        } else {
            if gifs && ext == "webp" {
                ext = "gif".to_string();
                if let Some(prefix) = path.strip_suffix("webp") {
                    path = format!("{prefix}gif");
                }
            }
            "gif"
        };
        let media_url = join_url(SEARCH_IMG_ROOT, &path);

        let mut fields = BTreeMap::new();
        if let Some(obj) = pin.as_object() {
            for (k, v) in obj {
                if k == "id" {
                    continue;
                }
                if let Some(arr) = v.as_array().filter(|_| k == "tags") {
                    let tag_list: Vec<String> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    fields.insert("tags".into(), clean_tags(tag_list));
                    continue;
                }
                if let Some(s) = json_scalar(v) {
                    fields.insert(k.clone(), s);
                }
            }
        }
        let title = fields.get("title").cloned().unwrap_or_default();
        fields.insert("category".into(), "sexcom".into());
        fields.insert("pin_id".into(), pin_id.clone());
        fields.insert("id".into(), pin_id.clone());
        fields.insert("type".into(), pin_type.into());
        fields.insert("url".into(), media_url.clone());
        fields.insert("folder".into(), folder.to_string());
        if let Some(d_url) = parse_date_from_url(&path) {
            fields.insert("date_url".into(), d_url.clone());
            fields.insert("date".into(), d_url);
        }
        fields.insert("filename".into(), make_filename(&pin_id, &title, &stem));
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: None,
        });
    }

    (items, any_new)
}

#[async_trait]
impl Extractor for SexcomExtractor {
    fn name(&self) -> &'static str {
        "Sex.com"
    }

    fn category(&self) -> &'static str {
        "sexcom"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{pin_id}{title:? //}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{pin_id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported sexcom URL: {url}"))?;
        let gifs = ctx
            .config
            .extractor_value("sexcom", "gifs")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        if let Mode::Search {
            media_type,
            search_alt,
            query,
        } = mode
        {
            let mut params = BTreeMap::new();
            for (k, v) in query {
                if k == "query" {
                    params.insert("search".into(), v);
                } else {
                    params.insert(k, v);
                }
            }
            params
                .entry("sexual-orientation".into())
                .or_insert_with(|| "straight".into());
            params
                .entry("order".into())
                .or_insert_with(|| "likeCount".into());
            params.entry("search".into()).or_insert(search_alt);

            let search_term = params
                .get("search")
                .cloned()
                .unwrap_or_default()
                .replace('/', "_");
            let folder = if search_term.is_empty() {
                "search".to_string()
            } else {
                format!("search/{search_term}")
            };
            let endpoint_type = if media_type == "pic" {
                "picture"
            } else {
                media_type.as_str()
            };

            let mut search_map = serde_json::Map::new();
            for (key, value) in &params {
                search_map.insert(key.clone(), Value::String(value.clone()));
            }
            search_map.insert("type".into(), Value::String(media_type.clone()));
            let search_json = Value::Object(search_map).to_string();

            let start_page = params
                .get("page")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            let mut seen_ids = HashSet::new();
            let mut items = Vec::new();

            for page in (start_page..).take(500) {
                let api_url = build_search_api_url(endpoint_type, &params, page);
                let data = ctx.client.get_json(&api_url, &[]).await?;
                let (mut batch, any_new) =
                    parse_search_json_items(&data, &media_type, gifs, &folder, &mut seen_ids);
                for item in &mut batch {
                    item.fields.insert("search".into(), search_json.clone());
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/search/{search[search]}".into(),
                    );
                }
                items.extend(batch);
                let total_pages = data
                    .pointer("/paging/numberOfPages")
                    .and_then(Value::as_u64)
                    .unwrap_or(1) as usize;
                if !any_new || page >= total_pages {
                    break;
                }
            }

            return Ok(Extraction {
                items,
                queue: Vec::new(),
            });
        }

        let (pin_urls, dir_fmt, extra_fields, orig_pin): (
            Vec<String>,
            Option<&'static str>,
            BTreeMap<String, String>,
            Option<MediaItem>,
        ) = match mode {
            Mode::Pin { path } => (vec![format!("{ROOT}{path}")], None, BTreeMap::new(), None),
            Mode::RelatedPin { pin_id } => {
                let orig = resolve_and_parse_pin(ctx, &format!("{ROOT}/pin/{pin_id}/"), gifs).await;
                let related_url =
                    format!("{ROOT}/pin/related?pinId={pin_id}&limit=24&offset=0");
                let pins = collect_paginated_pins(ctx, &related_url).await?;
                (
                    pins,
                    Some("{category}/related {original_pin[pin_id]}"),
                    BTreeMap::new(),
                    orig,
                )
            }
            Mode::Pins { user } => {
                let display_user = percent_decode_str(&user)
                    .decode_utf8_lossy()
                    .replace('/', "_");
                let pins = collect_paginated_pins(ctx, &format!("{ROOT}/user/{user}/pins/")).await?;
                let mut extra = BTreeMap::new();
                extra.insert("user".into(), display_user);
                (pins, Some("{category}/{user}"), extra, None)
            }
            Mode::Likes { user } => {
                let display_user = percent_decode_str(&user)
                    .decode_utf8_lossy()
                    .replace('/', "_");
                let pins =
                    collect_paginated_pins(ctx, &format!("{ROOT}/user/{user}/likes/")).await?;
                let mut extra = BTreeMap::new();
                extra.insert("user".into(), display_user);
                (pins, Some("{category}/{user}/Likes"), extra, None)
            }
            Mode::Board { user, board } => {
                let display_user = percent_decode_str(&user)
                    .decode_utf8_lossy()
                    .replace('/', "_");
                let display_board = percent_decode_str(&board)
                    .decode_utf8_lossy()
                    .replace('/', "_");
                let pins =
                    collect_paginated_pins(ctx, &format!("{ROOT}/user/{user}/{board}/")).await?;
                let mut extra = BTreeMap::new();
                extra.insert("user".into(), display_user);
                extra.insert("board".into(), display_board);
                (pins, Some("{category}/{user}/{board}"), extra, None)
            }
            Mode::Feed => {
                if ctx.client.cookie_value(ROOT, "sess_sex").is_none() {
                    eprintln!("warning: sexcom: no 'sess_sex' cookie set");
                }
                let pins = collect_paginated_pins(ctx, &format!("{ROOT}/feed/")).await?;
                (pins, Some("{category}/feed"), BTreeMap::new(), None)
            }
            Mode::Search { .. } => unreachable!(),
        };

        let mut items = Vec::new();
        for pin_url in pin_urls {
            if let Some(mut item) = resolve_and_parse_pin(ctx, &pin_url, gifs).await {
                for (key, value) in &extra_fields {
                    item.fields.insert(key.clone(), value.clone());
                }
                if let Some(fmt) = dir_fmt {
                    item.fields
                        .insert("_directory_format".into(), fmt.into());
                }
                if let Some(orig) = orig_pin.as_ref() {
                    if let Some(orig_id) = orig.fields.get("pin_id") {
                        item.fields
                            .insert("original_pin_id".into(), orig_id.clone());
                    }
                    item.fields.insert(
                        "original_pin".into(),
                        serde_json::json!(&orig.fields).to_string(),
                    );
                }
                items.push(item);
            }
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.sex.com/pin/12345-TITLE/").unwrap()),
            Some(Mode::Pin { path }) if path == "/pin/12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.sex.com/en/pics/12345").unwrap()),
            Some(Mode::Pin { path }) if path == "/en/pics/12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.sex.com/pin/12345#related").unwrap()),
            Some(Mode::RelatedPin { pin_id }) if pin_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.sex.com/user/alice/pins/").unwrap()),
            Some(Mode::Pins { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.sex.com/user/alice/likes/").unwrap()),
            Some(Mode::Likes { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.sex.com/user/alice/myboard/").unwrap()),
            Some(Mode::Board { user, board }) if user == "alice" && board == "myboard"
        ));
        assert!(parse_mode(&Url::parse("https://www.sex.com/user/alice/following/").unwrap()).is_none());
        assert!(matches!(
            parse_mode(&Url::parse("https://www.sex.com/feed/").unwrap()),
            Some(Mode::Feed)
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.sex.com/search/pics?query=QUERY").unwrap()),
            Some(Mode::Search { media_type, .. }) if media_type == "pic"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.sex.com/gifs/blonde").unwrap()),
            Some(Mode::Search { media_type, search_alt, .. }) if media_type == "gif" && search_alt == "blonde"
        ));
    }

    #[test]
    fn parses_pins_and_search_json() {
        let legacy_html = r#"
            <meta itemprop="thumbnail" content="https://cdn.sex.com/thumb.jpg">
            <h1>Picture -</h1>
            <span itemprop="name">Cute &amp; Sunny</span>
            <div class="btn-group"><button class="btn btn-primary">12</button></div>
            <div class="btn-group"><button class="btn btn-default">34</button></div>
            <a data-id="555"></a>
            <img src="https://cdn.sex.com/images/pinporn/2024/05/06/555.jpg?w=100">
            <span itemprop="author">bob</span>
            <time datetime="2024-05-06T12:00:00Z"></time>
            <div class="tags"> Tags <a>@tag1</a> <a>tag2</a></div>
            <div>Comments (7)</div>
        "#;
        let item = parse_pin_legacy("https://www.sex.com/pin/555/", legacy_html).unwrap();
        assert_eq!(item.url, "https://cdn.sex.com/images/pinporn/2024/05/06/555.jpg");
        assert_eq!(item.fields["title"], "Cute & Sunny");
        assert_eq!(item.fields["repins"], "12");
        assert_eq!(item.fields["likes"], "34");
        assert_eq!(item.fields["tags"], "tag1, tag2");
        assert_eq!(item.fields["date_url"], "2024-05-06T00:00:00");

        let modern_gif = r#"
            <a href="https://cdn.sex.com/images/pinporn/2025/01/02/777.webp?x=1">img</a>
            <title>Fun Clip Gif | Sex.com</title>
            <link rel="canonical" href="https://www.sex.com/en/gifs/777">
            <h1>Fun Clip</h1><a>@tagA</a></section>
        "#;
        let gif_item = parse_pin_image("https://www.sex.com/en/gifs/777", modern_gif, true).unwrap();
        assert_eq!(gif_item.url, "https://cdn.sex.com/images/pinporn/2025/01/02/777.gif");
        assert_eq!(gif_item.fields["extension"], "gif");
        assert_eq!(gif_item.fields["tags"], "tagA");

        let video_html = r#"
            <title>Cool Vid | Sex.com</title>
            <link rel="canonical" href="https://www.sex.com/en/videos/888">
            <div event_name="video_tags_click"><a>@vidtag</a><div data-testid="x"></div>
            <video><source src="https://video.sex.com/888/master.m3u8"></video>
        "#;
        let vid = parse_pin_video(false, "https://www.sex.com/en/videos/888", video_html).unwrap();
        assert_eq!(vid.url, "ytdl:https://video.sex.com/888/master.m3u8");
        assert_eq!(vid.fields["_ytdl_manifest"], "hls");
        assert_eq!(vid.fields["tags"], "vidtag");

        let search_json = json!({
            "data": [{
                "id": 909,
                "uri": "/images/pinporn/2025/02/03/909.webp",
                "title": "Search Gif",
                "tags": ["@x", "y"]
            }]
        });
        let mut seen = HashSet::new();
        let (search_items, any_new) =
            parse_search_json_items(&search_json, "gif", true, "search/test", &mut seen);
        assert!(any_new);
        assert_eq!(
            search_items[0].url,
            "https://imagex1.sx.cdn.live/images/pinporn/2025/02/03/909.gif"
        );
        assert_eq!(search_items[0].fields["date_url"], "2025-02-03T00:00:00");
    }
}
