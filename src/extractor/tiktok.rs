use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, Ctx, Extraction, Extractor, MediaItem};

enum Mode {
    Post { user: String, id: String },
    User { user: String },
    Avatar { user: String },
    Reposts { user: String },
    Stories { user: String },
    Likes { user: String },
    Saved { user: String },
    Following,
    ShortLink { url: String },
}

pub struct TiktokExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("tiktok.com")
            | Some("www.tiktok.com")
            | Some("tiktokv.com")
            | Some("www.tiktokv.com")
            | Some("vm.tiktok.com")
            | Some("vt.tiktok.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if matches!(host.as_str(), "vm.tiktok.com" | "vt.tiktok.com") {
        return match segments.as_slice() {
            [code, ..] if !code.is_empty() && !code.starts_with('@') => Some(Mode::ShortLink {
                url: url.to_string(),
            }),
            _ => None,
        };
    }
    match segments.as_slice() {
        ["t", code, ..] if !code.is_empty() => Some(Mode::ShortLink {
            url: url.to_string(),
        }),
        ["following"] => Some(Mode::Following),
        [user, kind, id]
            if (user.starts_with('@') || *user == "share")
                && matches!(*kind, "video" | "photo") =>
        {
            Some(Mode::Post {
                user: if *user == "share" {
                    String::new()
                } else {
                    user.trim_start_matches('@').to_string()
                },
                id: (*id).to_string(),
            })
        }
        [user, tab] if user.starts_with('@') && user.len() > 1 => {
            let clean = user.trim_start_matches('@').to_string();
            match *tab {
                "posts" => Some(Mode::User { user: clean }),
                "avatar" => Some(Mode::Avatar { user: clean }),
                "reposts" => Some(Mode::Reposts { user: clean }),
                "stories" => Some(Mode::Stories { user: clean }),
                "likes" | "liked" => Some(Mode::Likes { user: clean }),
                "saved" => Some(Mode::Saved { user: clean }),
                _ => None,
            }
        }
        [user] if user.starts_with('@') && user.len() > 1 => Some(Mode::User {
            user: user.trim_start_matches('@').to_string(),
        }),
        _ => None,
    }
}

fn play_addr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""(?:playAddr|downloadAddr)":"([^"]+)""#).unwrap())
}

fn image_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#""url":"(https://p16[^"]+\.(?:jpeg|jpg|png|webp)[^"]*)""#).unwrap()
    })
}

fn unescape_json(value: &str) -> String {
    value
        .replace("\\u002F", "/")
        .replace("\\/", "/")
        .replace("&amp;", "&")
}

fn json_id_string(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn best_video_urls(video: &Value) -> Vec<String> {
    let mut ranked: Vec<(u64, String)> = Vec::new();
    if let Some(bitrates) = video.get("bitrateInfo").and_then(Value::as_array) {
        for entry in bitrates {
            let Some(play_addr) = entry.get("PlayAddr") else {
                continue;
            };
            let w = play_addr.get("Width").and_then(Value::as_u64).unwrap_or(0);
            let h = play_addr.get("Height").and_then(Value::as_u64).unwrap_or(0);
            if let Some(u) = play_addr
                .pointer("/UrlList/0")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                ranked.push((w.saturating_mul(h), u.to_string()));
            }
        }
    }
    ranked.sort_by_key(|a| std::cmp::Reverse(a.0));
    if let Some((_, top)) = ranked.into_iter().next() {
        return vec![top];
    }
    if let Some(play) = video
        .get("playAddr")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return vec![play.to_string()];
    }
    if let Some(dl) = video
        .get("downloadAddr")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return vec![dl.to_string()];
    }
    Vec::new()
}

#[derive(Clone)]
struct TikTokOptions {
    photos: bool,
    audio: bool,
    videos: String,
    covers: String,
    subtitles: Option<Vec<String>>,
    ranges: Option<Vec<(u64, Option<u64>)>>,
    ytdl: bool,
}

impl Default for TikTokOptions {
    fn default() -> Self {
        Self {
            photos: true,
            audio: true,
            videos: "true".into(),
            covers: "false".into(),
            subtitles: None,
            ranges: None,
            ytdl: false,
        }
    }
}

fn parse_tiktok_ranges(text: &str) -> Vec<(u64, Option<u64>)> {
    let mut ranges = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((start, end)) = part.split_once('-') {
            let start = start.trim().parse::<u64>().ok();
            let end = end.trim().parse::<u64>().ok();
            if let Some(start) = start {
                ranges.push((start, end));
            }
        } else if let Ok(value) = part.parse::<u64>() {
            ranges.push((value, Some(value)));
        }
    }
    ranges
}

fn range_allows(ranges: &Option<Vec<(u64, Option<u64>)>>, index: usize) -> bool {
    let Some(ranges) = ranges else {
        return true;
    };
    if ranges.is_empty() {
        return true;
    }
    let index = index as u64;
    ranges
        .iter()
        .any(|(start, end)| index >= *start && end.is_none_or(|end| index <= end))
}

impl TikTokOptions {
    fn from_config(ctx: &Ctx<'_>) -> Self {
        let value = |key: &str| ctx.config.extractor_value("tiktok", key);
        let mut options = Self::default();
        options.photos = value("photos").and_then(Value::as_bool).unwrap_or(options.photos);
        options.audio = value("audio").and_then(Value::as_bool).unwrap_or(options.audio);
        if let Some(videos) = value("videos") {
            options.videos = match videos {
                Value::Bool(flag) => flag.to_string(),
                Value::String(text) => text.clone(),
                _ => options.videos,
            };
        }
        if let Some(covers) = value("covers") {
            options.covers = match covers {
                Value::Bool(flag) => flag.to_string(),
                Value::String(text) => text.clone(),
                _ => options.covers,
            };
        }
        if let Some(subtitles) = value("subtitles") {
            options.subtitles = match subtitles {
                Value::Bool(false) => None,
                Value::Bool(true) => Some(Vec::new()),
                Value::String(text) => Some(
                    text.split(',')
                        .map(|part| part.trim().to_string())
                        .filter(|part| !part.is_empty())
                        .collect(),
                ),
                _ => options.subtitles,
            };
        }
        if let Some(range) = value("tiktok-range").and_then(Value::as_str) {
            options.ranges = Some(parse_tiktok_ranges(range));
        }
        options.ytdl = value("ytdl").and_then(Value::as_bool).unwrap_or(options.ytdl);
        options
    }

    fn subtitles_allowed(&self, subtitle: &Value) -> bool {
        let Some(filters) = &self.subtitles else {
            return false;
        };
        if filters.is_empty() || filters.iter().any(|filter| filter == "all") {
            return true;
        }
        let known_sources = ["ASR", "MT", "LC"];
        let source = subtitle.get("Source").and_then(Value::as_str).unwrap_or("");
        let lang = subtitle.get("LanguageCodeName").and_then(Value::as_str).unwrap_or("");
        filters.iter().any(|filter| {
            if known_sources.contains(&filter.as_str()) {
                filter == source
            } else {
                filter == lang
            }
        })
    }
}

