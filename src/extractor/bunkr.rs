use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extractor, Extraction, MediaItem,
};

const ROOT_API: &str = "https://dl.bunkr.cr";
const ROOT_SIGN: &str = "https://glb-apisign.cdn.cr";

enum Mode {
    Album { id: String },
    File { path: String },
}

pub struct BunkrExtractor;

fn is_bunkr_host(url: &Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if host == "get.bunkrr.su" {
        return true;
    }
    let stripped = host.strip_prefix("app.").unwrap_or(&host);
    let Some((name, tld)) = stripped.split_once('.') else {
        return false;
    };
    let name_ok = name
        .strip_prefix("bunkr")
        .is_some_and(|rest| rest.chars().all(|ch| ch == 'r'));
    let tld_ok = matches!(
        tld,
        "ac" | "ax"
            | "black"
            | "cat"
            | "ci"
            | "cr"
            | "fi"
            | "is"
            | "la"
            | "media"
            | "org"
            | "ph"
            | "pk"
            | "ps"
            | "red"
            | "ru"
            | "si"
            | "site"
            | "sk"
            | "su"
            | "to"
            | "ws"
    );
    name_ok && tld_ok
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_bunkr_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["a", id] => Some(Mode::Album { id: (*id).to_string() }),
        ["f", ..] | ["v", ..] | ["i", ..] | ["d", ..] => Some(Mode::File {
            path: url.path().to_string(),
        }),
        _ => None,
    }
}

fn file_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="((?:https?://[^"]+)?/(?:f|v|i|d)/[^"]+)""#).unwrap())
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

fn direct_media_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:src|href)="(https://[^"]+\.(?:jpg|jpeg|png|gif|webp|mp4|webm|mov)(?:\?[^"]*)?)""#).unwrap()
    })
}

fn decrypt_xor_url(enc: &str, ts: i64) -> Result<String> {
    let raw = STANDARD
        .decode(enc)
        .map_err(|e| anyhow!("bunkr invalid base64 file URL: {e}"))?;
    let key = format!("SECRET_KEY_{}", ts.div_euclid(3600));
    let kb = key.as_bytes();
    let decoded: Vec<u8> = raw
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ kb[i % kb.len()])
        .collect();
    String::from_utf8(decoded).map_err(|e| anyhow!("bunkr decrypted URL is not UTF-8: {e}"))
}

