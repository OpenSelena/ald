use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://foriio.com";
const API_ROOT: &str = "https://api.foriio.com/api";
const IMGIX_STORE: &str = "https://foriio.imgix.net/store/";

enum Mode {
    Work { id: String },
    User { user: String },
}

pub struct ForiioExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("foriio.com") | Some("www.foriio.com") | Some("fori.io") | Some("www.fori.io")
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
        ["works", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Work {
            id: (*id).to_string(),
        }),
        [user] if !matches!(*user, "works" | "login" | "signup" | "search" | "explore") => {
            Some(Mode::User {
                user: (*user).to_string(),
            })
        }
        _ => None,
    }
}

fn orig_imgix_url(raw_url: &str) -> String {
    let base = raw_url.split('?').next().unwrap_or(raw_url);
    let name = base.rsplit('/').next().unwrap_or(base);
    format!("{IMGIX_STORE}{name}")
}

fn work_to_extraction(
    id: &str,
    work: &Value,
    allow_videos: bool,
    allow_audio: bool,
    allow_previews: bool,
    allow_external: bool,
) -> Extraction {
    let title = work
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = work
        .pointer("/author/screen_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date = work
        .get("published_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let author_json = work
        .get("author")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"id": "", "screen_name": user.clone()}))
        .to_string();
    let work_id = id.to_string();

    let mut items = Vec::new();
    let mut queue = Vec::new();

    if let Some(images) = work.get("images").and_then(Value::as_array) {
        let count = images.len();
        for (idx, file) in images.iter().enumerate() {
            let Some(list_url) = file.pointer("/urls/list").and_then(Value::as_str) else {
                continue;
            };
            let media_url = orig_imgix_url(list_url);
            let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
            let fid = file
                .get("id")
                .and_then(|v| {
                    v.as_u64()
                        .map(|n| n.to_string())
                        .or_else(|| v.as_str().map(str::to_string))
                })
                .unwrap_or_else(|| (idx + 1).to_string());
            let num = idx + 1;
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "foriio".into());
            fields.insert("id".into(), id.to_string());
            fields.insert("file_id".into(), fid);
            fields.insert("title".into(), title.clone());
            fields.insert("user".into(), user.clone());
            fields.insert("date".into(), date.clone());
            fields.insert("num".into(), num.to_string());
            fields.insert("count".into(), count.to_string());
            fields.insert("filename".into(), format!("foriio_{id}_{num:02}"));
            fields.insert("extension".into(), ext);
            items.push(MediaItem {
                url: media_url,
                fields,
                referer: Some(format!("{ROOT}/works/{id}")),
            });
        }
    } else if let Some(videos) = work.get("videos").and_then(Value::as_array) {
        let count = videos.len();
        for (idx, v) in videos.iter().enumerate() {
            let num = idx + 1;
            let file_id = v
                .get("video_id")
                .and_then(|x| x.as_str().map(str::to_string).or_else(|| x.as_u64().map(|n| n.to_string())))
                .or_else(|| v.get("title").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| num.to_string());
            if allow_videos {
                if let Some(u) = v.get("url").and_then(Value::as_str) {
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "foriio".into());
                    fields.insert("id".into(), id.to_string());
                    fields.insert("file_id".into(), file_id.clone());
                    fields.insert("title".into(), title.clone());
                    fields.insert("user".into(), user.clone());
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("filename".into(), format!("foriio_{id}_{num:02}"));
                    fields.insert("extension".into(), "mp4".into());
                    items.push(MediaItem {
                        url: format!("ytdl:{u}"),
                        fields,
                        referer: Some(format!("{ROOT}/works/{id}")),
                    });
                }
            }
            if allow_previews {
                if let Some(pic) = v.get("picture_url").and_then(Value::as_str) {
                    let media_url = orig_imgix_url(pic);
                    let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "foriio".into());
                    fields.insert("id".into(), id.to_string());
                    fields.insert("file_id".into(), file_id.clone());
                    fields.insert("title".into(), title.clone());
                    fields.insert("user".into(), user.clone());
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("filename".into(), format!("foriio_{id}_{num:02}_preview"));
                    fields.insert("extension".into(), ext);
                    items.push(MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(format!("{ROOT}/works/{id}")),
                    });
                }
            }
        }
    } else if let Some(sounds) = work.get("sounds").and_then(Value::as_array) {
        let count = sounds.len();
        for (idx, s) in sounds.iter().enumerate() {
            let num = idx + 1;
            let file_id = s
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| num.to_string());
            if allow_audio {
                if let Some(u) = s.get("url").and_then(Value::as_str) {
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "foriio".into());
                    fields.insert("id".into(), id.to_string());
                    fields.insert("file_id".into(), file_id.clone());
                    fields.insert("title".into(), title.clone());
                    fields.insert("user".into(), user.clone());
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("filename".into(), format!("foriio_{id}_{num:02}"));
                    fields.insert("extension".into(), "mp3".into());
                    items.push(MediaItem {
                        url: format!("ytdl:{u}"),
                        fields,
                        referer: Some(format!("{ROOT}/works/{id}")),
                    });
                }
            }
        }
    } else if let Some(articles) = work.get("web_articles").and_then(Value::as_array) {
        let count = articles.len();
        for (idx, a) in articles.iter().enumerate() {
            let num = idx + 1;
            if allow_external {
                if let Some(u) = a.get("url").and_then(Value::as_str) {
                    queue.push(u.to_string());
                }
            }
            if allow_previews {
                if let Some(pic) = a.get("image").and_then(Value::as_str) {
                    let media_url = orig_imgix_url(pic);
                    let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "foriio".into());
                    fields.insert("id".into(), id.to_string());
                    fields.insert("file_id".into(), title.clone());
                    fields.insert("title".into(), title.clone());
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("user".into(), user.clone());
                    fields.insert("filename".into(), format!("foriio_{id}_preview"));
                    fields.insert("extension".into(), ext);
                    items.push(MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(format!("{ROOT}/works/{id}")),
                    });
                }
            }
        }
    } else if let Some(pic) = work.pointer("/copy_writing/image").and_then(Value::as_str) {
        let media_url = orig_imgix_url(pic);
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "foriio".into());
        fields.insert("id".into(), id.to_string());
        let copy_id = match work.pointer("/copy_writing/id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        fields.insert("file_id".into(), copy_id);
        fields.insert("num".into(), "1".into());
        fields.insert("count".into(), "1".into());
        fields.insert("title".into(), title);
        fields.insert("user".into(), user);
        fields.insert("filename".into(), format!("foriio_{id}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/works/{id}")),
        });
    }

    for item in &mut items {
        item.fields
            .entry("author".into())
            .or_insert_with(|| author_json.clone());
        item.fields
            .entry("work_id".into())
            .or_insert_with(|| work_id.clone());
        if !date.is_empty() {
            item.fields
                .entry("date".into())
                .or_insert_with(|| date.clone());
        }
    }
    Extraction { items, queue }
}

