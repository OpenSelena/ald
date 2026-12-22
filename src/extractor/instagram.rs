use anyhow::{anyhow, Result};
use async_trait::async_trait;
use base64::Engine as _;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.instagram.com";

#[derive(Debug)]
enum Mode {
    Post { shortcode: String },
    User { username: String },
    Posts { username: String },
    Reels { username: String },
    Tagged { username: String },
    Highlights { username: String },
    Followers { username: String },
    Following { username: String },
    Info { username: String },
    Avatar { username: String },
    Guide { id: String },
    Saved,
    Collection { id: String, name: String },
    StoriesTray,
    Stories {
        highlight_id: Option<String>,
        user: Option<String>,
        media_id: Option<String>,
    },
    Tag { tag: String },
}

pub struct InstagramExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("instagram.com") | Some("www.instagram.com")
    )
}

fn normalize_highlight_id(id: &str) -> String {
    if id.starts_with("highlight:") {
        id.to_string()
    } else {
        format!("highlight:{id}")
    }
}

fn is_reserved(seg: &str) -> bool {
    matches!(
        seg,
        "p" | "reel" | "reels" | "tv" | "explore" | "accounts" | "stories" | "s" | "direct"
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
        ["p", code, ..] | ["reel", code, ..] | ["reels", code, ..] | ["tv", code, ..] => {
            Some(Mode::Post { shortcode: (*code).to_string() })
        }
        ["share", "p" | "reel" | "reels" | "tv", code, ..] => Some(Mode::Post {
            shortcode: (*code).to_string(),
        }),
        ["share", code, ..] => Some(Mode::Post {
            shortcode: (*code).to_string(),
        }),
        [_, "p" | "reel" | "reels" | "tv", code, ..] => Some(Mode::Post {
            shortcode: (*code).to_string(),
        }),
        ["explore", "tags", tag, ..] => Some(Mode::Tag { tag: (*tag).to_string() }),
        ["stories", "me"] => Some(Mode::StoriesTray),
        ["stories", "highlights", id, ..] => Some(Mode::Stories {
            highlight_id: Some(normalize_highlight_id(id)),
            user: None,
            media_id: None,
        }),
        ["stories", user] => Some(Mode::Stories {
            highlight_id: None,
            user: Some((*user).to_string()),
            media_id: None,
        }),
        ["stories", user, media_id] => Some(Mode::Stories {
            highlight_id: None,
            user: Some((*user).to_string()),
            media_id: Some((*media_id).to_string()),
        }),
        ["s", b64] if b64.starts_with("aGlnaGxpZ2h0") => {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())?;
            let media_id = url
                .query_pairs()
                .find(|(k, _)| k == "story_media_id")
                .map(|(_, v)| v.into_owned());
            Some(Mode::Stories {
                highlight_id: Some(normalize_highlight_id(&decoded)),
                user: None,
                media_id,
            })
        }
        [user, "feed"] if !is_reserved(user) => Some(Mode::User {
            username: (*user).to_string(),
        }),
        [user, "posts"] if !is_reserved(user) => Some(Mode::Posts {
            username: (*user).to_string(),
        }),
        [user, "reels"] if !is_reserved(user) => Some(Mode::Reels {
            username: (*user).to_string(),
        }),
        [user, "tagged"] if !is_reserved(user) => Some(Mode::Tagged {
            username: (*user).to_string(),
        }),
        [user, "highlights"] if !is_reserved(user) => Some(Mode::Highlights {
            username: (*user).to_string(),
        }),
        [user, "followers"] if !is_reserved(user) => Some(Mode::Followers {
            username: (*user).to_string(),
        }),
        [user, "following"] if !is_reserved(user) => Some(Mode::Following {
            username: (*user).to_string(),
        }),
        [user, "info"] if !is_reserved(user) => Some(Mode::Info {
            username: (*user).to_string(),
        }),
        [user, "avatar"] if !is_reserved(user) => Some(Mode::Avatar {
            username: (*user).to_string(),
        }),
        [user, "guide", _name, id] if !is_reserved(user) => Some(Mode::Guide {
            id: (*id).to_string(),
        }),
        [user, "saved"] | [user, "saved", "all-posts"] if !is_reserved(user) => Some(Mode::Saved),
        [user, "saved", name, id] if !is_reserved(user) => Some(Mode::Collection {
            name: (*name).to_string(),
            id: (*id).to_string(),
        }),
        [user] if !is_reserved(user) => Some(Mode::User {
            username: (*user).to_string(),
        }),
        _ => None,
    }
}

fn epoch_to_iso(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn parse_profile_page(data: &serde_json::Value, username: &str) -> (Vec<MediaItem>, Option<String>) {
    use serde_json::Value;
    let media = data.pointer("/data/user/edge_owner_to_timeline_media");
    let Some(media) = media else {
        return (Vec::new(), None);
    };
    let mut items = Vec::new();
    if let Some(edges) = media.get("edges").and_then(Value::as_array) {
        for edge in edges {
            let Some(node) = edge.get("node") else { continue };
            let shortcode = node.get("shortcode").and_then(Value::as_str).unwrap_or("");
            if shortcode.is_empty() {
                continue;
            }
            let is_video = node.get("is_video").and_then(Value::as_bool).unwrap_or(false);
            let url = if is_video {
                node.get("video_url")
                    .and_then(Value::as_str)
                    .or_else(|| node.get("display_url").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string()
            } else {
                node.get("display_url").and_then(Value::as_str).unwrap_or("").to_string()
            };
            if url.is_empty() {
                continue;
            }
            let caption = node
                .pointer("/edge_media_to_caption/edges")
                .and_then(Value::as_array)
                .and_then(|list| list.first())
                .and_then(|e| e.pointer("/node/text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let date = node
                .get("taken_at_timestamp")
                .and_then(Value::as_i64)
                .map(epoch_to_iso)
                .unwrap_or_default();
            let stem = url
                .split('?')
                .next()
                .unwrap_or(&url)
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| shortcode.to_string());
            let media_id_value = node
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(shortcode)
                .to_string();
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "instagram".into());
            fields.insert("id".into(), shortcode.to_string());
            fields.insert("post_id".into(), media_id_value.clone());
            fields.insert("media_id".into(), media_id_value);
            fields.insert("shortcode".into(), shortcode.to_string());
            fields.insert("user".into(), username.to_string());
            fields.insert("username".into(), username.to_string());
            fields.insert("date".into(), date.clone());
            fields.insert("created_at".into(), date);
            fields.insert("description".into(), caption);
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
            );
            items.push(MediaItem {
                url,
                fields,
                referer: Some(format!("https://www.instagram.com/p/{shortcode}/")),
            });
        }
    }
    let cursor = media
        .pointer("/page_info/end_cursor")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let has_next = media
        .pointer("/page_info/has_next_page")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (items, if has_next { cursor } else { None })
}

async fn fetch_profile_api(ctx: &Ctx<'_>, username: &str) -> Result<Vec<MediaItem>> {
    let csrf = ctx
        .client
        .cookie_value(ROOT, "csrftoken")
        .unwrap_or_default();
    let claim = claim_for(ctx);
    let headers = rest_headers(&csrf, &claim);
    let refs = header_refs(&headers);
    let mut items = Vec::new();
    let mut after: Option<String> = None;
    for _page in 0..100 {
        let encoded_user =
            url::form_urlencoded::byte_serialize(username.as_bytes()).collect::<String>();
        let mut endpoint =
            format!("https://www.instagram.com/api/v1/users/web_profile_info/?username={encoded_user}");
        if let Some(cursor) = &after {
            let encoded_cursor =
                url::form_urlencoded::byte_serialize(cursor.as_bytes()).collect::<String>();
            endpoint.push_str(&format!("&after={encoded_cursor}"));
        }
        let data = ctx
            .client
            .get_json(&endpoint, &refs)
            .await
            .map_err(instagram_auth_error)?;
        check_instagram_payload(&data, "web_profile_info")?;
        let (mut page_items, next) = parse_profile_page(&data, username);
        if page_items.is_empty() {
            break;
        }
        items.append(&mut page_items);
        match next {
            Some(cursor) if Some(&cursor) != after.as_ref() => after = Some(cursor),
            _ => break,
        }
        if items.len() >= 10_000 {
            break;
        }
    }
    Ok(items)
}

const CHROME_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const DEFAULT_POSTS_DOC_ID: &str = "29658700040430648";
const DEFAULT_REELS_DOC_ID: &str = "41670553525877470";
const DEFAULT_POSTS_PVS: &[&str] = &[
    "__relay_internal__pv__PolarisIsLoggedInrelayprovider",
    "__relay_internal__pv__PolarisSEOIsCrawlerrelayprovider",
    "__relay_internal__pv__PolarisMultiCaptionCarouselEnabledrelayprovider",
    "__relay_internal__pv__PolarisLinksInMediaEnabledrelayprovider",
    "__relay_internal__pv__PolarisProductTagIndicatorEnabledrelayprovider",
    "__relay_internal__pv__PolarisShortDramaEnabledrelayprovider",
    "__relay_internal__pv__PolarisFeaturesViewCountEnabledrelayprovider",
    "__relay_internal__pv__PolarisThreadsStyleCommentsEnabledrelayprovider",
    "__relay_internal__pv__PolarisReelsRecoDebugOverlayEnabledrelayprovider",
];
const DEFAULT_REELS_PVS: &[&str] = &[
    "__relay_internal__pv__PolarisProductTagIndicatorEnabledrelayprovider",
    "__relay_internal__pv__PolarisShortDramaEnabledrelayprovider",
];
const OP_STORY_HIGHLIGHTS: &str = "PolarisProfileStoryHighlightsTrayContentQuery";
const DEFAULT_STORY_HIGHLIGHTS_DOC_ID: &str = "29801247896135976";
const OP_STORY_STANDALONE: &str = "PolarisStoriesV3ReelPageStandaloneQuery";
const DEFAULT_STORY_STANDALONE_DOC_ID: &str = "29794010376906065";
const DEFAULT_STORY_STANDALONE_PVS: &[&str] = &[
    "__relay_internal__pv__PolarisCommunityNoteStoriesLabelEnabledrelayprovider",
    "__relay_internal__pv__PolarisLegalReportEnabledrelayprovider",
];
const OP_STORY_TRAY: &str = "PolarisStoriesV3TrayContainerQuery";
const DEFAULT_STORY_TRAY_DOC_ID: &str = "38657722893875056";

fn has_default_op(op: &str) -> bool {
    matches!(
        op,
        OP_STORY_HIGHLIGHTS | OP_STORY_STANDALONE | OP_STORY_TRAY
    )
}

fn id_from_shortcode(shortcode: &str) -> Option<u128> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    if shortcode.is_empty() {
        return None;
    }
    let mut num: u128 = 0;
    for b in shortcode.bytes() {
        let pos = ALPHABET.iter().position(|&c| c == b)? as u128;
        num = num.checked_mul(64)?.checked_add(pos)?;
    }
    Some(num)
}