fn parse_js_string(s: &str, marker: &str) -> Option<String> {
    let start = s.find(marker)? + marker.len();
    let rest = &s[start..];
    let qpos = rest.find('"')?;
    let token = &rest[qpos..];
    let mut esc = false;
    let mut end = None;
    for (i, c) in token.char_indices().skip(1) {
        if esc {
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == '"' {
            end = Some(i + c.len_utf8());
            break;
        }
    }
    serde_json::from_str(&token[..end?]).ok()
}

fn parse_album_date(raw: &str) -> String {
    let mut it = raw.split_whitespace();
    let (Some(t), Some(d)) = (it.next(), it.next()) else {
        return raw.to_string();
    };
    let parts: Vec<&str> = d.split('/').collect();
    if parts.len() != 3 {
        return raw.to_string();
    }
    format!("{}-{}-{}T{}Z", parts[2], parts[1], parts[0], t)
}

#[derive(Debug, Default)]
struct AlbumFile {
    id: String,
    name: String,
    slug: String,
    uuid: String,
    size: String,
    date: String,
}

fn parse_album_items(page: &str) -> Vec<AlbumFile> {
    let Some(start) = page.find("window.albumFiles = [") else {
        return Vec::new();
    };
    let rest = &page[start..];
    let block = &rest[..rest.find("</script>").unwrap_or(rest.len())];
    let idxs: Vec<usize> = block.match_indices(" id: ").map(|(i, _)| i).collect();
    let mut out = Vec::new();
    for (n, &i) in idxs.iter().enumerate() {
        let end = idxs.get(n + 1).copied().unwrap_or(block.len());
        let item = &block[i..end];
        let id = between(item, " id: ", ",").trim().to_string();
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let name = parse_js_string(item, "original:")
            .or_else(|| parse_js_string(item, "name:"))
            .unwrap_or_default();
        let name_field = parse_js_string(item, "name:").unwrap_or_default();
        let size = item
            .find("size:")
            .map(|p| {
                item[p + 5..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
            })
            .unwrap_or_default();
        out.push(AlbumFile {
            id,
            uuid: name_field.split('.').next().unwrap_or("").to_string(),
            slug: parse_js_string(item, "slug:").unwrap_or_default(),
            date: parse_js_string(item, "timestamp:").map(|s| parse_album_date(&s)).unwrap_or_default(),
            name,
            size,
        });
    }
    out
}

fn bunkr_endpoint(ctx: &Ctx<'_>) -> String {
    match ctx.config.extractor_value("bunkr", "endpoint").and_then(Value::as_str) {
        Some(ep) if ep.starts_with('/') => format!("{ROOT_API}{ep}"),
        Some(ep) if !ep.is_empty() => ep.to_string(),
        _ => format!("{ROOT_API}/api/_001_v2"),
    }
}

/// Ask the CDN signer for a short-lived token so the file host accepts the
/// request. Unsigned `cdn.cr` URLs answer `403 {"error":"forbidden"}`.
async fn sign_media_url(
    ctx: &Ctx<'_>,
    mediafiles: &str,
    path: &str,
    original: Option<&str>,
) -> Option<String> {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("path", path)
        .finish();
    let referer = format!("{ROOT_API}/");
    let sign = ctx
        .client
        .get_json(
            &format!("{ROOT_SIGN}/sign?{query}"),
            &[("Referer", &referer), ("Origin", ROOT_API)],
        )
        .await
        .ok()?;
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in sign.as_object()? {
        let rendered = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            _ => continue,
        };
        params.append_pair(key, &rendered);
    }
    if let Some(name) = original.filter(|name| !name.is_empty()) {
        params.append_pair("n", name);
    }
    Some(format!("{mediafiles}{path}?{}", params.finish()))
}

async fn fetch_file_url(ctx: &Ctx<'_>, endpoint: &str, data_id: &str) -> Result<String> {
    let api_referer = format!("{ROOT_API}/");
    let data = ctx
        .client
        .post_json(
            endpoint,
            &json!({"id": data_id}),
            &[("Referer", &api_referer), ("Origin", ROOT_API)],
        )
        .await?;
    if let (Some(mediafiles), Some(path)) = (
        data.get("mediafiles")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty()),
        data.get("path")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty()),
    ) {
        let original = data.get("original").and_then(Value::as_str);
        if let Some(url) = sign_media_url(ctx, mediafiles, path, original).await {
            return Ok(url);
        }
    }
    let url = data.get("url").and_then(Value::as_str).unwrap_or("");
    if url.is_empty() {
        bail!("bunkr file {data_id}: empty URL in API response");
    }
    if data.get("encrypted").and_then(Value::as_bool).unwrap_or(false) {
        let ts = data.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
        decrypt_xor_url(url, ts)
    } else {
        Ok(url.to_string())
    }
}

fn file_fields(
    album_id: &str,
    album_name: &str,
    album_size: &str,
    count: usize,
    file: &AlbumFile,
    media_url: &str,
) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "bunkr".into());
    fields.insert("id".into(), file.id.clone());
    fields.insert("album_id".into(), album_id.to_string());
    fields.insert("album_name".into(), album_name.to_string());
    if !album_size.is_empty() {
        fields.insert("album_size".into(), album_size.to_string());
    }
    fields.insert("count".into(), count.to_string());
    fields.insert("name".into(), file.name.clone());
    fields.insert("slug".into(), file.slug.clone());
    fields.insert("uuid".into(), file.uuid.clone());
    if !file.size.is_empty() {
        fields.insert("size".into(), file.size.clone());
    }
    if !file.date.is_empty() {
        fields.insert("date".into(), file.date.clone());
    }
    let stem = file
        .slug
        .rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| file.name.clone());
    fields.insert("filename".into(), stem);
    fields.insert(
        "extension".into(),
        extension_from_url(media_url)
            .or_else(|| extension_from_url(&file.name))
            .unwrap_or_else(|| "bin".into()),
    );
    fields
}