#[async_trait]
impl Extractor for ForiioExtractor {
    fn name(&self) -> &'static str {
        "Foriio"
    }

    fn category(&self) -> &'static str {
        "foriio"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{author[screen_name]} ({author[id]})/{date:%Y-%m-%d} {title[b:230]} ({work_id})"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>02} {file_id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{work_id}/{file_id}/{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported foriio URL"))?;
        let allow_videos = ctx
            .config
            .extractor_value("foriio", "videos")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let allow_audio = ctx
            .config
            .extractor_value("foriio", "audio")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let allow_previews = ctx
            .config
            .extractor_value("foriio", "previews")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let allow_external = ctx
            .config
            .extractor_value("foriio", "external")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        match mode {
            Mode::Work { id } => {
                let resp = ctx
                    .client
                    .get_json(&format!("{API_ROOT}/v1/works/{id}"), &[])
                    .await?;
                let work = resp
                    .get("work")
                    .ok_or_else(|| anyhow!("foriio work {id}: missing work object"))?;
                Ok(work_to_extraction(
                    &id,
                    work,
                    allow_videos,
                    allow_audio,
                    allow_previews,
                    allow_external,
                ))
            }
            Mode::User { user } => {
                let enc = utf8_percent_encode(&user, NON_ALPHANUMERIC).to_string();
                let mut queue = Vec::new();
                for page in 1..=100 {
                    let api_url =
                        format!("{API_ROOT}/v1/users/{enc}/works?page={page}&per_page=20");
                    let resp = ctx
                        .client
                        .get_json(
                            &api_url,
                            &[("Referer", &format!("{ROOT}/")), ("Origin", ROOT)],
                        )
                        .await?;
                    let works = resp
                        .get("works")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if works.is_empty() {
                        break;
                    }
                    for w in works {
                        if let Some(wid) = w.get("id").and_then(Value::as_u64) {
                            queue.push(format!("{ROOT}/works/{wid}"));
                        }
                    }
                    let cur_page = resp
                        .pointer("/meta/current_page")
                        .and_then(Value::as_u64)
                        .unwrap_or(page);
                    let total_pages = resp
                        .pointer("/meta/total_pages")
                        .and_then(Value::as_u64)
                        .unwrap_or(1);
                    if cur_page >= total_pages {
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
    use serde_json::json;

    #[test]
    fn route_and_work_parsing() {
        assert!(parse_mode(&Url::parse("https://www.foriio.com/works/12345").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://fori.io/alice").unwrap()).is_some());

        let work = json!({
            "id": 12345,
            "title": "Illustration",
            "published_at": "2024-06-01T00:00:00Z",
            "author": { "screen_name": "alice" },
            "images": [
                { "id": 1, "urls": { "list": "https://foriio.imgix.net/store/abc123.png?w=800" } }
            ]
        });
        let ext = work_to_extraction("12345", &work, true, true, false, true);
        assert_eq!(ext.items.len(), 1);
        assert_eq!(ext.items[0].url, "https://foriio.imgix.net/store/abc123.png");
        assert_eq!(ext.items[0].fields["user"], "alice");
    }
}
