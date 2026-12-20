use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://nsfwalbum.com";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Mode {
    album_id: String,
}

struct AlbumMeta {
    album_id: String,
    title: String,
    models: String,
    studio: String,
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

pub struct NsfwalbumExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("nsfwalbum.com") | Some("www.nsfwalbum.com")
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
        ["album", id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode {
                album_id: (*id).to_string(),
            })
        }
        _ => None,
    }
}

fn split_html(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for seg in raw.split('<') {
        let text = match seg.split_once('>') {
            Some((_, after)) => after,
            None => seg,
        };
        let cleaned = unescape_html(text.trim());
        if !cleaned.is_empty() {
            out.push(cleaned);
        }
    }
    out
}

fn parse_album_metadata(album_id: &str, page: &str) -> AlbumMeta {
    let mut c = Cursor::new(page);
    let title = unescape_html(c.extr("<h6>", "</h6>").trim());
    let models = split_html(c.extr("\"models\"> Models:", "</div>")).join(", ");
    let studio = split_html(c.extr("\"models\"> Studio:", "</div>")).join(" ");
    AlbumMeta {
        album_id: album_id.to_string(),
        title,
        models,
        studio,
    }
}

fn parse_image_ids(page: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = page;
    let marker = "data-img-id=\"";
    while let Some(pos) = rest.find(marker).map(|i| i + marker.len()) {
        let after = &rest[pos..];
        let Some(end) = after.find('"') else {
            break;
        };
        let id = &after[..end];
        if !id.is_empty() && seen.insert(id.to_string()) {
            ids.push(id.to_string());
        }
        rest = &after[end + 1..];
    }
    ids
}

fn annihilate(value: &str, base: u32) -> String {
    value
        .chars()
        .map(|ch| char::from_u32((ch as u32) ^ base).unwrap_or(ch))
        .collect()
}

fn build_backend_url(spirit: &str, image_id: &str) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("spirit", spirit);
    ser.append_pair("photo", image_id);
    format!("{ROOT}/backend.php?{}", ser.finish())
}

fn build_fallback_url(image_id: &str, spirit: &str) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("photoId", image_id);
    ser.append_pair("spirit", spirit);
    format!("{ROOT}/imageProxy.php?{}", ser.finish())
}

fn is_invalid_image_url(url: &str) -> bool {
    url.ends_with("/no_image.jpg")
        || url.ends_with("/placeholder.png")
        || url.ends_with("/error.jpg")
}

fn scalar_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn build_image_item(
    meta: &AlbumMeta,
    image_id: &str,
    num: usize,
    count: usize,
    spirit: &str,
    backend_json: &Value,
) -> Option<MediaItem> {
    let arr = backend_json.as_array()?;
    let raw_url = arr.first().and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let fallback_url = build_fallback_url(image_id, spirit);
    let media_url = if is_invalid_image_url(raw_url) {
        fallback_url.clone()
    } else {
        raw_url.to_string()
    };
    let width = scalar_string(arr.get(1));
    let height = scalar_string(arr.get(2));
    let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "nsfwalbum".into());
    fields.insert("album_id".into(), meta.album_id.clone());
    fields.insert("title".into(), meta.title.clone());
    if !meta.models.is_empty() {
        fields.insert("models".into(), meta.models.clone());
    }
    if !meta.studio.is_empty() {
        fields.insert("studio".into(), meta.studio.clone());
    }
    fields.insert("id".into(), image_id.to_string());
    if !width.is_empty() {
        fields.insert("width".into(), width);
    }
    if !height.is_empty() {
        fields.insert("height".into(), height);
    }
    fields.insert("num".into(), num.to_string());
    fields.insert("count".into(), count.to_string());
    fields.insert(
        "filename".into(),
        format!("{}_{num:03}_{image_id}", meta.album_id),
    );
    fields.insert("extension".into(), ext);
    fields.insert("_fallback".into(), fallback_url);

    Some(MediaItem {
        url: media_url,
        fields,
        referer: None,
    })
}