#[async_trait]
impl Extractor for BunkrExtractor {
    fn name(&self) -> &'static str {
        "Bunkr"
    }

    fn category(&self) -> &'static str {
        "bunkr"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported bunkr URL"))?;
        let host_root = format!(
            "{}://{}",
            url.scheme(),
            url.host_str().unwrap_or("")
        );
        match mode {
            Mode::Album { id } => {
                let page_url = format!("{host_root}/a/{id}?advanced=1");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let files = parse_album_items(&html);
                if !files.is_empty() {
                    let album_name = og_value(&html, "og:title")
                        .map(|t| unescape_html(&unescape_html(&t)))
                        .unwrap_or_default();
                    let album_size =
                        between(&html, "<span class=\"font-semibold\">(", ")").trim().to_string();
                    let endpoint = bunkr_endpoint(ctx);
                    let count = files.len();
                    let mut items = Vec::with_capacity(count);
                    for file in &files {
                        match fetch_file_url(ctx, &endpoint, &file.id).await {
                            Ok(media_url) => items.push(MediaItem {
                                url: media_url.clone(),
                                fields: file_fields(&id, &album_name, &album_size, count, file, &media_url),
                                referer: Some(format!("{ROOT_API}/")),
                            }),
                            Err(e) => {
                                eprintln!("warning: [bunkr] file {} failed: {e:#}", file.id);
                            }
                        }
                    }
                    return Ok(Extraction { items, queue: Vec::new() });
                }
                // Fallback: scrape file links / direct media URLs.
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for cap in file_link_re().captures_iter(&html) {
                    let absolute = join_url(&host_root, &cap[1]);
                    if seen.insert(absolute.clone()) {
                        queue.push(absolute);
                    }
                }
                if queue.is_empty() {
                    for cap in direct_media_re().captures_iter(&html) {
                        let absolute = cap[1].to_string();
                        if seen.insert(absolute.clone()) {
                            queue.push(absolute);
                        }
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::File { path } => {
                let page_url = format!("{host_root}{path}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let data_id = between(&html, "data-file-id=\"", "\"");
                if !data_id.is_empty() {
                    let endpoint = bunkr_endpoint(ctx);
                    if let Ok(media_url) = fetch_file_url(ctx, &endpoint, data_id).await {
                        let h1 = between(&html, "<h1", "<");
                        let name_raw = h1.rsplit('>').next().unwrap_or("");
                        let name = percent_decode_str(&unescape_html(name_raw)).decode_utf8_lossy().into_owned();
                        let slug = path.rsplit('/').next().unwrap_or("").to_string();
                        let uuid = between(&html, "/thumbs/", ".").to_string();
                        let file = AlbumFile {
                            id: data_id.to_string(),
                            name,
                            slug,
                            uuid,
                            size: String::new(),
                            date: String::new(),
                        };
                        let (album_id, album_name, album_size) =
                            match between(&html, "href=\"../a/", "\"").split('/').next() {
                                Some(aid) if !aid.is_empty() => {
                                    let info_url = format!("{host_root}/a/{aid}");
                                    match ctx.client.get_text(&info_url, &[]).await {
                                        Ok(info) => (
                                            aid.to_string(),
                                            og_value(&info, "og:title")
                                                .map(|t| unescape_html(&unescape_html(&t)))
                                                .unwrap_or_default(),
                                            between(&info, "<span class=\"font-semibold\">(", ")").trim().to_string(),
                                        ),
                                        Err(_) => (aid.to_string(), String::new(), String::new()),
                                    }
                                }
                                _ => (String::new(), String::new(), String::new()),
                            };
                        return Ok(Extraction {
                            items: vec![MediaItem {
                                fields: file_fields(&album_id, &album_name, &album_size, 1, &file, &media_url),
                                referer: Some(format!("{ROOT_API}/")),
                                url: media_url,
                            }],
                            queue: Vec::new(),
                        });
                    }
                }
                let media = og_value(&html, "og:video")
                    .or_else(|| og_value(&html, "og:image"));
                let Some(media_url) = media else {
                    return Ok(Extraction::default());
                };
                let stem = media_url
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .unwrap_or_else(|| "file".into());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "bunkr".into());
                fields.insert(
                    "id".into(),
                    path.rsplit('/').next().unwrap_or("").to_string(),
                );
                fields.insert("slug".into(), stem.clone());
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&media_url).unwrap_or_else(|| "bin".into()),
                );
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(page_url),
                    }],
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_album_and_file_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://bunkr.si/a/AbC123").unwrap()),
            Some(Mode::Album { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://bunkr.cr/f/name.jpg").unwrap()),
            Some(Mode::File { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/a/x").unwrap()).is_none());
    }

    #[test]
    fn parses_album_items_and_decrypts() {
        let page = r#"window.albumFiles = [ { id: 1044478 , name: "test-x-QjgneIQv.png", original: "test-x.png", slug: "test-x-QjgneIQv.png", type: "image/png", extension: "Image", size: 182 , timestamp: "15:57:30 21/12/2021", thumbnail: "https://static.example/thumbs/test-x-QjgneIQv.png" } ];</script>"#;
        let files = parse_album_items(page);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].id, "1044478");
        assert_eq!(files[0].name, "test-x.png");
        assert_eq!(files[0].slug, "test-x-QjgneIQv.png");
        assert_eq!(files[0].size, "182");
        assert_eq!(files[0].date, "2021-12-21T15:57:30Z");

        let dec = decrypt_xor_url(
            "OzE3IjZucGQmbD1BFFsaUFE9ayAgaiA6ODF0vLe/2raK1tDNbnBjanIaLz4xUXBoQh1FPSI=",
            1797969597,
        )
        .unwrap();
        assert_eq!(dec, "https://c5bu-b.cdn.cr/test-テスト-\"&>-QjgneIQv.png");
    }
}
