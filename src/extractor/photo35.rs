use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://35photo.pro";
const API_ROOT: &str = "https://api.35photo.pro/";

#[derive(Debug, Clone)]
enum Mode {
    Photo { id: String },
    Genre { id: String, is_new: bool },
    Tag { tag: String },
    User { user: String },
}

pub struct Photo35Extractor;

fn is_35photo_host(url: &Url) -> bool {
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host == "35photo.pro" || host.ends_with(".35photo.pro")
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_35photo_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [first] if first.starts_with("photo_") => {
            let id = first.strip_prefix("photo_")?;
            (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
                .then(|| Mode::Photo { id: id.to_string() })
        }
        [first] if first.starts_with("genre_") => {
            let id = first.strip_prefix("genre_")?;
            (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
                .then(|| Mode::Genre {
                    id: id.to_string(),
                    is_new: false,
                })
        }
        [first, "new"] if first.starts_with("genre_") => {
            let id = first.strip_prefix("genre_")?;
            (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
                .then(|| Mode::Genre {
                    id: id.to_string(),
                    is_new: true,
                })
        }
        ["tags", tag, ..] if !tag.is_empty() => Some(Mode::Tag {
            tag: percent_decode_str(tag).decode_utf8_lossy().into_owned(),
        }),
        [user]
            if !user.is_empty()
                && !user.starts_with("photo_")
                && !user.starts_with("genre_")
                && *user != "tags"
                && *user != "rating" =>
        {
            Some(Mode::User {
                user: (*user).to_string(),
            })
        }
        _ => None,
    }
}

fn photo_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/photo_(\d+)/").unwrap())
}

fn user_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/user_(\d+)\.xml").unwrap())
}

fn extract_sorted_photo_ids(fragment: &str) -> Vec<String> {
    let mut set = HashSet::new();
    let mut ids = Vec::new();
    for caps in photo_id_re().captures_iter(fragment) {
        if let Some(m) = caps.get(1) {
            let id = m.as_str().to_string();
            if set.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    ids.sort_by(|a, b| {
        b.parse::<u64>()
            .unwrap_or(0)
            .cmp(&a.parse::<u64>().unwrap_or(0))
    });
    ids
}

fn photo_json_to_items(photo_id: &str, data: &Value, folder_hint: Option<&str>, extra_fields: &BTreeMap<String, String>) -> Vec<MediaItem> {
    let Some(entry) = data.pointer(&format!("/data/{photo_id}")) else {
        return Vec::new();
    };
    let title = entry.get("photo_name").and_then(Value::as_str).unwrap_or("");
    let user = entry.get("user_login").and_then(Value::as_str).unwrap_or("");
    let user_id = entry
        .get("user_id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();

    let mut srcs: Vec<(String, String)> = Vec::new();
    if let Some(series) = entry.get("series").and_then(Value::as_array) {
        for sub in series {
            if let Some(src) = sub.get("src").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let sub_title = sub.get("title").and_then(Value::as_str).unwrap_or("");
                srcs.push((src.to_string(), sub_title.to_string()));
            }
        }
    } else if let Some(src) = entry.get("src").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        srcs.push((src.to_string(), String::new()));
    }

    let mut items = Vec::new();
    for (idx, (url, sub_title)) in srcs.into_iter().enumerate() {
        let num = idx + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "35photo".into());
        fields.insert("id".into(), photo_id.to_string());
        if !user.is_empty() {
            fields.insert("user".into(), user.to_string());
        }
        if !user_id.is_empty() {
            fields.insert("user_id".into(), user_id.clone());
        }
        if !title.is_empty() {
            fields.insert("title".into(), title.to_string());
        }
        if !sub_title.is_empty() {
            fields.insert("title_series".into(), sub_title);
        }
        if let Some(hint) = folder_hint.filter(|s| !s.is_empty()) {
            fields.insert("search_tag".into(), hint.to_string());
        }
        fields.insert("num".into(), num.to_string());
        for (key, value) in extra_fields {
            fields.insert(key.clone(), value.clone());
        }
        fields.insert("filename".into(), format!("{photo_id}_{num:02}"));
        if let Some(ext) = extension_from_url(&url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/photo_{photo_id}/")),
        });
    }
    items
}

async fn paginate_show_block(
    ctx: &Ctx<'_>,
    query_prefix: &str,
    mut last_id: String,
    initial_ids: Vec<String>,
) -> Result<Vec<String>> {
    let mut ids = initial_ids;
    let mut seen: HashSet<String> = ids.iter().cloned().collect();
    let headers = [
        ("Referer", ROOT),
        ("X-Requested-With", "XMLHttpRequest"),
    ];

    for _ in 0..200 {
        if !should_continue_last_id(&last_id) {
            break;
        }
        let prev_last = last_id.clone();
        let url = format!("{ROOT}/show_block.php?type=getNextPageData&{query_prefix}&lastId={last_id}");
        let resp = ctx.client.get_json(&url, &headers).await?;
        let mut added = false;
        if let Some(html_data) = resp.get("data").and_then(Value::as_str) {
            for pid in extract_sorted_photo_ids(html_data) {
                if seen.insert(pid.clone()) {
                    ids.push(pid);
                    added = true;
                }
            }
        }
        last_id = resp
            .get("lastId")
            .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
            .unwrap_or_default();
        if last_id == prev_last || !added {
            break;
        }
    }
    Ok(ids)
}

fn should_continue_last_id(last_id: &str) -> bool {
    !last_id.is_empty() && last_id != "0"
}

#[async_trait]
impl Extractor for Photo35Extractor {
    fn name(&self) -> &'static str {
        "35photo"
    }

    fn category(&self) -> &'static str {
        "35photo"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}{title:?_//}_{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_35photo_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_35photo_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }
}