fn rest_headers(csrf: &str, claim: &str) -> Vec<(String, String)> {
    let mut h: Vec<(String, String)> = [
        ("User-Agent", CHROME_UA),
        ("Accept", "*/*"),
        ("X-IG-App-ID", "936619743392459"),
        ("X-ASBD-ID", "129477"),
        ("X-Requested-With", "XMLHttpRequest"),
        ("Origin", ROOT),
        ("Referer", "https://www.instagram.com/"),
        ("Sec-Fetch-Dest", "empty"),
        ("Sec-Fetch-Mode", "cors"),
        ("Sec-Fetch-Site", "same-origin"),
        // Echo the last `x-ig-www-claim` response header (captured by the
        // HTTP client); "0" until Instagram issues one.
        ("X-IG-WWW-Claim", if claim.is_empty() { "0" } else { claim }),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    if !csrf.is_empty() {
        h.push(("X-CSRFToken".to_string(), csrf.to_string()));
    }
    h
}

fn header_refs(headers: &[(String, String)]) -> Vec<(&str, &str)> {
    headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

fn claim_for(ctx: &Ctx<'_>) -> String {
    ctx.client
        .ig_www_claim()
        .unwrap_or_else(|| "0".to_string())
}

fn instagram_auth_error(err: anyhow::Error) -> anyhow::Error {
    let message = format!("{err:#}");
    let lower = message.to_ascii_lowercase();
    if lower.contains("401")
        || lower.contains("403")
        || lower.contains("login")
        || lower.contains("challenge")
        || lower.contains("checkpoint")
        || lower.contains("authentication")
        || lower.contains("require_login")
        || lower.contains("not logged in")
    {
        anyhow::anyhow!(
            "instagram authentication required: pass --cookies-from-browser firefox/chrome or --cookies with sessionid/ds_user_id ({message})"
        )
    } else {
        err
    }
}

fn auth_required_error(detail: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "instagram authentication required: {detail}; pass --cookies-from-browser firefox/chrome or --cookies with sessionid/ds_user_id"
    )
}

fn check_instagram_payload(data: &Value, action: &str) -> Result<()> {
    if data
        .get("require_login")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(auth_required_error(&format!(
            "{action} returned require_login"
        )));
    }
    if let Some(message) = data.get("message").and_then(Value::as_str) {
        let lower = message.to_ascii_lowercase();
        if lower.contains("login_required")
            || lower.contains("checkpoint_required")
            || lower.contains("login required")
            || lower.contains("not logged in")
            || lower.contains("useragent mismatch")
        {
            return Err(auth_required_error(&format!(
                "{action} returned {message}"
            )));
        }
    }
    if data.get("status").and_then(Value::as_str) == Some("fail")
        && data.get("message").and_then(Value::as_str).is_some_and(|m| {
            let lower = m.to_ascii_lowercase();
            lower.contains("login") || lower.contains("checkpoint")
        })
    {
        return Err(auth_required_error(&format!("{action} returned fail")));
    }
    Ok(())
}


fn instagram_api_is_graphql(ctx: &Ctx<'_>) -> bool {
    ctx.config
        .extractor_value("instagram", "api")
        .and_then(Value::as_str)
        == Some("graphql")
}

fn instagram_user_strategies(ctx: &Ctx<'_>) -> Option<Vec<String>> {
    match ctx.config.extractor_value("instagram", "user-strategy")? {
        Value::String(text) => Some(
            text.split(',')
                .map(|part| part.trim().to_ascii_lowercase())
                .filter(|part| !part.is_empty())
                .collect(),
        ),
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|part| part.trim().to_ascii_lowercase())
                .filter(|part| !part.is_empty())
                .collect(),
        ),
        _ => None,
    }
}

fn apply_instagram_options(ctx: &Ctx<'_>, items: &mut Vec<MediaItem>) {
    let videos = ctx
        .config
        .extractor_value("instagram", "videos")
        .map(|value| match value {
            Value::Bool(flag) => flag.to_string(),
            Value::String(text) => text.clone(),
            _ => "true".to_string(),
        })
        .unwrap_or_else(|| "true".to_string());
    if videos == "false" {
        items.retain(|item| {
            !matches!(
                item.fields.get("extension").map(String::as_str),
                Some("mp4" | "m3u8" | "mov" | "webm")
            )
        });
    } else if videos == "ytdl" {
        for item in items.iter_mut() {
            if matches!(
                item.fields.get("extension").map(String::as_str),
                Some("mp4" | "m3u8" | "mov" | "webm")
            ) && !item.url.starts_with("ytdl:")
            {
                item.url = format!("ytdl:{}", item.url);
            }
        }
    }
    let order_posts = ctx
        .config
        .extractor_value("instagram", "order-posts")
        .and_then(Value::as_str)
        .unwrap_or("asc")
        .to_string();
    let order_files = ctx
        .config
        .extractor_value("instagram", "order-files")
        .and_then(Value::as_str)
        .unwrap_or("asc")
        .to_string();
    let max_posts = ctx
        .config
        .extractor_value("instagram", "max-posts")
        .and_then(Value::as_u64);

    let mut groups: Vec<(String, Vec<MediaItem>)> = Vec::new();
    for item in items.drain(..) {
        let key = item
            .fields
            .get("post_id")
            .or_else(|| item.fields.get("id"))
            .cloned()
            .unwrap_or_else(|| item.url.clone());
        if let Some((_, group)) = groups.iter_mut().find(|(existing, _)| existing == &key) {
            group.push(item);
        } else {
            groups.push((key, vec![item]));
        }
    }
    if let Some(limit) = max_posts {
        groups.truncate(limit as usize);
    }
    if matches!(order_posts.as_str(), "desc" | "reverse") {
        groups.reverse();
    }
    let reverse_files = matches!(order_files.as_str(), "desc" | "reverse");
    for (_, mut group) in groups {
        if reverse_files {
            group.reverse();
        }
        items.extend(group);
    }
}

fn doc_headers() -> Vec<(&'static str, &'static str)> {
    vec![
        ("User-Agent", CHROME_UA),
        (
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        ),
        ("Accept-Language", "en-US,en;q=0.9"),
        ("Sec-Fetch-Dest", "document"),
        ("Sec-Fetch-Mode", "navigate"),
        ("Sec-Fetch-Site", "none"),
    ]
}

struct ParsedPolarisPage {
    lsd: String,
    fb_dtsg: String,
    csrf: String,
    profile_id: Option<String>,
    raw_js_urls: Vec<String>,
    unesc_js_urls: Vec<String>,
}

