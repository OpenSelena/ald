use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use tokio::sync::mpsc;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://hotleak.vip";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Post {
        creator: String,
        kind: String,
        id: String,
    },
    Creator {
        creator: String,
    },
    Category {
        category: String,
        query: String,
    },
    Search {
        query: String,
    },
}

pub struct HotleakExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("hotleak.vip") | Some("www.hotleak.vip")
    )
}

fn is_reserved_category(seg: &str) -> bool {
    matches!(seg, "hot" | "creators" | "videos" | "photos")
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
        [creator, kind, id]
            if !is_reserved_category(creator)
                && matches!(*kind, "photo" | "video")
                && !id.is_empty()
                && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Post {
                creator: (*creator).to_string(),
                kind: (*kind).to_string(),
                id: (*id).to_string(),
            })
        }
        [cat] if is_reserved_category(cat) => Some(Mode::Category {
            category: (*cat).to_string(),
            query: url.query().unwrap_or("").to_string(),
        }),
        ["search"] => url.query().filter(|q| !q.is_empty()).map(|q| Mode::Search {
            query: q.to_string(),
        }),
        [creator]
            if !is_reserved_category(creator)
                && *creator != "search"
                && url.query().is_none() =>
        {
            Some(Mode::Creator {
                creator: (*creator).to_string(),
            })
        }
        _ => None,
    }
}

fn decode_video_url(encoded: &str) -> Result<String> {
    let bytes = encoded.as_bytes();
    if bytes.len() <= 32 {
        bail!("hotleak encoded video URL too short");
    }
    let inner = &bytes[16..bytes.len() - 16];
    let mut reversed: Vec<u8> = inner.iter().copied().rev().collect();
    match reversed.len() % 4 {
        2 => reversed.extend_from_slice(b"=="),
        3 => reversed.push(b'='),
        _ => {}
    }
    let decoded = STANDARD
        .decode(&reversed)
        .map_err(|e| anyhow!("hotleak invalid base64 video URL: {e}"))?;
    String::from_utf8(decoded).map_err(|e| anyhow!("hotleak video URL is not UTF-8: {e}"))
}

fn normalize_photo_url(url: &str) -> String {
    url.replace("/storage/storage/", "/storage/")
        .replace("_thumb.", ".")
}

fn filename_stem_from_url(url: &str) -> String {
    let cleaned = url.strip_prefix("ytdl:").unwrap_or(url);
    Url::parse(cleaned)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut s| s.next_back())
                .map(str::to_string)
        })
        .or_else(|| {
            cleaned
                .split('?')
                .next()
                .and_then(|s| s.rsplit('/').next())
                .map(str::to_string)
        })
        .map(|seg| match seg.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 => {
                stem.to_string()
            }
            _ => seg,
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "file".to_string())
}

fn build_item(creator: &str, kind: &str, id: &str, media_url: String, referer: Option<String>) -> MediaItem {
    let ext = if kind == "video" {
        "mp4".to_string()
    } else {
        extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
    };
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "hotleak".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("creator".into(), creator.to_string());
    fields.insert("type".into(), kind.to_string());
    fields.insert("url".into(), media_url.clone());
    fields.insert("filename".into(), format!("{creator}_{id}"));
    fields.insert("source_filename".into(), filename_stem_from_url(&media_url));
    fields.insert("extension".into(), ext);
    MediaItem {
        url: media_url,
        fields,
        referer,
    }
}

fn parse_post_html(creator: &str, kind: &str, id: &str, page: &str, page_url: &str) -> Result<MediaItem> {
    let block = between(page, "<div class=\"movie-image thumb\">", "</article>");
    let media_url = if kind == "photo" {
        let raw = between(block, "data-src=\"", "\"");
        if raw.is_empty() {
            bail!("hotleak photo {creator}/{id}: data-src not found");
        }
        normalize_photo_url(&join_url(ROOT, &unescape_html(raw)))
    } else {
        let unescaped = unescape_html(block);
        let enc = between(&unescaped, "\"src\":\"", "\"");
        if enc.is_empty() {
            bail!("hotleak video {creator}/{id}: encoded src not found");
        }
        format!("ytdl:{}", decode_video_url(enc)?)
    };
    Ok(build_item(creator, kind, id, media_url, Some(page_url.to_string())))
}

