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
const MANGADEX_UA: &str = concat!("ald/", env!("CARGO_PKG_VERSION"));

enum Mode {
    Manga { uuid: String },
    Covers { uuid: String },
    Chapter { uuid: String },
    Author { uuid: String },
    List { uuid: String },
    ListFeed { uuid: String },
    Feed,
    Following,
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
    let tab = url
        .query_pairs()
        .find(|(k, _)| k == "tab")
        .map(|(_, v)| v.into_owned());
    let tab_art = tab.as_deref() == Some("art");
    match segments.as_slice() {
        ["title" | "titles" | "manga", "feed"] => Some(Mode::Feed),
        ["title" | "titles" | "manga", "follows"] => Some(Mode::Following),
        ["chapter", uuid] if is_uuid(uuid) => Some(Mode::Chapter { uuid: (*uuid).into() }),
        ["list", uuid, ..] if is_uuid(uuid) => {
            if tab.as_deref() == Some("feed") {
                Some(Mode::ListFeed { uuid: (*uuid).into() })
            } else {
                Some(Mode::List { uuid: (*uuid).into() })
            }
        }
        ["title", uuid, ..] | ["manga", uuid, ..] if is_uuid(uuid) => {
            if tab_art {
                Some(Mode::Covers { uuid: (*uuid).into() })
            } else {
                Some(Mode::Manga { uuid: (*uuid).into() })
            }
        }
        ["author", uuid, ..] if is_uuid(uuid) => Some(Mode::Author { uuid: (*uuid).into() }),
        _ => None,
    }
}

fn api_base(ctx: &Ctx<'_>) -> String {
    ctx.config
        .extractor_value("mangadex", "api-server")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(API)
        .trim_end_matches('/')
        .to_string()
}

fn query_with_extra(ctx: &Ctx<'_>, pairs: &[(&str, &str)]) -> String {
    let mut serializer = Serializer::new(String::new());
    for (key, value) in pairs {
        serializer.append_pair(key, value);
    }
    for (key, value) in url::form_urlencoded::parse(mangadex_extra_query(ctx).as_bytes()) {
        serializer.append_pair(&key, &value);
    }
    serializer.finish()
}

fn mangadex_extra_query(ctx: &Ctx<'_>) -> String {
    let mut params: Vec<(String, String)> = Vec::new();
    let ratings = match ctx.config.extractor_value("mangadex", "ratings") {
        Some(Value::String(text)) => text
            .split(',')
            .map(|part| part.trim().to_string())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::Bool(false)) => Vec::new(),
        _ => ["safe", "suggestive", "erotica", "pornographic"]
            .iter()
            .map(|item| (*item).to_string())
            .collect(),
    };
    for rating in ratings {
        params.push(("contentRating[]".to_string(), rating));
    }
    if let Some(extra) = ctx
        .config
        .extractor_value("mangadex", "api-parameters")
        .and_then(Value::as_object)
    {
        for (key, value) in extra {
            let rendered = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => flag.to_string(),
                _ => continue,
            };
            if let Some(existing) = params.iter_mut().find(|(k, _)| k == key) {
                existing.1 = rendered;
            } else {
                params.push((key.clone(), rendered));
            }
        }
    }
    let mut serializer = Serializer::new(String::new());
    for (key, value) in params {
        serializer.append_pair(&key, &value);
    }
    serializer.finish()
}