fn parse_item_list(data: &Value, user: &str) -> Vec<MediaItem> {
    parse_item_list_with_options(data, user, &TikTokOptions::default())
}

fn parse_item_list_with_options(
    data: &Value,
    user: &str,
    options: &TikTokOptions,
) -> Vec<MediaItem> {
    let mut items = Vec::new();
    let Some(list) = data
        .get("itemList")
        .or_else(|| data.get("items"))
        .and_then(Value::as_array)
    else {
        return items;
    };
    for (post_index, item) in list.iter().enumerate() {
        if !range_allows(&options.ranges, post_index + 1) {
            continue;
        }
        let id = json_id_string(item.get("id"));
        if id.is_empty() {
            continue;
        }
        let author = item
            .pointer("/author/uniqueId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(user)
            .to_string();
        let created = json_id_string(item.get("createTime"));
        let title = item
            .get("desc")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let is_image_post = item.get("imagePost").is_some();
        let music_id = json_id_string(item.pointer("/music/id"));
        let mut urls: Vec<(String, &'static str, String, Option<&Value>)> = Vec::new();
        if is_image_post {
            if options.photos {
                if let Some(images) = item.pointer("/imagePost/images").and_then(Value::as_array) {
                    for image in images {
                        if let Some(url) = image
                            .pointer("/imageURL/urlList/0")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            urls.push((url.to_string(), "image", String::new(), Some(image)));
                        }
                    }
                }
            }
            if options.audio {
                if let Some(audio_url) = item
                    .pointer("/music/playUrl")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    urls.push((audio_url.to_string(), "audio", music_id.clone(), None));
                }
            }
        } else if !is_image_post {
            if options.videos == "ytdl" || options.ytdl {
                urls.push((
                    format!("ytdl:https://www.tiktok.com/@{author}/video/{id}"),
                    "video",
                    String::new(),
                    None,
                ));
            } else if options.videos != "false" && !options.videos.is_empty() {
                if let Some(video) = item.get("video") {
                    for url in best_video_urls(video) {
                        urls.push((url, "video", String::new(), None));
                    }
                }
                if options.covers != "false" && !options.covers.is_empty() {
                    if let Some(video) = item.get("video") {
                        for cover_key in ["thumbnail", "cover", "originCover", "dynamicCover"] {
                            if let Some(cover) = video.get(cover_key).and_then(Value::as_str) {
                                urls.push((cover.to_string(), "cover", cover_key.to_string(), None));
                                if options.covers != "all" {
                                    break;
                                }
                            }
                        }
                    }
                }
                if options.subtitles.is_some() {
                    if let Some(subs) = item
                        .pointer("/video/subtitleInfos")
                        .and_then(Value::as_array)
                    {
                        for subtitle in subs {
                            if !options.subtitles_allowed(subtitle) {
                                continue;
                            }
                            if let Some(url) = subtitle.get("Url").and_then(Value::as_str) {
                                let file_id = format!(
                                    "{}_{}_{}_{}_{}",
                                    subtitle.get("LanguageID").and_then(Value::as_str).unwrap_or(""),
                                    subtitle.get("LanguageCodeName").and_then(Value::as_str).unwrap_or(""),
                                    subtitle.get("Source").and_then(Value::as_str).unwrap_or(""),
                                    subtitle.get("Version").and_then(Value::as_str).unwrap_or(""),
                                    subtitle.get("Format").and_then(Value::as_str).unwrap_or(""),
                                );
                                urls.push((url.to_string(), "subtitle", file_id, Some(subtitle)));
                            }
                        }
                    }
                }
            }
        }
        if urls.is_empty() && !is_image_post && options.audio {
            if let Some(audio_url) = item
                .pointer("/music/playUrl")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                urls.push((audio_url.to_string(), "audio", music_id.clone(), None));
            }
        }
        let mut image_index = 0usize;
        for (media_url, media_type, file_id_hint, extra) in urls.iter() {
            let clean_url = media_url.strip_prefix("ytdl:").unwrap_or(media_url);
            let url_stem = clean_url
                .split('?')
                .next()
                .unwrap_or(clean_url)
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string());
            let stem = url_stem.clone().unwrap_or_else(|| id.clone());
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "tiktok".into());
            fields.insert("id".into(), id.clone());
            fields.insert("user".into(), author.clone());
            fields.insert("username".into(), author.clone());
            fields.insert("date".into(), created.clone());
            let fallback_title = match *media_type {
                "image" => format!("TikTok photo #{id}"),
                "audio" => format!("TikTok audio #{id}"),
                "cover" => format!("TikTok video cover #{id}"),
                "subtitle" => format!("TikTok video subtitle #{id}"),
                _ => format!("TikTok video #{id}"),
            };
            fields.insert(
                "title".into(),
                if title.is_empty() {
                    fallback_title
                } else {
                    title.clone()
                },
            );
            fields.insert("type".into(), media_type.to_string());
            let num = if *media_type == "image" && is_image_post {
                image_index += 1;
                image_index
            } else {
                0
            };
            fields.insert("num".into(), num.to_string());
            let file_id = if *media_type == "image" {
                stem.split('~').next().unwrap_or("").to_string()
            } else {
                file_id_hint.clone()
            };
            fields.insert("file_id".into(), file_id);
            fields.insert("filename".into(), stem);
            let extension = if *media_type == "cover" {
                "jpg".to_string()
            } else if let Some(subtitle) = extra {
                let fmt = subtitle
                    .get("Format")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                match fmt.as_str() {
                    "webvtt" => "vtt".to_string(),
                    "creator_caption" => "json".to_string(),
                    "" => extension_from_url(clean_url).unwrap_or_else(|| "vtt".into()),
                    other => other.to_string(),
                }
            } else {
                extension_from_url(clean_url).unwrap_or_else(|| {
                    if *media_type == "audio" {
                        "mp3".into()
                    } else if *media_type == "subtitle" {
                        "vtt".into()
                    } else {
                        "mp4".into()
                    }
                })
            };
            fields.insert("extension".into(), extension);
            if let Some(subtitle) = extra {
                if let Some(v) = subtitle.get("LanguageID") {
                    fields.insert("subtitle_lang_id".into(), json_id_string(Some(v)));
                }
                if let Some(v) = subtitle.get("LanguageCodeName").and_then(Value::as_str) {
                    fields.insert("subtitle_lang_codename".into(), v.to_string());
                }
                if let Some(v) = subtitle.get("Format").and_then(Value::as_str) {
                    fields.insert("subtitle_format".into(), v.to_string());
                }
                if let Some(v) = subtitle.get("Version") {
                    fields.insert("subtitle_version".into(), json_id_string(Some(v)));
                }
                if let Some(v) = subtitle.get("Source").and_then(Value::as_str) {
                    fields.insert("subtitle_source".into(), v.to_string());
                }
            }
            if let Some(meta) = extra {
                if let Some(w) = meta.get("imageWidth").and_then(Value::as_u64) {
                    fields.insert("width".into(), w.to_string());
                }
                if let Some(h) = meta.get("imageHeight").and_then(Value::as_u64) {
                    fields.insert("height".into(), h.to_string());
                }
            }
            items.push(MediaItem {
                url: media_url.clone(),
                fields,
                referer: Some(format!("https://www.tiktok.com/@{author}/video/{id}")),
            });
        }
    }
    items
}

