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
        ["explore", "tags", tag, ..] => Some(Mode::Tag { tag: (*tag).to_string() }),
        ["stories", "me"] => Some(Mode::StoriesTray),
        ["stories", "highlights", id, ..] => Some(Mode::Stories {
            highlight_id: Some(format!("highlight:{id}")),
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
                highlight_id: Some(decoded),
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
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "instagram".into());
            fields.insert("id".into(), shortcode.to_string());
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
            .get_json(
                &endpoint,
                &[
                    ("Accept", "application/json"),
                    ("X-IG-App-ID", "936619743392459"),
                ],
            )
            .await?;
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

fn rest_headers(csrf: &str) -> Vec<(&str, &str)> {
    let mut h = vec![
        ("Accept", "*/*"),
        ("X-IG-App-ID", "936619743392459"),
        ("X-ASBD-ID", "129477"),
        ("X-Requested-With", "XMLHttpRequest"),
        ("Referer", "https://www.instagram.com/"),
    ];
    if !csrf.is_empty() {
        h.push(("X-CSRFToken", csrf));
    }
    h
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
    ctx.client.get_json(&url, &rest_headers(&csrf)).await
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
    ctx.client.post_form_json(&url, form, &rest_headers(&csrf)).await
}

async fn resolve_user(ctx: &Ctx<'_>, user: &str) -> Result<(String, Value)> {
    if let Some(uid) = user.strip_prefix("id:") {
        let data = api_get_json(ctx, &format!("/v1/users/{uid}/info/")).await?;
        let user_obj = data.get("user").cloned().unwrap_or(data);
        return Ok((uid.to_string(), user_obj));
    }
    let encoded = url::form_urlencoded::byte_serialize(user.as_bytes()).collect::<String>();
    if let Ok(data) = api_get_json(ctx, &format!("/v1/users/web_profile_info/?username={encoded}")).await {
        if let Some(uobj) = data.pointer("/data/user") {
            if let Some(id) = uobj.get("id").and_then(Value::as_str) {
                return Ok((id.to_string(), uobj.clone()));
            }
        }
    }
    let top = api_get_json(
        ctx,
        &format!("/v1/web/search/topsearch/?context=user&query={encoded}"),
    )
    .await?;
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
    Err(anyhow!("instagram user {user} not found"))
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
    let shortcode = item
        .get("code")
        .and_then(Value::as_str)
        .or_else(|| item.get("pk").and_then(Value::as_str))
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
        fields.insert("id".into(), if shortcode.is_empty() { stem.clone() } else { shortcode.clone() });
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

async fn paginate_rest_feed(
    ctx: &Ctx<'_>,
    endpoint_base: &str,
    user_hint: &str,
    wrapped_media: bool,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut max_id = String::new();
    let sep = if endpoint_base.contains('?') { '&' } else { '?' };
    for _ in 0..100 {
        let ep = if max_id.is_empty() {
            endpoint_base.to_string()
        } else {
            format!("{endpoint_base}{sep}max_id={max_id}")
        };
        let data = api_get_json(ctx, &ep).await?;
        let arr = data
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if arr.is_empty() {
            break;
        }
        for entry in &arr {
            let obj = if wrapped_media {
                entry.get("media").unwrap_or(entry)
            } else {
                entry
            };
            push_rest_media(obj, user_hint, &mut items);
        }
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
    Ok(items)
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
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported instagram URL"))?;
        match mode {
            Mode::User { username } => {
                if let Ok((uid, _)) = resolve_user(ctx, &username).await {
                    if let Ok(items) =
                        paginate_rest_feed(ctx, &format!("/v1/feed/user/{uid}/?count=30"), &username, false)
                            .await
                    {
                        if !items.is_empty() {
                            return Ok(Extraction { items, queue: Vec::new() });
                        }
                    }
                }
                if let Ok(items) = fetch_profile_api(ctx, &username).await {
                    if !items.is_empty() {
                        return Ok(Extraction { items, queue: Vec::new() });
                    }
                }
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/{username}/"), &[])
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
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Posts { username } => {
                let (uid, _) = resolve_user(ctx, &username).await?;
                let items =
                    paginate_rest_feed(ctx, &format!("/v1/feed/user/{uid}/?count=30"), &username, false)
                        .await?;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Reels { username } => {
                let (uid, _) = resolve_user(ctx, &username).await?;
                let mut items = Vec::new();
                let mut max_id = String::new();
                for _ in 0..100 {
                    let mut form: Vec<(&str, &str)> = vec![
                        ("target_user_id", &uid),
                        ("page_size", "50"),
                        ("include_feed_video", "true"),
                    ];
                    if !max_id.is_empty() {
                        form.push(("max_id", &max_id));
                    }
                    let data = api_post_form_json(ctx, "/v1/clips/user/", &form).await?;
                    if let Some(arr) = data.get("items").and_then(Value::as_array) {
                        for entry in arr {
                            push_rest_media(entry.get("media").unwrap_or(entry), &username, &mut items);
                        }
                    }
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
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Tagged { username } => {
                let (uid, _) = resolve_user(ctx, &username).await?;
                let items =
                    paginate_rest_feed(ctx, &format!("/v1/usertags/{uid}/feed/?count=20"), &username, false)
                        .await?;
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
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Saved => {
                let items =
                    paginate_rest_feed(ctx, "/v1/feed/saved/posts/?count=50", "saved", true).await?;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Collection { id, name } => {
                let items = paginate_rest_feed(
                    ctx,
                    &format!("/v1/feed/collection/{id}/posts/?count=50"),
                    &name,
                    true,
                )
                .await?;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::StoriesTray => {
                let data = api_get_json(ctx, "/v1/feed/reels_tray/").await?;
                let mut queue = Vec::new();
                if let Some(tray) = data.get("tray").and_then(Value::as_array) {
                    for s in tray {
                        if let Some(id) = s.get("id").and_then(|v| {
                            v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string()))
                        }) {
                            queue.push(format!("{ROOT}/stories/id:{id}/"));
                        }
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Stories {
                highlight_id,
                user,
                media_id,
            } => {
                let reel_id = if let Some(hid) = highlight_id {
                    hid
                } else if let Some(u) = user.as_deref() {
                    resolve_user(ctx, u).await?.0
                } else {
                    return Err(anyhow!("missing story target"));
                };
                let mut ep = Url::parse(&format!("{ROOT}/api/v1/feed/reels_media/"))?;
                ep.query_pairs_mut().append_pair("reel_ids", &reel_id);
                let data = api_get_json(ctx, ep.as_str()).await?;
                let reels = data
                    .get("reels_media")
                    .and_then(Value::as_array)
                    .ok_or_else(|| anyhow!("instagram stories require authenticated cookies"))?;
                let mut items = Vec::new();
                let u_label = user.as_deref().unwrap_or("stories");
                for reel in reels {
                    if let Some(ritems) = reel.get("items").and_then(Value::as_array) {
                        for item in ritems {
                            if let Some(ref mid) = media_id {
                                if item.get("pk").and_then(Value::as_str) != Some(mid.as_str()) {
                                    continue;
                                }
                            }
                            push_rest_media(item, u_label, &mut items);
                        }
                    }
                }
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Highlights { username } => {
                let (uid, _) = resolve_user(ctx, &username).await?;
                let tray = api_get_json(ctx, &format!("/v1/highlights/{uid}/highlights_tray/")).await?;
                let reel_ids: Vec<String> = tray
                    .get("tray")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|hl| hl.get("id").and_then(Value::as_str).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut items = Vec::new();
                for chunk in reel_ids.chunks(5) {
                    let mut ep = Url::parse(&format!("{ROOT}/api/v1/feed/reels_media/"))?;
                    {
                        let mut qp = ep.query_pairs_mut();
                        for rid in chunk {
                            qp.append_pair("reel_ids", rid);
                        }
                    }
                    let data = api_get_json(ctx, ep.as_str()).await?;
                    if let Some(reels) = data.get("reels_media").and_then(Value::as_array) {
                        for reel in reels {
                            if let Some(ritems) = reel.get("items").and_then(Value::as_array) {
                                for item in ritems {
                                    push_rest_media(item, &username, &mut items);
                                }
                            }
                        }
                    }
                }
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
                fields.insert("category".into(), "instagram".into());
                fields.insert("id".into(), format!("{username}_avatar"));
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
                let embed_url = format!("{ROOT}/p/{shortcode}/embed/captioned/");
                let html = ctx.client.get_text(&embed_url, &[]).await?;
                let media_url = og_value(&html, "og:video")
                    .or_else(|| og_value(&html, "og:image"));
                let Some(media_url) = media_url else {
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
                fields.insert("category".into(), "instagram".into());
                fields.insert("id".into(), shortcode.clone());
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

    fn filename_format(&self) -> &'static str {
        "{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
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
}
