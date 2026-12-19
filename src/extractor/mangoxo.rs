use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use md5::{Digest, Md5};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.mangoxo.com";
const SECRET_KEY: &str = "340836904";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Album { album_id: String },
    Channel { user: String },
}

struct AlbumMeta {
    channel_id: String,
    channel_name: String,
    channel_cover: String,
    album_id: String,
    album_name: String,
    album_date: String,
    album_description: String,
    count: String,
}

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let Some(start) = self.rest.find(begin).map(|i| i + begin.len()) else {
            return "";
        };
        let after = &self.rest[start..];
        let Some(stop) = after.find(end) else {
            return "";
        };
        self.rest = &after[stop + end.len()..];
        &after[..stop]
    }
}

pub struct MangoxoExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("mangoxo.com") | Some("www.mangoxo.com")
    )
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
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
        ["album", album_id, ..] if is_word(album_id) => Some(Mode::Album {
            album_id: (*album_id).to_string(),
        }),
        [user, "album", ..] if is_word(user) => Some(Mode::Channel {
            user: (*user).to_string(),
        }),
        _ => None,
    }
}

fn sign_by_md5(username: &str, password: &str, token: &str, timestamp: u64) -> Vec<(String, String)> {
    let mut params = vec![
        ("username".to_string(), username.to_string()),
        ("password".to_string(), password.to_string()),
        ("token".to_string(), token.to_string()),
        ("timestamp".to_string(), timestamp.to_string()),
    ];
    let mut sorted = params.clone();
    sorted.sort();
    let mut query = sorted
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    query.push_str("&secretKey=");
    query.push_str(SECRET_KEY);

    let digest = Md5::digest(query.as_bytes());
    let mut sign = String::with_capacity(32);
    for byte in digest {
        let _ = write!(&mut sign, "{byte:02X}");
    }
    params.push(("sign".to_string(), sign));
    params
}

