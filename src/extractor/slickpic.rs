use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

pub struct SlickpicExtractor;

enum Mode {
    Album { user: String, album: String },
    User { user: String },
}

struct AlbumPageMeta {
    title: String,
    user: String,
    tk: String,
    shd: String,
    aid: String,
    uid: String,
}

fn is_user_sub(sub: &str) -> bool {
    !sub.is_empty() && sub.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let user = host.strip_suffix(".slickpic.com")?;
    if !is_user_sub(user) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["albums", album, ..] if !album.is_empty() => Some(Mode::Album {
            user: user.to_string(),
            album: (*album).to_string(),
        }),
        [] | ["gallery"] => Some(Mode::User {
            user: user.to_string(),
        }),
        _ => None,
    }
}

fn split_nameext(name: &str) -> (String, String) {
    let base = name.rsplit('/').next().unwrap_or(name);
    match base.rsplit_once('.') {
        Some((stem, ext)) if !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (base.to_string(), String::new()),
    }
}

fn json_id(value: Option<&Value>) -> String {
    value
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_i64().map(|n| n.to_string()))
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default()
}

fn extract_next<'a>(cursor: &mut &'a str, full: &'a str, begin: &str, end: &str) -> &'a str {
    if let Some(pos) = cursor.find(begin) {
        let after = &cursor[pos + begin.len()..];
        if let Some(stop) = after.find(end) {
            *cursor = &after[stop + end.len()..];
            return &after[..stop];
        }
    }
    between(full, begin, end)
}

fn parse_album_meta(html: &str) -> AlbumPageMeta {
    let mut cursor = html;
    let raw_title = unescape_html(extract_next(&mut cursor, html, "<title>", "</title>"));
    let (title, user) = match raw_title.rsplit_once(" by ") {
        Some((t, u)) => (t.trim().to_string(), u.trim().to_string()),
        None => (String::new(), raw_title.trim().to_string()),
    };
    let tk = extract_next(&mut cursor, html, "tk = \"", "\"").to_string();
    let shd = extract_next(&mut cursor, html, "shd = \"", "\"").to_string();
    let aid = extract_next(&mut cursor, html, "data-aid=\"", "\"").to_string();
    let uid = extract_next(&mut cursor, html, "data-uid=\"", "\"").to_string();
    AlbumPageMeta {
        title,
        user,
        tk,
        shd,
        aid,
        uid,
    }
}

fn album_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="([^"]*/albums/[^"]+)""#).unwrap())
}

fn extract_user_albums(html: &str, root: &str) -> Vec<String> {
    let prefix = format!("{root}/albums/");
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for cap in album_href_re().captures_iter(html) {
        let href = unescape_html(&cap[1]);
        let full = join_url(root, &href);
        if full.starts_with(&prefix) && seen.insert(full.clone()) {
            queue.push(full);
        }
    }
    queue
}

fn parse_album_images(
    resp: &Value,
    meta: &AlbumPageMeta,
    user_nick: &str,
    root: &str,
    referer: &str,
) -> Vec<MediaItem> {
    let Some(list) = resp.get("list").and_then(Value::as_array) else {
        return Vec::new();
    };
    let album_title = unescape_html(&meta.title);
    let user_name = if meta.user.is_empty() {
        user_nick.to_string()
    } else {
        unescape_html(&meta.user)
    };
    let album_dir = format!("{} {}", meta.aid, album_title).trim().to_string();
    let count = list.len();
    let mut items = Vec::with_capacity(count);

    for (idx, img) in list.iter().enumerate() {
        let Some(url_rsz) = img
            .get("url_rsz")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(fname) = img
            .get("fname")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let num = idx + 1;
        let media_url = join_url(root, &format!("{}/o/{fname}", url_rsz.trim_end_matches('/')));
        let id = json_id(img.get("id"));
        let img_title = img.get("title").and_then(Value::as_str).unwrap_or("");
        let descr = img.get("descr").and_then(Value::as_str).unwrap_or("");
        let width = json_id(img.get("width"));
        let height = json_id(img.get("height"));
        let (stem, ext_from_name) = split_nameext(fname);
        let extension = if ext_from_name.is_empty() {
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
        } else {
            ext_from_name
        };
        let filename = if img_title.is_empty() {
            format!("{num:03}_{id}")
        } else {
            format!("{num:03}_{id}_{img_title}")
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "slickpic".into());
        fields.insert("id".into(), id);
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        if !width.is_empty() {
            fields.insert("width".into(), width);
        }
        if !height.is_empty() {
            fields.insert("height".into(), height);
        }
        fields.insert("title".into(), img_title.to_string());
        fields.insert("description".into(), descr.to_string());
        fields.insert("album_id".into(), meta.aid.clone());
        fields.insert("album_title".into(), album_title.clone());
        fields.insert(
            "album".into(),
            serde_json::json!({"id": meta.aid.clone(), "title": album_title.clone()}).to_string(),
        );
        fields.insert("album_dir".into(), album_dir.clone());
        fields.insert("user_id".into(), meta.uid.clone());
        fields.insert("user_name".into(), user_name.clone());
        fields.insert("user_nick".into(), user_nick.to_string());
        fields.insert(
            "user".into(),
            serde_json::json!({"name": user_name.clone()}).to_string(),
        );
        fields.insert("original_filename".into(), stem);
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), extension);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }
    items
}