fn language(ctx: &Ctx<'_>) -> String {
    match ctx
        .config
        .extractor_value("mangadex", "lang")
        .or_else(|| ctx.config.extractor_value("mangadex", "language"))
    {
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
        let api = api_base(ctx);
        let ua = ctx
            .config
            .extractor_value("mangadex", "user-agent")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(MANGADEX_UA);
        let headers = [("Accept", "application/json"), ("User-Agent", ua)];
        let mut items = Vec::new();
        let mut queue = Vec::new();

        match mode {
            Mode::Chapter { uuid } => {
                items.extend(chapter_items(ctx, &uuid, &headers).await?);
            }
            Mode::Manga { uuid } => {
                let lang = language(ctx);
                if ctx.config.extractor_bool("mangadex", "covers", false) {
                    queue.push(format!("{ROOT}/title/{uuid}?tab=art"));
                }
                let chapter_reverse = ctx.config.extractor_bool("mangadex", "chapter-reverse", false);
                let order = if chapter_reverse { "desc" } else { "asc" };
                let mut offset = 0usize;
                loop {
                    let offset_text = offset.to_string();
                    let query = query_with_extra(
                        ctx,
                        &[
                            ("manga", &uuid),
                            ("translatedLanguage[]", &lang),
                            ("order[chapter]", order),
                            ("limit", "100"),
                            ("offset", &offset_text),
                        ],
                    );
                    let data = ctx
                        .client
                        .get_json(&format!("{api}/chapter?{query}"), &headers)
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
                    let offset_text = offset.to_string();
                    let query = query_with_extra(
                        ctx,
                        &[
                            ("author", &uuid),
                            ("limit", "100"),
                            ("offset", &offset_text),
                        ],
                    );
                    let data = ctx
                        .client
                        .get_json(&format!("{api}/manga?{query}"), &headers)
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
                    let total = data.get("total").and_then(Value::as_u64);
                    if count < 100 || offset > 1_000_000 || total.is_some_and(|t| (offset + count) as u64 >= t) {
                        break;
                    }
                    offset += count;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
            Mode::List { uuid } => {
                let auth = optional_auth_header(ctx).await;
                let req_headers: Vec<(&str, &str)> = match auth.as_deref() {
                    Some(token) => vec![
                        ("Accept", "application/json"),
                        ("User-Agent", ua),
                        ("Authorization", token),
                    ],
                    None => vec![("Accept", "application/json"), ("User-Agent", ua)],
                };
                let data = ctx
                    .client
                    .get_json(&format!("{api}/list/{uuid}"), &req_headers)
                    .await?;
                if let Some(rels) = data.pointer("/data/relationships").and_then(Value::as_array) {
                    for rel in rels {
                        if rel.get("type").and_then(Value::as_str) == Some("manga") {
                            if let Some(id) = rel.get("id").and_then(Value::as_str) {
                                queue.push(format!("{ROOT}/title/{id}"));
                            }
                        }
                    }
                }
            }
            Mode::ListFeed { uuid } => {
                let auth = optional_auth_header(ctx).await;
                let req_headers: Vec<(&str, &str)> = match auth.as_deref() {
                    Some(token) => vec![
                        ("Accept", "application/json"),
                        ("User-Agent", ua),
                        ("Authorization", token),
                    ],
                    None => vec![("Accept", "application/json"), ("User-Agent", ua)],
                };
                let lang = language(ctx);
                collect_chapter_feed(
                    ctx,
                    &format!("{api}/list/{uuid}/feed"),
                    &lang,
                    "asc",
                    &req_headers,
                    &mut queue,
                )
                .await?;
            }
            Mode::Feed => {
                let token = optional_auth_header(ctx).await.ok_or_else(|| {
                    anyhow::anyhow!("mangadex updates feed requires username and password")
                })?;
                let req_headers = [
                    ("Accept", "application/json"),
                    ("User-Agent", ua),
                    ("Authorization", token.as_str()),
                ];
                let lang = language(ctx);
                collect_chapter_feed(
                    ctx,
                    &format!("{api}/user/follows/manga/feed"),
                    &lang,
                    "desc",
                    &req_headers,
                    &mut queue,
                )
                .await?;
            }
            Mode::Following => {
                let token = optional_auth_header(ctx).await.ok_or_else(|| {
                    anyhow::anyhow!("mangadex following list requires username and password")
                })?;
                let req_headers = [
                    ("Accept", "application/json"),
                    ("User-Agent", ua),
                    ("Authorization", token.as_str()),
                ];
                let mut offset = 0usize;
                loop {
                    let query = Serializer::new(String::new())
                        .append_pair("limit", "100")
                        .append_pair("offset", &offset.to_string())
                        .finish();
                    let data = ctx
                        .client
                        .get_json(&format!("{api}/user/follows/manga?{query}"), &req_headers)
                        .await?;
                    let mangas = data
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
                    let total = data.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
                    offset += count;
                    if count < 100 || (total > 0 && offset >= total) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
            Mode::Covers { uuid } => {
                let title = match ctx
                    .client
                    .get_json(&format!("{api}/manga/{uuid}"), &headers)
                    .await
                {
                    Ok(data) => manga_title(data.get("data").unwrap_or(&data)),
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
                        .get_json(&format!("{api}/cover?{query}"), &headers)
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
                        let cover_stem = file_name
                            .rsplit_once('.')
                            .map(|(stem, _)| stem.to_string())
                            .unwrap_or_else(|| file_name.to_string());
                        fields.insert("cover_id".into(), cover_stem.clone());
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
                        fields.insert("filename".into(), cover_stem);
                        fields.insert(
                            "extension".into(),
                            extension_from_url(file_name).unwrap_or_else(|| "jpg".into()),
                        );
                        fields.insert(
                            "_directory_format".into(),
                            "{category}/{manga}/Covers".into(),
                        );
                        fields.insert(
                            "_filename_format".into(),
                            "{volume:>02}_{lang}.{extension}".into(),
                        );
                        fields.insert(
                            "_archive_format".into(),
                            "c_{cover_id}".into(),
                        );
                        items.push(MediaItem {
                            url: format!("https://uploads.mangadex.org/covers/{uuid}/{file_name}"),
                            fields,
                            referer: Some(format!("{ROOT}/title/{uuid}?tab=art")),
                        });
                    }
                    let total = data.get("total").and_then(Value::as_u64);
                    if count < 100 || offset > 1_000_000 || total.is_some_and(|t| (offset + count) as u64 >= t) {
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
        "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor}{title:?: //}"
    }

    fn filename_format(&self) -> &'static str {
        "{manga}_c{chapter:>03}{chapter_minor}_{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{chapter_id}_{page}"
    }
}

async fn chapter_items(
    ctx: &Ctx<'_>,
    uuid: &str,
    headers: &[(&str, &str)],
) -> Result<Vec<MediaItem>> {
    let api = api_base(ctx);
    let data = ctx
        .client
        .get_json(&format!("{api}/chapter/{uuid}"), headers)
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
            .get_json(&format!("{api}/manga/{manga_id}"), headers)
            .await
        {
            Ok(manga) => manga_title(manga.get("data").unwrap_or(&manga)),
            Err(_) => String::new(),
        }
    };

    let server = ctx
        .client
        .get_json(&format!("{api}/at-home/server/{uuid}"), headers)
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

    let page_reverse = ctx
        .config
        .extractor_bool("mangadex", "page-reverse", false);
    let mut files = files;
    if page_reverse {
        files.reverse();
    }
    let mut items = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "mangadex".into());
        fields.insert("id".into(), uuid.to_string());
        fields.insert("chapter_id".into(), uuid.to_string());
        let (chapter_main, chapter_minor) = match chapter_no.split_once('.') {
            Some((main, minor)) => (main.to_string(), format!(".{minor}")),
            None => (chapter_no.clone(), String::new()),
        };
        let chapter_main = if chapter_main.is_empty() {
            "0".to_string()
        } else {
            chapter_main
        };
        let volume_value = if volume.is_empty() {
            "0".to_string()
        } else {
            volume.clone()
        };
        fields.insert("chapter".into(), chapter_main);
        fields.insert("chapter_minor".into(), chapter_minor);
        fields.insert("volume".into(), volume_value);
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

async fn optional_auth_header(ctx: &Ctx<'_>) -> Option<String> {
    let username = ctx
        .config
        .extractor_value("mangadex", "username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let password = ctx
        .config
        .extractor_value("mangadex", "password")
        .and_then(Value::as_str)
        .unwrap_or("");
    let client_id = ctx
        .config
        .extractor_value("mangadex", "client-id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let client_secret = ctx
        .config
        .extractor_value("mangadex", "client-secret")
        .and_then(Value::as_str)
        .unwrap_or("");

    if let Some(cid) = client_id {
        let form = [
            ("grant_type", "password"),
            ("username", username),
            ("password", password),
            ("client_id", cid),
            ("client_secret", client_secret),
        ];
        if let Ok(data) = ctx
            .client
            .post_form_json(
                "https://auth.mangadex.org/realms/mangadex/protocol/openid-connect/token",
                &form,
                &[],
            )
            .await
        {
            if let Some(token) = data.get("access_token").and_then(Value::as_str) {
                return Some(format!("Bearer {token}"));
            }
        }
    } else if !password.is_empty() {
        let body = serde_json::json!({ "username": username, "password": password });
        if let Ok(data) = ctx
            .client
            .post_json(&format!("{API}/auth/login"), &body, &[])
            .await
        {
            if let Some(token) = data.pointer("/token/session").and_then(Value::as_str) {
                return Some(format!("Bearer {token}"));
            }
        }
    }
    None
}

async fn collect_chapter_feed(
    ctx: &Ctx<'_>,
    endpoint_base: &str,
    lang: &str,
    order_dir: &str,
    headers: &[(&str, &str)],
    queue: &mut Vec<String>,
) -> Result<()> {
    let order_key = if endpoint_base.contains("user/follows") {
        "order[publishAt]"
    } else {
        "order[chapter]"
    };
    let mut offset = 0usize;
    loop {
        let query = Serializer::new(String::new())
            .append_pair("translatedLanguage[]", lang)
            .append_pair(order_key, order_dir)
            .append_pair("limit", "100")
            .append_pair("offset", &offset.to_string())
            .finish();
        let data = ctx
            .client
            .get_json(&format!("{endpoint_base}?{query}"), headers)
            .await?;
        let chapters = data
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if chapters.is_empty() {
            break;
        }
        let count = chapters.len();
        for ch in &chapters {
            if let Some(id) = ch.get("id").and_then(Value::as_str) {
                queue.push(format!("{ROOT}/chapter/{id}"));
            }
        }
        let total = data.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        offset += count;
        if count < 100 || (total > 0 && offset >= total) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(())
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
        assert!(matches!(
            resolve(&Url::parse(&format!("https://mangadex.org/list/{uuid}/cool-list")).unwrap()),
            Some(Mode::List { .. })
        ));
        assert!(matches!(
            resolve(&Url::parse(&format!("https://mangadex.org/list/{uuid}/cool-list?tab=feed")).unwrap()),
            Some(Mode::ListFeed { .. })
        ));
        assert!(matches!(
            resolve(&Url::parse("https://mangadex.org/title/feed").unwrap()),
            Some(Mode::Feed)
        ));
        assert!(matches!(
            resolve(&Url::parse("https://mangadex.org/title/follows").unwrap()),
            Some(Mode::Following)
        ));
    }
}