fn extract_post_items_from_html_with_options(
    html: &str,
    user: &str,
    options: &TikTokOptions,
) -> Option<Vec<MediaItem>> {
    let scope = extract_rehydration_scope(html)?;
    let post = scope.pointer("/webapp.video-detail/itemInfo/itemStruct")?;
    let items = parse_item_list_with_options(
        &serde_json::json!({ "items": [post] }),
        user,
        options,
    );
    if items.is_empty() {
        None
    } else {
        Some(items)
    }
}

#[cfg(test)]
fn extract_post_items_from_html(html: &str, user: &str) -> Option<Vec<MediaItem>> {
    let scope = extract_rehydration_scope(html)?;
    let post = scope.pointer("/webapp.video-detail/itemInfo/itemStruct")?;
    let items = parse_item_list(&serde_json::json!({ "items": [post] }), user);
    if items.is_empty() {
        None
    } else {
        Some(items)
    }
}

async fn resolve_post_from_html(
    ctx: &Ctx<'_>,
    page_url: &str,
    html: &mut String,
    user: &str,
    options: &TikTokOptions,
) -> Option<Vec<MediaItem>> {
    if let Some(items) = extract_post_items_from_html_with_options(html, user, options) {
        return Some(items);
    }
    let canon = canonical_video_url(html).filter(|c| c != page_url)?;
    let canon_html = ctx.client.get_text(&canon, &[]).await.ok()?;
    *html = canon_html;
    extract_post_items_from_html_with_options(html, user, options)
}

fn canonical_video_url(html: &str) -> Option<String> {
    let scope = extract_rehydration_scope(html)?;
    let canon = scope.pointer("/seo.abtest/canonical").and_then(Value::as_str)?;
    if canon.is_empty() {
        None
    } else {
        Some(canon.replace("/photo/", "/video/"))
    }
}

