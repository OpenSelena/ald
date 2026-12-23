use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use tokio::sync::mpsc;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://www.simply-hentai.com";
const API_ROOT: &str = "https://api-v3.simply-hentai.com";

#[derive(Debug, Clone)]
enum Mode {
    Listing {
        endpoint: String,
        params: Vec<(String, String)>,
    },
    Gallery {
        slug: String,
    },
}

pub struct SimplyhentaiExtractor;

fn apply_rest_params(params: &mut Vec<(String, String)>, rest: &[&str]) {
    for segment in rest {
        let (key, value) = if let Some(value) = segment.strip_prefix("tag-") {
            ("tag_slug", value)
        } else if let Some(value) = segment.strip_prefix("sort-") {
            ("sort", value)
        } else if let Some(value) = segment.strip_prefix("page-") {
            ("page", value)
        } else {
            continue;
        };
        if let Some(existing) = params.iter_mut().find(|(k, _)| k == key) {
            existing.1 = value.to_string();
        } else {
            params.push((key.to_string(), value.to_string()));
        }
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "simply-hentai.com" && host != "www.simply-hentai.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let query_params: Vec<(String, String)> = query_pairs(url);

    match segments.as_slice() {
        ["series", slug, rest @ ..] => {
            let mut params = query_params;
            apply_rest_params(&mut params, rest);
            Some(Mode::Listing {
                endpoint: format!("/series/{slug}"),
                params,
            })
        }
        ["2-mangas", rest @ ..] => {
            let mut params = query_params;
            apply_rest_params(&mut params, rest);
            Some(Mode::Listing {
                endpoint: "/mangas".to_string(),
                params,
            })
        }
        ["language", slug, rest @ ..] => {
            let mut params = query_params;
            params.retain(|(key, _)| key != "type");
            params.push(("type".to_string(), "language".to_string()));
            apply_rest_params(&mut params, rest);
            Some(Mode::Listing {
                endpoint: format!("/tag/{slug}"),
                params,
            })
        }
        [kind, slug, rest @ ..]
            if matches!(
                *kind,
                "parody" | "tag" | "character" | "collection" | "artist" | "translator"
            ) =>
        {
            let mut params = query_params;
            let endpoint = if *kind == "collection" {
                format!("/collection/{slug}")
            } else {
                params.retain(|(key, _)| key != "type");
                params.push(("type".to_string(), (*kind).to_string()));
                format!("/tag/{slug}")
            };
            apply_rest_params(&mut params, rest);
            Some(Mode::Listing { endpoint, params })
        }
        [_, slug] => Some(Mode::Gallery {
            slug: (*slug).to_string(),
        }),
        _ => None,
    }
}

fn query_pairs(url: &Url) -> Vec<(String, String)> {
    url.query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

async fn request_api(
    ctx: &Ctx<'_>,
    endpoint: &str,
    params: &[(String, String)],
) -> Result<serde_json::Value> {
    let mut url = format!("{API_ROOT}/v3{endpoint}");
    if !params.is_empty() {
        let mut serializer = Serializer::new(String::new());
        for (key, value) in params {
            serializer.append_pair(key, value);
        }
        url.push('?');
        url.push_str(&serializer.finish());
    }
    ctx.client
        .get_json(&url, &[("Referer", &format!("{ROOT}/")), ("Origin", ROOT)])
        .await
}

fn listing_entries(data: &serde_json::Value) -> Vec<serde_json::Value> {
    match data.get("data") {
        Some(serde_json::Value::Object(map)) => map
            .get("albums")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Some(serde_json::Value::Array(list)) => list.clone(),
        _ => Vec::new(),
    }
}

fn value_as_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

fn object_title(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(_) => value
            .get("title")
            .or_else(|| value.get("name"))
            .map(value_as_string)
            .unwrap_or_default(),
        serde_json::Value::String(text) => text.clone(),
        _ => String::new(),
    }
}

fn gallery_queue_url(gallery: &serde_json::Value) -> Option<String> {
    let slug = gallery.get("slug")?.as_str()?;
    let series_slug = match gallery.get("series") {
        Some(serde_json::Value::Object(series)) => series
            .get("slug")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("8-original-work")
            .to_string(),
        Some(serde_json::Value::String(series)) => series.clone(),
        _ => "8-original-work".to_string(),
    };
    Some(gallery_referer(&series_slug, slug))
}

fn title_list(data: &serde_json::Value, key: &str) -> Vec<String> {
    match data.get(key) {
        Some(serde_json::Value::Array(list)) => list
            .iter()
            .map(object_title)
            .filter(|title| !title.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn language_code(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains("english") {
        "en"
    } else if lower.contains("japanese") || lower.contains("japan") {
        "ja"
    } else if lower.contains("chinese") || lower.contains("china") {
        "zh"
    } else if lower.contains("korean") || lower.contains("korea") {
        "ko"
    } else if lower.contains("french") {
        "fr"
    } else if lower.contains("german") {
        "de"
    } else if lower.contains("spanish") {
        "es"
    } else if lower.contains("russian") {
        "ru"
    } else if lower.contains("italian") {
        "it"
    } else if lower.contains("portuguese") {
        "pt"
    } else {
        ""
    }
    .to_string()
}

fn gallery_fields(data: &serde_json::Value, slug_hint: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let gallery_id = data
        .get("id")
        .map(value_as_string)
        .unwrap_or_default();
    let series = data
        .get("series")
        .map(object_title)
        .unwrap_or_default();
    let language = data
        .get("language")
        .map(|value| match value {
            serde_json::Value::Object(_) => value
                .get("name")
                .or_else(|| value.get("title"))
                .map(value_as_string)
                .unwrap_or_default(),
            serde_json::Value::String(text) => text.clone(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let cover = data
        .pointer("/preview/sizes/full")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();

    fields.insert("category".into(), "simplyhentai".into());
    fields.insert("gallery_id".into(), gallery_id);
    fields.insert(
        "slug".into(),
        data.get("slug")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(slug_hint)
            .to_string(),
    );
    fields.insert(
        "title".into(),
        data.get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    fields.insert("series".into(), series);
    fields.insert(
        "date".into(),
        data.get("created_at")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    for key in ["artists", "characters", "parodies", "tags", "translators"] {
        fields.insert(key.into(), title_list(data, key).join(" "));
    }
    fields.insert("language".into(), language.clone());
    fields.insert("lang".into(), language_code(&language));
    fields.insert("cover".into(), cover);
    fields.insert(
        "image_count".into(),
        data.get("image_count")
            .map(value_as_string)
            .unwrap_or_default(),
    );
    fields
}

fn gallery_images(data: &serde_json::Value) -> Vec<(String, String)> {
    match data.get("images").and_then(serde_json::Value::as_array) {
        Some(list) => list
            .iter()
            .filter_map(|image| {
                let url = image.pointer("/sizes/full")?.as_str()?;
                let id = image.get("id").map(value_as_string).unwrap_or_default();
                Some((url.to_string(), id))
            })
            .collect(),
        None => Vec::new(),
    }
}

fn page_images(data: &serde_json::Value) -> Vec<(String, String)> {
    let pages = data
        .pointer("/data/pages")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    pages
        .iter()
        .filter_map(|image| {
            let url = image.pointer("/sizes/full")?.as_str()?;
            let id = image.get("id").map(value_as_string).unwrap_or_default();
            Some((url.to_string(), id))
        })
        .collect()
}

#[async_trait]
impl Extractor for SimplyhentaiExtractor {
    fn name(&self) -> &'static str {
        "SimplyHentai"
    }

    fn category(&self) -> &'static str {
        "simplyhentai"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported simplyhentai URL"))?;
        match mode {
            Mode::Listing { endpoint, params } => {
                let mut queue = Vec::new();
                let mut page = params
                    .iter()
                    .find(|(key, _)| key == "page")
                    .and_then(|(_, value)| value.parse::<u64>().ok())
                    .unwrap_or(1)
                    .max(1);
                loop {
                    let mut page_params = params.clone();
                    if let Some(existing) = page_params.iter_mut().find(|(key, _)| key == "page") {
                        existing.1 = page.to_string();
                    } else {
                        page_params.push(("page".to_string(), page.to_string()));
                    }
                    let data = request_api(ctx, &endpoint, &page_params).await?;
                    let galleries = listing_entries(&data);
                    if galleries.is_empty() {
                        break;
                    }
                    for gallery in &galleries {
                        if let Some(queue_url) = gallery_queue_url(gallery) {
                            queue.push(queue_url);
                        }
                    }
                    let total_pages = data.pointer("/pagination/pages").and_then(serde_json::Value::as_u64);
                    match total_pages {
                        Some(total) if total > 0 && page >= total => break,
                        Some(_) => page += 1,
                        None => break,
                    }
                    if page > 10_000 {
                        break;
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Gallery { slug } => {
                let endpoint = format!("/manga/{slug}");
                let response = request_api(ctx, &endpoint, &[]).await?;
                let data = response
                    .get("data")
                    .cloned()
                    .ok_or_else(|| anyhow!("simplyhentai gallery response missing data"))?;
                let base_fields = gallery_fields(&data, &slug);
                let image_count = data
                    .get("image_count")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(32);
                let images = if image_count > 12 {
                    let pages_response = request_api(ctx, &format!("{endpoint}/pages"), &[]).await?;
                    page_images(&pages_response)
                } else {
                    gallery_images(&data)
                };
                let series_slug = match data.get("series") {
                    Some(serde_json::Value::Object(map)) => map
                        .get("slug")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("8-original-work")
                        .to_string(),
                    _ => "8-original-work".to_string(),
                };
                let count = images.len();
                let mut items = Vec::with_capacity(count);
                for (idx, (media_url, image_id)) in images.into_iter().enumerate() {
                    let num = idx + 1;
                    let mut fields = base_fields.clone();
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    let item_id = if image_id.is_empty() {
                        num.to_string()
                    } else {
                        image_id
                    };
                    fields.insert("id".into(), item_id.clone());
                    fields.insert("image_id".into(), item_id);
                    fields.insert("filename".into(), format!("{slug}_{num:03}"));
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string()),
                    );
                    items.push(MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(gallery_referer(&series_slug, &slug)),
                    });
                }
                Ok(Extraction { items, queue: Vec::new() })
            }
        }
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported simplyhentai URL"))?;
        match mode {
            Mode::Gallery { .. } => {
                let out = self.extract(ctx, url).await?;
                for item in out.items {
                    if tx.send(item).is_err() {
                        break;
                    }
                }
                Ok(out.queue)
            }
            Mode::Listing { endpoint, params } => {
                let mut page = params
                    .iter()
                    .find(|(key, _)| key == "page")
                    .and_then(|(_, value)| value.parse::<u64>().ok())
                    .unwrap_or(1)
                    .max(1);
                loop {
                    let mut page_params = params.clone();
                    if let Some(existing) = page_params.iter_mut().find(|(key, _)| key == "page") {
                        existing.1 = page.to_string();
                    } else {
                        page_params.push(("page".to_string(), page.to_string()));
                    }
                    let data = request_api(ctx, &endpoint, &page_params).await?;
                    let galleries = listing_entries(&data);
                    if galleries.is_empty() {
                        break;
                    }
                    for gallery in &galleries {
                        let Some(slug) = gallery.get("slug").and_then(serde_json::Value::as_str)
                        else {
                            continue;
                        };
                        let items = fetch_gallery_items(ctx, slug).await?;
                        for item in items {
                            if tx.send(item).is_err() {
                                return Ok(Vec::new());
                            }
                        }
                    }
                    let total_pages =
                        data.pointer("/pagination/pages").and_then(serde_json::Value::as_u64);
                    match total_pages {
                        Some(total) if total > 0 && page >= total => break,
                        Some(_) => page += 1,
                        None => break,
                    }
                    if page > 10_000 {
                        break;
                    }
                }
                Ok(Vec::new())
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

async fn fetch_gallery_items(ctx: &Ctx<'_>, slug: &str) -> Result<Vec<MediaItem>> {
    let endpoint = format!("/manga/{slug}");
    let response = request_api(ctx, &endpoint, &[]).await?;
    let data = response
        .get("data")
        .cloned()
        .ok_or_else(|| anyhow!("simplyhentai gallery response missing data"))?;
    let base_fields = gallery_fields(&data, slug);
    let image_count = data
        .get("image_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(32);
    let images = if image_count > 12 {
        let pages_response = request_api(ctx, &format!("{endpoint}/pages"), &[]).await?;
        page_images(&pages_response)
    } else {
        gallery_images(&data)
    };
    let series_slug = match data.get("series") {
        Some(serde_json::Value::Object(map)) => map
            .get("slug")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("8-original-work")
            .to_string(),
        _ => "8-original-work".to_string(),
    };
    let count = images.len();
    let mut items = Vec::with_capacity(count);
    for (idx, (media_url, image_id)) in images.into_iter().enumerate() {
        let num = idx + 1;
        let mut fields = base_fields.clone();
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        let item_id = if image_id.is_empty() {
            num.to_string()
        } else {
            image_id
        };
        fields.insert("id".into(), item_id.clone());
        fields.insert("image_id".into(), item_id);
        fields.insert("filename".into(), format!("{slug}_{num:03}"));
        fields.insert(
            "extension".into(),
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string()),
        );
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(gallery_referer(&series_slug, slug)),
        });
    }
    Ok(items)
}

fn gallery_referer(series_slug: &str, slug: &str) -> String {
    let raw = format!("{ROOT}/{series_slug}/{slug}");
    Url::parse(&raw).map(|u| u.to_string()).unwrap_or(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.simply-hentai.com/series/some-series").unwrap()),
            Some(Mode::Listing { .. })
        ));
        assert!(parse_mode(&Url::parse("https://www.simply-hentai.com/2-mangas").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://www.simply-hentai.com/tag/some-tag").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://www.simply-hentai.com/collection/some-collection").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://www.simply-hentai.com/language/english").unwrap()).is_some());
        assert!(matches!(
            parse_mode(&Url::parse("https://www.simply-hentai.com/some-series/some-gallery").unwrap()),
            Some(Mode::Gallery { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.com/series/x").unwrap()).is_none());
    }

    #[test]
    fn parses_listing_and_queue_urls() {
        let dict_data = json!({
            "data": {"albums": [{"slug": "g1", "series": {"slug": "s1"}}]},
            "pagination": {"pages": 3}
        });
        assert_eq!(listing_entries(&dict_data).len(), 1);
        assert_eq!(
            gallery_queue_url(&dict_data["data"]["albums"][0]).as_deref(),
            Some("https://www.simply-hentai.com/s1/g1")
        );

        let list_data = json!({"data": [{"slug": "g2"}]});
        assert_eq!(listing_entries(&list_data).len(), 1);
        assert_eq!(
            gallery_queue_url(&list_data["data"][0]).as_deref(),
            Some("https://www.simply-hentai.com/8-original-work/g2")
        );
    }

    #[test]
    fn parses_gallery_fields_and_images() {
        let data = json!({
            "id": 42,
            "slug": "my-gallery",
            "title": "My Gallery",
            "series": {"title": "My Series", "slug": "my-series"},
            "created_at": "2024-01-02T03:04:05Z",
            "artists": [{"title": "Artist A"}],
            "tags": [{"title": "solo"}, {"title": "school"}],
            "language": {"name": "English"},
            "preview": {"sizes": {"full": "https://img.example/cover.jpg"}},
            "image_count": 2,
            "images": [
                {"id": 7, "sizes": {"full": "https://img.example/1.jpg"}},
                {"id": "8", "sizes": {"full": "https://img.example/2.png"}}
            ]
        });
        let fields = gallery_fields(&data, "my-gallery");
        assert_eq!(fields["gallery_id"], "42");
        assert_eq!(fields["series"], "My Series");
        assert_eq!(fields["artists"], "Artist A");
        assert_eq!(fields["tags"], "solo school");
        assert_eq!(fields["lang"], "en");
        assert_eq!(fields["cover"], "https://img.example/cover.jpg");
        assert_eq!(
            gallery_images(&data),
            vec![
                ("https://img.example/1.jpg".to_string(), "7".to_string()),
                ("https://img.example/2.png".to_string(), "8".to_string()),
            ]
        );
    }
}