fn parse_polaris_page(html: &str) -> ParsedPolarisPage {
    static LSD_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static DTSG_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static CSRF_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static PID_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static JS_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    let lsd_re = LSD_RE.get_or_init(|| {
        regex::Regex::new(r#""LSD",\[\],\{"token":"([^"]+)"|name="lsd"\s+value="([^"]+)""#).unwrap()
    });
    let dtsg_re = DTSG_RE.get_or_init(|| {
        regex::Regex::new(r#""DTSGInitialData",\[\],\{"token":"([^"]+)"|"dtsg":\{"token":"([^"]+)""#)
            .unwrap()
    });
    let csrf_re = CSRF_RE.get_or_init(|| regex::Regex::new(r#""csrf_token":"([^"]+)""#).unwrap());
    let pid_re = PID_RE.get_or_init(|| regex::Regex::new(r#""profile_id":"(\d+)""#).unwrap());
    let js_re = JS_RE.get_or_init(|| {
        regex::Regex::new(r#"https://static\.cdninstagram\.com/rsrc\.php/[^"'\\]+\.js(?:\?[^"'\\]+)?"#)
            .unwrap()
    });

    let first_cap = |re: &regex::Regex, hay: &str| -> String {
        re.captures(hay)
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|m| m.as_str().to_string())
            .unwrap_or_default()
    };

    let lsd = first_cap(lsd_re, html);
    let fb_dtsg = first_cap(dtsg_re, html);
    let csrf = first_cap(csrf_re, html);
    let profile_id = pid_re
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());

    let collect_urls = |src: &str| -> Vec<String> {
        let mut out = Vec::new();
        for m in js_re.find_iter(src) {
            let u = m.as_str().replace("&amp;", "&");
            if !out.contains(&u) {
                out.push(u);
            }
        }
        out
    };

    let raw_js_urls = collect_urls(html);
    let unesc_js_urls = if html.contains(r"\/") {
        let unesc = html.replace(r"\/", "/");
        collect_urls(&unesc)
            .into_iter()
            .filter(|u| !raw_js_urls.contains(u))
            .collect()
    } else {
        Vec::new()
    };

    ParsedPolarisPage {
        lsd,
        fb_dtsg,
        csrf,
        profile_id,
        raw_js_urls,
        unesc_js_urls,
    }
}

fn scan_relay_js(
    body: &str,
    doc_ids: &mut BTreeMap<String, String>,
    op_pvs: &mut BTreeMap<String, Vec<String>>,
) {
    static DOC_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static PRELOAD_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static REQ_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static PV_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    let doc_re = DOC_RE.get_or_init(|| {
        regex::Regex::new(r#"__d\("([^"]+)_instagramRelayOperation"[^;]{0,160}exports="(\d+)""#).unwrap()
    });
    let preload_re = PRELOAD_RE.get_or_init(|| {
        regex::Regex::new(r#"params:\{id:[A-Za-z0-9_]+\("([^"]+)_instagramRelayOperation"\),metadata:\{[^}]*\},name:"([^"]+)",operationKind:"query",text:null(?:,providedVariables:\{([^}]*)\})?"#).unwrap()
    });
    let req_re = REQ_RE.get_or_init(|| {
        regex::Regex::new(r#"fragment:\{[^}]*?name:"([^"]+)"[^}]*?\},kind:"Request",operation:\{argumentDefinitions:\[([^\]]+)\]"#).unwrap()
    });
    let pv_re = PV_RE.get_or_init(|| regex::Regex::new(r#"__relay_internal__pv__[A-Za-z0-9_]+"#).unwrap());

    for cap in doc_re.captures_iter(body) {
        doc_ids.insert(cap[1].to_string(), cap[2].to_string());
    }
    for cap in preload_re.captures_iter(body) {
        let name = cap[2].to_string();
        let pvs: Vec<String> = cap
            .get(3)
            .map(|m| pv_re.find_iter(m.as_str()).map(|pm| pm.as_str().to_string()).collect())
            .unwrap_or_default();
        op_pvs.entry(name).or_insert(pvs);
    }
    for cap in req_re.captures_iter(body) {
        let name = cap[1].to_string();
        let pvs: Vec<String> = pv_re
            .find_iter(&cap[2])
            .map(|pm| pm.as_str().to_string())
            .collect();
        let entry = op_pvs.entry(name).or_default();
        if entry.is_empty() && !pvs.is_empty() {
            *entry = pvs;
        }
    }
}

struct PolarisSession {
    lsd: String,
    fb_dtsg: String,
    csrf: String,
    av: String,
    logged_in: bool,
    profile_id: Option<String>,
    doc_ids: BTreeMap<String, String>,
    op_pvs: BTreeMap<String, Vec<String>>,
}

impl PolarisSession {
    async fn load(ctx: &Ctx<'_>, page_url: &str, needed_ops: &[&str]) -> Result<Self> {
        let (html, final_url) = ctx
            .client
            .get_text_final(page_url, &doc_headers())
            .await
            .map_err(instagram_auth_error)?;
        let final_path = final_url.path().to_ascii_lowercase();
        if final_path.contains("/accounts/login")
            || final_path.contains("/challenge")
            || final_path.contains("/checkpoint")
            || final_path.contains("/login")
        {
            return Err(auth_required_error(&format!(
                "redirected to login/challenge page {final_url}"
            )));
        }
        let parsed = parse_polaris_page(&html);
        if parsed.lsd.is_empty() {
            return Err(auth_required_error(&format!(
                "page {page_url} is missing an lsd token (login or challenge page)"
            )));
        }

        let sessionid = ctx.client.cookie_value(ROOT, "sessionid").unwrap_or_default();
        let cookie_csrf = ctx.client.cookie_value(ROOT, "csrftoken").unwrap_or_default();
        let cookie_uid = ctx.client.cookie_value(ROOT, "ds_user_id").unwrap_or_default();
        let csrf = if !cookie_csrf.is_empty() {
            cookie_csrf
        } else {
            parsed.csrf
        };
        let av = if !cookie_uid.is_empty() {
            cookie_uid
        } else {
            "0".to_string()
        };

        let mut doc_ids = BTreeMap::new();
        let mut op_pvs = BTreeMap::new();
        scan_relay_js(&html, &mut doc_ids, &mut op_pvs);

        let all_ready = |docs: &BTreeMap<String, String>, pvs: &BTreeMap<String, Vec<String>>| {
            needed_ops.iter().all(|op| {
                has_default_op(op) || (docs.contains_key(*op) && pvs.contains_key(*op))
            })
        };

        let js_headers = [("User-Agent", CHROME_UA)];
        if !all_ready(&doc_ids, &op_pvs) {
            let futs = parsed
                .raw_js_urls
                .iter()
                .take(20)
                .map(|u| ctx.client.get_text(u, &js_headers));
            for body in futures_util::future::join_all(futs).await.into_iter().flatten() {
                scan_relay_js(&body, &mut doc_ids, &mut op_pvs);
            }
        }
        if !all_ready(&doc_ids, &op_pvs) {
            for chunk in parsed.unesc_js_urls.iter().take(30).collect::<Vec<_>>().chunks(10) {
                let futs = chunk
                    .iter()
                    .map(|u| ctx.client.get_text(u, &js_headers));
                for body in futures_util::future::join_all(futs).await.into_iter().flatten() {
                    scan_relay_js(&body, &mut doc_ids, &mut op_pvs);
                }
                if all_ready(&doc_ids, &op_pvs) {
                    break;
                }
            }
        }

        Ok(Self {
            lsd: parsed.lsd,
            fb_dtsg: parsed.fb_dtsg,
            csrf,
            av,
            logged_in: !sessionid.is_empty(),
            profile_id: parsed.profile_id,
            doc_ids,
            op_pvs,
        })
    }

    fn apply_pvs(&self, op: &str, vars: &mut serde_json::Map<String, Value>) {
        let fallback: &[&str] = match op {
            "PolarisProfilePostsTabContentQuery_connection" => DEFAULT_POSTS_PVS,
            "PolarisProfileReelsTabContentQuery_connection" => DEFAULT_REELS_PVS,
            OP_STORY_STANDALONE => DEFAULT_STORY_STANDALONE_PVS,
            _ => &[],
        };
        let pvs: Vec<&str> = match self.op_pvs.get(op) {
            Some(found) if !found.is_empty() => found.iter().map(String::as_str).collect(),
            _ => fallback.to_vec(),
        };
        for pv in pvs {
            let val = if pv.contains("SEOIsCrawler") {
                false
            } else if pv.contains("IsLoggedIn") {
                self.logged_in
            } else {
                true
            };
            vars.insert(pv.to_string(), Value::Bool(val));
        }
    }

    async fn query(
        &self,
        ctx: &Ctx<'_>,
        op: &str,
        mut vars: serde_json::Map<String, Value>,
        referer: &str,
    ) -> Result<Value> {
        let doc_id = self
            .doc_ids
            .get(op)
            .map(String::as_str)
            .or(match op {
                "PolarisProfilePostsTabContentQuery_connection" => Some(DEFAULT_POSTS_DOC_ID),
                "PolarisProfileReelsTabContentQuery_connection" => Some(DEFAULT_REELS_DOC_ID),
                OP_STORY_HIGHLIGHTS => Some(DEFAULT_STORY_HIGHLIGHTS_DOC_ID),
                OP_STORY_STANDALONE => Some(DEFAULT_STORY_STANDALONE_DOC_ID),
                OP_STORY_TRAY => Some(DEFAULT_STORY_TRAY_DOC_ID),
                _ => None,
            })
            .ok_or_else(|| anyhow!("instagram Relay doc_id not found for {op}"))?;
        if self.lsd.is_empty() {
            return Err(auth_required_error("page missing lsd token"));
        }

        self.apply_pvs(op, &mut vars);
        let vars_json = Value::Object(vars).to_string();

        let mut form: Vec<(&str, &str)> = vec![
            ("av", &self.av),
            ("__d", "www"),
            ("__user", "0"),
            ("__a", "1"),
            ("lsd", &self.lsd),
            ("fb_api_caller_class", "RelayModern"),
            ("fb_api_req_friendly_name", op),
            ("variables", &vars_json),
            ("server_timestamps", "true"),
            ("doc_id", doc_id),
        ];
        if !self.fb_dtsg.is_empty() {
            form.push(("fb_dtsg", &self.fb_dtsg));
        }

        let mut hdrs = vec![
            ("User-Agent", CHROME_UA),
            ("X-IG-App-ID", "936619743392459"),
            ("X-ASBD-ID", "129477"),
            ("X-FB-Friendly-Name", op),
            ("X-FB-LSD", &self.lsd),
            ("Origin", ROOT),
            ("Referer", referer),
            ("Sec-Fetch-Site", "same-origin"),
            ("Sec-Fetch-Mode", "cors"),
            ("Sec-Fetch-Dest", "empty"),
        ];
        if !self.csrf.is_empty() {
            hdrs.push(("X-CSRFToken", &self.csrf));
        }

        let data = ctx
            .client
            .post_form_json(&format!("{ROOT}/graphql/query"), &form, &hdrs)
            .await
            .map_err(instagram_auth_error)?;
        check_instagram_payload(&data, op)?;

        let has_data = data.get("data").is_some_and(|d| !d.is_null());
        if has_data {
            return Ok(data);
        }
        if let Some(errs) = data.get("errors").and_then(Value::as_array) {
            let first = errs.first();
            let msg = first
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("GraphQL error");
            let code = first
                .and_then(|e| e.get("code"))
                .and_then(Value::as_u64)
                .map_or_else(String::new, |c| format!(" code={c}"));
            if !self.logged_in {
                return Err(auth_required_error(&format!(
                    "graphql {op} failed ({msg}{code})"
                )));
            }
            return Err(anyhow!(
                "instagram graphql {op} failed ({msg}{code})"
            ));
        }
        Ok(data)
    }
}

fn parse_polaris_posts_connection(
    data: &Value,
    username: &str,
    items: &mut Vec<MediaItem>,
) -> (usize, Option<String>) {
    let Some(conn) = data.pointer("/data/xdt_api__v1__feed__user_timeline_graphql_connection")
    else {
        return (0, None);
    };
    let mut posts_count = 0;
    if let Some(edges) = conn.get("edges").and_then(Value::as_array) {
        posts_count = edges.len();
        for node in edges.iter().filter_map(|edge| edge.get("node")) {
            push_rest_media(node, username, items);
        }
    }
    let has_next = conn
        .pointer("/page_info/has_next_page")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let end_cursor = conn
        .pointer("/page_info/end_cursor")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (posts_count, if has_next { end_cursor } else { None })
}

fn qualify_carousel_ids(items: &mut [MediaItem]) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for item in items.iter() {
        if let Some(id) = item.fields.get("id") {
            *counts.entry(id.clone()).or_default() += 1;
        }
    }
    let mut seen_per_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut used: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for item in items.iter_mut() {
        let Some(id) = item.fields.get("id").cloned() else {
            continue;
        };
        if counts.get(&id).copied().unwrap_or(0) > 1 {
            let idx = *seen_per_id
                .entry(id.clone())
                .and_modify(|n| *n += 1)
                .or_insert(1);
            let suffix = item
                .fields
                .get("num")
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| idx.to_string());
            let candidate = format!("{id}_{suffix}");
            let unique = if used.insert(candidate.clone()) {
                candidate
            } else {
                let alt = format!("{id}_{idx}");
                used.insert(alt.clone());
                alt
            };
            item.fields.insert("id".into(), unique);
        } else {
            used.insert(id);
        }
    }
}

fn unfiltered_range_caps(ctx: &Ctx<'_>) -> (Option<usize>, Option<usize>) {
    let has_item_filter = ctx.config.filter.is_some()
        || ctx.config.post_filter.is_some()
        || ctx.config.blacklist.is_some()
        || ctx.config.whitelist.is_some()
        || ctx.config.tags_blacklist.is_some()
        || ctx.config.tags_whitelist.is_some();
    if has_item_filter {
        return (None, None);
    }
    let item_cap = ctx
        .config
        .range
        .as_deref()
        .and_then(|s| crate::filter::RangeMatcher::parse(s).ok())
        .map(|m| m.upper)
        .filter(|&u| u < usize::MAX);
    let post_cap = ctx
        .config
        .post_range
        .as_deref()
        .and_then(|s| crate::filter::RangeMatcher::parse(s).ok())
        .map(|m| m.upper)
        .filter(|&u| u < usize::MAX);
    (item_cap, post_cap)
}

async fn polaris_profile_posts(ctx: &Ctx<'_>, username: &str, tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>) -> Result<(Vec<MediaItem>, usize)> {
    const OP: &str = "PolarisProfilePostsTabContentQuery_connection";
    let referer = format!("{ROOT}/{username}/");
    let session = PolarisSession::load(ctx, &referer, &[OP]).await?;
    let (item_cap, post_cap) = unfiltered_range_caps(ctx);

    let mut items = Vec::new();
    let mut posts_seen = 0usize;
    let mut produced = 0usize;
    let mut seen_items = 0usize;
    let mut after: Option<String> = None;

    for page_idx in 0..200 {
        let mut vars = serde_json::Map::new();
        vars.insert(
            "after".into(),
            after.as_ref().map_or(Value::Null, |c| Value::String(c.clone())),
        );
        vars.insert("before".into(), Value::Null);
        vars.insert(
            "data".into(),
            serde_json::json!({
                "count": 12,
                "include_reel_media_seen_timestamp": true,
                "include_relationship_info": true,
                "latest_besties_reel_media": true,
                "latest_reel_media": true,
            }),
        );
        vars.insert("first".into(), serde_json::json!(12));
        vars.insert("last".into(), Value::Null);
        vars.insert("username".into(), Value::String(username.to_string()));

        let data = match session.query(ctx, OP, vars, &referer).await {
            Ok(d) => d,
            Err(err) if produced > 0 => {
                eprintln!("[instagram] {username}: posts page {} failed ({err:#}), stopping with {produced} items", page_idx + 1);
                break;
            }
            Err(err) => return Err(err),
        };
        let batch_start = items.len();
        let (batch_posts, next_cursor) = parse_polaris_posts_connection(&data, username, &mut items);
        posts_seen += batch_posts;
        let mut batch: Vec<MediaItem> = items.drain(batch_start..).collect();
        seen_items += batch.len();
        let sent = emit_instagram_batch(ctx, &mut batch, tx, &mut items);
        produced += sent;
        eprintln!("[instagram] {username}: fetched posts page {} (+{sent} items, {produced} total)", page_idx + 1);

        if item_cap.is_some_and(|cap| seen_items >= cap)
            || post_cap.is_some_and(|cap| posts_seen >= cap)
        {
            break;
        }
        match next_cursor {
            Some(c) if Some(&c) != after.as_ref() => after = Some(c),
            _ => break,
        }
    }

    qualify_carousel_ids(&mut items);
    Ok((items, produced))
}

async fn polaris_profile_reels(ctx: &Ctx<'_>, username: &str, tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>) -> Result<(Vec<MediaItem>, usize)> {
    const OP: &str = "PolarisProfileReelsTabContentQuery_connection";
    let referer = format!("{ROOT}/{username}/reels/");
    let session = PolarisSession::load(ctx, &referer, &[OP]).await?;
    let uid = match session.profile_id.clone() {
        Some(id) => id,
        None => resolve_user(ctx, username).await?.0,
    };
    let (item_cap, post_cap) = unfiltered_range_caps(ctx);

    let mut items = Vec::new();
    let mut posts_seen = 0usize;
    let mut produced = 0usize;
    let mut seen_items = 0usize;
    let mut after: Option<String> = None;

    for page_idx in 0..200 {
        let batch_start = items.len();
        let mut vars = serde_json::Map::new();
        vars.insert(
            "after".into(),
            after.as_ref().map_or(Value::Null, |c| Value::String(c.clone())),
        );
        vars.insert(
            "data".into(),
            serde_json::json!({
                "include_feed_video": true,
                "page_size": 12,
                "target_user_id": uid,
            }),
        );
        vars.insert("first".into(), serde_json::json!(12));
        vars.insert("id".into(), Value::String(uid.clone()));

        let data = match session.query(ctx, OP, vars, &referer).await {
            Ok(d) => d,
            Err(err) if produced > 0 => {
                eprintln!("[instagram] {username}: reels page {} failed ({err:#}), stopping with {produced} items", page_idx + 1);
                break;
            }
            Err(err) => return Err(err),
        };
        let conn = match data
            .pointer("/data/xdt_api__v1__clips__user__connection_v2")
            .or_else(|| data.pointer("/data/fetch__XDTUserDict/clips_connection"))
        {
            Some(conn) => conn.clone(),
            None if produced > 0 => {
                eprintln!("[instagram] {username}: reels page {} missing connection, stopping with {produced} items", page_idx + 1);
                break;
            }
            None => return Err(anyhow!("instagram reels connection missing in GraphQL response")),
        };
        let conn = &conn;

        let edges = conn
            .get("edges")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        for edge in edges {
            let Some(node) = edge.get("node") else { continue };
            let media = node.get("media").unwrap_or(node);
            posts_seen += 1;

            let has_video = media
                .get("video_versions")
                .and_then(Value::as_array)
                .is_some_and(|v| !v.is_empty());
            if has_video {
                push_rest_media(media, username, &mut items);
            } else {
                let pk = media
                    .get("pk")
                    .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))
                    .or_else(|| {
                        media
                            .get("code")
                            .and_then(Value::as_str)
                            .and_then(id_from_shortcode)
                            .map(|n| n.to_string())
                    });
                let mut resolved = false;
                if let Some(ref mid) = pk {
                    if let Some(arr) = api_get_json(ctx, &format!("/v1/media/{mid}/info/"))
                        .await
                        .ok()
                        .and_then(|info| info.get("items").and_then(Value::as_array).cloned())
                    {
                        for entry in &arr {
                            push_rest_media(entry, username, &mut items);
                            resolved = true;
                        }
                    }
                }
                if !resolved {
                    push_rest_media(media, username, &mut items);
                }
            }

            let mut batch: Vec<MediaItem> = items.drain(batch_start..).collect();
            seen_items += batch.len();
            let sent = emit_instagram_batch(ctx, &mut batch, tx, &mut items);
            produced += sent;
            eprintln!("[instagram] {username}: fetched reels page {} (+{sent} items, {produced} total)", page_idx + 1);
            if item_cap.is_some_and(|cap| seen_items >= cap)
                || post_cap.is_some_and(|cap| posts_seen >= cap)
            {
                break;
            }
        }

        let has_next = conn
            .pointer("/page_info/has_next_page")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let next_cursor = conn
            .pointer("/page_info/end_cursor")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        match (has_next, next_cursor) {
            (true, Some(c)) if Some(&c) != after.as_ref() => after = Some(c),
            _ => break,
        }
    }

    qualify_carousel_ids(&mut items);
    Ok((items, produced))
}

async fn polaris_resolve_user(ctx: &Ctx<'_>, username: &str) -> Result<(String, Value)> {
    const OP: &str = "PolarisProfilePageContentQuery";
    let referer = format!("{ROOT}/{username}/");
    let session = PolarisSession::load(ctx, &referer, &[OP]).await?;
    let uid = session
        .profile_id
        .clone()
        .ok_or_else(|| anyhow!("instagram profile_id not found on {referer}"))?;

    let mut vars = serde_json::Map::new();
    vars.insert("enable_integrity_filters".into(), Value::Bool(true));
    vars.insert("id".into(), Value::String(uid.clone()));
    vars.insert("render_surface".into(), Value::String("PROFILE".into()));

    if let Some(uobj) = session
        .query(ctx, OP, vars, &referer)
        .await
        .ok()
        .and_then(|resp| resp.pointer("/data/user").cloned())
    {
        return Ok((uid, uobj));
    }
    Ok((
        uid.clone(),
        serde_json::json!({ "id": uid, "username": username }),
    ))
}

async fn api_get_json(ctx: &Ctx<'_>, endpoint: &str) -> Result<Value> {
    let csrf = ctx
        .client
        .cookie_value(ROOT, "csrftoken")
        .unwrap_or_default();
    let url = if endpoint.starts_with("http") {
        endpoint.to_string()
    } else {
        format!("{ROOT}/api{endpoint}")
    };
    let claim = claim_for(ctx);
    let headers = rest_headers(&csrf, &claim);
    let refs = header_refs(&headers);
    let data = ctx
        .client
        .get_json(&url, &refs)
        .await
        .map_err(instagram_auth_error)?;
    check_instagram_payload(&data, endpoint)?;
    Ok(data)
}

async fn api_post_form_json(
    ctx: &Ctx<'_>,
    endpoint: &str,
    form: &[(&str, &str)],
) -> Result<Value> {
    let csrf = ctx
        .client
        .cookie_value(ROOT, "csrftoken")
        .unwrap_or_default();
    let url = format!("{ROOT}/api{endpoint}");
    let claim = claim_for(ctx);
    let headers = rest_headers(&csrf, &claim);
    let refs = header_refs(&headers);
    let data = ctx
        .client
        .post_form_json(&url, form, &refs)
        .await
        .map_err(instagram_auth_error)?;
    check_instagram_payload(&data, endpoint)?;
    Ok(data)
}

async fn resolve_user(ctx: &Ctx<'_>, user: &str) -> Result<(String, Value)> {
    if let Some(uid) = user.strip_prefix("id:") {
        let data = api_get_json(ctx, &format!("/v1/users/{uid}/info/")).await?;
        let user_obj = data.get("user").cloned().unwrap_or(data);
        return Ok((uid.to_string(), user_obj));
    }
    let encoded = url::form_urlencoded::byte_serialize(user.as_bytes()).collect::<String>();
    let mut auth_err: Option<anyhow::Error> = None;
    if let Some(strategies) = instagram_user_strategies(ctx) {
        for strategy in strategies {
            match strategy.as_str() {
                "web" | "api" => {
                    if let Ok(data) = api_get_json(
                        ctx,
                        &format!("/v1/users/web_profile_info/?username={encoded}"),
                    )
                    .await
                    {
                        if let Some(uobj) = data.pointer("/data/user") {
                            if let Some(id) = uobj.get("id").and_then(Value::as_str) {
                                return Ok((id.to_string(), uobj.clone()));
                            }
                        }
                    }
                }
                "search" => {
                    let csrf = ctx
                        .client
                        .cookie_value(ROOT, "csrftoken")
                        .unwrap_or_default();
                    let claim = claim_for(ctx);
                    let headers = rest_headers(&csrf, &claim);
                    let refs = header_refs(&headers);
                    if let Ok(top) = ctx
                        .client
                        .get_json(
                            &format!("{ROOT}/web/search/topsearch/?query={encoded}"),
                            &refs,
                        )
                        .await
                    {
                        if let Some(users) = top.get("users").and_then(Value::as_array) {
                            for entry in users {
                                if let Some(uobj) = entry.get("user") {
                                    if uobj.get("username").and_then(Value::as_str) == Some(user) {
                                        if let Some(pk) = uobj.get("pk").and_then(Value::as_str) {
                                            return Ok((pk.to_string(), uobj.clone()));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                "polaris" | "graphql" => {
                    if let Ok((uid, uobj)) = polaris_resolve_user(ctx, user).await {
                        return Ok((uid, uobj));
                    }
                }
                _ => {}
            }
        }
    }
    match polaris_resolve_user(ctx, user).await {
        Ok((uid, uobj)) => return Ok((uid, uobj)),
        Err(err) => {
            if err.to_string().contains("authentication required") && auth_err.is_none() {
                auth_err = Some(err);
            }
        }
    }
    match api_get_json(ctx, &format!("/v1/users/web_profile_info/?username={encoded}")).await {
        Ok(data) => {
            if let Some(uobj) = data.pointer("/data/user") {
                if let Some(id) = uobj.get("id").and_then(Value::as_str) {
                    return Ok((id.to_string(), uobj.clone()));
                }
            }
        }
        Err(err) => {
            if err.to_string().contains("authentication required") {
                auth_err = Some(err);
            }
        }
    }
    let csrf = ctx
        .client
        .cookie_value(ROOT, "csrftoken")
        .unwrap_or_default();
    let claim = claim_for(ctx);
    let headers = rest_headers(&csrf, &claim);
    let refs = header_refs(&headers);
    match ctx
        .client
        .get_json(
            &format!("{ROOT}/web/search/topsearch/?query={encoded}"),
            &refs,
        )
        .await
    {
        Ok(top) => {
            if let Some(users) = top.get("users").and_then(Value::as_array) {
                for entry in users {
                    if let Some(uobj) = entry.get("user") {
                        if uobj.get("username").and_then(Value::as_str) == Some(user) {
                            if let Some(pk) = uobj.get("pk").and_then(Value::as_str) {
                                return Ok((pk.to_string(), uobj.clone()));
                            }
                        }
                    }
                }
            }
        }
        Err(err) => {
            if auth_err.is_none() && err.to_string().contains("authentication required") {
                auth_err = Some(err);
            }
        }
    }
    if let Some(err) = auth_err {
        return Err(err);
    }
    Err(anyhow!("instagram user {user} not found"))
}

async fn polaris_highlights_tray_ids(
    ctx: &Ctx<'_>,
    session: &PolarisSession,
    uid: &str,
    referer: &str,
) -> Result<Vec<String>> {
    let mut ids: Vec<String> = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..50 {
        let mut vars = serde_json::Map::new();
        vars.insert(
            "after".into(),
            after
                .as_ref()
                .map_or(Value::Null, |c| Value::String(c.clone())),
        );
        vars.insert("before".into(), Value::Null);
        vars.insert("first".into(), serde_json::json!(50));
        vars.insert("last".into(), Value::Null);
        vars.insert("max_highlights_to_fetch_on_pagination".into(), serde_json::json!(50));
        vars.insert("user_id".into(), Value::String(uid.to_string()));
        let data = session.query(ctx, OP_STORY_HIGHLIGHTS, vars, referer).await?;
        let conn = data
            .pointer("/data/highlights")
            .ok_or_else(|| anyhow!("instagram highlights GraphQL response missing data.highlights"))?;
        if let Some(edges) = conn.get("edges").and_then(Value::as_array) {
            for edge in edges {
                if let Some(id) = edge.pointer("/node/id").and_then(Value::as_str) {
                    if !id.is_empty() && !ids.iter().any(|x| x == id) {
                        ids.push(id.to_string());
                    }
                }
            }
        }
        let has_next = conn
            .pointer("/page_info/has_next_page")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let next = conn
            .pointer("/page_info/end_cursor")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        match (has_next, next) {
            (true, Some(c)) if Some(&c) != after.as_ref() => after = Some(c),
            _ => break,
        }
    }
    Ok(ids)
}

fn story_item_matches_id(item: &Value, media_id: &str) -> bool {
    if item.get("pk").and_then(Value::as_str) == Some(media_id) {
        return true;
    }
    if item.get("code").and_then(Value::as_str) == Some(media_id) {
        return true;
    }
    if let Some(id) = item.get("id").and_then(Value::as_str) {
        if id == media_id || id.starts_with(&format!("{media_id}_")) {
            return true;
        }
    }
    false
}

async fn polaris_reel_items(
    ctx: &Ctx<'_>,
    session: &PolarisSession,
    reel_ids: &[String],
    is_highlight: bool,
    media_id: Option<&str>,
    user_hint: &str,
    referer: &str,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    for chunk in reel_ids.chunks(10) {
        let mut vars = serde_json::Map::new();
        vars.insert("is_highlight".into(), Value::Bool(is_highlight));
        vars.insert(
            "media_id".into(),
            media_id.map_or(Value::Null, |m| Value::String(m.to_string())),
        );
        vars.insert(
            "reel_ids_arr".into(),
            Value::Array(chunk.iter().map(|id| Value::String(id.clone())).collect()),
        );
        let data = session.query(ctx, OP_STORY_STANDALONE, vars, referer).await?;
        let reels = data
            .pointer("/data/xdt_api__v1__feed__reels_media/reels_media")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for reel in &reels {
            let reel_user = reel
                .pointer("/user/username")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(user_hint);
            if let Some(ritems) = reel.get("items").and_then(Value::as_array) {
                for item in ritems {
                    if let Some(mid) = media_id {
                        if !story_item_matches_id(item, mid) {
                            continue;
                        }
                    }
                    push_rest_media(item, reel_user, &mut items);
                }
            }
        }
    }
    qualify_carousel_ids(&mut items);
    Ok(items)
}

async fn polaris_tray_reel_ids(
    ctx: &Ctx<'_>,
    session: &PolarisSession,
    referer: &str,
) -> Result<Vec<String>> {
    let mut vars = serde_json::Map::new();
    vars.insert("data".into(), serde_json::json!({}));
    let data = session.query(ctx, OP_STORY_TRAY, vars, referer).await?;
    let viewer_id = ctx.client.cookie_value(ROOT, "ds_user_id");
    let mut ids: Vec<String> = Vec::new();
    if let Some(tray) = data
        .pointer("/data/xdt_api__v1__feed__reels_tray/tray")
        .and_then(Value::as_array)
    {
        for entry in tray {
            if let Some(id) = entry.get("id").and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            }) {
                if viewer_id.as_deref() == Some(id.as_str()) || ids.contains(&id) {
                    continue;
                }
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

fn best_candidate_url(obj: &Value) -> Option<String> {
    if let Some(vurl) = obj
        .pointer("/video_versions/0/url")
        .and_then(Value::as_str)
    {
        return Some(vurl.to_string());
    }
    obj.pointer("/image_versions2/candidates/0/url")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn push_rest_media(item: &Value, user_hint: &str, out: &mut Vec<MediaItem>) {
    let post_pk = item
        .get("pk")
        .or_else(|| item.get("id"))
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .filter(|s| !s.is_empty());
    let shortcode = item
        .get("code")
        .and_then(Value::as_str)
        .or(post_pk.as_deref())
        .unwrap_or("")
        .to_string();
    let username = item
        .pointer("/user/username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(user_hint)
        .to_string();
    let date = item
        .get("taken_at")
        .and_then(Value::as_i64)
        .map(epoch_to_iso)
        .unwrap_or_default();
    let caption = item
        .pointer("/caption/text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let media_list: Vec<&Value> = if let Some(car) = item.get("carousel_media").and_then(Value::as_array) {
        car.iter().collect()
    } else {
        vec![item]
    };
    let media_count = media_list.len();

    for (idx, media) in media_list.into_iter().enumerate() {
        let Some(url) = best_candidate_url(media) else {
            continue;
        };
        let stem = url
            .split('?')
            .next()
            .unwrap_or(&url)
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| shortcode.clone());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "instagram".into());
        let resolved_id = if shortcode.is_empty() {
            stem.clone()
        } else {
            shortcode.clone()
        };
        let item_media_id = media
            .get("pk")
            .or_else(|| media.get("id"))
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty())
            .or_else(|| post_pk.clone())
            .unwrap_or_else(|| resolved_id.clone());
        let post_id_value = post_pk.clone().unwrap_or_else(|| resolved_id.clone());
        fields.insert("id".into(), resolved_id.clone());
        fields.insert("post_id".into(), post_id_value.clone());
        fields.insert("media_id".into(), item_media_id);
        if media_count > 1 {
            fields.insert("sidecar_media_id".into(), post_id_value);
        }
        fields.insert("shortcode".into(), shortcode.clone());
        fields.insert("user".into(), username.clone());
        fields.insert("username".into(), username.clone());
        fields.insert("date".into(), date.clone());
        fields.insert("created_at".into(), date.clone());
        fields.insert("description".into(), caption.clone());
        fields.insert("num".into(), (idx + 1).to_string());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
        );
        out.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/")),
        });
    }
}

fn apply_instagram_videos_option(ctx: &Ctx<'_>, items: &mut Vec<MediaItem>) {
    let videos = ctx
        .config
        .extractor_value("instagram", "videos")
        .map(|value| match value {
            Value::Bool(flag) => flag.to_string(),
            Value::String(text) => text.clone(),
            _ => "true".to_string(),
        })
        .unwrap_or_else(|| "true".to_string());
    if videos == "false" {
        items.retain(|item| {
            !matches!(
                item.fields.get("extension").map(String::as_str),
                Some("mp4" | "m3u8" | "mov" | "webm")
            )
        });
    } else if videos == "ytdl" {
        for item in items.iter_mut() {
            if matches!(
                item.fields.get("extension").map(String::as_str),
                Some("mp4" | "m3u8" | "mov" | "webm")
            ) && !item.url.starts_with("ytdl:")
            {
                item.url = format!("ytdl:{}", item.url);
            }
        }
    }
}

/// Qualifies a per-page batch, applies per-item media options, then either
/// streams it to the downloader or appends it to the collected items.
/// Returns how many items the batch contained after filtering.
fn emit_instagram_batch(
    ctx: &Ctx<'_>,
    batch: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
    collected: &mut Vec<MediaItem>,
) -> usize {
    qualify_carousel_ids(batch);
    apply_instagram_videos_option(ctx, batch);
    let n = batch.len();
    if let Some(tx) = tx {
        for item in batch.drain(..) {
            if tx.send(item).is_err() {
                break;
            }
        }
    } else {
        collected.append(batch);
    }
    n
}

async fn paginate_rest_feed(
    ctx: &Ctx<'_>,
    endpoint_base: &str,
    user_hint: &str,
    wrapped_media: bool,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<(Vec<MediaItem>, usize)> {
    let mut items = Vec::new();
    let mut max_id = match ctx.config.extractor_value("instagram", "cursor") {
        Some(Value::String(text)) if text != "true" && text != "false" && !text.is_empty() => {
            text.clone()
        }
        _ => String::new(),
    };
    let sep = if endpoint_base.contains('?') { '&' } else { '?' };
    let mut produced = 0usize;
    for page_idx in 0..100 {
        let ep = if max_id.is_empty() {
            endpoint_base.to_string()
        } else {
            format!("{endpoint_base}{sep}max_id={max_id}")
        };
        let data = match api_get_json(ctx, &ep).await {
            Ok(d) => d,
            Err(err) if produced > 0 => {
                eprintln!("[instagram] {user_hint}: feed page {} failed ({err:#}), stopping with {produced} items", page_idx + 1);
                break;
            }
            Err(err) => return Err(err),
        };
        let arr = data
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if arr.is_empty() {
            break;
        }
        let mut batch: Vec<MediaItem> = Vec::new();
        for entry in &arr {
            let obj = if wrapped_media {
                entry.get("media").unwrap_or(entry)
            } else {
                entry
            };
            push_rest_media(obj, user_hint, &mut batch);
        }
        let sent = emit_instagram_batch(ctx, &mut batch, tx, &mut items);
        produced += sent;
        eprintln!("[instagram] {user_hint}: fetched feed page {} (+{sent} items, {produced} total)", page_idx + 1);
        let more = data
            .get("more_available")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let next = data
            .get("next_max_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !more || next.is_empty() || next == max_id {
            break;
        }
        max_id = next;
    }
    Ok((items, produced))
}

async fn paginate_friendships(ctx: &Ctx<'_>, endpoint_base: &str) -> Result<Vec<String>> {
    let mut queue = Vec::new();
    let mut max_id = String::new();
    for _ in 0..100 {
        let ep = if max_id.is_empty() {
            format!("{endpoint_base}?count=12")
        } else {
            format!("{endpoint_base}?count=12&max_id={max_id}")
        };
        let data = api_get_json(ctx, &ep).await?;
        if let Some(users) = data.get("users").and_then(Value::as_array) {
            for u in users {
                if let Some(uname) = u.get("username").and_then(Value::as_str) {
                    let target = format!("{ROOT}/{uname}");
                    if !queue.contains(&target) {
                        queue.push(target);
                    }
                }
            }
        }
        let next = data
            .get("next_max_id")
            .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))
            .unwrap_or_default();
        if next.is_empty() || next == max_id {
            break;
        }
        max_id = next;
    }
    Ok(queue)
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    let pos = html.find(&marker)?;
    let rest = &html[pos..];
    let content_pos = rest.find("content=")?;
    let after = &rest[content_pos + 8..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(after[..end].replace("&amp;", "&"))
}

#[async_trait]
impl Extractor for InstagramExtractor {
    fn name(&self) -> &'static str {
        "Instagram (single posts)"
    }

    fn category(&self) -> &'static str {
        "instagram"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        self.extract_inner(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = self.extract_inner(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{username}"
    }

    fn filename_format(&self) -> &'static str {
        "{sidecar_media_id:?/_/}{media_id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{media_id}"
    }
}


impl InstagramExtractor {
    async fn extract_inner(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
    ) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported instagram URL"))?;
        match mode {
            Mode::User { username } => {
                let mut last_err: Option<anyhow::Error> = None;
                if instagram_api_is_graphql(ctx) {
                    match polaris_profile_posts(ctx, &username, tx).await {
                        Ok((mut items, produced)) if produced > 0 => {
                            if tx.is_none() {
                                qualify_carousel_ids(&mut items);
                                apply_instagram_options(ctx, &mut items);
                            }
                            return Ok(Extraction { items, queue: Vec::new() });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            eprintln!("[instagram] graphql profile posts failed ({e:#}), falling back to REST feed");
                            last_err = Some(e)
                        }
                    }
                }
                match resolve_user(ctx, &username).await {
                    Ok((uid, _)) => {
                        match paginate_rest_feed(ctx, &format!("/v1/feed/user/{uid}/?count=30"), &username, false, tx).await {
                            Ok((mut items, produced)) if produced > 0 => {
                                if tx.is_none() {
                                    qualify_carousel_ids(&mut items);
                                    apply_instagram_options(ctx, &mut items);
                                }
                                return Ok(Extraction { items, queue: Vec::new() });
                            }
                            Ok(_) => {}
                            Err(e) if last_err.is_none() => last_err = Some(e),
                            Err(_) => {}
                        }
                    }
                    Err(err) => {
                        if last_err.is_none() {
                            last_err = Some(err);
                        }
                    }
                }
                if !instagram_api_is_graphql(ctx) {
                    match polaris_profile_posts(ctx, &username, tx).await {
                        Ok((mut items, produced)) if produced > 0 => {
                            if tx.is_none() {
                                qualify_carousel_ids(&mut items);
                                apply_instagram_options(ctx, &mut items);
                            }
                            return Ok(Extraction { items, queue: Vec::new() });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            eprintln!("[instagram] graphql profile posts fallback failed ({e:#})");
                            if last_err.is_none() {
                                last_err = Some(e);
                            }
                        }
                    }
                }
                match fetch_profile_api(ctx, &username).await {
                    Ok(mut items) if !items.is_empty() => {
                        qualify_carousel_ids(&mut items);
                        apply_instagram_options(ctx, &mut items);
                        if let Some(tx) = tx {
                            for item in items.drain(..) {
                                if tx.send(item).is_err() {
                                    break;
                                }
                            }
                        }
                        return Ok(Extraction { items, queue: Vec::new() });
                    }
                    Ok(_) => {}
                    Err(err) => {
                        if last_err.is_none() {
                            last_err = Some(err);
                        }
                    }
                }
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/{username}/"), &doc_headers())
                    .await?;
                static SHORTCODE_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
                let re = SHORTCODE_RE.get_or_init(|| {
                    regex::Regex::new(r#""shortcode"\s*:\s*"([^"]+)""#).unwrap()
                });
                let mut seen = std::collections::HashSet::new();
                let mut queue = Vec::new();
                for cap in re.captures_iter(&html) {
                    if seen.insert(cap[1].to_string()) {
                        queue.push(format!("{ROOT}/p/{}/", &cap[1]));
                    }
                    if queue.len() >= 100 {
                        break;
                    }
                }
                if !queue.is_empty() {
                    return Ok(Extraction { items: Vec::new(), queue });
                }
                if let Some(err) = last_err {
                    return Err(err);
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Posts { username } => {
                let mut polaris_err: Option<anyhow::Error> = None;
                if instagram_api_is_graphql(ctx) {
                    match polaris_profile_posts(ctx, &username, tx).await {
                        Ok((mut items, produced)) if produced > 0 => {
                            if tx.is_none() {
                                qualify_carousel_ids(&mut items);
                                apply_instagram_options(ctx, &mut items);
                            }
                            return Ok(Extraction { items, queue: Vec::new() });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            eprintln!("[instagram] graphql profile media failed ({e:#}), falling back to REST API");
                            polaris_err = Some(e)
                        }
                    }
                }
                match resolve_user(ctx, &username).await {
                    Ok((uid, _)) => match paginate_rest_feed(
                        ctx,
                        &format!("/v1/feed/user/{uid}/?count=30"),
                        &username,
                        false,
                        tx,
                    )
                    .await
                    {
                        Ok((mut items, _produced)) => {
                            if tx.is_none() {
                                qualify_carousel_ids(&mut items);
                                apply_instagram_options(ctx, &mut items);
                            }
                            Ok(Extraction { items, queue: Vec::new() })
                        }
                        Err(err) => Err(polaris_err.unwrap_or(err)),
                    },
                    Err(err) => Err(polaris_err.unwrap_or(err)),
                }
            }
            Mode::Reels { username } => {
                let mut polaris_err: Option<anyhow::Error> = None;
                if instagram_api_is_graphql(ctx) {
                    match polaris_profile_reels(ctx, &username, tx).await {
                        Ok((mut items, produced)) if produced > 0 => {
                            if tx.is_none() {
                                qualify_carousel_ids(&mut items);
                                apply_instagram_options(ctx, &mut items);
                            }
                            return Ok(Extraction { items, queue: Vec::new() });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            eprintln!("[instagram] graphql profile media failed ({e:#}), falling back to REST API");
                            polaris_err = Some(e)
                        }
                    }
                }
                let uid = match resolve_user(ctx, &username).await {
                    Ok((uid, _)) => uid,
                    Err(err) => return Err(polaris_err.unwrap_or(err)),
                };
                let mut items = Vec::new();
                let mut produced = 0usize;
                let mut max_id = String::new();
                for page_idx in 0..100 {
                    let mut form: Vec<(&str, &str)> = vec![
                        ("target_user_id", &uid),
                        ("page_size", "50"),
                        ("include_feed_video", "true"),
                    ];
                    if !max_id.is_empty() {
                        form.push(("max_id", &max_id));
                    }
                    let data = match api_post_form_json(ctx, "/v1/clips/user/", &form).await {
                        Ok(d) => d,
                        Err(err) => {
                            if !items.is_empty() || produced > 0 {
                                eprintln!("[instagram] {username}: reels page {} failed ({err:#}), stopping with {produced} items", page_idx + 1);
                                break;
                            }
                            return Err(polaris_err.unwrap_or(err));
                        }
                    };
                    let batch_start = items.len();
                    if let Some(arr) = data.get("items").and_then(Value::as_array) {
                        for entry in arr {
                            push_rest_media(entry.get("media").unwrap_or(entry), &username, &mut items);
                        }
                    }
                    let mut batch: Vec<MediaItem> = items.drain(batch_start..).collect();
                    let sent = emit_instagram_batch(ctx, &mut batch, tx, &mut items);
                    produced += sent;
                    eprintln!("[instagram] {username}: fetched clips page {} (+{sent} items, {produced} total)", page_idx + 1);
                    let more = data
                        .pointer("/paging_info/more_available")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let next = data
                        .pointer("/paging_info/max_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !more || next.is_empty() || next == max_id {
                        break;
                    }
                    max_id = next;
                }
                if tx.is_none() {
                    qualify_carousel_ids(&mut items);
                    apply_instagram_options(ctx, &mut items);
                }
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Tagged { username } => {
                let (uid, _) = resolve_user(ctx, &username).await?;
                let (mut items, produced) = paginate_rest_feed(
                    ctx,
                    &format!("/v1/usertags/{uid}/feed/?count=20"),
                    &username,
                    false,
                    tx,
                )
                .await?;
                if tx.is_none() {
                    qualify_carousel_ids(&mut items);
                    apply_instagram_options(ctx, &mut items);
                }
                let _ = produced;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Guide { id } => {
                let mut items = Vec::new();
                let mut max_id = String::new();
                for _ in 0..100 {
                    let ep = if max_id.is_empty() {
                        format!("/v1/guides/guide/{id}/")
                    } else {
                        format!("/v1/guides/guide/{id}/?max_id={max_id}")
                    };
                    let data = api_get_json(ctx, &ep).await?;
                    if let Some(arr) = data.get("items").and_then(Value::as_array) {
                        for entry in arr {
                            if let Some(mitems) = entry.get("media_items").and_then(Value::as_array) {
                                for m in mitems {
                                    push_rest_media(m, "guide", &mut items);
                                }
                            }
                        }
                    }
                    let next = data
                        .get("next_max_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if next.is_empty() || next == max_id {
                        break;
                    }
                    max_id = next;
                }
                qualify_carousel_ids(&mut items);
                apply_instagram_options(ctx, &mut items);
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Saved => {
                let (mut items, _) =
                    paginate_rest_feed(ctx, "/v1/feed/saved/posts/?count=50", "saved", true, None).await?;
                qualify_carousel_ids(&mut items);
                apply_instagram_options(ctx, &mut items);
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Collection { id, name } => {
                let (mut items, _) = paginate_rest_feed(
                    ctx,
                    &format!("/v1/feed/collection/{id}/posts/?count=50"),
                    &name,
                    true,
                    None,
                )
                .await?;
                qualify_carousel_ids(&mut items);
                apply_instagram_options(ctx, &mut items);
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::StoriesTray => {
                let referer = format!("{ROOT}/");
                let session =
                    PolarisSession::load(ctx, &referer, &[OP_STORY_TRAY, OP_STORY_STANDALONE]).await?;
                let reel_ids = polaris_tray_reel_ids(ctx, &session, &referer).await?;
                let items = if reel_ids.is_empty() {
                    Vec::new()
                } else {
                    polaris_reel_items(
                        ctx,
                        &session,
                        &reel_ids,
                        false,
                        None,
                        "stories",
                        &referer,
                    )
                    .await?
                };
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Stories {
                highlight_id,
                user,
                media_id,
            } => {
                let (reel_id, is_highlight, user_hint, referer) = if let Some(hid) = highlight_id {
                    (hid, true, "stories".to_string(), format!("{ROOT}/"))
                } else if let Some(u) = user.as_deref() {
                    match u.strip_prefix("id:") {
                        Some(uid) => (
                            uid.to_string(),
                            false,
                            "stories".to_string(),
                            format!("{ROOT}/"),
                        ),
                        None => {
                            let (uid, _) = resolve_user(ctx, u).await?;
                            (uid, false, u.to_string(), format!("{ROOT}/{u}/"))
                        }
                    }
                } else {
                    return Err(anyhow!("missing story target"));
                };
                let session = PolarisSession::load(ctx, &referer, &[OP_STORY_STANDALONE]).await?;
                let items = polaris_reel_items(
                    ctx,
                    &session,
                    &[reel_id],
                    is_highlight,
                    media_id.as_deref(),
                    &user_hint,
                    &referer,
                )
                .await?;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Highlights { username } => {
                let (uid, _) = resolve_user(ctx, &username).await?;
                let referer = format!("{ROOT}/{username}/");
                let session = PolarisSession::load(
                    ctx,
                    &referer,
                    &[OP_STORY_HIGHLIGHTS, OP_STORY_STANDALONE],
                )
                .await?;
                let reel_ids =
                    polaris_highlights_tray_ids(ctx, &session, &uid, &referer).await?;
                let items = if reel_ids.is_empty() {
                    Vec::new()
                } else {
                    polaris_reel_items(
                        ctx,
                        &session,
                        &reel_ids,
                        true,
                        None,
                        &username,
                        &referer,
                    )
                    .await?
                };
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Followers { username } => {
                let (uid, _) = resolve_user(ctx, &username).await?;
                let queue = paginate_friendships(ctx, &format!("/v1/friendships/{uid}/followers/")).await?;
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Following { username } => {
                let (uid, _) = resolve_user(ctx, &username).await?;
                let queue = paginate_friendships(ctx, &format!("/v1/friendships/{uid}/following/")).await?;
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Tag { tag } => {
                let mut items = Vec::new();
                let mut max_id = String::new();
                let mut page_num = String::new();
                for _ in 0..50 {
                    let mut form: Vec<(&str, &str)> = vec![
                        ("include_persistent", "0"),
                        ("surface", "grid"),
                        ("tab", "recent"),
                    ];
                    if !max_id.is_empty() {
                        form.push(("max_id", &max_id));
                    }
                    if !page_num.is_empty() {
                        form.push(("page", &page_num));
                    }
                    let data = api_post_form_json(ctx, &format!("/v1/tags/{tag}/sections/"), &form).await?;
                    if let Some(sections) = data.get("sections").and_then(Value::as_array) {
                        for sec in sections {
                            if let Some(medias) = sec.pointer("/layout_content/medias").and_then(Value::as_array) {
                                for m in medias {
                                    push_rest_media(m.get("media").unwrap_or(m), &tag, &mut items);
                                }
                            }
                        }
                    }
                    let more = data
                        .get("more_available")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let next_max = data
                        .get("next_max_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !more || next_max.is_empty() || next_max == max_id {
                        break;
                    }
                    max_id = next_max;
                    page_num = data
                        .get("next_page")
                        .and_then(Value::as_u64)
                        .map(|n| n.to_string())
                        .unwrap_or_default();
                }
                qualify_carousel_ids(&mut items);
                apply_instagram_options(ctx, &mut items);
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Info { username } => {
                let _ = resolve_user(ctx, &username).await?;
                Ok(Extraction::default())
            }
            Mode::Avatar { username } => {
                let (_, user_obj) = resolve_user(ctx, &username).await?;
                let avatar_url = user_obj
                    .pointer("/hd_profile_pic_url_info/url")
                    .or_else(|| user_obj.get("profile_pic_url_hd"))
                    .or_else(|| user_obj.get("profile_pic_url"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if avatar_url.is_empty() {
                    return Ok(Extraction::default());
                }
                let mut fields = BTreeMap::new();
                let avatar_id = format!("{username}_avatar");
                fields.insert("category".into(), "instagram".into());
                fields.insert("id".into(), avatar_id.clone());
                fields.insert("media_id".into(), avatar_id);
                fields.insert("user".into(), username.clone());
                fields.insert("username".into(), username);
                fields.insert("filename".into(), "avatar".into());
                fields.insert(
                    "extension".into(),
                    extension_from_url(avatar_url).unwrap_or_else(|| "jpg".into()),
                );
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: avatar_url.to_string(),
                        fields,
                        referer: Some(format!("{ROOT}/")),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::Post { shortcode } => {
                let mut api_err: Option<anyhow::Error> = None;
                if let Some(mid) = id_from_shortcode(&shortcode) {
                    match api_get_json(ctx, &format!("/v1/media/{mid}/info/")).await {
                        Ok(data) => {
                            let mut items = Vec::new();
                            if let Some(arr) = data.get("items").and_then(Value::as_array) {
                                for entry in arr {
                                    push_rest_media(entry, "", &mut items);
                                }
                            }
                            if !items.is_empty() {
                                qualify_carousel_ids(&mut items);
                                return Ok(Extraction { items, queue: Vec::new() });
                            }
                        }
                        Err(err) => api_err = Some(err),
                    }
                }
                let embed_url = format!("{ROOT}/p/{shortcode}/embed/captioned/");
                let (html, final_url) = ctx
                    .client
                    .get_text_final(&embed_url, &doc_headers())
                    .await
                    .map_err(instagram_auth_error)?;
                let final_path = final_url.path().to_ascii_lowercase();
                if final_path.contains("/accounts/login") || final_path.contains("/challenge") {
                    if let Some(err) = api_err {
                        return Err(err);
                    }
                    return Err(auth_required_error("post embed redirected to login"));
                }
                let media_url = og_value(&html, "og:video")
                    .or_else(|| og_value(&html, "og:image"));
                let Some(media_url) = media_url else {
                    if let Some(err) = api_err {
                        return Err(err);
                    }
                    return Ok(Extraction::default());
                };
                let stem = media_url
                    .split('?')
                    .next()
                    .unwrap_or(&media_url)
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .unwrap_or_else(|| shortcode.clone());
                let mut fields = BTreeMap::new();
                let media_id_value = id_from_shortcode(&shortcode)
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| shortcode.clone());
                fields.insert("category".into(), "instagram".into());
                fields.insert("id".into(), shortcode.clone());
                fields.insert("post_id".into(), media_id_value.clone());
                fields.insert("media_id".into(), media_id_value);
                fields.insert("shortcode".into(), shortcode);
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
                );
                fields.insert("description".into(), og_value(&html, "og:description").unwrap_or_default());
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(url.to_string()),
                    }],
                    queue: Vec::new(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_post_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/p/ABC123/").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/reel/XYZ/").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/alice/").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/stories/me/").unwrap()),
            Some(Mode::StoriesTray)
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/alice/guide/trip/12345").unwrap()),
            Some(Mode::Guide { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/alice/highlights/").unwrap()),
            Some(Mode::Highlights { username }) if username == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/stories/highlights/12345/").unwrap()),
            Some(Mode::Stories { highlight_id: Some(id), .. }) if id == "highlight:12345"
        ));
        assert_eq!(normalize_highlight_id("highlight:99"), "highlight:99");
        assert_eq!(normalize_highlight_id("99"), "highlight:99");
        assert!(has_default_op(OP_STORY_HIGHLIGHTS));
        assert!(has_default_op(OP_STORY_STANDALONE));
        assert!(has_default_op(OP_STORY_TRAY));
        assert!(!has_default_op("PolarisProfilePageContentQuery"));
        assert!(story_item_matches_id(
            &serde_json::json!({"pk": "111", "id": "111_222"}),
            "111"
        ));
        assert!(!story_item_matches_id(
            &serde_json::json!({"pk": "111", "id": "111_222"}),
            "999"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/explore/tags/rust/").unwrap()),
            Some(Mode::Tag { tag }) if tag == "rust"
        ));
    }

    #[test]
    fn reads_og_tags() {
        let html = r#"<meta property="og:image" content="https://cdn.example/a.jpg?x=1&amp;y=2">"#;
        assert_eq!(
            og_value(html, "og:image").as_deref(),
            Some("https://cdn.example/a.jpg?x=1&y=2")
        );
    }

    #[test]
    fn parses_profile_api_pages() {
        let data = serde_json::json!({
            "data": {"user": {"edge_owner_to_timeline_media": {
                "edges": [
                    {"node": {"shortcode": "ABC", "id": "1", "is_video": false,
                              "display_url": "https://cdn.example/a.jpg",
                              "taken_at_timestamp": 0,
                              "edge_media_to_caption": {"edges": [{"node": {"text": "hi wolf"}}]}}}
                ],
                "page_info": {"has_next_page": true, "end_cursor": "CUR1"}
            }}}
        });
        let (items, cursor) = parse_profile_page(&data, "alice");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://cdn.example/a.jpg");
        assert_eq!(items[0].fields.get("date").map(String::as_str), Some("1970-01-01T00:00:00Z"));
        assert_eq!(items[0].fields.get("description").map(String::as_str), Some("hi wolf"));
        assert_eq!(cursor.as_deref(), Some("CUR1"));
    }

    #[test]
    fn parses_polaris_tokens_and_relay_ops() {
        let html = r#"
            ["LSD",[],{"token":"lsdTok123"}]
            ["DTSGInitialData",[],{"token":"dtsgTok456"}]
            "profile_id":"52148654650"
            <script src="https://static.cdninstagram.com/rsrc.php/v4/aa/bb.js"></script>
            "url":"https:\/\/static.cdninstagram.com\/rsrc.php\/v4\/cc\/dd.js"
        "#;
        let parsed = parse_polaris_page(html);
        assert_eq!(parsed.lsd, "lsdTok123");
        assert_eq!(parsed.fb_dtsg, "dtsgTok456");
        assert_eq!(parsed.profile_id.as_deref(), Some("52148654650"));
        assert_eq!(
            parsed.raw_js_urls,
            vec!["https://static.cdninstagram.com/rsrc.php/v4/aa/bb.js"]
        );
        assert_eq!(
            parsed.unesc_js_urls,
            vec!["https://static.cdninstagram.com/rsrc.php/v4/cc/dd.js"]
        );

        let js = r#"
            __d("PolarisProfilePostsTabContentQuery_connection_instagramRelayOperation",[],(function(a,b,c,d,e,f){e.exports="29658700040430648"}),null);
            var q={params:{id:n("PolarisProfilePostsTabContentQuery_connection_instagramRelayOperation"),metadata:{is_fully_www_executable:!0},name:"PolarisProfilePostsTabContentQuery_connection",operationKind:"query",text:null,providedVariables:{__relay_internal__pv__PolarisSEOIsCrawlerrelayprovider:n("x"),__relay_internal__pv__PolarisShortDramaEnabledrelayprovider:n("y")}}};
        "#;
        let mut docs = BTreeMap::new();
        let mut pvs = BTreeMap::new();
        scan_relay_js(js, &mut docs, &mut pvs);
        assert_eq!(
            docs.get("PolarisProfilePostsTabContentQuery_connection").map(String::as_str),
            Some("29658700040430648")
        );
        assert_eq!(
            pvs.get("PolarisProfilePostsTabContentQuery_connection").map(Vec::len),
            Some(2)
        );
    }

    #[test]
    fn parses_polaris_timeline_connection() {
        let data = serde_json::json!({
            "data": {
                "xdt_api__v1__feed__user_timeline_graphql_connection": {
                    "edges": [
                        {
                            "node": {
                                "pk": "4053457689850304014",
                                "code": "DhAxkrzmlYO",
                                "taken_at": 0,
                                "caption": {"text": "momo post"},
                                "carousel_media": [
                                    {"pk": "4053457114600000484", "image_versions2": {"candidates": [{"url": "https://cdn.example/1.jpg", "width": 1080, "height": 1350}]}},
                                    {"pk": "4053457115321273216", "image_versions2": {"candidates": [{"url": "https://cdn.example/2.jpg", "width": 1080, "height": 1350}]}}
                                ]
                            }
                        }
                    ],
                    "page_info": {"has_next_page": true, "end_cursor": "CUR_NEXT"}
                }
            }
        });
        let mut items = Vec::new();
        let (posts, next) = parse_polaris_posts_connection(&data, "momo", &mut items);
        qualify_carousel_ids(&mut items);
        assert_eq!(posts, 1);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.example/1.jpg");
        assert_eq!(items[1].url, "https://cdn.example/2.jpg");
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("DhAxkrzmlYO_1"));
        assert_eq!(items[1].fields.get("id").map(String::as_str), Some("DhAxkrzmlYO_2"));
        assert_eq!(items[0].fields.get("post_id").map(String::as_str), Some("4053457689850304014"));
        assert_eq!(items[0].fields.get("media_id").map(String::as_str), Some("4053457114600000484"));
        assert_eq!(items[0].fields.get("sidecar_media_id").map(String::as_str), Some("4053457689850304014"));
        assert_eq!(next.as_deref(), Some("CUR_NEXT"));

        assert_eq!(id_from_shortcode("DhAxkrzmlYO"), Some(4053457689850304014));
        assert_eq!(id_from_shortcode("DguN0-7IA3X"), Some(4048233930634038743));
        assert_eq!(id_from_shortcode(""), None);
    }
    #[test]
    fn instagram_options_filter_and_order_items() {
        use crate::config::RuntimeConfig;
        use crate::extractor::Ctx;
        use crate::http::Client;
        use clap::Parser;
        let mut config = RuntimeConfig::from_cli(&crate::cli::Cli::parse_from([
            "ald", "--ignore-config",
        ]))
        .unwrap();
        config.file = serde_json::json!({
            "extractor": {"instagram": {
                "max-posts": 1,
                "order-files": "desc",
                "videos": false
            }}
        });
        let client = Client::new(None, None, 0, None).unwrap();
        let ctx = Ctx { client: &client, config: &config };
        let mut fields = BTreeMap::new();
        fields.insert("post_id".into(), "p1".into());
        fields.insert("extension".into(), "jpg".into());
        fields.insert("num".into(), "1".into());
        let mut items = vec![
            MediaItem { url: "https://cdn/1.jpg".into(), fields: fields.clone(), referer: None },
            MediaItem {
                url: "https://cdn/2.mp4".into(),
                fields: BTreeMap::from([
                    ("post_id".into(), "p1".into()),
                    ("extension".into(), "mp4".into()),
                    ("num".into(), "2".into()),
                ]),
                referer: None,
            },
            MediaItem {
                url: "https://cdn/3.jpg".into(),
                fields: BTreeMap::from([
                    ("post_id".into(), "p2".into()),
                    ("extension".into(), "jpg".into()),
                    ("num".into(), "1".into()),
                ]),
                referer: None,
            },
        ];
        apply_instagram_options(&ctx, &mut items);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://cdn/1.jpg");
    }

}
