use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const API_URL: &str = "https://api.vogue.com/production/photos";
const PAGE_COUNT: &str = "50";
const MAX_PAGES: u32 = 1000;

pub struct PhotovogueExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("vogue.com") | Some("www.vogue.com")
    )
}

fn parse_user_id(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") || !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["photovogue", "photographers", user_id, ..]
            if !user_id.is_empty() && user_id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some((*user_id).to_string())
        }
        _ => None,
    }
}

fn build_api_url(user_id: &str, page: u32) -> Result<String> {
    let mut url = Url::parse(API_URL)?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("count", PAGE_COUNT);
        qp.append_pair("order_by", "DESC");
        qp.append_pair("page", &page.to_string());
        qp.append_pair("photographer_id", user_id);
    }
    Ok(url.into())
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

fn stem_from_url(raw_url: &str) -> String {
    let Ok(parsed) = Url::parse(raw_url) else {
        return String::new();
    };
    let Some(seg) = parsed.path_segments().and_then(|mut s| s.next_back()) else {
        return String::new();
    };
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, _)) => stem.to_string(),
        None => decoded.into_owned(),
    }
}

fn parse_photo_item(photo: &Value, fallback_user_id: &str, referer: &str) -> Option<MediaItem> {
    let media_url = photo
        .get("gallery_image")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let id = json_id(photo.get("id"));
    let title = photo
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let date = photo
        .get("date")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let photographer_id = {
        let pid = json_id(photo.pointer("/photographer/id"));
        if pid.is_empty() {
            fallback_user_id.to_string()
        } else {
            pid
        }
    };
    let photographer_name = photo
        .pointer("/photographer/name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let photographer = format!("{photographer_id} {photographer_name}")
        .trim()
        .to_string();
    let url_stem = stem_from_url(&media_url);
    let extension = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
    let filename = if !id.is_empty() && !title.is_empty() {
        format!("{id} {title}")
    } else if !id.is_empty() {
        id.clone()
    } else if !url_stem.is_empty() {
        url_stem
    } else {
        "photo".to_string()
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "photovogue".into());
    if !id.is_empty() {
        fields.insert("id".into(), id);
    }
    fields.insert("title".into(), title);
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    fields.insert("photographer_id".into(), photographer_id.clone());
    fields.insert("photographer_name".into(), photographer_name.clone());
    fields.insert(
        "photographer".into(),
        serde_json::json!({"id": photographer_id, "name": photographer_name}).to_string(),
    );
    fields.insert("photographer_label".into(), photographer);
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), extension);

    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(referer.to_string()),
    })
}

fn parse_photos_response(
    resp: &Value,
    user_id: &str,
    referer: &str,
    seen: &mut HashSet<String>,
) -> (Vec<MediaItem>, bool) {
    let Some(arr) = resp.get("items").and_then(Value::as_array) else {
        return (Vec::new(), false);
    };
    let mut items = Vec::new();
    for photo in arr {
        let Some(item) = parse_photo_item(photo, user_id, referer) else {
            continue;
        };
        let dedup_key = item
            .fields
            .get("id")
            .cloned()
            .unwrap_or_else(|| item.url.clone());
        if seen.insert(dedup_key) {
            items.push(item);
        }
    }
    let has_next = resp
        .get("has_next")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (items, has_next)
}

#[async_trait]
impl Extractor for PhotovogueExtractor {
    fn name(&self) -> &'static str {
        "PhotoVogue"
    }

    fn category(&self) -> &'static str {
        "photovogue"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_user_id(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{photographer[id]} {photographer[name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{id} {title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let user_id =
            parse_user_id(&url).ok_or_else(|| anyhow!("unsupported photovogue URL: {url}"))?;
        let referer = format!("https://www.vogue.com/photovogue/photographers/{user_id}");
        let mut items = Vec::new();
        let mut seen = HashSet::new();

        for page in 0..MAX_PAGES {
            let api_url = build_api_url(&user_id, page)?;
            let resp = ctx.client.get_json(&api_url, &[]).await?;
            let (batch, has_next) = parse_photos_response(&resp, &user_id, &referer, &mut seen);
            if batch.is_empty() {
                break;
            }
            items.extend(batch);
            if !has_next {
                break;
            }
        }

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
    fn route_matching() {
        assert_eq!(
            parse_user_id(
                &Url::parse("https://www.vogue.com/photovogue/photographers/12345").unwrap()
            )
            .as_deref(),
            Some("12345")
        );
        assert_eq!(
            parse_user_id(&Url::parse("http://vogue.com/photovogue/photographers/987/").unwrap())
                .as_deref(),
            Some("987")
        );
        assert!(
            parse_user_id(&Url::parse("https://www.vogue.com/photovogue/gallery").unwrap())
                .is_none()
        );
        assert!(
            parse_user_id(&Url::parse("https://example.com/photovogue/photographers/1").unwrap())
                .is_none()
        );
    }

    #[test]
    fn parses_photos_json() {
        let resp = json!({
            "has_next": true,
            "items": [
                {
                    "id": 42,
                    "title": "  Autumn Light  ",
                    "date": "2024-10-01T12:00:00Z",
                    "gallery_image": "https://images.vogue.com/photo/autumn.jpg",
                    "photographer": {
                        "id": 12345,
                        "name": "Jane Doe"
                    }
                }
            ]
        });
        let mut seen = HashSet::new();
        let (items, has_next) = parse_photos_response(
            &resp,
            "12345",
            "https://www.vogue.com/photovogue/photographers/12345",
            &mut seen,
        );
        assert!(has_next);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://images.vogue.com/photo/autumn.jpg");
        assert_eq!(items[0].fields["id"], "42");
        assert_eq!(items[0].fields["title"], "Autumn Light");
        assert_eq!(items[0].fields["filename"], "42 Autumn Light");
        assert_eq!(items[0].fields["extension"], "jpg");
        assert_eq!(
            items[0].fields["photographer"],
            r#"{"id":"12345","name":"Jane Doe"}"#
        );
    }
}
