use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{
    extension_from_url, join_url, timestamp_to_iso, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://imageshack.com";
const LIMIT: usize = 40;

enum Mode {
    Image { id: String },
    Album { id: String },
    User { user: String },
}

pub struct ImageshackExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("imageshack.com") | Some("www.imageshack.com")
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
        ["i", id, ..] if !id.is_empty() => Some(Mode::Image {
            id: (*id).to_string(),
        }),
        ["a", id, ..] if !id.is_empty() => Some(Mode::Album {
            id: (*id).to_string(),
        }),
        ["user", user, ..] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
        }),
        _ => None,
    }
}

fn unix_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn normalize_scheme(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("//") {
        format!("https://{rest}")
    } else if trimmed.starts_with('/') {
        join_url(ROOT, trimmed)
    } else {
        format!("https://{trimmed}")
    }
}

fn img_to_item(img: &Value, album_hint: &str, gallery_json: Option<&str>) -> Option<MediaItem> {
    let id = img.get("id").and_then(Value::as_str)?.to_string();
    let direct = img
        .get("direct_link")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let media_url = normalize_scheme(direct);
    let title = img
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = img
        .pointer("/owner/username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let orig_name = img
        .get("original_filename")
        .and_then(Value::as_str)
        .unwrap_or("");
    let (orig_stem, orig_ext) = orig_name
        .rsplit_once('.')
        .map(|(s, e)| (s.to_string(), e.to_ascii_lowercase()))
        .unwrap_or_else(|| (orig_name.to_string(), String::new()));
    let ext = if !orig_ext.is_empty() && orig_ext.len() <= 8 {
        orig_ext
    } else {
        extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
    };
    let stem = if orig_stem.is_empty() {
        Url::parse(&media_url)
            .ok()
            .and_then(|u| {
                u.path_segments()
                    .and_then(|mut s| s.next_back().map(str::to_string))
            })
            .and_then(|leaf| leaf.rsplit_once('.').map(|(s, _)| s.to_string()))
            .unwrap_or_else(|| id.clone())
    } else {
        orig_stem
    };
    let owner_json = img
        .get("owner")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"username": user}))
        .to_string();
    let date = img
        .get("creation_date")
        .map(timestamp_to_iso)
        .unwrap_or_default();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "imageshack".into());
    fields.insert("id".into(), id.clone());
    fields.insert("title".into(), title);
    fields.insert("user".into(), user);
    fields.insert("owner".into(), owner_json);
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    if !album_hint.is_empty() {
        fields.insert("album".into(), album_hint.to_string());
    }
    if let Some(gallery) = gallery_json {
        fields.insert("gallery".into(), gallery.to_string());
        fields.insert(
            "_directory_format".into(),
            "{category}/{owner[username]}/{gallery[title]} ({gallery[id]})".into(),
        );
        fields.insert("_archive_format".into(), "{gallery[id]}/{id}".into());
    }
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}/i/{id}")),
    })
}

fn api_headers() -> [(&'static str, &'static str); 3] {
    [
        ("Accept", "application/json, text/javascript, */*; q=0.01"),
        ("X-Requested-With", "XMLHttpRequest"),
        ("Referer", ROOT),
    ]
}

async fn paginate_api(
    ctx: &Ctx<'_>,
    base_url: &str,
    album_hint: &str,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut offset = 0usize;
    let headers = api_headers();
    let mut gallery_json: Option<String> = None;
    for _ in 0..200 {
        let sep = if base_url.contains('?') { '&' } else { '?' };
        let url = format!("{base_url}{sep}limit={LIMIT}&offset={offset}&hide_empty=true&ts={}", unix_ts());
        let resp = ctx.client.get_json(&url, &headers).await?;
        let Some(result) = resp.get("result") else {
            break;
        };
        if gallery_json.is_none() && !album_hint.is_empty() {
            let mut gmap = serde_json::Map::new();
            gmap.insert(
                "id".into(),
                result
                    .get("id")
                    .cloned()
                    .unwrap_or_else(|| Value::String(album_hint.to_string())),
            );
            gmap.insert(
                "title".into(),
                result.get("title").cloned().unwrap_or_else(|| Value::String(String::new())),
            );
            gmap.insert(
                "description".into(),
                result
                    .get("description")
                    .cloned()
                    .unwrap_or_else(|| Value::String(String::new())),
            );
            gmap.insert(
                "owner".into(),
                result.get("owner").cloned().unwrap_or(Value::Null),
            );
            if let Some(created) = result.get("creation_date") {
                gmap.insert("date".into(), Value::String(timestamp_to_iso(created)));
            }
            gallery_json = Some(Value::Object(gmap).to_string());
        }
        let arr = result
            .get("images")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if arr.is_empty() {
            break;
        }
        let batch_len = arr.len();
        for img in arr {
            if let Some(item) = img_to_item(&img, album_hint, gallery_json.as_deref()) {
                items.push(item);
            }
        }
        let total = result.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        let next_off = result
            .get("offset")
            .and_then(Value::as_u64)
            .map(|o| o as usize)
            .unwrap_or(offset + batch_len);
        offset = if next_off > offset {
            next_off
        } else {
            offset + LIMIT
        };
        if (total > 0 && offset >= total) || batch_len < LIMIT {
            break;
        }
    }
    Ok(items)
}

#[async_trait]
impl Extractor for ImageshackExtractor {
    fn name(&self) -> &'static str {
        "ImageShack"
    }

    fn category(&self) -> &'static str {
        "imageshack"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{owner[username]}"
    }

    fn filename_format(&self) -> &'static str {
        "{date:%Y-%m-%d} {id}{title:? - //[:230]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imageshack URL"))?;
        let items = match mode {
            Mode::Image { id } => {
                let api_url = format!("{ROOT}/rest_api/v2/images/{id}?ts={}", unix_ts());
                let resp = ctx.client.get_json(&api_url, &api_headers()).await?;
                let result = resp
                    .get("result")
                    .ok_or_else(|| anyhow!("imageshack {id}: missing result"))?;
                img_to_item(result, "", None).into_iter().collect()
            }
            Mode::Album { id } => {
                paginate_api(
                    ctx,
                    &format!("{ROOT}/rest_api/v2/albums/{id}?show_private=false"),
                    &id,
                )
                .await?
            }
            Mode::User { user } => {
                let enc = utf8_percent_encode(&user, NON_ALPHANUMERIC).to_string();
                paginate_api(
                    ctx,
                    &format!("{ROOT}/rest_api/v2/images?username={enc}"),
                    "",
                )
                .await?
            }
        };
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
    fn route_and_item_parsing() {
        assert!(parse_mode(&Url::parse("https://imageshack.com/i/abc123").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://imageshack.com/a/alb456").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://imageshack.com/user/alice").unwrap()).is_some());

        let raw = json!({
            "id": "p987",
            "title": "Sunset",
            "direct_link": "imagizer.imageshack.com/img922/1/p987.png",
            "original_filename": "sunset.png",
            "owner": { "username": "alice" }
        });
        let item = img_to_item(&raw, "alb456", None).unwrap();
        assert_eq!(item.url, "https://imagizer.imageshack.com/img922/1/p987.png");
        assert_eq!(item.fields["extension"], "png");
        assert_eq!(item.fields["album"], "alb456");
    }
}
