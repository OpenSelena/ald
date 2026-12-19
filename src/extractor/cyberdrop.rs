use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const SITE_ROOT: &str = "https://cyberdrop.cr";
const API_ROOT: &str = "https://api.cyberdrop.cr";

enum Mode {
    Album { id: String },
    File { id: String },
}

pub struct CyberdropExtractor;

fn is_host(url: &Url) -> bool {
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    matches!(
        host.trim_start_matches("www."),
        "cyberdrop.cr" | "cyberdrop.me" | "cyberdrop.to"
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
        ["a", id] => Some(Mode::Album {
            id: (*id).to_string(),
        }),
        ["f" | "e", id] => Some(Mode::File {
            id: (*id).to_string(),
        }),
        _ => None,
    }
}

fn between<'a>(text: &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = text.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &text[start..];
    match rest.find(end) {
        Some(stop) => &rest[..stop],
        None => "",
    }
}

fn file_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"id="file"\s+href="/f/([^"]+)""#).unwrap())
}

async fn resolve_file(
    ctx: &Ctx<'_>,
    file_id: &str,
    album_id: &str,
    album_name: &str,
    num: usize,
    count: usize,
) -> Option<MediaItem> {
    let info = ctx
        .client
        .get_json(&format!("{API_ROOT}/api/file/info/{file_id}"), &[])
        .await
        .ok()?;
    let auth_url = info.get("auth_url").and_then(Value::as_str)?;
    let auth = ctx.client.get_json(auth_url, &[]).await.ok()?;
    let dl_url = auth.get("url").and_then(Value::as_str)?.to_string();
    let name = info.get("name").and_then(Value::as_str).unwrap_or(file_id);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), e.to_ascii_lowercase()),
        None => (
            name.to_string(),
            extension_from_url(&dl_url).unwrap_or_else(|| "mp4".into()),
        ),
    };
    let (name_part, id_part) = match stem.rsplit_once('-') {
        Some((name, id)) => (name.to_string(), id.to_string()),
        None => (String::new(), stem.clone()),
    };
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "cyberdrop".into());
    fields.insert("name".into(), name_part);
    fields.insert("id".into(), id_part);
    fields.insert("album_id".into(), album_id.to_string());
    fields.insert("album_name".into(), album_name.to_string());
    fields.insert("num".into(), num.to_string());
    fields.insert("count".into(), count.to_string());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    Some(MediaItem {
        url: dl_url,
        fields,
        referer: Some(format!("{SITE_ROOT}/")),
    })
}

#[async_trait]
impl Extractor for CyberdropExtractor {
    fn name(&self) -> &'static str {
        "Cyberdrop"
    }

    fn category(&self) -> &'static str {
        "cyberdrop"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported cyberdrop URL"))?;
        match mode {
            Mode::File { id } => {
                let mut item = resolve_file(ctx, &id, "", "", 1, 1)
                    .await
                    .ok_or_else(|| anyhow!("cyberdrop file {id}: failed to resolve auth URL"))?;
                item.fields.insert("_directory_format".into(), "{category}".into());
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::Album { id } => {
                let html = ctx.client.get_text(&format!("{SITE_ROOT}/a/{id}"), &[]).await?;
                let after_title = html.split("id=\"title\"").nth(1).unwrap_or(&html);
                let album_name = between(after_title, "title=\"", "\"")
                    .replace("&amp;", "&")
                    .replace("&quot;", "\"");
                let file_ids: Vec<String> = file_id_re()
                    .captures_iter(&html)
                    .map(|c| c[1].to_string())
                    .collect();
                let count = file_ids.len();
                let mut items = Vec::with_capacity(count);
                for (idx, fid) in file_ids.iter().enumerate() {
                    if let Some(item) = resolve_file(ctx, fid, &id, &album_name, idx + 1, count).await {
                        items.push(item);
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{album_name} ({album_id})"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{album_id}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_cyberdrop_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://cyberdrop.cr/a/AbCd123").unwrap()),
            Some(Mode::Album { id }) if id == "AbCd123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://cyberdrop.me/f/xyz999").unwrap()),
            Some(Mode::File { id }) if id == "xyz999"
        ));
    }
}