#[async_trait]
impl Extractor for NsfwalbumExtractor {
    fn name(&self) -> &'static str {
        "NSFWAlbum"
    }

    fn category(&self) -> &'static str {
        "nsfwalbum"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{album_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{album_id}_{num:>03}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_nsfwalbum_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_nsfwalbum_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }
}

async fn extract_nsfwalbum_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode =
        parse_mode(&url).ok_or_else(|| anyhow!("unsupported nsfwalbum URL: {url}"))?;
    let page_url = format!("{ROOT}/album/{}", mode.album_id);
    let page = ctx.client.get_text(&page_url, &[]).await?;
    let meta = parse_album_metadata(&mode.album_id, &page);
    let image_ids = parse_image_ids(&page);
    let count = image_ids.len();
    let page_reverse = ctx
        .config
        .extractor_value("nsfwalbum", "page-reverse")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let retries = ctx.config.retries;

    let mut ordered: Vec<(usize, String)> = image_ids
        .into_iter()
        .enumerate()
        .map(|(idx, id)| (idx + 1, id))
        .collect();
    if page_reverse {
        ordered.reverse();
    }

    let mut items = Vec::with_capacity(if tx.is_some() { 0 } else { count });
    for (num, image_id) in ordered {
        let iframe_url = format!("{ROOT}/iframe_image.php?id={image_id}");
        for _attempt in 0..=retries {
            let Ok(iframe_html) = ctx.client.get_text(&iframe_url, &[]).await else {
                continue;
            };
            let raw_spirit = between(&iframe_html, "giraffe.annihilate(\"", "\"");
            if raw_spirit.is_empty() {
                continue;
            }
            let spirit = annihilate(raw_spirit, 6);
            let backend_url = build_backend_url(&spirit, &image_id);
            let Ok(data) = ctx.client.get_json(&backend_url, &[]).await else {
                continue;
            };
            if let Some(item) =
                build_image_item(&meta, &image_id, num, count, &spirit, &data)
            {
                if let Some(sender) = tx {
                    if sender.send(item).is_err() {
                        return Ok(Extraction::default());
                    }
                } else {
                    items.push(item);
                }
                break;
            }
        }
    }

    Ok(Extraction {
        items,
        queue: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_nsfwalbum_routes() {
        assert_eq!(
            parse_mode(&Url::parse("https://nsfwalbum.com/album/12345").unwrap()),
            Some(Mode {
                album_id: "12345".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://www.nsfwalbum.com/album/98765/slug").unwrap()),
            Some(Mode {
                album_id: "98765".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://nsfwalbum.com/photo/123").unwrap()).is_none());
    }

    #[test]
    fn decodes_spirit_and_parses_album_and_backend() {
        assert_eq!(annihilate("gbc", 6), "ade");
        assert_eq!(annihilate("ade", 6), "gbc");

        let html = r#"
            <h6>Album &amp; Name</h6>
            <span class="models"> Models: <a href="/m/1">Alice</a> <a href="/m/2">Bob</a></div>
            <span class="models"> Studio: <a href="/s/1">StudioX</a></div>
            <img data-img-id="101"><img data-img-id="102">
        "#;
        let meta = parse_album_metadata("555", html);
        assert_eq!(meta.title, "Album & Name");
        assert_eq!(meta.models, "Alice, Bob");
        assert_eq!(meta.studio, "StudioX");
        assert_eq!(parse_image_ids(html), vec!["101", "102"]);

        let backend = json!(["https://img.nsfwalbum.com/pic1.jpg", 1200, 800]);
        let item = build_image_item(&meta, "101", 1, 2, "tok", &backend).unwrap();
        assert_eq!(item.url, "https://img.nsfwalbum.com/pic1.jpg");
        assert_eq!(item.fields["width"], "1200");
        assert_eq!(item.fields["height"], "800");
        assert_eq!(item.fields["filename"], "555_001_101");
        assert_eq!(
            item.fields["_fallback"],
            "https://nsfwalbum.com/imageProxy.php?photoId=101&spirit=tok"
        );
    }
}
