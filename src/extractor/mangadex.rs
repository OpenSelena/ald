use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const API: &str = "https://api.mangadex.org";
const ROOT: &str = "https://mangadex.org";

enum Mode {
    Manga { uuid: String },
    Covers { uuid: String },
    Chapter { uuid: String },
    Author { uuid: String },
}

pub struct MangadexExtractor;

fn is_uuid(s: &str) -> bool {
    !s.is_empty()
        && s.len() >= 32
        && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn resolve(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "mangadex.org" | "www.mangadex.org" | "mangadex.cc") {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.collect();
    let tab_art = url
        .query_pairs()
        .any(|(k, v)| k == "tab" && v == "art");
    match segments.as_slice() {
        ["chapter", uuid] if is_uuid(uuid) => Some(Mode::Chapter { uuid: (*uuid).into() }),
        ["title", uuid, ..] | ["manga", uuid, ..] if is_uuid(uuid) => {
            if tab_art {
                Some(Mode::Covers { uuid: (*uuid).into() })
            } else {
                Some(Mode::Manga { uuid: (*uuid).into() })
            }
        }
        ["author", uuid] if is_uuid(uuid) => Some(Mode::Author { uuid: (*uuid).into() }),
        _ => None,
    }
}

fn language(ctx: &Ctx<'_>) -> String {
    match ctx.config.extractor_value("mangadex", "language") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Array(list)) => list
            .first()
            .and_then(Value::as_str)
            .unwrap_or("en")
            .to_string(),
        _ => "en".into(),
    }
}