fn config_str(ctx: &Ctx<'_>, key: &str) -> String {
    ctx.config
        .extractor_value("mangoxo", key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

async fn ensure_login(ctx: &Ctx<'_>) -> Result<()> {
    if ctx.client.cookie_value(ROOT, "SESSION").is_some() {
        return Ok(());
    }
    let username = config_str(ctx, "username");
    if username.is_empty() {
        return Ok(());
    }
    let password = config_str(ctx, "password");
    if password.is_empty() {
        bail!("mangoxo login requires password");
    }

    let login_page_url = format!("{ROOT}/login");
    let page = ctx.client.get_text(&login_page_url, &[]).await?;
    let token = between(&page, "id=\"loginToken\" value=\"", "\"");
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let signed_params = sign_by_md5(&username, &password, token, ts);
    let form: Vec<(&str, &str)> = signed_params
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let resp = ctx
        .client
        .post_form_json(
            &format!("{ROOT}/api/login"),
            &form,
            &[
                ("X-Requested-With", "XMLHttpRequest"),
                ("Referer", login_page_url.as_str()),
            ],
        )
        .await?;

    let ok = match resp.get("result") {
        Some(Value::Number(n)) => n.to_string() == "1",
        Some(Value::String(s)) => s == "1",
        _ => false,
    };
    if !ok {
        let msg = resp
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("authentication failed");
        bail!("mangoxo login failed: {msg}");
    }
    Ok(())
}

fn parse_total_pages(page: &str) -> usize {
    between(page, "total :", ",")
        .trim()
        .parse::<usize>()
        .unwrap_or(1)
        .max(1)
}

fn parse_album_metadata(album_id: &str, page: &str) -> AlbumMeta {
    let mut c = Cursor::new(page);
    let title = unescape_html(c.extr("<img id=\"cover-img\" alt=\"", "\""));
    let cid = c
        .extr("href=\"https://www.mangoxo.com/user/", "\"")
        .to_string();
    let cname = unescape_html(c.extr("<img alt=\"", "\""));
    let cover = c.extr(" src=\"", "\"").to_string();
    let count = c.extr("id=\"pic-count\">", "<").trim().to_string();
    let date = c
        .extr("class=\"fa fa-calendar\"></i>", "<")
        .trim()
        .to_string();
    let descr = unescape_html(c.extr("<pre>", "</pre>"));

    AlbumMeta {
        channel_id: cid,
        channel_name: cname,
        channel_cover: cover,
        album_id: album_id.to_string(),
        album_name: title,
        album_date: date,
        album_description: descr,
        count,
    }
}

fn extract_all<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    while let Some(start) = text.find(begin).map(|i| i + begin.len()) {
        let after = &text[start..];
        let Some(stop) = after.find(end) else {
            break;
        };
        out.push(&after[..stop]);
        text = &after[stop + end.len()..];
    }
    out
}

fn parse_album_page_paths(page: &str) -> Vec<String> {
    extract_all(page, "class=\"lightgallery-item\" href=\"", "\"")
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn build_album_items(meta: &AlbumMeta, paths: Vec<String>, page_url: &str) -> Vec<MediaItem> {
    let mut items = Vec::with_capacity(paths.len());
    for (idx, path) in paths.into_iter().enumerate() {
        let num = idx + 1;
        let id = between(&path, "=", "&").to_string();
        let target = path.rsplit_once("url=").map(|(_, u)| u).unwrap_or(&path);
        let media_url = format!("{ROOT}/external/{target}");
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "mangoxo".into());
        fields.insert("channel_id".into(), meta.channel_id.clone());
        fields.insert("channel_name".into(), meta.channel_name.clone());
        fields.insert("channel_cover".into(), meta.channel_cover.clone());
        fields.insert(
            "channel".into(),
            serde_json::json!({"id": meta.channel_id.clone(), "name": meta.channel_name.clone()}).to_string(),
        );
        fields.insert(
            "album".into(),
            serde_json::json!({"id": meta.album_id.clone(), "name": meta.album_name.clone()}).to_string(),
        );
        fields.insert("album_id".into(), meta.album_id.clone());
        fields.insert("album_name".into(), meta.album_name.clone());
        fields.insert("album_date".into(), meta.album_date.clone());
        fields.insert("album_description".into(), meta.album_description.clone());
        fields.insert("count".into(), meta.count.clone());
        fields.insert("id".into(), id);
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{}_{num:03}", meta.album_id));
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

fn parse_channel_albums(page: &str) -> Vec<String> {
    extract_all(page, "<a class=\"link black\" href=\"", "\"")
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(|href| join_url(ROOT, &unescape_html(href)))
        .collect()
}

#[async_trait]
impl Extractor for MangoxoExtractor {
    fn name(&self) -> &'static str {
        "Mangoxo"
    }

    fn category(&self) -> &'static str {
        "mangoxo"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{channel[name]}/{album[name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{album[id]}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{album_id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported mangoxo URL: {url}"))?;
        ensure_login(ctx).await?;

        match mode {
            Mode::Album { album_id } => {
                let base_url = format!("{ROOT}/album/{album_id}/");
                let mut page = ctx.client.get_text(&base_url, &[]).await?;
                let meta = parse_album_metadata(&album_id, &page);
                let total = parse_total_pages(&page).min(1000);

                let mut paths = Vec::new();
                let mut seen = HashSet::new();
                for num in 1usize..=total {
                    let mut added = 0usize;
                    for p in parse_album_page_paths(&page) {
                        if seen.insert(p.clone()) {
                            paths.push(p);
                            added += 1;
                        }
                    }
                    if num >= total || (num > 1 && added == 0) {
                        break;
                    }
                    let next_url = format!("{base_url}{}", num + 1);
                    page = ctx.client.get_text(&next_url, &[]).await?;
                }

                Ok(Extraction {
                    items: build_album_items(&meta, paths, &base_url),
                    queue: Vec::new(),
                })
            }
            Mode::Channel { user } => {
                let base_url = format!("{ROOT}/{user}/album/");
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                let mut total = 1usize;

                for num in 1usize..=1000 {
                    let page_url = format!("{base_url}{num}");
                    let page = ctx.client.get_text(&page_url, &[]).await?;
                    if num == 1 {
                        total = parse_total_pages(&page).min(1000);
                    }
                    let mut added = 0usize;
                    for link in parse_channel_albums(&page) {
                        if seen.insert(link.clone()) {
                            queue.push(link);
                            added += 1;
                        }
                    }
                    if num >= total || (num > 1 && added == 0) {
                        break;
                    }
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
    fn matches_mangoxo_routes() {
        assert_eq!(
            parse_mode(&Url::parse("https://www.mangoxo.com/album/Abc123").unwrap()),
            Some(Mode::Album {
                album_id: "Abc123".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://mangoxo.com/alice_1/album").unwrap()),
            Some(Mode::Channel {
                user: "alice_1".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://www.mangoxo.com/login").unwrap()).is_none());
    }

    #[test]
    fn computes_md5_login_signature_and_parses_html() {
        let params = sign_by_md5("alice", "secret", "tok123", 1_700_000_000);
        let sign = params
            .iter()
            .find(|(k, _)| k == "sign")
            .map(|(_, v)| v.as_str())
            .unwrap();
        // password=secret&timestamp=1700000000&token=tok123&username=alice&secretKey=340836904
        let expected_raw = "password=secret&timestamp=1700000000&token=tok123&username=alice&secretKey=340836904";
        let expected_digest = Md5::digest(expected_raw.as_bytes());
        let mut expected_hex = String::new();
        for b in expected_digest {
            let _ = write!(&mut expected_hex, "{b:02X}");
        }
        assert_eq!(sign, expected_hex);
        assert_eq!(sign.len(), 32);

        let html = r#"
            <img id="cover-img" alt="Album &amp; One">
            <a href="https://www.mangoxo.com/user/u42"><img alt="Author"><img src="https://cdn.example/c.jpg"></a>
            <span id="pic-count">2</span>
            <i class="fa fa-calendar"></i>2024.06.01 12:00</span>
            <pre>Desc &amp; more</pre>
            <a class="lightgallery-item" href="/redirect?id=55&url=img/01.jpg"></a>
            <a class="lightgallery-item" href="/redirect?id=56&url=img/02.png"></a>
            <script>total : 1,</script>
        "#;
        assert_eq!(parse_total_pages(html), 1);
        let meta = parse_album_metadata("alb9", html);
        assert_eq!(meta.album_name, "Album & One");
        assert_eq!(meta.channel_id, "u42");
        assert_eq!(meta.channel_name, "Author");
        assert_eq!(meta.count, "2");
        let paths = parse_album_page_paths(html);
        let items = build_album_items(&meta, paths, "https://www.mangoxo.com/album/alb9/");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://www.mangoxo.com/external/img/01.jpg");
        assert_eq!(items[0].fields["id"], "55");
        assert_eq!(items[1].fields["extension"], "png");
    }
}