async fn emit_photo35_ids(
    ctx: &Ctx<'_>,
    pids: Vec<String>,
    hint: Option<&str>,
    extra_fields: &BTreeMap<String, String>,
    items_out: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<bool> {
    for pid in pids {
        let data = ctx
            .client
            .get_json(&format!("{API_ROOT}?method=photo.getData&photoId={pid}"), &[])
            .await?;
        let batch = photo_json_to_items(&pid, &data, hint, extra_fields);
        if let Some(sender) = tx {
            for item in batch {
                if sender.send(item).is_err() {
                    return Ok(true);
                }
            }
        } else {
            items_out.extend(batch);
        }
    }
    Ok(false)
}

async fn extract_35photo_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported 35photo URL"))?;
    let mut items = Vec::new();
    match mode {
        Mode::Photo { id } => {
            emit_photo35_ids(ctx, vec![id], None, &BTreeMap::new(), &mut items, tx).await?;
        }
        Mode::User { user } => {
            let html = ctx.client.get_text(&format!("{ROOT}/{user}/"), &[]).await?;
            let uid = user_id_re()
                .captures(&html)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string())
                .ok_or_else(|| anyhow!("35photo user_id not found for {user}"))?;
            let ids = paginate_show_block(
                ctx,
                &format!("page=photoUser&user_id={uid}"),
                "999999999".to_string(),
                Vec::new(),
            )
            .await?;
            emit_photo35_ids(ctx, ids, None, &BTreeMap::new(), &mut items, tx).await?;
        }
        Mode::Genre { id, is_new } => {
            let suffix = if is_new { "/new/" } else { "/" };
            let html = ctx
                .client
                .get_text(&format!("{ROOT}/genre_{id}{suffix}"), &[])
                .await?;
            let snippet = between(&html, r#" class="photo"#, "\n");
            let genre_name = between(&html, " genre - ", ". ").to_string();
            let genre_extra: BTreeMap<String, String> = BTreeMap::from([
                ("genre".into(), genre_name),
                ("genre_id".into(), id.clone()),
                ("_directory_format".into(), "{category}/Genre/{genre}".into()),
                ("_archive_format".into(), "g{genre_id}_{id}_{num}".into()),
            ]);
            let initial = extract_sorted_photo_ids(snippet);
            let mut seen: HashSet<String> = initial.iter().cloned().collect();
            let mut last_id = initial.last().cloned().unwrap_or_default();
            if !emit_photo35_ids(ctx, initial, None, &genre_extra, &mut items, tx).await? {
                let rating = if is_new { "0" } else { "50" };
                let query_prefix = format!("page=genre&community_id={id}&photo_rating={rating}");
                let headers = [
                    ("Referer", ROOT),
                    ("X-Requested-With", "XMLHttpRequest"),
                ];
                for _ in 0..200 {
                    if !should_continue_last_id(&last_id) {
                        break;
                    }
                    let prev_last = last_id.clone();
                    let page_url = format!("{ROOT}/show_block.php?type=getNextPageData&{query_prefix}&lastId={last_id}");
                    let resp = ctx.client.get_json(&page_url, &headers).await?;
                    let mut new_ids = Vec::new();
                    if let Some(html_data) = resp.get("data").and_then(Value::as_str) {
                        for pid in extract_sorted_photo_ids(html_data) {
                            if seen.insert(pid.clone()) {
                                new_ids.push(pid);
                            }
                        }
                    }
                    if emit_photo35_ids(ctx, new_ids, None, &genre_extra, &mut items, tx).await? {
                        break;
                    }
                    last_id = resp
                        .get("lastId")
                        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
                        .unwrap_or_default();
                    if last_id == prev_last {
                        break;
                    }
                }
            }
        }
        Mode::Tag { tag } => {
            let mut seen = HashSet::new();
            let hint = tag.to_ascii_lowercase();
            for num in 1..=200 {
                let page_url = format!("{ROOT}/tags/{tag}/list_{num}/");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let found = extract_sorted_photo_ids(&html);
                if found.is_empty() {
                    break;
                }
                let mut new_ids = Vec::new();
                for pid in found {
                    if seen.insert(pid.clone()) {
                        new_ids.push(pid);
                    }
                }
                if new_ids.is_empty() {
                    break;
                }
                let tag_extra: BTreeMap<String, String> = BTreeMap::from([
                    ("_directory_format".into(), "{category}/Tags/{search_tag}".into()),
                    ("_archive_format".into(), "t{search_tag}_{id}_{num}".into()),
                ]);
                if emit_photo35_ids(ctx, new_ids, Some(&hint), &tag_extra, &mut items, tx).await? {
                    break;
                }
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
    fn route_matching() {
        for raw in [
            "https://35photo.pro/photo_123456/",
            "https://35photo.pro/genre_42/new/",
            "https://35photo.pro/tags/nature/",
            "https://35photo.pro/alice",
        ] {
            assert!(Photo35Extractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_photo_data_series() {
        let data = json!({
            "data": {
                "555": {
                    "photo_name": "Mountains",
                    "user_login": "alice",
                    "user_id": 77,
                    "series": [
                        { "src": "https://cdn.35photo.pro/1.jpg", "id": 1, "title": "Peak" },
                        { "src": "https://cdn.35photo.pro/2.jpg", "id": 2, "title": "Ridge" }
                    ]
                }
            }
        });
        let items = photo_json_to_items("555", &data, None, &BTreeMap::new());
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.35photo.pro/1.jpg");
        assert_eq!(items[1].fields.get("user").map(String::as_str), Some("alice"));
        assert!(!should_continue_last_id("0"));
        assert!(!should_continue_last_id(""));
        assert!(should_continue_last_id("12345"));
    }
}