fn data_saver(ctx: &Ctx<'_>) -> bool {
    ctx.config
        .extractor_value("mangadex", "data-saver")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn manga_title(data: &Value) -> String {
    let title = data.pointer("/attributes/title");
    match title {
        Some(Value::Object(map)) => map
            .values()
            .filter_map(Value::as_str)
            .next()
            .unwrap_or("")
            .to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

#[async_trait]
impl Extractor for MangadexExtractor {
    fn name(&self) -> &'static str {
        "MangaDex"
    }

    fn category(&self) -> &'static str {
        "mangadex"
    }

    fn matches(&self, url: &Url) -> bool {
        resolve(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported mangadex URL"))?;
        let headers = [("Accept", "application/json")];
        let mut items = Vec::new();
        let mut queue = Vec::new();

        match mode {
            Mode::Chapter { uuid } => {
                items.extend(chapter_items(ctx, &uuid, &headers).await?);
            }
            Mode::Manga { uuid } => {
                let lang = language(ctx);
                let mut offset = 0usize;
                loop {
                    let query = Serializer::new(String::new())
                        .append_pair("manga", &uuid)
                        .append_pair("translatedLanguage[]", &lang)
                        .append_pair("order[chapter]", "asc")
                        .append_pair("limit", "100")
                        .append_pair("offset", &offset.to_string())
                        .finish();
                    let data = ctx
                        .client
                        .get_json(&format!("{API}/chapter?{query}"), &headers)
                        .await?;
                    let chapters: Vec<Value> = data
                        .get("data")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if chapters.is_empty() {
                        break;
                    }
                    let count = chapters.len();
                    for chapter in &chapters {
                        if let Some(id) = chapter.get("id").and_then(Value::as_str) {
                            queue.push(format!("{ROOT}/chapter/{id}"));
                        }
                    }
                    if count < 100 || offset > 1_000_000 {
                        break;
                    }
                    offset += count;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
            Mode::Author { uuid } => {
                let mut offset = 0usize;
                loop {
                    let query = Serializer::new(String::new())
                        .append_pair("author", &uuid)
                        .append_pair("limit", "100")
                        .append_pair("offset", &offset.to_string())
                        .finish();
                    let data = ctx
                        .client
                        .get_json(&format!("{API}/manga?{query}"), &headers)
                        .await?;
                    let mangas: Vec<Value> = data
                        .get("data")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if mangas.is_empty() {
                        break;
                    }
                    let count = mangas.len();
                    for manga in &mangas {
                        if let Some(id) = manga.get("id").and_then(Value::as_str) {
                            queue.push(format!("{ROOT}/title/{id}"));
                        }
                    }
                    if count < 100 {
                        break;
                    }
                    offset += count;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
            Mode::Covers { uuid } => {
                let title = match ctx
                    .client
                    .get_json(&format!("{API}/manga/{uuid}"), &headers)
                    .await
                {
                    Ok(data) => manga_title(&data.get("data").unwrap_or(&data)),
                    Err(_) => String::new(),
                };
                let mut offset = 0usize;
                loop {
                    let query = Serializer::new(String::new())
                        .append_pair("manga[]", &uuid)
                        .append_pair("limit", "100")
                        .append_pair("offset", &offset.to_string())
                        .finish();
                    let data = ctx
                        .client
                        .get_json(&format!("{API}/cover?{query}"), &headers)
                        .await?;
                    let covers: Vec<Value> = data
                        .get("data")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if covers.is_empty() {
                        break;
                    }
                    let count = covers.len();
                    for (index, cover) in covers.iter().enumerate() {
                        let attrs = cover.get("attributes");
                        let file_name = attrs
                            .and_then(|a| a.get("fileName"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if file_name.is_empty() {
                            continue;
                        }
                        let cover_id = cover.get("id").and_then(Value::as_str).unwrap_or("");
                        let mut fields = BTreeMap::new();
                        fields.insert("category".into(), "mangadex".into());
                        fields.insert("id".into(), cover_id.to_string());
                        fields.insert("cover_id".into(), cover_id.to_string());
                        fields.insert("manga".into(), title.clone());
                        fields.insert("manga_id".into(), uuid.clone());
                        fields.insert(
                            "volume".into(),
                            attrs
                                .and_then(|a| a.get("volume"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        );
                        fields.insert(
                            "lang".into(),
                            attrs
                                .and_then(|a| a.get("locale"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        );
                        fields.insert(
                            "date".into(),
                            attrs
                                .and_then(|a| a.get("createdAt"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        );
                        fields.insert("num".into(), (offset + index + 1).to_string());
                        let stem = file_name
                            .rsplit_once('.')
                            .map(|(stem, _)| stem.to_string())
                            .unwrap_or_else(|| file_name.to_string());
                        fields.insert("filename".into(), stem);
                        fields.insert(
                            "extension".into(),
                            extension_from_url(file_name).unwrap_or_else(|| "jpg".into()),
                        );
                        items.push(MediaItem {
                            url: format!("https://uploads.mangadex.org/covers/{uuid}/{file_name}"),
                            fields,
                            referer: Some(format!("{ROOT}/title/{uuid}?tab=art")),
                        });
                    }
                    if count < 100 {
                        break;
                    }
                    offset += count;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
        Ok(Extraction { items, queue })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{manga}/{chapter}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}_{num}"
    }
}

async fn chapter_items(
    ctx: &Ctx<'_>,
    uuid: &str,
    headers: &[(&str, &str)],
) -> Result<Vec<MediaItem>> {
    let data = ctx
        .client
        .get_json(&format!("{API}/chapter/{uuid}"), headers)
        .await?;
    let chapter_obj = data.get("data").unwrap_or(&data);
    let attrs = chapter_obj.get("attributes");
    let get_attr = |key: &str| {
        attrs
            .and_then(|a| a.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let chapter_no = get_attr("chapter");
    let volume = get_attr("volume");
    let title = get_attr("title");
    let lang = {
        let value = get_attr("translatedLanguage");
        if value.is_empty() { language(ctx) } else { value }
    };
    let manga_id = chapter_obj
        .get("relationships")
        .and_then(Value::as_array)
        .and_then(|list| {
            list.iter()
                .find(|rel| rel.get("type").and_then(Value::as_str) == Some("manga"))
        })
        .and_then(|rel| rel.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let manga_name = if manga_id.is_empty() {
        String::new()
    } else {
        match ctx
            .client
            .get_json(&format!("{API}/manga/{manga_id}"), headers)
            .await
        {
            Ok(manga) => manga_title(&manga.get("data").unwrap_or(&manga)),
            Err(_) => String::new(),
        }
    };

    let server = ctx
        .client
        .get_json(&format!("{API}/at-home/server/{uuid}"), headers)
        .await?;
    let base_url = server
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let server_chapter = server.get("chapter");
    let hash = server_chapter
        .and_then(|c| c.get("hash"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let saver = data_saver(ctx);
    let (path, files_key) = if saver {
        ("data-saver", "dataSaver")
    } else {
        ("data", "data")
    };
    let files: Vec<String> = server_chapter
        .and_then(|c| c.get(files_key))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|f| f.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut items = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "mangadex".into());
        fields.insert("id".into(), uuid.to_string());
        fields.insert("chapter_id".into(), uuid.to_string());
        fields.insert("chapter".into(), chapter_no.clone());
        fields.insert("volume".into(), volume.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("manga".into(), manga_name.clone());
        fields.insert("manga_id".into(), manga_id.clone());
        fields.insert("lang".into(), lang.clone());
        fields.insert("hash".into(), hash.clone());
        fields.insert("num".into(), (index + 1).to_string());
        fields.insert("page".into(), (index + 1).to_string());
        let stem = file
            .rsplit_once('.')
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| file.clone());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(file).unwrap_or_else(|| "jpg".into()),
        );
        items.push(MediaItem {
            url: format!("{base_url}/{path}/{hash}/{file}"),
            fields,
            referer: Some(format!("{ROOT}/chapter/{uuid}")),
        });
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_modes() {
        let uuid = "01234567-89ab-cdef-0123-456789abcdef";
        assert!(matches!(
            resolve(&Url::parse(&format!("https://mangadex.org/title/{uuid}")).unwrap()),
            Some(Mode::Manga { .. })
        ));
        assert!(matches!(
            resolve(&Url::parse(&format!("https://mangadex.org/title/{uuid}?tab=art")).unwrap()),
            Some(Mode::Covers { .. })
        ));
        assert!(matches!(
            resolve(&Url::parse(&format!("https://mangadex.org/chapter/{uuid}")).unwrap()),
            Some(Mode::Chapter { .. })
        ));
        assert!(resolve(&Url::parse("https://mangadex.org/title/not-a-uuid").unwrap()).is_none());
        assert!(resolve(&Url::parse("https://example.org/title/01234567-89ab-cdef-0123-456789abcdef").unwrap()).is_none());
    }
}