#[async_trait]
impl Extractor for SlickpicExtractor {
    fn name(&self) -> &'static str {
        "SlickPic"
    }

    fn category(&self) -> &'static str {
        "slickpic"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[name]}/{album[id]} {album[title]}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}_{id}{title:?_//}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported slickpic URL: {url}"))?;
        match mode {
            Mode::User { user } => {
                let root = format!("https://{user}.slickpic.com");
                let gallery_url = format!("{root}/gallery?viewer");
                let html = ctx.client.get_text(&gallery_url, &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: extract_user_albums(&html, &root),
                })
            }
            Mode::Album { user, album } => {
                let root = format!("https://{user}.slickpic.com");
                let page_url = format!("{root}/albums/{album}/?wallpaper");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let meta = parse_album_meta(&html);
                if meta.aid.is_empty() || meta.uid.is_empty() {
                    return Err(anyhow!("slickpic {user}/{album}: missing aid/uid metadata"));
                }
                let tm = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                let tm_str = format!("{tm:.3}");
                let form = [
                    ("tm", tm_str.as_str()),
                    ("tk", meta.tk.as_str()),
                    ("shd", meta.shd.as_str()),
                    ("aid", meta.aid.as_str()),
                    ("uid", meta.uid.as_str()),
                    ("col", "0"),
                    ("sys", album.as_str()),
                    ("vw", "1280"),
                    ("vh", "1024"),
                    ("skey", ""),
                    ("viewer", "false"),
                    ("pub", "1"),
                    ("sng", "0"),
                    ("whq", "1"),
                ];
                let api_url = format!("{root}/xhr/photo/get/list");
                let resp = ctx
                    .client
                    .post_form_json(&api_url, &form, &[("Referer", &page_url)])
                    .await?;
                Ok(Extraction {
                    items: parse_album_images(&resp, &meta, &user, &root, &page_url),
                    queue: Vec::new(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.slickpic.com/").unwrap()),
            Some(Mode::User { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.slickpic.com/gallery").unwrap()),
            Some(Mode::User { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.slickpic.com/albums/Summer-Trip/").unwrap()),
            Some(Mode::Album { user, album }) if user == "alice" && album == "Summer-Trip"
        ));
        assert!(parse_mode(&Url::parse("https://slickpic.com/").unwrap()).is_none());
    }

    #[test]
    fn parses_album_html_and_list() {
        let html = r#"
<title>Sunset &amp; Sea by Alice Smith</title>
<script>var tk = "tok123"; var shd = "shd456";</script>
<div data-aid="77" data-uid="88"></div>
<a href="https://alice.slickpic.com/albums/Sunset/">Link</a>
"#;
        let meta = parse_album_meta(html);
        assert_eq!(meta.title, "Sunset & Sea");
        assert_eq!(meta.user, "Alice Smith");
        assert_eq!(meta.tk, "tok123");
        assert_eq!(meta.shd, "shd456");
        assert_eq!(meta.aid, "77");
        assert_eq!(meta.uid, "88");

        let albums = extract_user_albums(html, "https://alice.slickpic.com");
        assert_eq!(albums, vec!["https://alice.slickpic.com/albums/Sunset/"]);

        let list = json!({
            "list": [
                {
                    "id": 9001,
                    "url_rsz": "https://cdn.slickpic.com/abc",
                    "fname": "IMG_001.JPG",
                    "width": 1920,
                    "height": 1080,
                    "title": "Wave",
                    "descr": "Ocean"
                }
            ]
        });
        let items = parse_album_images(
            &list,
            &meta,
            "alice",
            "https://alice.slickpic.com",
            "https://alice.slickpic.com/albums/Sunset/",
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://cdn.slickpic.com/abc/o/IMG_001.JPG");
        assert_eq!(items[0].fields["filename"], "001_9001_Wave");
        assert_eq!(items[0].fields["extension"], "jpg");
        assert_eq!(items[0].fields["album_dir"], "77 Sunset & Sea");
    }
}
