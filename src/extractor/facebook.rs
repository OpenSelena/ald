use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.facebook.com";

#[derive(Debug)]
enum Mode {
    Photo { fbid: String },
    Set {
        set_id: Option<String>,
        post_path: Option<String>,
        first_photo_id: Option<String>,
        detect_jump: bool,
    },
    Video { id: String },
    Reel { id: String },
    Story { id: String, path: String },
    Stories { user: String },
    Highlights { user: String },
    Info { user: String },
    Albums { user: String, album_name: Option<String> },
    Photos { user: String },
    Videos { user: String },
    Reels { user: String },
    Share,
    Avatar { user: String },
    User { user: String },
}

pub struct FacebookExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("facebook.com")
            | Some("www.facebook.com")
            | Some("m.facebook.com")
            | Some("web.facebook.com")
    )
}

fn qparam(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn fb_headers() -> [(&'static str, &'static str); 4] {
    [
        (
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/png,image/svg+xml,*/*;q=0.8",
        ),
        ("Sec-Fetch-Dest", "empty"),
        ("Sec-Fetch-Mode", "navigate"),
        ("Sec-Fetch-Site", "same-origin"),
    ]
}

fn is_reserved_top(seg: &str) -> bool {
    matches!(
        seg,
        "photo"
            | "photo.php"
            | "profile.php"
            | "people"
            | "media"
            | "watch"
            | "reel"
            | "stories"
            | "login"
            | "groups"
            | "events"
            | "permalink.php"
            | "share"
            | "plugins"
            | "help"
            | "policies"
    )
}

fn user_tab_mode(user: String, tab: Option<&str>) -> Option<Mode> {
    match tab {
        None | Some("") => Some(Mode::User { user }),
        Some("photos") | Some("photos_by") => Some(Mode::Photos { user }),
        Some("photos_albums") => Some(Mode::Albums {
            user,
            album_name: None,
        }),
        Some("info") | Some("about") => Some(Mode::Info { user }),
        Some("avatar") => Some(Mode::Avatar { user }),
        Some("stories") => Some(Mode::Stories { user }),
        Some("highlights") => Some(Mode::Highlights { user }),
        Some("videos") | Some("videos_by") => Some(Mode::Videos { user }),
        Some("reels") | Some("reels_by") => Some(Mode::Reels { user }),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    let has_setextract = url.query().is_some_and(|q| q.ends_with("setextract"));
    let fbid = qparam(url, "fbid");
    let set = qparam(url, "set");
    let v = qparam(url, "v");

    match segments.as_slice() {
        ["watch"] => v.map(|id| Mode::Video { id }),
        ["watch", id] if !id.is_empty() => Some(Mode::Video { id: (*id).to_string() }),
        ["reel"] => v.map(|id| Mode::Reel { id }),
        ["reel", id] if !id.is_empty() => Some(Mode::Reel { id: (*id).to_string() }),
        ["share", ..] => Some(Mode::Share),
        ["stories", vanity, story_id, ..] => Some(Mode::Story {
            id: (*story_id).to_string(),
            path: format!("stories/{vanity}/{story_id}/"),
        }),
        ["stories", id] => Some(Mode::Story {
            id: (*id).to_string(),
            path: format!("stories/{id}/"),
        }),
        ["stories"] => qparam(url, "story_fbid").map(|id| Mode::Story {
            path: format!("stories/{id}/"),
            id,
        }),
        ["profile.php"] => {
            let uid = qparam(url, "id").filter(|s| !s.is_empty())?;
            let sk = qparam(url, "sk");
            user_tab_mode(uid, sk.as_deref())
        }
        ["people", _name, id] if !id.is_empty() => Some(Mode::User {
            user: (*id).to_string(),
        }),
        ["people", _name, id, tab] if !id.is_empty() => {
            user_tab_mode((*id).to_string(), Some(*tab))
        }
        ["photo"] | ["photo.php"] => {
            if let (Some(pid), Some(sid)) = (fbid.clone(), set.clone()) {
                if has_setextract {
                    return Some(Mode::Set {
                        set_id: Some(sid),
                        post_path: None,
                        first_photo_id: Some(pid),
                        detect_jump: false,
                    });
                }
            }
            if let Some(id) = fbid {
                return Some(Mode::Photo { fbid: id });
            }
            set.map(|sid| Mode::Set {
                set_id: Some(sid),
                post_path: None,
                first_photo_id: None,
                detect_jump: true,
            })
        }
        ["media", "set"] => set.map(|sid| Mode::Set {
            set_id: Some(sid),
            post_path: None,
            first_photo_id: None,
            detect_jump: true,
        }),
        ["permalink.php"] => {
            let pcb = qparam(url, "story_fbid");
            pcb.map(|id| Mode::Set {
                set_id: Some(format!("pcb.{id}")),
                post_path: None,
                first_photo_id: None,
                detect_jump: false,
            })
        }
        ["events", _, ..] => qparam(url, "post_id").map(|id| Mode::Set {
            set_id: Some(format!("pcb.{id}")),
            post_path: None,
            first_photo_id: None,
            detect_jump: false,
        }),
        ["groups", _group, "permalink", id] | ["groups", _group, "posts", id] => {
            Some(Mode::Set {
                set_id: Some(format!("pcb.{id}")),
                post_path: None,
                first_photo_id: None,
                detect_jump: false,
            })
        }
        [_user, "photos", _album, fbid_seg] => Some(Mode::Photo {
            fbid: (*fbid_seg).to_string(),
        }),
        [user, "posts", id] if !is_reserved_top(user) => Some(Mode::Set {
            set_id: None,
            post_path: Some(format!("{user}/posts/{id}")),
            first_photo_id: None,
            detect_jump: false,
        }),
        [user, "videos"] if !is_reserved_top(user) => Some(Mode::Videos {
            user: (*user).to_string(),
        }),
        [user, "videos", _slug, id] if !is_reserved_top(user) => Some(Mode::Video {
            id: (*id).to_string(),
        }),
        [user, "videos", id] if !is_reserved_top(user) => Some(Mode::Video {
            id: (*id).to_string(),
        }),
        [user, "reels"] if !is_reserved_top(user) => Some(Mode::Reels {
            user: (*user).to_string(),
        }),
        [user, "reels", id] if !is_reserved_top(user) => Some(Mode::Reel {
            id: (*id).to_string(),
        }),
        [user, "video", id] if !is_reserved_top(user) => Some(Mode::Video {
            id: (*id).to_string(),
        }),
        [user, "stories", rest @ ..] if !is_reserved_top(user) => {
            let id = rest.first().copied().unwrap_or("").to_string();
            let mut path = format!("{user}/stories");
            if !rest.is_empty() {
                path.push('/');
                path.push_str(&rest.join("/"));
            }
            if id.is_empty() {
                Some(Mode::Stories {
                    user: (*user).to_string(),
                })
            } else {
                Some(Mode::Story { id, path })
            }
        }
        [user, "highlights", ..] if !is_reserved_top(user) => Some(Mode::Highlights {
            user: (*user).to_string(),
        }),
        [user, "info"] if !is_reserved_top(user) => Some(Mode::Info {
            user: (*user).to_string(),
        }),
        [user, "avatar"] if !is_reserved_top(user) => Some(Mode::Avatar {
            user: (*user).to_string(),
        }),
        [user, "photos"] | [user, "photos_by"] if !is_reserved_top(user) => {
            Some(Mode::Photos {
                user: (*user).to_string(),
            })
        }
        [user, "photos_albums"] if !is_reserved_top(user) => Some(Mode::Albums {
            user: (*user).to_string(),
            album_name: None,
        }),
        [user, "photos_albums", name] if !is_reserved_top(user) => Some(Mode::Albums {
            user: (*user).to_string(),
            album_name: Some((*name).to_string()),
        }),
        [user] if !is_reserved_top(user) => Some(Mode::User {
            user: (*user).to_string(),
        }),
        _ => None,
    }
}

fn decode_fb_text(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let quoted = format!("\"{raw}\"");
    if let Ok(Value::String(decoded)) = serde_json::from_str::<Value>(&quoted) {
        return unescape_html(&decoded);
    }
    unescape_html(&raw.replace("\\/", "/").replace("\\\"", "\""))
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    let pos = html.find(&marker)?;
    let rest = &html[pos..];
    let content_pos = rest.find("content=")?;
    let after = &rest[content_pos + 8..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(unescape_html(&after[..end]))
}

#[derive(Default)]
struct FbPhoto {
    id: String,
    set_id: String,
    username: String,
    user_id: String,
    caption: String,
    date: String,
    url: String,
    next_photo_id: String,
    followups_ids: Vec<String>,
}

fn parse_photo_page(html: &str, fallback_id: &str) -> FbPhoto {
    let mut id = between(html, "\"__isNode\":\"Photo\",\"id\":\"", "\"").to_string();
    if id.is_empty() {
        id = fallback_id.to_string();
    }
    let set_raw = between(
        html,
        "\"url\":\"https:\\/\\/www.facebook.com\\/photo\\/?fbid=",
        "\"",
    );
    let set_id = set_raw.rsplit("&set=").next().unwrap_or("").to_string();
    let username = decode_fb_text(between(
        html,
        "\"owner\":{\"__typename\":\"User\",\"name\":\"",
        "\"",
    ));
    let mut user_id = between(
        html,
        "\"owner\":{\"__typename\":\"User\",\"id\":\"",
        "\"",
    )
    .to_string();
    if user_id.starts_with("pfbid") {
        let new_id = between(html, "\\\"content_owner_id_new\\\":\\\"", "\\\"");
        if !new_id.is_empty() {
            user_id = new_id.to_string();
        }
    }
    let cap_block = between(html, "\"message\":{\"delight_ranges\"", "\"},\"message_preferred_body\"");
    let caption = decode_fb_text(cap_block.rsplit("],\"text\":\"").next().unwrap_or(""));
    let mut date = between(html, "\\\"publish_time\\\":", ",").to_string();
    if date.is_empty() {
        date = between(html, "\"created_time\":", ",").to_string();
    }
    let mut url = decode_fb_text(between(html, ",\"image\":{\"uri\":\"", "\""));
    if url.is_empty() {
        url = og_value(html, "og:image").unwrap_or_default();
    }
    let next_photo_id = between(
        html,
        "\"nextMediaAfterNodeId\":{\"__typename\":\"Photo\",\"id\":\"",
        "\"",
    )
    .to_string();

    let mut followups_ids = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("{\"node\":{\"id\"") {
        let after = &rest[pos + "{\"node\":{\"id\"".len()..];
        let Some(end) = after.find("\"cursor\":null}") else {
            break;
        };
        let chunk = &after[..end];
        if chunk.contains("\"is_author_original_poster\":true") {
            let cid = between(chunk, "{\"__typename\":\"Photo\",\"id\":\"", "\"");
            if !cid.is_empty() && !followups_ids.contains(&cid.to_string()) {
                followups_ids.push(cid.to_string());
            }
        }
        rest = &after[end..];
    }

    FbPhoto {
        id,
        set_id,
        username,
        user_id,
        caption,
        date,
        url,
        next_photo_id,
        followups_ids,
    }
}

#[derive(Default)]
struct FbSet {
    set_id: String,
    username: String,
    user_id: String,
    title: String,
    first_photo_id: String,
}

fn parse_set_page(html: &str) -> FbSet {
    let mut set_id = between(html, "\"mediaSetToken\":\"", "\"").to_string();
    if set_id.is_empty() {
        set_id = between(html, "\"mediasetToken\":\"", "\"").to_string();
    }
    let mut username = decode_fb_text(between(
        html,
        "\"user\":{\"__isProfile\":\"User\",\"name\":\"",
        "\",\"",
    ));
    if username.is_empty() {
        username = decode_fb_text(between(
            html,
            "\"actors\":[{\"__typename\":\"User\",\"name\":\"",
            "\",\"",
        ));
    }
    let mut user_id = between(html, "\"owner\":{\"__typename\":\"User\",\"id\":\"", "\"").to_string();
    if user_id.starts_with("pfbid") {
        let alt = between(html, "\"actors\":[{\"__typename\":\"User\",\"id\":\"", "\"");
        if !alt.is_empty() {
            user_id = alt.to_string();
        } else {
            let uid = between(html, "\"userID\":\"", "\"");
            if !uid.is_empty() {
                user_id = uid.to_string();
            } else if let Some(mid) = set_id.split('.').nth(1) {
                user_id = mid.to_string();
            }
        }
    }
    let title = decode_fb_text(between(html, "\"title\":{\"text\":\"", "\""));
    let first_block = between(
        html,
        "{\"__typename\":\"Photo\",\"__isMedia\":\"Photo\",\"",
        "\",\"creation_story\"",
    );
    let mut first_photo_id = first_block
        .rsplit("\"id\":\"")
        .next()
        .unwrap_or("")
        .to_string();
    if first_photo_id.is_empty() {
        first_photo_id = between(html, "{\"__typename\":\"Photo\",\"id\":\"", "\"").to_string();
    }
    FbSet {
        set_id,
        username,
        user_id,
        title,
        first_photo_id,
    }
}

fn photo_to_media_item(photo: &FbPhoto, set_title: &str, num: usize, fallback_referer: &str) -> Option<MediaItem> {
    if photo.url.is_empty() {
        return None;
    }
    let stem = photo
        .url
        .split('?')
        .next()
        .unwrap_or(&photo.url)
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| photo.id.clone());
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "facebook".into());
    fields.insert("id".into(), photo.id.clone());
    fields.insert("set_id".into(), photo.set_id.clone());
    fields.insert("username".into(), photo.username.clone());
    fields.insert("user".into(), photo.username.clone());
    fields.insert("user_id".into(), photo.user_id.clone());
    fields.insert("title".into(), set_title.to_string());
    fields.insert("caption".into(), photo.caption.clone());
    fields.insert("date".into(), photo.date.clone());
    fields.insert("num".into(), num.to_string());
    fields.insert("filename".into(), stem);
    fields.insert(
        "extension".into(),
        extension_from_url(&photo.url).unwrap_or_else(|| "jpg".into()),
    );
    Some(MediaItem {
        url: photo.url.clone(),
        fields,
        referer: Some(fallback_referer.to_string()),
    })
}

fn parse_video_streams(html: &str, fallback_id: &str) -> Option<(String, Option<String>, BTreeMap<String, String>)> {
    let vid_id = {
        let extracted = between(html, "\\\"video_id\\\":\\\"", "\\\"");
        if extracted.is_empty() { fallback_id } else { extracted }.to_string()
    };
    let user_id = between(html, "\"owner\":{\"__typename\":\"User\",\"id\":\"", "\"").to_string();
    let mut username = decode_fb_text(between(
        html,
        "\"actors\":[{\"__typename\":\"User\",\"name\":\"",
        "\",\"",
    ));
    if username.is_empty() && !user_id.is_empty() {
        let marker = format!("\"__typename\":\"User\",\"id\":\"{user_id}\",\"name\":\"");
        username = decode_fb_text(between(html, &marker, "\",\""));
    }
    let date = between(html, "\\\"publish_time\\\":", ",").to_string();

    let mpd = between(html, "\"permalink_url\"", "\\/Period>\\u003C\\/MPD>");
    let audio_block = between(mpd, "AudioChannelConfiguration", "BaseURL>\\u003C");
    let audio_url = {
        let u = decode_fb_text(between(audio_block, "BaseURL>", "\\u003C\\/"));
        if u.is_empty() { None } else { Some(u) }
    };

    let mut best_res: u64 = 0;
    let mut best_url = String::new();
    let mut rest = mpd;
    while let Some(pos) = rest.find("FBQualityLabel=\\\"") {
        let after = &rest[pos + "FBQualityLabel=\\\"".len()..];
        let Some(end) = after.find("\\u003C\\/BaseURL>") else {
            break;
        };
        let chunk = &after[..end];
        if let Some((label, tail)) = chunk.split_once("\\\"") {
            if let Some((_, raw_url)) = tail.split_once("BaseURL>") {
                let res: u64 = label.trim_end_matches('p').parse().unwrap_or(0);
                let decoded = decode_fb_text(raw_url);
                if !decoded.is_empty() && (best_url.is_empty() || res >= best_res) {
                    best_res = res;
                    best_url = decoded;
                }
            }
        }
        rest = &after[end..];
    }

    if best_url.is_empty() {
        best_url = og_value(html, "og:video")
            .or_else(|| og_value(html, "og:image"))
            .unwrap_or_default();
    }
    if best_url.is_empty() {
        return None;
    }

    let stem = best_url
        .split('?')
        .next()
        .unwrap_or(&best_url)
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| vid_id.clone());

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "facebook".into());
    fields.insert("id".into(), vid_id);
    fields.insert("username".into(), username.clone());
    fields.insert("user".into(), username);
    fields.insert("user_id".into(), user_id);
    fields.insert("date".into(), date);
    fields.insert("title".into(), og_value(html, "og:title").unwrap_or_default());
    fields.insert("description".into(), og_value(html, "og:description").unwrap_or_default());
    fields.insert("filename".into(), stem);
    fields.insert(
        "extension".into(),
        extension_from_url(&best_url).unwrap_or_else(|| "mp4".into()),
    );
    Some((best_url, audio_url, fields))
}

fn parse_albums_page(html: &str, filter_name: Option<&str>) -> Vec<String> {
    let marker = "\"TimelineAppCollectionAlbumsRenderer\",\"collection\":{\"id\":\"";
    let Some(pos) = html.find(marker) else {
        return Vec::new();
    };
    let tail = &html[pos..];
    let items_json = between(tail, "},\"pageItems\":", "}}},");
    if items_json.is_empty() {
        return Vec::new();
    }
    let wrapped = format!("{items_json}}}}}");
    let Ok(val) = serde_json::from_str::<Value>(&wrapped) else {
        return Vec::new();
    };
    let Some(edges) = val.get("edges").and_then(Value::as_array) else {
        return Vec::new();
    };
    let target_name = filter_name.map(|n| n.to_ascii_lowercase());
    let mut queue = Vec::new();
    for edge in edges {
        let Some(node) = edge.get("node") else {
            continue;
        };
        let title = node
            .pointer("/title/text")
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Some(ref wanted) = target_name {
            if title.to_ascii_lowercase() != *wanted {
                continue;
            }
        }
        if let Some(u) = node.pointer("/node/url").and_then(Value::as_str) {
            queue.push(u.to_string());
        }
    }
    queue
}

fn extract_video_ids(html: &str) -> Vec<String> {
    let patterns = [
        r#"/videos/(?:[^/"?#]+/)?(\d{5,})"#,
        r#"/watch/\?v=(\d{5,})"#,
        r#"watch/\?v=(\d{5,})"#,
        r#""video_?[Ii]d"\s*:\s*"(\d+)"#,
        r#""videoId"\s*:\s*"(\d+)"#,
        r#"/video/(\d{5,})"#,
        r#"/reel/(\d{5,})"#,
    ];
    let decoded = html.replace("\\/", "/").replace("\\u002F", "/");
    let mut out: Vec<String> = Vec::new();
    for pattern in patterns {
        if let Ok(re) = regex::Regex::new(pattern) {
            for cap in re.captures_iter(&decoded) {
                let id = cap[1].to_string();
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
    }
    out
}

fn extract_reel_ids(html: &str) -> Vec<String> {
    let decoded = html.replace("\\/", "/").replace("\\u002F", "/");
    let mut out: Vec<String> = Vec::new();
    for pattern in [r#"/reels?/(\d{5,})"#, r#""reel_?[Ii]d"\s*:\s*"(\d+)"#] {
        if let Ok(re) = regex::Regex::new(pattern) {
            for cap in re.captures_iter(&decoded) {
                let id = cap[1].to_string();
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
    }
    out
}

fn extract_story_links(html: &str) -> Vec<String> {
    let decoded = html.replace("\\/", "/");
    let mut links: Vec<String> = Vec::new();
    let mut rest = decoded.as_str();
    while let Some(pos) = rest.find("/stories/") {
        let after = &rest[pos + "/stories/".len()..];
        let first: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_')
            .collect();
        if !first.is_empty() {
            // Canonical form is /stories/<vanity>/<story_id>/; when the
            // second segment is numeric, keep both segments.
            let tail = after[first.len()..].strip_prefix('/').unwrap_or("");
            let second: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
            let url = if !second.is_empty() && first.chars().all(|c| c.is_ascii_digit() || c.is_alphabetic()) {
                format!("{ROOT}/stories/{first}/{second}/")
            } else if first.chars().all(|c| c.is_ascii_digit()) {
                format!("{ROOT}/stories/{first}/")
            } else {
                String::new()
            };
            if !url.is_empty() && !links.contains(&url) {
                links.push(url);
            }
        }
        rest = after;
    }
    links
}

fn parse_profile_set_id(html: &str) -> String {
    let raw = between(html, "\"pageItems\"", "\"page_info\"");
    let set_part = between(raw, "set=", "\"");
    if let Some(sid) = set_part.split('&').next().filter(|s| !s.is_empty()) {
        return sid.to_string();
    }
    between(raw, "\\/photos\\/", "\\/").to_string()
}

fn parse_profile_avatar(html: &str, profile: &str) -> Option<(String, String)> {
    let data = between(html, "\",\"user\":{\"", "},\"viewer\":{");
    if !data.is_empty() {
        if let Ok(user) = serde_json::from_str::<Value>(&format!("{{\"{data}}}")) {
            let username = between(html, "\"userVanity\":\"", "\"");
            let uname = if username.is_empty() { profile } else { username }.to_string();
            if let Some(page_url) = user.pointer("/profilePhoto/url").and_then(Value::as_str) {
                return Some((format!("page:{page_url}"), uname));
            }
            for key in ["profilePicLarge", "profilePicMedium", "profilePicSmall"] {
                if let Some(uri) = user.pointer(&format!("/{key}/uri")).and_then(Value::as_str) {
                    return Some((uri.to_string(), uname));
                }
            }
        }
    }
    None
}

fn after_segment<'a>(text: &'a str, marker: &str) -> &'a str {
    match text.find(marker) {
        Some(pos) => &text[pos + marker.len()..],
        None => "",
    }
}

fn rand_u64() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let mut x = nanos ^ ((std::process::id() as u64) << 32) ^ 0xa076_1d64_78bd_642f;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    x
}

fn rand_alnum(len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut state = rand_u64();
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ALPHABET[(state % 36) as usize] as char
        })
        .collect()
}

fn random_lsd() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut state = rand_u64();
    (0..22)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ALPHABET[(state % 64) as usize] as char
        })
        .collect()
}

fn jazoest_for_lsd(lsd: &str) -> String {
    format!("2{}", lsd.bytes().map(u64::from).sum::<u64>())
}

struct CometSession {
    dtsg: String,
    lsd: String,
    jazoest: String,
    spin_r: String,
    spin_b: String,
    spin_t: String,
    hsi: String,
    hs: String,
    user: String,
    content_doc: String,
    nav_doc: String,
}

fn preloader_doc_id(html: &str, query_name: &str) -> Option<String> {
    let marker = format!("{query_name}RelayPreloader");
    let rest = after_segment(html, &marker);
    let doc = between(rest, "\"queryID\":\"", "\"");
    if doc.is_empty() {
        None
    } else {
        Some(doc.to_string())
    }
}

fn comet_token(html: &str, begin: &str) -> String {
    between(after_segment(html, begin), "\"token\":\"", "\"").to_string()
}

fn window_slice(text: &str, start: usize, max_chars: usize) -> &str {
    let rest = text.get(start..).unwrap_or("");
    match rest.char_indices().nth(max_chars) {
        Some((idx, _)) => rest.get(..idx).unwrap_or(""),
        None => rest,
    }
}

fn quoted_user_id_after(segment: &str) -> Option<String> {
    for marker in ["\"userID\":\"", "\\\"userID\\\":\\\""] {
        let raw = between(segment, marker, "\"");
        let digits: String = raw.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && digits.len() == raw.len() {
            return Some(digits);
        }
        // Escaped form ends at the escaped quote, not a bare one.
        if marker.contains('\\') {
            let esc = between(segment, marker, "\\\"");
            let digits: String = esc.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && digits.len() == esc.len() {
                return Some(digits);
            }
        }
    }
    None
}

fn user_id_for_vanity(html: &str, vanity: &str) -> Option<String> {
    if vanity.is_empty() {
        return None;
    }
    let markers = [
        format!("\"userVanity\":\"{vanity}\""),
        format!("\\\"userVanity\\\":\\\"{vanity}\\\""),
    ];
    for marker in &markers {
        let mut search_from = 0usize;
        while let Some(rel) = html.get(search_from..).and_then(|s| s.find(marker.as_str())) {
            let pos = search_from + rel + marker.len();
            if let Some(id) = quoted_user_id_after(window_slice(html, pos, 300)) {
                return Some(id);
            }
            search_from = pos;
        }
    }
    // Reverse order: `"userID":"<id>"` shortly after the vanity string.
    let mut search_from = 0usize;
    while let Some(rel) = html.get(search_from..).and_then(|s| s.find(vanity)) {
        let pos = search_from + rel + vanity.len();
        if let Some(id) = quoted_user_id_after(window_slice(html, pos, 300)) {
            return Some(id);
        }
        search_from = pos;
    }
    None
}

fn user_id_from_html(html: &str) -> Option<String> {
    if let Some(url) = og_value(html, "al:android:url") {
        if let Some(id) = url.strip_prefix("fb://profile/") {
            let digits: String = id.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                return Some(digits);
            }
        }
    }
    let raw = between(html, "fb://profile/", "\"");
    let digits: String = raw.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        return Some(digits);
    }
    // Logged-in profile SSR carries the owner as
    // `"userVanity":"<vanity>","userID":"<id>"` (no fb://profile/ link).
    for marker in ["\"userVanity\":\"", "\\\"userVanity\\\":\\\""] {
        let mut search_from = 0usize;
        while let Some(rel) = html.get(search_from..).and_then(|s| s.find(marker)) {
            let pos = search_from + rel + marker.len();
            if let Some(id) = quoted_user_id_after(window_slice(html, pos, 300)) {
                return Some(id);
            }
            search_from = pos;
        }
    }
    None
}

async fn resolve_user_id(ctx: &Ctx<'_>, user: &str) -> Result<String> {
    if !user.is_empty() && user.chars().all(|c| c.is_ascii_digit()) {
        return Ok(user.to_string());
    }
    let html = ctx
        .client
        .get_text(&format!("{ROOT}/{user}"), &fb_headers())
        .await?;
    user_id_for_vanity(&html, user)
        .or_else(|| user_id_from_html(&html))
        .ok_or_else(|| anyhow!("facebook: unable to resolve user id for {user}"))
}

async fn harvest_comet(ctx: &Ctx<'_>, userid: &str) -> Result<CometSession> {
    let html = ctx
        .client
        .get_text(&format!("{ROOT}/stories/{userid}"), &fb_headers())
        .await?;
    let dtsg = comet_token(&html, "\"DTSGInitialData\"");
    if dtsg.is_empty() {
        anyhow::bail!(
            "facebook stories require logged-in cookies (Comet session tokens missing; use --cookies-from-browser firefox)"
        );
    }
    let spin_r = between(&html, "\"__spin_r\":", ",").trim().to_string();
    let spin_b = between(&html, "\"__spin_b\":\"", "\"").to_string();
    let spin_t = between(&html, "\"__spin_t\":", ",").trim().to_string();
    let jpos_segment = after_segment(&html, "jazoest=");
    let hsi = between(jpos_segment, "\"e\":\"", "\"").to_string();
    let hs = between(&html, "\"haste_session\":\"", "\"").to_string();
    let user = between(&html, "__user=", "&").trim().to_string();
    let content_doc = preloader_doc_id(&html, "StoriesSuspenseContentPaneRootWithEntryPointQuery")
        .unwrap_or_else(|| "30209338898664350".to_string());
    let nav_doc = preloader_doc_id(&html, "StoriesSuspenseNavigationPaneRootWithEntryPointQuery")
        .unwrap_or_else(|| "35427622226884977".to_string());
    let lsd = random_lsd();
    let jazoest = jazoest_for_lsd(&lsd);
    Ok(CometSession {
        dtsg,
        lsd,
        jazoest,
        spin_r,
        spin_b,
        spin_t,
        hsi,
        hs,
        user,
        content_doc,
        nav_doc,
    })
}

fn story_provider_vars() -> Vec<(&'static str, Value)> {
    vec![
        ("StoriesShareAsPostEnabled", Value::Bool(true)),
        ("StoriesCometLWRShouldSkipViewerReactionData", Value::Bool(false)),
        ("StoriesShouldIncludeFbNotes", Value::Bool(false)),
        ("StoriesProfessionalCard3DEnabled", Value::Bool(false)),
        ("StoriesThreeDotsMenuEntryPoint_enable_entrypoint_qe", Value::Bool(false)),
        ("CometStatusEnabled", Value::Bool(false)),
        ("StoriesShouldEnablePhotosensitiveContentWarning", Value::Bool(false)),
        ("ShouldEnableBakedInTextStories", Value::Bool(false)),
        ("StoriesUAFStoryPrivacyRuleConsumption", Value::Bool(false)),
        ("StoriesEnableLinkStickers", Value::Bool(false)),
        ("StoriesMultiOptionPollSticker_enable_multi_option_poll_qe", Value::Bool(false)),
        ("StoriesCountdownSticker_enable_countdown_interactivity_qe", Value::Bool(false)),
        ("StoriesSliderPollSticker_enable_slider_poll_qe", Value::Bool(false)),
        ("StoriesThreeDotsMenuRelay3D_enable_relay3d_qe", Value::Bool(false)),
        ("CometAudioLanguageUtils_comet_translations_revamp_preferred_languages_gk", Value::Bool(false)),
        ("StoriesViewerSheetIncludeInstagramViewers", Value::Bool(false)),
        ("CometUFICommentAutoTranslationType", Value::String("AUTO_TRANSLATE".to_string())),
        ("IsWorkUser", Value::Bool(false)),
        ("CometUFICommentAvatarStickerAnimatedImage", Value::Bool(false)),
        ("CometUFICommentActionLinksRewriteEnabled", Value::Bool(false)),
        ("CometUFICommentActionLinkStableIDs", Value::Bool(false)),
        ("ShowWorkplaceAgentAttribution", Value::Bool(false)),
        ("StoriesLWRVariant", Value::String("www_new_reactions".to_string())),
        ("StoriesEnableViewerRowOverflowMenu", Value::Bool(false)),
        ("StoriesEnableViewerHeaderEditPrivacy", Value::Bool(false)),
    ]
}

fn content_variables(bucket: &str, archive: bool) -> Value {
    let mut map = serde_json::Map::new();
    let base = [
        ("blur", serde_json::json!(10)),
        ("bucketID", serde_json::json!(bucket)),
        ("feedbackSource", serde_json::json!(65)),
        ("feedLocation", serde_json::json!("COMET_MEDIA_VIEWER")),
        ("focusCommentID", Value::Null),
        ("initialBucketID", serde_json::json!(bucket)),
        ("initialLoad", Value::Bool(true)),
        ("isFbNotesIncluded", Value::Bool(true)),
        ("isStoriesArchive", Value::Bool(archive)),
        ("scale", serde_json::json!(1)),
        ("shouldDeferLoad", Value::Bool(false)),
        ("shouldEnableArmadilloStoryReply", Value::Bool(true)),
        ("shouldEnableLiveInStories", Value::Bool(true)),
        ("useDefaultActor", Value::Bool(false)),
    ];
    for (key, value) in base {
        map.insert(key.to_string(), value);
    }
    for (name, value) in story_provider_vars() {
        map.insert(format!("__relay_internal__pv__{name}relayprovider"), value);
    }
    Value::Object(map)
}

fn nav_variables(userid: &str) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("bucketsCount".to_string(), serde_json::json!(9));
    map.insert("extendedViewerInitialBucketID".to_string(), serde_json::json!(userid));
    map.insert("includeInitialBucket".to_string(), Value::Bool(true));
    map.insert("isFbNotesIncluded".to_string(), Value::Bool(true));
    map.insert("pinnedIDs".to_string(), serde_json::json!([userid]));
    map.insert("scale".to_string(), serde_json::json!(1));
    map.insert("storiesTrayType".to_string(), serde_json::json!("TOP_OF_FEED_TRAY"));
    map.insert("useDefaultActor".to_string(), Value::Bool(false));
    Value::Object(map)
}

fn tiles_variables(userid: &str, cursor: Option<&str>) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("count".to_string(), serde_json::json!(10));
    map.insert(
        "cursor".to_string(),
        cursor.map_or(Value::Null, |c| serde_json::json!(c)),
    );
    map.insert("previousProfileId".to_string(), Value::Null);
    map.insert("renderLocation".to_string(), Value::Null);
    map.insert("scale".to_string(), serde_json::json!(1));
    map.insert("id".to_string(), serde_json::json!(userid));
    map.insert(
        "__relay_internal__pv__ProfileCometFeaturedHighlightsPortraitAspectRatioGKrelayprovider"
            .to_string(),
        Value::Bool(true),
    );
    Value::Object(map)
}

fn highlight_container_ids(payloads: &[Value]) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if map.get("__typename").and_then(Value::as_str)
                    == Some("StoryHighlightContainer")
                {
                    let id = value_string(map.get("id"));
                    if !id.is_empty() && !out.contains(&id) {
                        out.push(id);
                    }
                    return;
                }
                for child in map.values() {
                    walk(child, out);
                }
            }
            Value::Array(list) => {
                for child in list {
                    walk(child, out);
                }
            }
            _ => {}
        }
    }
    let mut ids = Vec::new();
    for payload in payloads {
        walk(payload, &mut ids);
    }
    ids
}

fn tiles_page_info(payloads: &[Value]) -> Option<(bool, String)> {
    fn walk(value: &Value) -> Option<(bool, String)> {
        match value {
            Value::Object(map) => {
                if let Some(conn) = map
                    .get("profile_tile_sections")
                    .and_then(Value::as_object)
                {
                    if let Some(info) = conn.get("page_info").and_then(Value::as_object) {
                        return Some((
                            info.get("has_next_page")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            info.get("end_cursor")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        ));
                    }
                }
                for child in map.values() {
                    if let Some(found) = walk(child) {
                        return Some(found);
                    }
                }
                None
            }
            Value::Array(list) => {
                for child in list {
                    if let Some(found) = walk(child) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }
    payloads.iter().find_map(walk)
}

fn featured_view_id(payloads: &[Value]) -> Option<String> {
    fn walk(value: &Value) -> Option<String> {
        match value {
            Value::Object(map) => {
                if map.contains_key("all_featured_highlights")
                    && map.contains_key("profile_tile_items")
                {
                    let id = value_string(map.get("id"));
                    if !id.is_empty() {
                        return Some(id);
                    }
                }
                for child in map.values() {
                    if let Some(found) = walk(child) {
                        return Some(found);
                    }
                }
                None
            }
            Value::Array(list) => {
                for child in list {
                    if let Some(found) = walk(child) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }
    payloads.iter().find_map(walk)
}

fn tile_items_page_info(payloads: &[Value]) -> Option<(bool, String)> {
    fn walk(value: &Value) -> Option<(bool, String)> {
        match value {
            Value::Object(map) => {
                if let Some(conn) = map
                    .get("profile_tile_items")
                    .and_then(Value::as_object)
                {
                    if let Some(info) = conn.get("page_info").and_then(Value::as_object) {
                        return Some((
                            info.get("has_next_page")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            info.get("end_cursor")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        ));
                    }
                }
                for child in map.values() {
                    if let Some(found) = walk(child) {
                        return Some(found);
                    }
                }
                None
            }
            Value::Array(list) => {
                for child in list {
                    if let Some(found) = walk(child) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }
    payloads.iter().find_map(walk)
}

fn featured_pagination_variables(view_id: &str, cursor: &str) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("count".to_string(), serde_json::json!(9));
    map.insert("cursor".to_string(), serde_json::json!(cursor));
    map.insert("scale".to_string(), serde_json::json!(1));
    map.insert("id".to_string(), serde_json::json!(view_id));
    map.insert(
        "__relay_internal__pv__ProfileCometFeaturedHighlightsPortraitAspectRatioGKrelayprovider"
            .to_string(),
        Value::Bool(true),
    );
    Value::Object(map)
}

async fn graphql_query(
    ctx: &Ctx<'_>,
    session: &mut CometSession,
    friendly: &str,
    doc_id: &str,
    variables: &Value,
    referer: &str,
) -> Result<Vec<Value>> {
    let variables_text = variables.to_string();
    let mut last_body = String::new();
    for _ in 0..3 {
        let spin_s = format!("{}:{}:{}", rand_alnum(6), rand_alnum(6), rand_alnum(6));
        let form: Vec<(String, String)> = vec![
            ("av".into(), session.user.clone()),
            ("__aaid".into(), "0".into()),
            ("__user".into(), session.user.clone()),
            ("__a".into(), "1".into()),
            ("__req".into(), "1s".into()),
            ("__hs".into(), session.hs.clone()),
            ("dpr".into(), "1".into()),
            ("__ccg".into(), "GOOD".into()),
            ("__rev".into(), session.spin_r.clone()),
            ("__s".into(), spin_s),
            ("__hsi".into(), session.hsi.clone()),
            ("__comet_req".into(), "15".into()),
            ("__crn".into(), "comet.fbweb.CometStoriesSuspenseViewerRoute".into()),
            ("__jssesw".into(), "1".into()),
            ("jazoest".into(), session.jazoest.clone()),
            ("lsd".into(), session.lsd.clone()),
            ("fb_dtsg".into(), session.dtsg.clone()),
            ("__spin_r".into(), session.spin_r.clone()),
            ("__spin_b".into(), session.spin_b.clone()),
            ("__spin_t".into(), session.spin_t.clone()),
            ("fb_api_caller_class".into(), "RelayModern".into()),
            ("fb_api_req_friendly_name".into(), friendly.to_string()),
            ("variables".into(), variables_text.clone()),
            ("server_timestamps".into(), "true".into()),
            ("doc_id".into(), doc_id.to_string()),
        ];
        let form_refs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let headers: Vec<(&str, &str)> = vec![
            ("X-FB-Friendly-Name", friendly),
            ("x-fb-lsd", session.lsd.as_str()),
            ("Origin", ROOT),
            ("Referer", referer),
            ("x-asbd-id", "129477"),
            ("Sec-Fetch-Dest", "empty"),
            ("Sec-Fetch-Mode", "cors"),
            ("Sec-Fetch-Site", "same-origin"),
            ("Accept-Language", "en-US,en;q=0.9"),
        ];
        let body_bytes = ctx
            .client
            .post_form(&format!("{ROOT}/api/graphql/"), &form_refs, &headers)
            .await?;
        last_body = String::from_utf8_lossy(&body_bytes).into_owned();
        let mut payloads: Vec<Value> = Vec::new();
        for raw_line in last_body.lines() {
            let line = raw_line.trim().strip_prefix("for (;;);").unwrap_or(raw_line.trim());
            if line.is_empty() {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                payloads.push(value);
            }
        }
        if payloads.iter().any(|p| p.get("data").is_some()) {
            return Ok(payloads);
        }
        match payloads
            .iter()
            .find_map(|p| p.get("dtsgToken").and_then(Value::as_str))
        {
            Some(token) if !token.is_empty() && token != session.dtsg => {
                session.dtsg = token.to_string();
            }
            _ => break,
        }
    }
    let snippet: String = last_body.chars().take(300).collect();
    anyhow::bail!("facebook graphql {friendly} failed: {snippet}")
}

fn value_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

fn collect_story_nodes(value: &Value, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            for key in ["unified_stories_with_notes", "unified_stories"] {
                if let Some(edges) = map.get(key).and_then(|v| v.pointer("/edges")).and_then(Value::as_array) {
                    for edge in edges {
                        if let Some(node) = edge.get("node") {
                            out.push(node.clone());
                        }
                    }
                }
            }
            for child in map.values() {
                collect_story_nodes(child, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                collect_story_nodes(child, out);
            }
        }
        _ => {}
    }
}

fn find_url_by_keys(value: &Value, keys: &[&str]) -> Option<String> {
    match value {
        Value::Object(map) => {
            for key in keys {
                if let Some(text) = map.get(*key).and_then(Value::as_str) {
                    if text.starts_with("http") {
                        return Some(text.to_string());
                    }
                }
            }
            for child in map.values() {
                if let Some(found) = find_url_by_keys(child, keys) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(list) => list.iter().find_map(|child| find_url_by_keys(child, keys)),
        _ => None,
    }
}

fn find_mp4_url(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if text.starts_with("http") && text.contains(".mp4") => Some(text.clone()),
        Value::Object(map) => map.values().find_map(find_mp4_url),
        Value::Array(list) => list.iter().find_map(find_mp4_url),
        _ => None,
    }
}

fn find_audio_url(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if key.to_ascii_lowercase().contains("audio") {
                    if let Some(text) = child.as_str() {
                        if text.starts_with("http") {
                            return Some(text.to_string());
                        }
                    }
                    if let Some(found) = find_mp4_url(child) {
                        return Some(found);
                    }
                }
            }
            map.values().find_map(find_audio_url)
        }
        Value::Array(list) => list.iter().find_map(find_audio_url),
        _ => None,
    }
}

fn collect_media(value: &Value, out: &mut Vec<(String, &'static str, bool)>) {
    match value {
        Value::Object(map) => {
            match map.get("__typename").and_then(Value::as_str) {
                Some("Photo") => {
                    let uri = map
                        .get("image")
                        .and_then(|i| i.pointer("/uri"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| map.get("photo_image").and_then(|i| i.pointer("/uri")).and_then(Value::as_str).map(str::to_string))
                        .or_else(|| find_url_by_keys(value, &["uri"]));
                    if let Some(uri) = uri {
                        out.push((uri, "photo", false));
                    }
                }
                Some("Video") => {
                    let video_url = find_url_by_keys(
                        value,
                        &[
                            "playable_url",
                            "browser_native_hd_url",
                            "browser_native_sd_url",
                            "hd_src_no_ratelimit",
                            "sd_src_no_ratelimit",
                            "hd_src",
                            "sd_src",
                            "src",
                            "url",
                        ],
                    )
                    .or_else(|| find_mp4_url(value));
                    if let Some(url) = video_url {
                        out.push((url.clone(), "video", false));
                        if let Some(audio) = find_audio_url(value) {
                            if audio != url {
                                out.push((audio, "audio", true));
                            }
                        }
                    }
                }
                _ => {}
            }
            for child in map.values() {
                collect_media(child, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                collect_media(child, out);
            }
        }
        _ => {}
    }
}

fn story_media_items(
    payloads: &[Value],
    bucket_id: &str,
    owner_id: &str,
    owner_name: &str,
    title: &str,
) -> Vec<MediaItem> {
    let mut nodes: Vec<Value> = Vec::new();
    for payload in payloads {
        collect_story_nodes(payload, &mut nodes);
    }
    let mut items = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut num = 0usize;
    for node in &nodes {
        let story_id = value_string(node.get("id"));
        let post_id = value_string(node.get("post_id"));
        let item_id = if post_id.is_empty() {
            story_id.clone()
        } else {
            post_id.clone()
        };
        let caption = decode_fb_text(node.pointer("/message/text").and_then(Value::as_str).unwrap_or(""));
        let date = value_string(node.get("creation_time"));
        let referer = node
            .get("url")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("{ROOT}/stories/{bucket_id}/"));
        let mut media: Vec<(String, &'static str, bool)> = Vec::new();
        if let Some(attachments) = node.get("attachments") {
            collect_media(attachments, &mut media);
        }
        for (media_url, kind, is_audio) in media {
            if !seen_urls.insert(media_url.clone()) {
                continue;
            }
            num += 1;
            let stem = media_url
                .split('?')
                .next()
                .unwrap_or(&media_url)
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| item_id.clone());
            let extension = if is_audio {
                "m4a".to_string()
            } else {
                extension_from_url(&media_url).unwrap_or_else(|| {
                    if kind == "video" {
                        "mp4".to_string()
                    } else {
                        "jpg".to_string()
                    }
                })
            };
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "facebook".into());
            fields.insert("id".into(), item_id.clone());
            fields.insert("story_id".into(), story_id.clone());
            fields.insert("bucket_id".into(), bucket_id.to_string());
            fields.insert("username".into(), owner_name.to_string());
            fields.insert("user".into(), owner_name.to_string());
            fields.insert("user_id".into(), owner_id.to_string());
            fields.insert("title".into(), title.to_string());
            fields.insert("caption".into(), caption.clone());
            fields.insert("date".into(), date.clone());
            fields.insert("num".into(), num.to_string());
            fields.insert("filename".into(), stem);
            fields.insert("extension".into(), extension);
            items.push(MediaItem {
                url: media_url,
                fields,
                referer: Some(referer.clone()),
            });
        }
    }
    items
}

fn nav_buckets(payloads: &[Value]) -> Vec<(String, String, String)> {
    fn walk(value: &Value, out: &mut Vec<(String, String, String)>) {
        match value {
            Value::Object(map) => {
                if map.contains_key("__isStoryBucket") {
                    let bucket_id = value_string(map.get("id"));
                    let owner = map.get("story_bucket_owner");
                    let owner_id = value_string(owner.and_then(|o| o.get("id")));
                    let owner_name = value_string(owner.and_then(|o| o.get("name")));
                    if !bucket_id.is_empty() {
                        out.push((bucket_id, owner_id, owner_name));
                    }
                }
                for child in map.values() {
                    walk(child, out);
                }
            }
            Value::Array(list) => {
                for child in list {
                    walk(child, out);
                }
            }
            _ => {}
        }
    }
    let mut raw: Vec<(String, String, String)> = Vec::new();
    for payload in payloads {
        walk(payload, &mut raw);
    }
    let mut seen: HashSet<String> = HashSet::new();
    raw.into_iter()
        .filter(|(bucket, _, _)| seen.insert(bucket.clone()))
        .collect()
}

async fn graphql_bucket_items(
    ctx: &Ctx<'_>,
    session: &mut CometSession,
    bucket: &str,
    archive: bool,
    owner_id: &str,
    owner_name: &str,
    title: &str,
) -> Result<Vec<MediaItem>> {
    let variables = content_variables(bucket, archive);
    let referer = format!("{ROOT}/stories/{bucket}");
    let friendly = "StoriesSuspenseContentPaneRootWithEntryPointQuery";
    let doc_id = session.content_doc.clone();
    let payloads = graphql_query(ctx, session, friendly, &doc_id, &variables, &referer).await?;
    Ok(story_media_items(&payloads, bucket, owner_id, owner_name, title))
}

async fn graphql_story_items(
    ctx: &Ctx<'_>,
    userid: &str,
    archive: bool,
) -> Result<Vec<MediaItem>> {
    graphql_story_items_titled(ctx, userid, archive, "Stories").await
}

fn profile_story_bucket_ids(html: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut search = html;
    while let Some(pos) = search.find("\"story_bucket\":{\"nodes\":[") {
        let after = &search[pos + "\"story_bucket\":{\"nodes\":[".len()..];
        let segment: String = after.chars().take(2000).collect();
        if let Some(id_pos) = segment.find("\"id\":\"") {
            let rest = &segment[id_pos + "\"id\":\"".len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && !ids.contains(&digits) {
                ids.push(digits);
            }
        }
        search = after;
    }
    ids
}

async fn graphql_story_items_titled(
    ctx: &Ctx<'_>,
    userid: &str,
    archive: bool,
    title: &str,
) -> Result<Vec<MediaItem>> {
    let mut session = harvest_comet(ctx, userid).await?;
    let mut bucket = userid.to_string();
    let mut owner_name = String::new();
    if !archive {
        if let Ok(profile_html) = ctx
            .client
            .get_text(&format!("{ROOT}/{userid}"), &fb_headers())
            .await
        {
            if let Some(profile_bucket) = profile_story_bucket_ids(&profile_html).into_iter().next() {
                bucket = profile_bucket;
            }
        }
    }
    if !archive && bucket == userid {
        let variables = nav_variables(userid);
        let referer = format!("{ROOT}/stories/{userid}");
        let friendly = "StoriesSuspenseNavigationPaneRootWithEntryPointQuery";
        let doc_id = session.nav_doc.clone();
        if let Ok(payloads) = graphql_query(ctx, &mut session, friendly, &doc_id, &variables, &referer).await {
            for (bid, oid, oname) in nav_buckets(&payloads) {
                if oid == userid {
                    bucket = bid;
                    owner_name = oname;
                    break;
                }
            }
        }
    }
    graphql_bucket_items(ctx, &mut session, &bucket, archive, userid, &owner_name, title).await
}

fn highlight_bucket_ids(html: &str) -> Vec<String> {
    let rest = after_segment(html, "\"highlight_units_section\":");
    if rest.is_empty() || rest.starts_with("null") {
        return Vec::new();
    }
    let segment: String = rest.chars().take(8000).collect();
    let mut ids: Vec<String> = Vec::new();
    for marker in ["\"bucket_id\":\"", "\"story_bucket_id\":\"", "\"highlight_id\":\""] {
        let mut search = segment.as_str();
        while let Some(pos) = search.find(marker) {
            let after = &search[pos + marker.len()..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && !ids.contains(&digits) {
                ids.push(digits);
            }
            search = after;
        }
    }
    ids
}

async fn extract_set_items(
    ctx: &Ctx<'_>,
    mut set_data: FbSet,
    detect_jump: bool,
    tx: &tokio::sync::mpsc::UnboundedSender<MediaItem>,
) -> Result<()> {
    if set_data.first_photo_id.is_empty() || set_data.set_id.is_empty() {
        return Ok(());
    }
    let followups_enabled = ctx
        .config
        .extractor_value("facebook", "author-followups")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut all_ids = vec![set_data.first_photo_id.clone()];
    let mut seen = HashSet::new();
    seen.insert(set_data.first_photo_id.clone());
    let mut idx = 0usize;

    while idx < all_ids.len() && idx < 5_000 {
        let pid = all_ids[idx].clone();
        let photo_url = format!("{ROOT}/photo/?fbid={pid}&set={}", set_data.set_id);
        let page = ctx.client.get_text(&photo_url, &fb_headers()).await?;
        if page.contains("{\"__dr\":\"CometErrorRoot.react\"}") {
            if idx == 0 {
                return Err(anyhow!(
                    "facebook blocked photo access (CometErrorRoot / login or rate limit; try --cookies-from-browser firefox)"
                ));
            }
            break;
        }
        let mut photo = parse_photo_page(&page, &pid);
        if photo.set_id.is_empty() {
            photo.set_id = set_data.set_id.clone();
        }
        if set_data.username.is_empty() {
            set_data.username = photo.username.clone();
        } else if photo.username.is_empty() {
            photo.username = set_data.username.clone();
        }
        if photo.user_id.is_empty() {
            photo.user_id = set_data.user_id.clone();
        }
        if followups_enabled {
            for fid in &photo.followups_ids {
                if seen.insert(fid.clone()) {
                    all_ids.push(fid.clone());
                }
            }
        }
        if let Some(item) = photo_to_media_item(&photo, &set_data.title, idx + 1, &photo_url) {
            if tx.send(item).is_err() {
                break;
            }
        }
        if !photo.next_photo_id.is_empty() && seen.insert(photo.next_photo_id.clone()) {
            let jump_detected = if detect_jump && !set_data.set_id.starts_with("pcb.") {
                match (photo.next_photo_id.parse::<u64>(), photo.id.parse::<u64>()) {
                    (Ok(next), Ok(curr)) => next > curr.saturating_add((idx as u64) * 120),
                    _ => false,
                }
            } else {
                false
            };
            if !jump_detected {
                all_ids.push(photo.next_photo_id.clone());
            }
        }
        idx += 1;
    }
    Ok(())
}

async fn extract_mode(
    ctx: &Ctx<'_>,
    url: &Url,
    tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
) -> Result<Vec<String>> {
    let mode = parse_mode(url).ok_or_else(|| anyhow!("unsupported facebook URL"))?;
    if matches!(mode, Mode::Share) {
        let (_, final_url) = ctx.client.get_text_final(url.as_str(), &fb_headers()).await?;
        if let Some(next_mode) = parse_mode(&final_url) {
            if !matches!(next_mode, Mode::Share) {
                return Box::pin(extract_mode(ctx, &final_url, tx)).await;
            }
        }
        return Ok(Vec::new());
    }
    let is_reel = matches!(mode, Mode::Reel { .. });
    match mode {
        Mode::Share => Ok(Vec::new()),
        Mode::Photo { fbid } => {
            let photo_url = format!("{ROOT}/photo/?fbid={fbid}&set=");
            let page = ctx.client.get_text(&photo_url, &fb_headers()).await?;
            let photo = parse_photo_page(&page, &fbid);
            let title = if !photo.set_id.is_empty() {
                let set_html = ctx
                    .client
                    .get_text(&format!("{ROOT}/media/set/?set={}", photo.set_id), &fb_headers())
                    .await
                    .unwrap_or_default();
                parse_set_page(&set_html).title
            } else {
                String::new()
            };
            if let Some(item) = photo_to_media_item(&photo, &title, 1, &photo_url) {
                let _ = tx.send(item);
            }
            Ok(Vec::new())
        }
        Mode::Set {
            mut set_id,
            post_path,
            first_photo_id,
            detect_jump,
        } => {
            let mut dj = detect_jump;
            let mut fallback_fbid = None;
            if let Some(path) = post_path {
                let post_html = ctx
                    .client
                    .get_text(&format!("{ROOT}/{path}"), &fb_headers())
                    .await?;
                let photo_block = between(&post_html, "\"__isMedia\":\"Photo\"", "\"target_group\"");
                let first_photo_url = between(photo_block, "\"url\":\"", ",");
                let sid = between(&post_html, "{\"mediaset_token\":\"", "\"");
                if !sid.is_empty() {
                    set_id = Some(sid.to_string());
                } else if let Some((_, after)) = first_photo_url.split_once("set=") {
                    if let Some(s) = after.split(['&', '"']).next().filter(|s| !s.is_empty()) {
                        set_id = Some(s.to_string());
                    }
                }
                if set_id.is_none() {
                    if let Some((_, pid)) = first_photo_url.split_once("fbid=") {
                        fallback_fbid = pid.split(['&', '"']).next().map(str::to_string);
                    }
                }
                dj = false;
            }
            if let Some(pid) = fallback_fbid {
                let photo_url = format!("{ROOT}/photo/?fbid={pid}&set=");
                let page = ctx.client.get_text(&photo_url, &fb_headers()).await?;
                let photo = parse_photo_page(&page, &pid);
                if let Some(item) = photo_to_media_item(&photo, "", 1, &photo_url) {
                    let _ = tx.send(item);
                }
                return Ok(Vec::new());
            }
            let sid = set_id.ok_or_else(|| anyhow!("missing facebook set id"))?;
            let set_html = ctx
                .client
                .get_text(&format!("{ROOT}/media/set/?set={sid}"), &fb_headers())
                .await?;
            let mut set_data = parse_set_page(&set_html);
            if set_data.set_id.is_empty() {
                set_data.set_id = sid;
            }
            if let Some(pid) = first_photo_id {
                set_data.first_photo_id = pid;
            }
            extract_set_items(ctx, set_data, dj, &tx).await?;
            Ok(Vec::new())
        }
        Mode::Video { id } | Mode::Reel { id } => {
            let video_url = if is_reel {
                format!("{ROOT}/reel/{id}/")
            } else {
                format!("{ROOT}/watch/?v={id}")
            };
            let html = ctx.client.get_text(&video_url, &fb_headers()).await?;
            let Some((best_url, audio_url, mut fields)) = parse_video_streams(&html, &id) else {
                return Ok(Vec::new());
            };
            fields.insert("num".into(), "1".into());
            let _ = tx.send(MediaItem {
                url: best_url,
                fields: fields.clone(),
                referer: Some(video_url.clone()),
            });
            if let Some(aurl) = audio_url {
                let mut af = fields;
                af.insert("extension".into(), "m4a".into());
                af.insert("num".into(), "2".into());
                let _ = tx.send(MediaItem {
                    url: aurl,
                    fields: af,
                    referer: Some(video_url),
                });
            }
            Ok(Vec::new())
        }
        Mode::Story { id, path } => {
            let path_parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            if path_parts.len() >= 3
                && path_parts[0] == "stories"
                && path_parts[1].chars().all(|c| c.is_ascii_digit())
            {
                let bucket = path_parts[1];
                let card = path_parts[2];
                if let Ok(mut session) = harvest_comet(ctx, bucket).await {
                    if let Ok(items) =
                        graphql_bucket_items(ctx, &mut session, bucket, false, "", "", "Stories").await
                    {
                        let filtered: Vec<MediaItem> = items
                            .into_iter()
                            .filter(|item| {
                                item.fields.get("id").map(String::as_str) == Some(card)
                                    || item.fields.get("story_id").map(String::as_str) == Some(card)
                                    || item.referer.as_deref().is_some_and(|r| r.contains(card))
                            })
                            .collect();
                        if !filtered.is_empty() {
                            for item in filtered {
                                let _ = tx.send(item);
                            }
                            return Ok(Vec::new());
                        }
                    }
                }
            }
            let page_url = format!("{ROOT}/{path}");
            let html = ctx.client.get_text(&page_url, &fb_headers()).await?;
            if let Some((best_url, audio_url, mut fields)) = parse_video_streams(&html, &id) {
                fields.insert("num".into(), "1".into());
                let _ = tx.send(MediaItem {
                    url: best_url,
                    fields: fields.clone(),
                    referer: Some(page_url.clone()),
                });
                if let Some(aurl) = audio_url {
                    let mut af = fields;
                    af.insert("extension".into(), "m4a".into());
                    af.insert("num".into(), "2".into());
                    let _ = tx.send(MediaItem {
                        url: aurl,
                        fields: af,
                        referer: Some(page_url),
                    });
                }
                return Ok(Vec::new());
            }
            let photo = parse_photo_page(&html, &id);
            if let Some(item) = photo_to_media_item(&photo, "Stories", 1, &page_url) {
                let _ = tx.send(item);
                return Ok(Vec::new());
            }
            if let Some(media_url) = og_value(&html, "og:image") {
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "facebook".into());
                fields.insert("id".into(), id.clone());
                fields.insert("title".into(), "Stories".into());
                fields.insert("num".into(), "1".into());
                fields.insert("filename".into(), id.clone());
                fields.insert(
                    "extension".into(),
                    extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
                );
                let _ = tx.send(MediaItem {
                    url: media_url,
                    fields,
                    referer: Some(page_url),
                });
            }
            Ok(Vec::new())
        }
        Mode::Stories { user } => {
            let userid = resolve_user_id(ctx, &user).await?;
            match graphql_story_items(ctx, &userid, false).await {
                Ok(items) => {
                    for item in items {
                        let _ = tx.send(item);
                    }
                    Ok(Vec::new())
                }
                Err(err) => {
                    eprintln!("warning: facebook story graphql failed for {user}: {err:#}");
                    let html = ctx
                        .client
                        .get_text(&format!("{ROOT}/{user}"), &fb_headers())
                        .await?;
                    Ok(extract_story_links(&html))
                }
            }
        }
        Mode::Highlights { user } => {
            let userid = resolve_user_id(ctx, &user).await?;
            let html = ctx
                .client
                .get_text(&format!("{ROOT}/{user}"), &fb_headers())
                .await?;
            let mut bucket_ids = highlight_bucket_ids(&html);
            let mut session = harvest_comet(ctx, &userid).await?;
            if bucket_ids.is_empty() {
                eprintln!("[facebook] {user}: no highlight buckets in profile HTML, trying tiles GraphQL");
                let tiles_doc =
                    preloader_doc_id(&html, "ProfileCometTilesFeedPaginationQuery")
                        .unwrap_or_else(|| "29653375030950225".to_string());
                let referer = format!("{ROOT}/{user}");
                let mut cursor: Option<String> = None;
                let mut featured_view: Option<String> = None;
                let mut items_cursor: Option<String> = None;
                let mut items_has_next = false;
                for _ in 0..10 {
                    let variables = tiles_variables(&userid, cursor.as_deref());
                    let payloads = match graphql_query(
                        ctx,
                        &mut session,
                        "ProfileCometTilesFeedPaginationQuery",
                        &tiles_doc,
                        &variables,
                        &referer,
                    )
                    .await
                    {
                        Ok(payloads) => payloads,
                        Err(err) => {
                            eprintln!("[facebook] {user}: tiles GraphQL failed ({err:#})");
                            break;
                        }
                    };
                    for id in highlight_container_ids(&payloads) {
                        if !bucket_ids.contains(&id) {
                            bucket_ids.push(id);
                        }
                    }
                    if featured_view.is_none() {
                        featured_view = featured_view_id(&payloads);
                    }
                    if items_cursor.is_none() {
                        if let Some((has_next, end_cursor)) =
                            tile_items_page_info(&payloads)
                        {
                            items_has_next = has_next;
                            items_cursor = Some(end_cursor);
                        }
                    }
                    match tiles_page_info(&payloads) {
                        Some((true, next))
                            if !next.is_empty()
                                && cursor.as_deref() != Some(next.as_str()) =>
                        {
                            cursor = Some(next);
                        }
                        _ => break,
                    }
                }
                if items_has_next {
                    if let (Some(view_id), Some(mut cursor)) =
                        (featured_view.clone(), items_cursor.clone())
                    {
                        let pag_doc = preloader_doc_id(
                            &html,
                            "ProfileCometFeaturedHighlightsViewPaginationQuery",
                        )
                        .unwrap_or_else(|| "28107877335503332".to_string());
                        for _ in 0..200 {
                            let variables =
                                featured_pagination_variables(&view_id, &cursor);
                            let payloads = match graphql_query(
                                ctx,
                                &mut session,
                                "ProfileCometFeaturedHighlightsViewPaginationQuery",
                                &pag_doc,
                                &variables,
                                &referer,
                            )
                            .await
                            {
                                Ok(payloads) => payloads,
                                Err(err) => {
                                    eprintln!("[facebook] {user}: featured highlights pagination failed ({err:#})");
                                    break;
                                }
                            };
                            for id in highlight_container_ids(&payloads) {
                                if !bucket_ids.contains(&id) {
                                    bucket_ids.push(id);
                                }
                            }
                            match tile_items_page_info(&payloads) {
                                Some((true, next))
                                    if !next.is_empty() && next != cursor =>
                                {
                                    cursor = next;
                                }
                                _ => break,
                            }
                        }
                    }
                }
            }
            if bucket_ids.is_empty() {
                eprintln!("[facebook] {user}: no highlight buckets from tiles GraphQL, trying stories tray GraphQL");
                let variables = nav_variables(&userid);
                let referer = format!("{ROOT}/stories/{userid}");
                let friendly = "StoriesSuspenseNavigationPaneRootWithEntryPointQuery";
                let doc_id = session.nav_doc.clone();
                match graphql_query(ctx, &mut session, friendly, &doc_id, &variables, &referer).await {
                    Ok(payloads) => {
                        bucket_ids = nav_buckets(&payloads)
                            .into_iter()
                            .filter(|(_, owner_id, _)| owner_id == &userid)
                            .map(|(bucket_id, _, _)| bucket_id)
                            .collect();
                    }
                    Err(err) => {
                        eprintln!("[facebook] {user}: stories tray GraphQL failed ({err:#})");
                    }
                }
            }
            if bucket_ids.is_empty() {
                eprintln!("warning: facebook highlights for {user}: no highlight buckets found for this session");
                return Ok(Vec::new());
            }
            for bucket in bucket_ids.iter() {
                match graphql_bucket_items(ctx, &mut session, bucket, true, &userid, &user, "Highlights").await {
                    Ok(items) => {
                        for item in items {
                            let _ = tx.send(item);
                        }
                    }
                    Err(err) => {
                        eprintln!("[facebook] {user}: highlight bucket {bucket} failed ({err:#})");
                    }
                }
            }
            Ok(Vec::new())
        }
        Mode::Info { user } => {
            let _ = ctx
                .client
                .get_text(&format!("{ROOT}/{user}"), &fb_headers())
                .await?;
            Ok(Vec::new())
        }
        Mode::Albums { user, album_name } => {
            let html = ctx
                .client
                .get_text(&format!("{ROOT}/{user}/photos_albums"), &fb_headers())
                .await?;
            Ok(parse_albums_page(&html, album_name.as_deref()))
        }
        Mode::Videos { user } => {
            let html = ctx
                .client
                .get_text(&format!("{ROOT}/{user}/videos"), &fb_headers())
                .await?;
            Ok(extract_video_ids(&html)
                .into_iter()
                .map(|id| format!("{ROOT}/watch/?v={id}"))
                .collect())
        }
        Mode::Reels { user } => {
            let html = ctx
                .client
                .get_text(&format!("{ROOT}/{user}/reels"), &fb_headers())
                .await?;
            let reel_ids = extract_reel_ids(&html);
            if !reel_ids.is_empty() {
                return Ok(reel_ids
                    .into_iter()
                    .map(|id| format!("{ROOT}/reel/{id}/"))
                    .collect());
            }
            Ok(extract_video_ids(&html)
                .into_iter()
                .map(|id| format!("{ROOT}/watch/?v={id}"))
                .collect())
        }
        Mode::Photos { user } | Mode::User { user } => {
            let html = ctx
                .client
                .get_text(&format!("{ROOT}/{user}/photos_by"), &fb_headers())
                .await?;
            if html.contains("\"props\":{\"title\":\"This content isn't available right now\"") {
                return Err(anyhow!(
                    "facebook content unavailable for {user} (may require logged-in cookies via --cookies-from-browser firefox)"
                ));
            }
            let queue = extract_story_links(&html);
            let sid = parse_profile_set_id(&html);
            if sid.is_empty() {
                return Ok(queue);
            }
            let set_html = ctx
                .client
                .get_text(&format!("{ROOT}/media/set/?set={sid}"), &fb_headers())
                .await?;
            let mut set_data = parse_set_page(&set_html);
            if set_data.set_id.is_empty() {
                set_data.set_id = sid;
            }
            extract_set_items(ctx, set_data, true, &tx).await?;
            Ok(queue)
        }
        Mode::Avatar { user } => {
            let html = ctx
                .client
                .get_text(&format!("{ROOT}/{user}"), &fb_headers())
                .await?;
            let Some((target, uname)) = parse_profile_avatar(&html, &user) else {
                return Ok(Vec::new());
            };
            if let Some(page_url) = target.strip_prefix("page:") {
                let page_html = ctx.client.get_text(page_url, &fb_headers()).await?;
                let photo = parse_photo_page(&page_html, "avatar");
                if let Some(item) = photo_to_media_item(&photo, "Profile pictures", 1, page_url) {
                    let _ = tx.send(item);
                }
                return Ok(Vec::new());
            }
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "facebook".into());
            fields.insert("id".into(), format!("{uname}_avatar"));
            fields.insert("username".into(), uname.clone());
            fields.insert("user".into(), uname);
            fields.insert("title".into(), "Profile pictures".into());
            fields.insert("num".into(), "1".into());
            fields.insert("filename".into(), "avatar".into());
            fields.insert(
                "extension".into(),
                extension_from_url(&target).unwrap_or_else(|| "jpg".into()),
            );
            let _ = tx.send(MediaItem {
                url: target,
                fields,
                referer: Some(format!("{ROOT}/{user}/avatar")),
            });
            Ok(Vec::new())
        }
    }
}

#[async_trait]
impl Extractor for FacebookExtractor {
    fn name(&self) -> &'static str {
        "Facebook"
    }

    fn category(&self) -> &'static str {
        "facebook"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let queue = extract_mode(ctx, &url, tx).await?;
        let mut items = Vec::new();
        while let Ok(item) = rx.try_recv() {
            items.push(item);
        }
        Ok(Extraction { items, queue })
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        extract_mode(ctx, &url, tx).await
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{username}/{title}{set_id:? (/)/}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}.{extension}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_single_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice/posts/12345").unwrap()),
            Some(Mode::Set { post_path: Some(_), .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/photo/?fbid=999").unwrap()),
            Some(Mode::Photo { fbid }) if fbid == "999"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/watch/?v=555").unwrap()),
            Some(Mode::Video { id }) if id == "555"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/media/set/?set=a.123").unwrap()),
            Some(Mode::Set { set_id: Some(s), .. }) if s == "a.123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice/photos_albums").unwrap()),
            Some(Mode::Albums { user, album_name: None }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice").unwrap()),
            Some(Mode::User { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/profile.php?id=61566916974878").unwrap()),
            Some(Mode::User { user }) if user == "61566916974878"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/profile.php?id=61566916974878&sk=photos_by").unwrap()),
            Some(Mode::Photos { user }) if user == "61566916974878"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/people/Sample-Name/61566916974878/").unwrap()),
            Some(Mode::User { user }) if user == "61566916974878"
        ));
        assert!(parse_mode(&Url::parse("https://www.facebook.com/profile.php").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.org/alice/posts/1").unwrap()).is_none());
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/stories/12345/").unwrap()),
            Some(Mode::Story { id, .. }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/stories/alice/6789/").unwrap()),
            Some(Mode::Story { id, path }) if id == "6789" && path == "stories/alice/6789/"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice/stories").unwrap()),
            Some(Mode::Stories { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice/stories/999").unwrap()),
            Some(Mode::Story { id, .. }) if id == "999"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/profile.php?id=42&sk=stories").unwrap()),
            Some(Mode::Stories { user }) if user == "42"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/watch/123456789").unwrap()),
            Some(Mode::Video { id }) if id == "123456789"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice/videos").unwrap()),
            Some(Mode::Videos { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice/videos/some-slug/987654321").unwrap()),
            Some(Mode::Video { id }) if id == "987654321"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice/reels").unwrap()),
            Some(Mode::Reels { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice/reels/123456").unwrap()),
            Some(Mode::Reel { id }) if id == "123456"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/share/r/abc123/").unwrap()),
            Some(Mode::Share)
        ));
        assert_eq!(extract_reel_ids(r#"{"url":"https:\/\/www.facebook.com\/reel\/123456789"}"#), vec!["123456789"]);
        assert_eq!(
            extract_video_ids(r#"<a href="/alice/videos/123456789">x</a>"#),
            vec!["123456789"]
        );
    }

    #[test]
    fn extracts_story_links_from_profile_html() {
        let html = r#"{"url":"https:\/\/www.facebook.com\/stories\/111\/1"},{"url":"https:\/\/www.facebook.com\/stories\/222\/"},{"url":"https:\/\/www.facebook.com\/stories\/111\/"}"#;
        assert_eq!(
            extract_story_links(html),
            vec![
                "https://www.facebook.com/stories/111/1/".to_string(),
                "https://www.facebook.com/stories/222/".to_string(),
                "https://www.facebook.com/stories/111/".to_string(),
            ]
        );
    }

    #[test]
    fn parses_comet_session_helpers() {
        assert_eq!(jazoest_for_lsd("AdSfT-mOwY3pR3XXgYf88qfk53E"), "22248");
        let html = r#"{"preloaderID":"adp_StoriesSuspenseContentPaneRootWithEntryPointQueryRelayPreloader_abc","queryID":"30209338898664350","variables":{}}"#;
        assert_eq!(
            preloader_doc_id(html, "StoriesSuspenseContentPaneRootWithEntryPointQuery").as_deref(),
            Some("30209338898664350")
        );
        let profile = r#"<meta property="al:android:url" content="fb://profile/100078124005905">"#;
        assert_eq!(user_id_from_html(profile).as_deref(), Some("100078124005905"));
        let vanity_profile = r#"{"viewerID":"111","userVanity":"shimmeringkatana","userID":"100078124005905","eligible":false}"#;
        assert_eq!(
            user_id_for_vanity(vanity_profile, "shimmeringkatana").as_deref(),
            Some("100078124005905")
        );
        assert_eq!(
            user_id_from_html(vanity_profile).as_deref(),
            Some("100078124005905")
        );
        assert_eq!(user_id_for_vanity(vanity_profile, "someoneelse"), None);
        assert!(highlight_bucket_ids(r#"{"highlight_units_section":null}"#).is_empty());
        assert_eq!(
            highlight_bucket_ids(r#"{"highlight_units_section":{"units":[{"bucket_id":"1234567890123"}]}}"#),
            vec!["1234567890123".to_string()]
        );
        let tiles_payload: Value = serde_json::json!({
            "data": {"node": {"profile_tile_sections": {
                "edges": [{"node": {"profile_tile_section_type": "FEATURED_HIGHLIGHTS", "profile_tile_views": {"nodes": [{"view_style_renderer": {"__typename": "ProfileTileViewFeaturedHighlightsRenderer", "view": {"profile_tile_items": {"edges": [
                    {"node": {"node": {"__typename": "StoryHighlightContainer", "id": "1820051255701709", "name": "Collection"}}},
                    {"node": {"node": {"__typename": "StoryHighlightContainer", "id": "1655364749486135", "name": "x"}}}
                ]}}}}]}}}],
                "page_info": {"has_next_page": false, "end_cursor": "photos"}
            }}}
        });
        assert_eq!(
            highlight_container_ids(std::slice::from_ref(&tiles_payload)),
            vec!["1820051255701709".to_string(), "1655364749486135".to_string()]
        );
        assert_eq!(
            tiles_page_info(std::slice::from_ref(&tiles_payload)),
            Some((false, "photos".to_string()))
        );
        let pag_payload: Value = serde_json::json!({
            "data": {"node": {"id": "VIEWID", "all_featured_highlights": {"count": 50}, "profile_tile_items": {"edges": [], "page_info": {"has_next_page": true, "end_cursor": "CUR2"}}}}
        });
        assert_eq!(
            featured_view_id(std::slice::from_ref(&pag_payload)).as_deref(),
            Some("VIEWID")
        );
        assert_eq!(
            tile_items_page_info(std::slice::from_ref(&pag_payload)),
            Some((true, "CUR2".to_string()))
        );
        let pvars = featured_pagination_variables("VIEWID", "CUR2");
        assert_eq!(pvars.get("cursor").and_then(Value::as_str), Some("CUR2"));
        assert_eq!(pvars.get("count").and_then(Value::as_u64), Some(9));
        let vars = tiles_variables("100053742253526", None);
        assert_eq!(vars.get("id").and_then(Value::as_str), Some("100053742253526"));
        assert!(vars.get("cursor").is_some_and(Value::is_null));
        assert_eq!(
            profile_story_bucket_ids(
                r#"{"story_bucket":{"nodes":[{"should_show_close_friend_badge":false,"id":"122095131560563899","first_story_to_show":{"id":"999"}}]}}"#
            ),
            vec!["122095131560563899".to_string()]
        );
    }

    #[test]
    fn parses_story_media_items() {
        let payload: Value = serde_json::json!({
            "data": {
                "bucket": {
                    "__typename": "DirectMessageThreadBucket",
                    "id": "122095131560563899",
                    "story_bucket_owner": {"id": "61566916974878", "name": "Sweety Manna"},
                    "unified_stories_with_notes": {
                        "edges": [
                            {
                                "node": {
                                    "id": "UzpfSVNDOjE2OTc3ODcwODg2NzMxODA=",
                                    "post_id": "1697787088673180",
                                    "url": "https://www.facebook.com/stories/122095131560563899/UzpfSVNDOjE2OTc3ODcwODg2NzMxODA=/?view_single=1",
                                    "creation_time": 1797525368,
                                    "message": {"text": "hello story"},
                                    "attachments": [
                                        {"media": {"__typename": "Photo", "image": {"uri": "https://scontent.example/photo.jpg?oh=1"}, "blurred_image": {"uri": "https://scontent.example/blur.jpg"}}}
                                    ]
                                }
                            },
                            {
                                "node": {
                                    "id": "UzpfSVNDOjMzNjYxMjU0NjM1OTUwNzE=",
                                    "post_id": "3366125463595071",
                                    "attachments": [
                                        {"media": {"__typename": "Video", "playable_url": "https://video.example/clip.mp4?oh=2", "audio_url": "https://video.example/clip.m4a?oh=3"}}
                                    ]
                                }
                            }
                        ]
                    }
                }
            }
        });
        let items = story_media_items(&[payload], "122095131560563899", "61566916974878", "Sweety Manna", "Stories");
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].url, "https://scontent.example/photo.jpg?oh=1");
        assert_eq!(items[0].fields["id"], "1697787088673180");
        assert_eq!(items[0].fields["extension"], "jpg");
        assert_eq!(items[1].url, "https://video.example/clip.mp4?oh=2");
        assert_eq!(items[1].fields["extension"], "mp4");
        assert_eq!(items[2].fields["extension"], "m4a");
        assert_eq!(items[0].fields["num"], "1");

        let nav_payload: Value = serde_json::json!({
            "data": {"me": {"unified_stories_buckets": {"edges": [
                {"node": {"__isStoryBucket": "DirectMessageThreadBucket", "id": "122095131560563899", "story_bucket_owner": {"id": "61566916974878", "name": "Sweety Manna"}}}
            ]}}}
        });
        assert_eq!(
            nav_buckets(&[nav_payload]),
            vec![("122095131560563899".to_string(), "61566916974878".to_string(), "Sweety Manna".to_string())]
        );
    }

    #[test]
    fn parses_photo_and_set_payloads() {
        let html = r#"{"__isNode":"Photo","id":"444","url":"https:\/\/www.facebook.com\/photo\/?fbid=444&set=a.77","owner":{"__typename":"User","name":"Alice","id":"10"},"image":{"uri":"https:\/\/scontent.xx\/pic.jpg"},"nextMediaAfterNodeId":{"__typename":"Photo","id":"445"}}"#;
        let photo = parse_photo_page(html, "0");
        assert_eq!(photo.id, "444");
        assert_eq!(photo.set_id, "a.77");
        assert_eq!(photo.username, "Alice");
        assert_eq!(photo.url, "https://scontent.xx/pic.jpg");
        assert_eq!(photo.next_photo_id, "445");
    }
}