fn scalar_id(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_creator_posts(creator: &str, json: &Value) -> Result<Vec<MediaItem>> {
    let Some(posts) = json.as_array() else {
        return Ok(Vec::new());
    };
    let mut items = Vec::with_capacity(posts.len());
    for post in posts {
        let Some(id) = scalar_id(post.get("id")) else {
            continue;
        };
        match post.get("type").and_then(Value::as_i64) {
            Some(0) => {
                let Some(image) = post.get("image").and_then(Value::as_str) else {
                    continue;
                };
                let url = normalize_photo_url(&format!("{ROOT}/storage/{image}"));
                items.push(build_item(creator, "photo", &id, url, Some(format!("{ROOT}/{creator}"))));
            }
            Some(1) => {
                let Some(enc) = post.get("stream_url_play").and_then(Value::as_str) else {
                    continue;
                };
                let url = format!("ytdl:{}", decode_video_url(enc)?);
                items.push(build_item(creator, "video", &id, url, Some(format!("{ROOT}/{creator}"))));
            }
            _ => {}
        }
    }
    Ok(items)
}

fn parse_listing_links(page: &str) -> Vec<String> {
    if !page.contains("</article>") {
        return Vec::new();
    }
    let mut links = Vec::new();
    let mut rest = page;
    let start_marker = "<article class=\"movie-item";
    while let Some(pos) = rest.find(start_marker).map(|i| i + start_marker.len()) {
        let after = &rest[pos..];
        let Some(end) = after.find("</article>") else {
            break;
        };
        let item = &after[..end];
        let href = between(item, "<a href=\"", "\"");
        if !href.is_empty() {
            links.push(join_url(ROOT, &unescape_html(href)));
        }
        rest = &after[end + "</article>".len()..];
    }
    links
}

fn initial_page_and_pairs(raw_query: &str) -> (u32, Vec<(String, String)>) {
    let mut page = 1u32;
    let mut pairs = Vec::new();
    for (k, v) in url::form_urlencoded::parse(raw_query.as_bytes()) {
        if k == "page" {
            if let Ok(p) = v.parse::<u32>() {
                page = p.max(1);
            }
        } else {
            pairs.push((k.into_owned(), v.into_owned()));
        }
    }
    (page, pairs)
}

fn build_listing_url(base: &str, pairs: &[(String, String)], page: u32) -> String {
    let page_str = page.to_string();
    let mut ser = Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.append_pair("page", &page_str);
    format!("{base}?{}", ser.finish())
}

async fn paginate_listing(ctx: &Ctx<'_>, base: &str, raw_query: &str) -> Result<Vec<String>> {
    let (start_page, pairs) = initial_page_and_pairs(raw_query);
    let mut queue = Vec::new();
    let mut seen = HashSet::new();

    for offset in 0..1000u32 {
        let page_num = start_page + offset;
        let url = build_listing_url(base, &pairs, page_num);
        let html = ctx.client.get_text(&url, &[]).await?;
        let links = parse_listing_links(&html);
        if links.is_empty() {
            break;
        }
        let mut added = 0usize;
        for link in links {
            if seen.insert(link.clone()) {
                queue.push(link);
                added += 1;
            }
        }
        if added == 0 {
            break;
        }
    }
    Ok(queue)
}

#[async_trait]
impl Extractor for HotleakExtractor {
    fn name(&self) -> &'static str {
        "Hotleak"
    }

    fn category(&self) -> &'static str {
        "hotleak"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported hotleak URL: {url}"))?;
        match mode {
            Mode::Post { .. } => {
                let out = self.extract(ctx, url).await?;
                for item in out.items {
                    if tx.send(item).is_err() {
                        break;
                    }
                }
                Ok(out.queue)
            }
            Mode::Creator { creator } => {
                stream_creator(ctx, &creator, &tx).await?;
                Ok(Vec::new())
            }
            Mode::Category { category, query } => {
                let base = format!("{ROOT}/{category}");
                stream_listing(ctx, &base, &query, &tx).await
            }
            Mode::Search { query } => {
                let base = format!("{ROOT}/search");
                stream_listing(ctx, &base, &query, &tx).await
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{creator}"
    }

    fn filename_format(&self) -> &'static str {
        "{creator}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{type}_{creator}_{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported hotleak URL: {url}"))?;
        match mode {
            Mode::Post { creator, kind, id } => {
                let page_url = format!("{ROOT}/{creator}/{kind}/{id}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: vec![parse_post_html(&creator, &kind, &id, &page, &page_url)?],
                    queue: Vec::new(),
                })
            }
            Mode::Creator { creator } => {
                let mut items = Vec::new();
                let mut seen_ids = HashSet::new();

                for page in 1u32..=1000 {
                    let api_url = format!("{ROOT}/{creator}?page={page}");
                    let headers = [("X-Requested-With", "XMLHttpRequest")];
                    let mut body_opt = None;
                    for attempt in 0..=3u32 {
                        let (status, body) = ctx.client.get_text_status(&api_url, &headers).await?;
                        if status == 404 {
                            bail!("hotleak creator {creator} not found");
                        }
                        if status == 429 && attempt < 3 {
                            tokio::time::sleep(Duration::from_secs(2 * u64::from(attempt + 1))).await;
                            continue;
                        }
                        if !(200..300).contains(&status) {
                            bail!("GET {api_url} failed with status {status}");
                        }
                        body_opt = Some(body);
                        break;
                    }
                    let body = body_opt.ok_or_else(|| anyhow!("hotleak creator {creator}: rate limited"))?;
                    let json: Value = serde_json::from_str(&body)?;
                    let batch = parse_creator_posts(&creator, &json)?;
                    if batch.is_empty() {
                        break;
                    }
                    let mut added = 0usize;
                    for item in batch {
                        let key = format!("{}_{}", item.fields["type"], item.fields["id"]);
                        if seen_ids.insert(key) {
                            items.push(item);
                            added += 1;
                        }
                    }
                    if added == 0 {
                        break;
                    }
                }

                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Category { category, query } => {
                let base = format!("{ROOT}/{category}");
                let queue = paginate_listing(ctx, &base, &query).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { query } => {
                let base = format!("{ROOT}/search");
                let queue = paginate_listing(ctx, &base, &query).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }
}

async fn stream_creator(
    ctx: &Ctx<'_>,
    creator: &str,
    tx: &mpsc::UnboundedSender<MediaItem>,
) -> Result<bool> {
    let mut seen_ids = HashSet::new();
    for page in 1u32..=1000 {
        let api_url = format!("{ROOT}/{creator}?page={page}");
        let headers = [("X-Requested-With", "XMLHttpRequest")];
        let mut body_opt = None;
        for attempt in 0..=3u32 {
            let (status, body) = ctx.client.get_text_status(&api_url, &headers).await?;
            if status == 404 {
                bail!("hotleak creator {creator} not found");
            }
            if status == 429 && attempt < 3 {
                tokio::time::sleep(Duration::from_secs(2 * u64::from(attempt + 1))).await;
                continue;
            }
            if !(200..300).contains(&status) {
                bail!("GET {api_url} failed with status {status}");
            }
            body_opt = Some(body);
            break;
        }
        let body = body_opt.ok_or_else(|| anyhow!("hotleak creator {creator}: rate limited"))?;
        let json: Value = serde_json::from_str(&body)?;
        let batch = parse_creator_posts(creator, &json)?;
        if batch.is_empty() {
            break;
        }
        let mut added = 0usize;
        for item in batch {
            let key = format!("{}_{}", item.fields["type"], item.fields["id"]);
            if seen_ids.insert(key) {
                added += 1;
                if tx.send(item).is_err() {
                    return Ok(false);
                }
            }
        }
        if added == 0 {
            break;
        }
    }
    Ok(true)
}

async fn stream_listing(
    ctx: &Ctx<'_>,
    base: &str,
    raw_query: &str,
    tx: &mpsc::UnboundedSender<MediaItem>,
) -> Result<Vec<String>> {
    let (start_page, pairs) = initial_page_and_pairs(raw_query);
    let mut seen = HashSet::new();
    for offset in 0..1000u32 {
        let url = build_listing_url(base, &pairs, start_page + offset);
        let html = ctx.client.get_text(&url, &[]).await?;
        let links = parse_listing_links(&html);
        if links.is_empty() {
            break;
        }
        let mut added = 0usize;
        for link in links {
            if !seen.insert(link.clone()) {
                continue;
            }
            added += 1;
            let Ok(link_url) = Url::parse(&link) else {
                continue;
            };
            match parse_mode(&link_url) {
                Some(Mode::Post { creator, kind, id }) => {
                    let page = ctx.client.get_text(&link, &[]).await?;
                    let item = parse_post_html(&creator, &kind, &id, &page, &link)?;
                    if tx.send(item).is_err() {
                        return Ok(Vec::new());
                    }
                }
                Some(Mode::Creator { creator }) => {
                    let cont = stream_creator(ctx, &creator, tx).await?;
                    if !cont {
                        return Ok(Vec::new());
                    }
                }
                _ => {}
            }
        }
        if added == 0 {
            break;
        }
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_hotleak_routes() {
        assert_eq!(
            parse_mode(&Url::parse("https://hotleak.vip/MODEL/photo/12345").unwrap()),
            Some(Mode::Post {
                creator: "MODEL".into(),
                kind: "photo".into(),
                id: "12345".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://hotleak.vip/MODEL").unwrap()),
            Some(Mode::Creator {
                creator: "MODEL".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://hotleak.vip/photos?page=2").unwrap()),
            Some(Mode::Category {
                category: "photos".into(),
                query: "page=2".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://hotleak.vip/search?search=abc").unwrap()),
            Some(Mode::Search {
                query: "search=abc".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://hotleak.vip/photos/photo/1").unwrap()).is_none());
    }

    #[test]
    fn decodes_video_and_parses_posts() {
        // "https://v.example.com/1.mp4" -> base64 -> reversed -> 16-char padding each side
        let plain = "https://v.example.com/1.mp4";
        let b64 = STANDARD.encode(plain);
        let rev: String = b64.chars().rev().collect();
        let obf = format!("0123456789abcdef{rev}fedcba9876543210");
        assert_eq!(decode_video_url(&obf).unwrap(), plain);

        let photo_html = r#"
            <div class="movie-image thumb"><img data-src="/storage/storage/a/1_thumb.jpg"></div></article>
        "#;
        let item = parse_post_html(
            "alice",
            "photo",
            "77",
            photo_html,
            "https://hotleak.vip/alice/photo/77",
        )
        .unwrap();
        assert_eq!(item.url, "https://hotleak.vip/storage/a/1.jpg");

        let creator_json = json!([
            {"id": 10, "type": 0, "image": "p/10_thumb.png"},
            {"id": 11, "type": 1, "stream_url_play": obf}
        ]);
        let items = parse_creator_posts("alice", &creator_json).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://hotleak.vip/storage/p/10.png");
        assert_eq!(items[1].url, format!("ytdl:{plain}"));
        assert_eq!(items[1].fields["extension"], "mp4");
    }
}