fn extract_rehydration_scope(html: &str) -> Option<Value> {
    let raw = between(
        html,
        r#"<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__" type="application/json">"#,
        "</script>",
    );
    let raw = if raw.is_empty() {
        let marker = html.find(r#"id="__UNIVERSAL_DATA_FOR_REHYDRATION__""#)?;
        let gt = html[marker..].find('>')?;
        let after = &html[marker + gt + 1..];
        let end = after.find("</script>")?;
        &after[..end]
    } else {
        raw
    };
    let parsed: Value = serde_json::from_str(raw).ok()?;
    parsed.get("__DEFAULT_SCOPE__").cloned().or(Some(parsed))
}

fn extract_user_detail(html: &str) -> Option<Value> {
    extract_rehydration_scope(html)?
        .pointer("/webapp.user-detail/userInfo/user")
        .cloned()
}

fn extract_sec_uid_from_html(html: &str, user: &str) -> Option<String> {
    if user.starts_with("MS4wLjABAAAA") && user.len() >= 32 {
        return Some(user.to_string());
    }
    if let Some(sec) = extract_user_detail(html)
        .as_ref()
        .and_then(|u| u.get("secUid"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(sec.to_string());
    }
    static SEC_UID_RE: OnceLock<Regex> = OnceLock::new();
    let re = SEC_UID_RE.get_or_init(|| Regex::new(r#""secUid":"([^"]+)""#).unwrap());
    re.captures(html).map(|cap| cap[1].to_string())
}

fn extract_author_id_from_html(html: &str, user: &str) -> Option<String> {
    if !user.is_empty() && user.chars().all(|c| c.is_ascii_digit()) {
        return Some(user.to_string());
    }
    if let Some(uid) = extract_user_detail(html)
        .as_ref()
        .map(|u| json_id_string(u.get("id")))
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
    {
        return Some(uid);
    }
    static AUTHOR_ID_RE: OnceLock<Regex> = OnceLock::new();
    let re = AUTHOR_ID_RE.get_or_init(|| {
        Regex::new(r#""(?:user"\s*:\s*\{[^}]*"id"|authorId)"\s*:\s*"([0-9]+)""#).unwrap()
    });
    re.captures(html).map(|cap| cap[1].to_string())
}

fn parse_avatar_from_html(html: &str, fallback_user: &str) -> Option<MediaItem> {
    let (avatar_url, unique_id, uid) = if let Some(user_obj) = extract_user_detail(html) {
        let url = user_obj
            .get("avatarLarger")
            .or_else(|| user_obj.get("avatarMedium"))
            .or_else(|| user_obj.get("avatarThumb"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?
            .to_string();
        let unique = user_obj
            .get("uniqueId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_user)
            .to_string();
        let uid = json_id_string(user_obj.get("id"));
        (url, unique, uid)
    } else {
        static AVATAR_RE: OnceLock<Regex> = OnceLock::new();
        let re = AVATAR_RE.get_or_init(|| {
            Regex::new(r#""(?:avatarLarger|avatarMedium|avatarThumb)":"([^"]+)""#).unwrap()
        });
        let raw = re.captures(html)?.get(1)?.as_str();
        let url = unescape_json(raw);
        let uid = extract_author_id_from_html(html, fallback_user).unwrap_or_default();
        (url, fallback_user.to_string(), uid)
    };
    let stem = avatar_url
        .split('?')
        .next()
        .unwrap_or(&avatar_url)
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| format!("{unique_id}_avatar"));
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "tiktok".into());
    fields.insert("type".into(), "avatar".into());
    fields.insert("user".into(), unique_id.clone());
    fields.insert("username".into(), unique_id.clone());
    fields.insert("title".into(), format!("@{unique_id}"));
    fields.insert(
        "id".into(),
        if uid.is_empty() { stem.clone() } else { uid },
    );
    fields.insert("num".into(), "0".into());
    fields.insert(
        "file_id".into(),
        stem.split('~').next().unwrap_or("").to_string(),
    );
    fields.insert("filename".into(), stem);
    fields.insert(
        "extension".into(),
        extension_from_url(&avatar_url).unwrap_or_else(|| "jpeg".into()),
    );
    Some(MediaItem {
        url: avatar_url,
        fields,
        referer: Some(format!("https://www.tiktok.com/@{unique_id}")),
    })
}

fn build_api_url(endpoint: &str, extra: &[(&str, &str)]) -> String {
    let query = {
        let mut ser = Serializer::new(String::new());
        ser.append_pair("aid", "1988")
            .append_pair("app_language", "en")
            .append_pair("app_name", "tiktok_web")
            .append_pair("browser_language", "en-US")
            .append_pair("browser_name", "Mozilla")
            .append_pair("browser_online", "true")
            .append_pair("browser_platform", "Win32")
            .append_pair("browser_version", "5.0 (Windows)")
            .append_pair("channel", "tiktok_web")
            .append_pair("cookie_enabled", "true")
            .append_pair("device_id", "7285432198765432101")
            .append_pair("device_platform", "web_pc")
            .append_pair("focus_state", "true")
            .append_pair("from_page", "user")
            .append_pair("history_len", "2")
            .append_pair("is_fullscreen", "false")
            .append_pair("is_page_visible", "true")
            .append_pair("language", "en")
            .append_pair("os", "windows")
            .append_pair("priority_region", "")
            .append_pair("referer", "")
            .append_pair("region", "US")
            .append_pair("screen_height", "1080")
            .append_pair("screen_width", "1920")
            .append_pair("tz_name", "UTC")
            .append_pair("verifyFp", "verify_0000000")
            .append_pair("webcast_language", "en");
        for (k, v) in extra {
            ser.append_pair(k, v);
        }
        ser.finish()
    };
    format!("https://www.tiktok.com/api/{endpoint}/?{query}")
}

#[derive(Clone, Copy)]
enum FallbackCursor {
    ItemTime,
    Popular,
    Story,
}

#[derive(Clone, Copy)]
enum CursorKind {
    ItemOffset,
    Time {
        cursor_key: &'static str,
        has_more_key: &'static str,
        reverse: bool,
        fallback: FallbackCursor,
    },
    LegacyTime,
}

fn check_tiktok_api_error(data: &Value, endpoint: &str) -> Result<()> {
    for key in ["statusCode", "status_code"] {
        if let Some(code) = data.get(key).and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|text| text.parse::<i64>().ok()))
        }) {
            if code != 0 {
                let message = data
                    .get("statusMsg")
                    .or_else(|| data.get("status_msg"))
                    .or_else(|| data.get("message"))
                    .or_else(|| data.get("msg"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                bail!("tiktok {endpoint} API error {code}: {message}");
            }
        }
    }
    if let Some(error) = data
        .get("error")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        bail!("tiktok {endpoint} API error: {error}");
    }
    Ok(())
}

fn json_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.parse::<i64>().ok(),
        _ => None,
    }
}

fn last_item_time_ms(data: &Value) -> i64 {
    data.get("itemList")
        .and_then(Value::as_array)
        .and_then(|items| items.last())
        .and_then(|item| json_int(item.get("createTime")))
        .map(|timestamp| timestamp.saturating_mul(1000))
        .unwrap_or(0)
}

fn fallback_time_cursor(data: &Value, reverse: bool, kind: FallbackCursor) -> i64 {
    match kind {
        FallbackCursor::Popular => -50_000,
        FallbackCursor::ItemTime | FallbackCursor::Story => {
            let timestamp = last_item_time_ms(data);
            if timestamp > 0 {
                timestamp
            } else if reverse {
                -7 * 86_400_000
            } else {
                7 * 86_400_000
            }
        }
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

async fn fetch_item_list_api(
    ctx: &Ctx<'_>,
    endpoint: &str,
    extra: &[(&str, &str)],
    cursor_kind: CursorKind,
    user: &str,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut cursor: i64 = match cursor_kind {
        CursorKind::LegacyTime => ctx
            .config
            .extractor_value("tiktok", "cursor-start")
            .and_then(Value::as_i64)
            .unwrap_or_else(now_millis),
        _ => 0,
    };
    for _ in 0..100 {
        let cursor_str = cursor.to_string();
        let mut params = Vec::with_capacity(extra.len() + 1);
        params.extend_from_slice(extra);
        params.push(("cursor", cursor_str.as_str()));
        let url = build_api_url(endpoint, &params);
        let data = ctx
            .client
            .get_json(&url, &[("Accept", "application/json")])
            .await?;
        check_tiktok_api_error(&data, endpoint)?;
        let raw_count = data
            .get("itemList")
            .or_else(|| data.get("items"))
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        if raw_count == 0 {
            break;
        }
        let options = TikTokOptions::from_config(ctx);
        let mut added = 0usize;
        for item in parse_item_list_with_options(&data, user, &options) {
            let key = (
                item.fields.get("id").cloned().unwrap_or_default(),
                item.fields.get("num").cloned().unwrap_or_default(),
            );
            if seen_ids.insert(key) {
                added += 1;
                items.push(item);
            }
        }
        if added == 0 {
            break;
        }
        match cursor_kind {
            CursorKind::ItemOffset => {
                let has_more = if let Some(value) = data.get("hasMore").and_then(Value::as_bool) {
                    value
                } else {
                    data.get("HasMoreAfter")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                };
                if !has_more {
                    break;
                }
                let next = cursor.saturating_add(raw_count as i64);
                if next == cursor {
                    break;
                }
                cursor = next;
            }
            CursorKind::LegacyTime => {
                let old_cursor = cursor;
                let mut next = last_item_time_ms(&data);
                if next == 0 || next == old_cursor {
                    next = old_cursor.saturating_sub(7 * 86_400_000);
                }
                let has_more_previous = data
                    .get("hasMorePrevious")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if next < 1_472_706_000_000 || !has_more_previous || next == old_cursor {
                    break;
                }
                cursor = next;
            }
            CursorKind::Time {
                cursor_key,
                has_more_key,
                reverse,
                fallback,
            } => {
                let old_cursor = cursor;
                let mut new_cursor = json_int(data.get(cursor_key)).unwrap_or(0);
                if old_cursor != 0 {
                    if (reverse && (new_cursor > old_cursor || new_cursor == 0))
                        || (!reverse && (new_cursor < old_cursor || new_cursor == 0))
                    {
                        new_cursor = fallback_time_cursor(&data, reverse, fallback);
                    }
                } else if new_cursor == 0 {
                    bail!("tiktok {endpoint}: could not extract next cursor");
                }
                let has_more = data
                    .get(has_more_key)
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !has_more || new_cursor == old_cursor {
                    break;
                }
                cursor = new_cursor;
            }
        }
        if items.len() >= 10_000 {
            break;
        }
    }
    Ok(items)
}

async fn fetch_sec_uid(ctx: &Ctx<'_>, user: &str) -> Result<String> {
    if user.starts_with("MS4wLjABAAAA") && user.len() >= 32 {
        return Ok(user.to_string());
    }
    let html = ctx
        .client
        .get_text(&format!("https://www.tiktok.com/@{user}"), &[])
        .await?;
    extract_sec_uid_from_html(&html, user)
        .ok_or_else(|| anyhow::anyhow!("secUid not found for @{user}"))
}

async fn fetch_author_id(ctx: &Ctx<'_>, user: &str) -> Result<String> {
    if !user.is_empty() && user.chars().all(|c| c.is_ascii_digit()) {
        return Ok(user.to_string());
    }
    let html = ctx
        .client
        .get_text(&format!("https://www.tiktok.com/@{user}"), &[])
        .await?;
    extract_author_id_from_html(&html, user)
        .ok_or_else(|| anyhow::anyhow!("authorId not found for @{user}"))
}

fn parse_batch_stories(data: &Value) -> Vec<MediaItem> {
    let mut items = Vec::new();
    let Some(lists) = data.get("batchStoryItemLists").and_then(Value::as_array) else {
        return items;
    };
    for user_stories in lists {
        items.extend(parse_item_list(user_stories, ""));
    }
    items
}

async fn fetch_following_stories(ctx: &Ctx<'_>) -> Result<Vec<MediaItem>> {
    let current_uid = match ctx.client.get_text("https://www.tiktok.com/", &[]).await {
        Ok(home_html) => extract_rehydration_scope(&home_html)
            .and_then(|s| s.pointer("/webapp.app-context/user/uid").cloned())
            .map(|v| json_id_string(Some(&v)))
            .unwrap_or_default(),
        Err(_) => String::new(),
    };
    let mut author_ids = Vec::new();
    let mut seen_uids = HashSet::new();
    let mut cursor = 0usize;
    for _ in 0..100 {
        let cursor_str = cursor.to_string();
        let url = build_api_url(
            "story/user_list",
            &[
                ("storyFeedScene", "3"),
                ("count", "15"),
                ("cursor", &cursor_str),
            ],
        );
        let data = ctx
            .client
            .get_json(&url, &[("Accept", "application/json")])
            .await?;
        check_tiktok_api_error(&data, "story/user_list")?;
        let Some(users) = data.get("storyUsers").and_then(Value::as_array) else {
            break;
        };
        if users.is_empty() {
            break;
        }
        for entry in users {
            let uid = json_id_string(entry.pointer("/user/id"));
            if !uid.is_empty() && uid != current_uid && seen_uids.insert(uid.clone()) {
                author_ids.push(uid);
            }
        }
        let has_more = data
            .get("hasMore")
            .and_then(Value::as_bool)
            .or_else(|| data.get("HasMoreAfter").and_then(Value::as_bool))
            .unwrap_or(false);
        if !has_more {
            break;
        }
        cursor += users.len();
    }

    let mut items = Vec::new();
    let mut seen_items = HashSet::new();
    for chunk in author_ids.chunks(10) {
        let joined = chunk.join(",");
        let url = build_api_url(
            "story/batch/item_list",
            &[("authorIds", &joined), ("storyCallScene", "2")],
        );
        let data = ctx
            .client
            .get_json(&url, &[("Accept", "application/json")])
            .await?;
        check_tiktok_api_error(&data, "story/batch/item_list")?;
        for item in parse_batch_stories(&data) {
            let key = (
                item.fields.get("id").cloned().unwrap_or_default(),
                item.fields.get("num").cloned().unwrap_or_default(),
            );
            if seen_items.insert(key) {
                items.push(item);
            }
        }
    }
    Ok(items)
}

async fn fetch_user_api(ctx: &Ctx<'_>, user: &str) -> Result<Vec<MediaItem>> {
    let sec_uid = fetch_sec_uid(ctx, user).await?;
    let order = ctx
        .config
        .extractor_value("tiktok", "order-posts")
        .and_then(Value::as_str)
        .unwrap_or("desc");
    let has_cookies = ctx
        .client
        .cookie_value("https://www.tiktok.com", "sessionid")
        .is_some()
        || ctx
            .client
            .cookie_value("https://www.tiktok.com", "sessionid_ss")
            .is_some();
    if order == "desc" || !has_cookies {
        return fetch_item_list_api(
            ctx,
            "creator/item_list",
            &[("secUid", &sec_uid), ("type", "1"), ("count", "15")],
            CursorKind::LegacyTime,
            user,
        )
        .await;
    }
    let request_type = match order {
        "asc" | "reverse" => "2",
        "popular" => "1",
        _ => "0",
    };
    let (reverse, fallback) = if request_type == "2" {
        (false, FallbackCursor::ItemTime)
    } else if request_type == "1" {
        (true, FallbackCursor::Popular)
    } else {
        (true, FallbackCursor::ItemTime)
    };
    fetch_item_list_api(
        ctx,
        "post/item_list",
        &[
            ("secUid", &sec_uid),
            ("post_item_list_request_type", request_type),
            ("needPinnedItemIds", "false"),
            ("count", "15"),
        ],
        CursorKind::Time {
            cursor_key: "cursor",
            has_more_key: "hasMore",
            reverse,
            fallback,
        },
        user,
    )
    .await
}

fn profile_video_count(html: &str) -> Option<u64> {
    let scope = extract_rehydration_scope(html)?;
    let detail = scope.get("webapp.user-detail")?;
    let stats = detail
        .pointer("/userInfo/stats")
        .or_else(|| detail.pointer("/userInfo/statsV2"))
        .or_else(|| detail.pointer("/user/stats"))
        .or_else(|| detail.pointer("/user/statsV2"))?;
    match stats.get("videoCount")? {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse::<u64>().ok(),
        _ => None,
    }
}

fn extract_media(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen_play = std::collections::HashSet::new();
    for cap in play_addr_re().captures_iter(html) {
        let url = unescape_json(&cap[1]);
        if seen_play.insert(url.clone()) {
            urls.push(url);
        }
    }
    if !urls.is_empty() {
        return urls;
    }
    let mut seen = std::collections::HashSet::new();
    for cap in image_url_re().captures_iter(html) {
        let url = unescape_json(&cap[1]);
        if seen.insert(url.clone()) {
            urls.push(url);
        }
        if urls.len() >= 100 {
            break;
        }
    }
    urls
}

#[async_trait]
impl Extractor for TiktokExtractor {
    fn name(&self) -> &'static str {
        "TikTok (single posts)"
    }

    fn category(&self) -> &'static str {
        "tiktok"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported tiktok URL"))?;
        let tiktok_options = TikTokOptions::from_config(ctx);
        let (user, id) = match &mode {
            Mode::ShortLink { url: short_url } => {
                let target = match ctx
                    .client
                    .redirect_location(short_url, &[("User-Agent", "facebookexternalhit/1.1")])
                    .await
                {
                    Ok((_, Some(loc))) if loc.len() > 28 => loc,
                    _ => {
                        let (_, final_url) = ctx
                            .client
                            .get_text_final(short_url, &[("User-Agent", "facebookexternalhit/1.1")])
                            .await?;
                        final_url.to_string()
                    }
                };
                let clean = target.split('?').next().unwrap_or(&target).to_string();
                return Ok(Extraction {
                    items: Vec::new(),
                    queue: vec![clean],
                });
            }
            Mode::Avatar { user } => {
                let html = ctx
                    .client
                    .get_text(&format!("https://www.tiktok.com/@{user}"), &[])
                    .await?;
                let items = parse_avatar_from_html(&html, user).into_iter().collect();
                return Ok(Extraction {
                    items,
                    queue: Vec::new(),
                });
            }
            Mode::Reposts { user } => {
                let sec_uid = fetch_sec_uid(ctx, user).await?;
                let items = fetch_item_list_api(
                    ctx,
                    "repost/item_list",
                    &[
                        ("secUid", &sec_uid),
                        ("post_item_list_request_type", "0"),
                        ("needPinnedItemIds", "false"),
                        ("count", "15"),
                    ],
                    CursorKind::ItemOffset,
                    user,
                )
                .await?;
                return Ok(Extraction {
                    items,
                    queue: Vec::new(),
                });
            }
            Mode::Likes { user } => {
                let sec_uid = fetch_sec_uid(ctx, user).await?;
                let items = fetch_item_list_api(
                    ctx,
                    "favorite/item_list",
                    &[
                        ("secUid", &sec_uid),
                        ("post_item_list_request_type", "0"),
                        ("needPinnedItemIds", "false"),
                        ("count", "15"),
                    ],
                    CursorKind::Time {
                        cursor_key: "cursor",
                        has_more_key: "hasMore",
                        reverse: true,
                        fallback: FallbackCursor::Popular,
                    },
                    user,
                )
                .await?;
                return Ok(Extraction {
                    items,
                    queue: Vec::new(),
                });
            }
            Mode::Saved { user } => {
                let sec_uid = fetch_sec_uid(ctx, user).await?;
                let items = fetch_item_list_api(
                    ctx,
                    "user/collect/item_list",
                    &[
                        ("secUid", &sec_uid),
                        ("post_item_list_request_type", "0"),
                        ("needPinnedItemIds", "false"),
                        ("count", "15"),
                    ],
                    CursorKind::Time {
                        cursor_key: "cursor",
                        has_more_key: "hasMore",
                        reverse: true,
                        fallback: FallbackCursor::Popular,
                    },
                    user,
                )
                .await?;
                return Ok(Extraction {
                    items,
                    queue: Vec::new(),
                });
            }
            Mode::Stories { user } => {
                let author_id = fetch_author_id(ctx, user).await?;
                let items = fetch_item_list_api(
                    ctx,
                    "story/item_list",
                    &[
                        ("authorId", &author_id),
                        ("loadBackward", "false"),
                        ("count", "5"),
                    ],
                    CursorKind::Time {
                        cursor_key: "MaxCursor",
                        has_more_key: "HasMoreAfter",
                        reverse: false,
                        fallback: FallbackCursor::Story,
                    },
                    user,
                )
                .await?;
                return Ok(Extraction {
                    items,
                    queue: Vec::new(),
                });
            }
            Mode::Following => {
                let items = fetch_following_stories(ctx).await?;
                return Ok(Extraction {
                    items,
                    queue: Vec::new(),
                });
            }
            Mode::User { user } => (user.clone(), String::new()),
            Mode::Post { user, id } => (user.clone(), id.clone()),
        };
        let mut api_err: Option<anyhow::Error> = None;
        if let Mode::User { user } = &mode {
            match fetch_user_api(ctx, user).await {
                Ok(items) if !items.is_empty() => {
                    return Ok(Extraction { items, queue: Vec::new() });
                }
                Ok(_) => {}
                Err(err) => api_err = Some(err),
            }
        }
        let page_url = match &mode {
            Mode::User { .. } => format!("https://www.tiktok.com/@{user}"),
            Mode::Post { user, id } if !user.is_empty() && !id.is_empty() => {
                format!("https://www.tiktok.com/@{user}/video/{id}")
            }
            _ => url.to_string(),
        };
        let mut html = ctx.client.get_text(&page_url, &[]).await?;
        let post_items = match &mode {
            Mode::Post { .. } => {
                resolve_post_from_html(ctx, &page_url, &mut html, &user, &tiktok_options).await
            }
            _ => None,
        };
        if let Some(items) = post_items {
            return Ok(Extraction {
                items,
                queue: Vec::new(),
            });
        }
        let urls = extract_media(&html);
        let mut items = Vec::new();
        for (index, media_url) in urls.iter().enumerate() {
            let stem = media_url
                .split('?')
                .next()
                .unwrap_or(media_url)
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| id.clone());
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "tiktok".into());
            fields.insert(
                "id".into(),
                if id.is_empty() { stem.clone() } else { id.clone() },
            );
            fields.insert("user".into(), user.clone());
            fields.insert("username".into(), user.clone());
            fields.insert("title".into(), format!("TikTok video #{}", if id.is_empty() { stem.as_str() } else { id.as_str() }));
            fields.insert("num".into(), "0".into());
            fields.insert(
                "file_id".into(),
                stem.split('~').next().unwrap_or("").to_string(),
            );
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(media_url).unwrap_or_else(|| "mp4".into()),
            );
            items.push(MediaItem {
                url: media_url.clone(),
                fields,
                referer: Some(page_url.clone()),
            });
        }
        if !items.is_empty() {
            return Ok(Extraction {
                items,
                queue: Vec::new(),
            });
        }
        if let Some(err) = api_err {
            return Err(err);
        }
        if let Mode::User { user } = &mode {
            if let Some(count) = profile_video_count(&html).filter(|count| *count > 0) {
                return Err(anyhow!(
                    "tiktok @{user}: profile reports {count} post(s) but extraction returned zero items"
                ));
            }
        }
        Ok(Extraction { items, queue: Vec::new() })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}{num:?_//>02} {title[b:150]}{file_id:? [/]/}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}_{file_id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use crate::config::RuntimeConfig;
    use crate::http::{Client, HttpOptions, ReplayResponse, ReplayTransport};
    use clap::Parser;

    #[test]
    fn matches_post_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice/video/12345").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@bob/photo/999").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice/posts").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice/avatar").unwrap()),
            Some(Mode::Avatar { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice/reposts").unwrap()),
            Some(Mode::Reposts { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice/stories").unwrap()),
            Some(Mode::Stories { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice/likes").unwrap()),
            Some(Mode::Likes { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice/liked").unwrap()),
            Some(Mode::Likes { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/@alice/saved").unwrap()),
            Some(Mode::Saved { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/following").unwrap()),
            Some(Mode::Following)
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://vm.tiktok.com/ZMe12345").unwrap()),
            Some(Mode::ShortLink { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://vt.tiktok.com/ZSd99999").unwrap()),
            Some(Mode::ShortLink { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.tiktok.com/t/ZT8abc123").unwrap()),
            Some(Mode::ShortLink { .. })
        ));
    }

    #[test]
    fn extracts_video_and_images() {
        let video_html = r#"{"playAddr":"https:\/\/v16.example.com\/video.mp4"}"#;
        assert_eq!(
            extract_media(video_html),
            vec!["https://v16.example.com/video.mp4".to_string()]
        );
        let photo_html = r#"{"url":"https://p16.example.com/a.jpeg?x=1","url":"https://p16.example.com/b.webp"}"#;
        let urls = extract_media(photo_html);
        assert_eq!(urls.len(), 2);
        assert!(urls[0].starts_with("https://p16.example.com/a.jpeg"));
    }

    #[test]
    fn parses_item_list_pages() {
        let data = serde_json::json!({
            "items": [
                {"id": "111", "createTime": "1700000000", "author": {"uniqueId": "alice"},
                 "video": {"playAddr": "https://v16.example.com/v.mp4"}},
                {"id": "222", "createTime": "1700000001", "author": {"uniqueId": "alice"},
                 "imagePost": {"images": [{"imageURL": {"urlList": ["https://p16.example.com/i.webp"]}}]}}
            ],
            "hasMore": true, "cursor": 35
        });
        let items = parse_item_list(&data, "alice");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("111"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("mp4"));
        assert_eq!(items[1].fields.get("extension").map(String::as_str), Some("webp"));
        assert_eq!(items[1].fields.get("user").map(String::as_str), Some("alice"));
    }

    #[test]
    fn parses_rehydration_avatar_and_sec_uid() {
        let html = r#"<html><script id="__UNIVERSAL_DATA_FOR_REHYDRATION__" type="application/json">{"__DEFAULT_SCOPE__":{"webapp.user-detail":{"userInfo":{"user":{"id":"998877","uniqueId":"alice","secUid":"MS4wLjABAAAAabcdefghijklmnopqrstuvwxyz1234567890","avatarLarger":"https://p16.example.com/av.jpeg"}}}}}</script></html>"#;
        assert_eq!(
            extract_sec_uid_from_html(html, "alice").as_deref(),
            Some("MS4wLjABAAAAabcdefghijklmnopqrstuvwxyz1234567890")
        );
        assert_eq!(
            extract_author_id_from_html(html, "alice").as_deref(),
            Some("998877")
        );
        let av = parse_avatar_from_html(html, "alice").unwrap();
        assert_eq!(av.url, "https://p16.example.com/av.jpeg");
        assert_eq!(av.fields.get("type").map(String::as_str), Some("avatar"));
        assert_eq!(av.fields.get("id").map(String::as_str), Some("998877"));
    }

    #[test]
    fn parses_batch_story_item_lists() {
        let data = serde_json::json!({
            "batchStoryItemLists": [{
                "itemList": [{
                    "id": "555",
                    "createTime": 1700000002,
                    "author": {"uniqueId": "carol"},
                    "video": {
                        "playAddr": "https://v16.example.com/low.mp4",
                        "bitrateInfo": [
                            {"PlayAddr": {"Width": 540, "Height": 960, "UrlList": ["https://v16.example.com/sd.mp4"]}},
                            {"PlayAddr": {"Width": 1080, "Height": 1920, "UrlList": ["https://v16.example.com/hd.mp4"]}}
                        ]
                    }
                }]
            }]
        });
        let items = parse_batch_stories(&data);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://v16.example.com/hd.mp4");
        assert_eq!(items[0].fields.get("user").map(String::as_str), Some("carol"));
    }

    #[test]
    fn extracts_photo_post_from_video_detail_rehydration() {
        let html = r#"<html><script id="__UNIVERSAL_DATA_FOR_REHYDRATION__" type="application/json">{"__DEFAULT_SCOPE__":{"webapp.video-detail":{"itemInfo":{"itemStruct":{"id":"7240568259186019630","createTime":"1685900000","desc":"slide post","author":{"uniqueId":"chillezy"},"video":{"playAddr":""},"imagePost":{"images":[{"imageURL":{"urlList":["https://p16.example.com/1.jpeg?x=1"]}},{"imageURL":{"urlList":["https://p16.example.com/2.jpeg?x=1"]}}]}}}}}}</script></html>"#;
        let items = extract_post_items_from_html(html, "chillezy").unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("7240568259186019630"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("jpeg"));
        assert_eq!(items[1].fields.get("num").map(String::as_str), Some("2"));
    }
    const TEST_SEC_UID: &str = "MS4wLjABAAAAabcdefghijklmnopqrstuvwxyz1234567890";

    fn replay_test_client(transport: ReplayTransport) -> Client {
        Client::with_replay(
            HttpOptions {
                retries: 0,
                ..Default::default()
            },
            transport,
        )
        .expect("replay client")
    }

    fn replay_test_config() -> RuntimeConfig {
        let mut config = RuntimeConfig::from_cli(&Cli::parse_from([
            "ald",
            "--ignore-config",
            "--no-input",
            "-d",
            "/tmp/ald-tiktok-test",
        ]))
        .expect("test configuration");
        config.file = serde_json::json!({
            "extractor": {
                "tiktok": {
                    "cursor-start": 1700000000000i64
                }
            }
        });
        config
    }

    fn profile_rehydration_html(video_count: u64) -> String {
        let data = serde_json::json!({
            "__DEFAULT_SCOPE__": {
                "webapp.user-detail": {
                    "userInfo": {
                        "user": {
                            "id": "998877",
                            "uniqueId": "alice",
                            "secUid": TEST_SEC_UID
                        },
                        "stats": {"videoCount": video_count}
                    }
                }
            }
        });
        format!(
            r#"<html><script id="__UNIVERSAL_DATA_FOR_REHYDRATION__" type="application/json">{data}</script></html>"#
        )
    }

    fn item_list_url(endpoint: &str, extra: &[(&str, &str)], cursor: &str) -> String {
        let mut params = extra.to_vec();
        params.push(("cursor", cursor));
        build_api_url(endpoint, &params)
    }

    #[tokio::test]
    async fn profile_uses_creator_item_list_endpoint_and_legacy_cursor() {
        let profile_url = "https://www.tiktok.com/@alice";
        let mut transport = ReplayTransport::new();
        transport.insert(
            "GET",
            profile_url,
            ReplayResponse::new(200, profile_rehydration_html(2)),
        );
        let api_url = item_list_url(
            "creator/item_list",
            &[("secUid", TEST_SEC_UID), ("type", "1"), ("count", "15")],
            "1700000000000",
        );
        transport.insert(
            "GET",
            &api_url,
            ReplayResponse::new(
                200,
                serde_json::json!({
                    "itemList": [{
                        "id": "111",
                        "createTime": "1700000001",
                        "desc": "hello",
                        "author": {"uniqueId": "alice"},
                        "video": {"playAddr": "https://v16.example/video.mp4"}
                    }],
                    "hasMorePrevious": false
                })
                .to_string(),
            ),
        );
        let observed = transport.clone();
        let client = replay_test_client(transport);
        let config = replay_test_config();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let extraction = TiktokExtractor
            .extract(&ctx, Url::parse("https://www.tiktok.com/@alice").unwrap())
            .await
            .expect("profile extraction");
        assert_eq!(extraction.items.len(), 1);
        assert_eq!(extraction.items[0].url, "https://v16.example/video.mp4");
        assert_eq!(extraction.items[0].fields.get("id").map(String::as_str), Some("111"));
        let requests = observed.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].url(), api_url);
        let parsed = Url::parse(requests[1].url()).unwrap();
        let query: std::collections::BTreeMap<String, String> =
            parsed.query_pairs().into_owned().collect();
        assert_eq!(query.get("secUid").map(String::as_str), Some(TEST_SEC_UID));
        assert_eq!(query.get("type").map(String::as_str), Some("1"));
        assert_eq!(query.get("count").map(String::as_str), Some("15"));
        assert_eq!(query.get("cursor").map(String::as_str), Some("1700000000000"));
    }

    #[tokio::test]
    async fn populated_profile_with_zero_api_items_fails_instead_of_silent_success() {
        let profile_url = "https://www.tiktok.com/@alice";
        let mut transport = ReplayTransport::new();
        transport.insert(
            "GET",
            profile_url,
            ReplayResponse::new(200, profile_rehydration_html(2)),
        );
        let api_url = item_list_url(
            "creator/item_list",
            &[("secUid", TEST_SEC_UID), ("type", "1"), ("count", "15")],
            "1700000000000",
        );
        transport.insert(
            "GET",
            &api_url,
            ReplayResponse::new(
                200,
                serde_json::json!({"itemList": [], "hasMorePrevious": false}).to_string(),
            ),
        );
        let client = replay_test_client(transport);
        let config = replay_test_config();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let err = TiktokExtractor
            .extract(&ctx, Url::parse("https://www.tiktok.com/@alice").unwrap())
            .await
            .expect_err("populated profile zero items must fail");
        let message = err.to_string();
        assert!(message.contains("profile reports 2 post(s)"), "{message}");
        assert!(message.contains("zero items"), "{message}");
    }

    #[tokio::test]
    async fn api_error_codes_are_propagated_not_swallowed() {
        let profile_url = "https://www.tiktok.com/@alice";
        let mut transport = ReplayTransport::new();
        transport.insert(
            "GET",
            profile_url,
            ReplayResponse::new(200, profile_rehydration_html(1)),
        );
        let api_url = item_list_url(
            "creator/item_list",
            &[("secUid", TEST_SEC_UID), ("type", "1"), ("count", "15")],
            "1700000000000",
        );
        transport.insert(
            "GET",
            &api_url,
            ReplayResponse::new(
                200,
                serde_json::json!({"statusCode": 10222, "statusMsg": "private"}).to_string(),
            ),
        );
        let client = replay_test_client(transport);
        let config = replay_test_config();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let err = TiktokExtractor
            .extract(&ctx, Url::parse("https://www.tiktok.com/@alice").unwrap())
            .await
            .expect_err("API error must propagate");
        let message = err.to_string();
        assert!(message.contains("API error 10222"), "{message}");
        assert!(message.contains("private"), "{message}");
    }

    #[tokio::test]
    async fn repost_feed_progresses_cursor_and_deduplicates_items() {
        let profile_url = "https://www.tiktok.com/@alice";
        let extra = [
            ("secUid", TEST_SEC_UID),
            ("post_item_list_request_type", "0"),
            ("needPinnedItemIds", "false"),
            ("count", "15"),
        ];
        let url0 = item_list_url("repost/item_list", &extra, "0");
        let url1 = item_list_url("repost/item_list", &extra, "1");
        let item = |id: &str| {
            serde_json::json!({
                "id": id,
                "createTime": "1700000001",
                "author": {"uniqueId": "alice"},
                "video": {"playAddr": format!("https://v16.example/{id}.mp4")}
            })
        };
        let mut transport = ReplayTransport::new();
        transport.insert(
            "GET",
            profile_url,
            ReplayResponse::new(200, profile_rehydration_html(1)),
        );
        transport.insert(
            "GET",
            &url0,
            ReplayResponse::new(
                200,
                serde_json::json!({"itemList": [item("111")], "hasMore": true}).to_string(),
            ),
        );
        transport.insert(
            "GET",
            &url1,
            ReplayResponse::new(
                200,
                serde_json::json!({"itemList": [item("111"), item("222")], "hasMore": false})
                    .to_string(),
            ),
        );
        let observed = transport.clone();
        let client = replay_test_client(transport);
        let config = replay_test_config();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let extraction = TiktokExtractor
            .extract(&ctx, Url::parse("https://www.tiktok.com/@alice/reposts").unwrap())
            .await
            .expect("repost feed extraction");
        assert_eq!(extraction.items.len(), 2);
        assert_eq!(extraction.items[0].url, "https://v16.example/111.mp4");
        assert_eq!(extraction.items[1].url, "https://v16.example/222.mp4");
        let requests = observed.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1].url(), url0);
        assert_eq!(requests[2].url(), url1);
    }

    #[test]
    fn parse_item_list_honors_content_options_and_range() {
        let data = serde_json::json!({
            "items": [
                {
                    "id": "1",
                    "createTime": "1700000000",
                    "author": {"uniqueId": "alice"},
                    "imagePost": {"images": [{"imageURL": {"urlList": ["https://p16.example/1.jpeg"]}}]},
                    "music": {"playUrl": "https://sf16.example/audio.mp3"}
                },
                {
                    "id": "2",
                    "createTime": "1700000001",
                    "author": {"uniqueId": "alice"},
                    "video": {
                        "playAddr": "https://v16.example/video.mp4",
                        "cover": "https://p16.example/cover.jpg",
                        "subtitleInfos": [
                            {"Url": "https://sf16.example/sub.vtt", "Source": "ASR", "LanguageCodeName": "en"}
                        ]
                    }
                }
            ]
        });
        let options = TikTokOptions {
            photos: false,
            audio: false,
            videos: "true".into(),
            covers: "all".into(),
            subtitles: Some(vec!["ASR".into()]),
            ranges: Some(vec![(2, Some(2))]),
            ytdl: false,
        };
        let items = parse_item_list_with_options(&data, "alice", &options);
        assert!(items.iter().all(|item| item.fields.get("id").map(String::as_str) == Some("2")));
        assert!(items.iter().any(|item| item.fields.get("type").map(String::as_str) == Some("video")));
        assert!(items.iter().any(|item| item.fields.get("type").map(String::as_str) == Some("cover")));
        assert!(items.iter().any(|item| item.fields.get("type").map(String::as_str) == Some("subtitle")));
    }

}
