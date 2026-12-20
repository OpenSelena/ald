use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{
    extension_from_url, join_url, unescape_html, Ctx, Extractor, Extraction, MediaItem,
};

enum Mode {
    Album { id: String },
    File { path: String },
}

pub struct LolisafeExtractor;

fn is_lolisafe_path(url: &Url) -> bool {
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.collect())
        .unwrap_or_default();
    matches!(segments.first(), Some(&"a") | Some(&"f") | Some(&"v") | Some(&"i"))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !matches!(url.scheme(), "http" | "https") || !is_lolisafe_path(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["a", id] => Some(Mode::Album { id: (*id).to_string() }),
        ["f", ..] | ["v", ..] | ["i", ..] => Some(Mode::File {
            path: url.path().to_string(),
        }),
        _ => None,
    }
}

fn root_of(url: &Url) -> String {
    format!(
        "{}://{}",
        url.scheme(),
        url.host_str().unwrap_or("")
    )
}

#[async_trait]
impl Extractor for LolisafeExtractor {
    fn name(&self) -> &'static str {
        "Lolisafe albums (generic)"
    }

    fn category(&self) -> &'static str {
        "lolisafe"
    }

    fn matches(&self, _url: &Url) -> bool {
        // Lolisafe domains are user-configured upstream. Never let this
        // host-agnostic extractor auto-claim another platform's /a|f|v|i/ paths;
        // select it explicitly with the `lolisafe:` category prefix.
        false
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported lolisafe URL"))?;
        let root = root_of(&url);
        match mode {
            Mode::Album { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{root}/api/album/get/{id}"), &[("Accept", "application/json")])
                    .await?;
                let files: Vec<Value> = data
                    .get("files")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let album_name = unescape_html(
                    data.get("title")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                );
                let count = data
                    .get("count")
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| files.len().to_string());
                let mut items = Vec::new();
                for (index, file) in files.iter().enumerate() {
                    let raw_url = file
                        .get("url")
                        .or_else(|| file.get("file"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if raw_url.is_empty() {
                        continue;
                    }
                    let media_url = join_url(&root, raw_url);
                    let name = file.get("name").and_then(Value::as_str).unwrap_or("");
                    let stem = name
                        .rsplit_once('.')
                        .map(|(stem, _)| stem.to_string())
                        .unwrap_or_else(|| {
                            media_url
                                .rsplit('/')
                                .next()
                                .and_then(|n| n.rsplit_once('.'))
                                .map(|(stem, _)| stem.to_string())
                                .unwrap_or_else(|| (index + 1).to_string())
                        });
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "lolisafe".into());
                    fields.insert("album_id".into(), id.clone());
                    fields.insert("album_name".into(), album_name.clone());
                    fields.insert("count".into(), count.clone());
                    fields.insert("num".into(), (index + 1).to_string());
                    fields.insert(
                        "id".into(),
                        file.get("id")
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| stem.clone()),
                    );
                    fields.insert("filename".into(), stem);
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&media_url)
                            .or_else(|| name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()))
                            .unwrap_or_else(|| "bin".into()),
                    );
                    items.push(MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(url.to_string()),
                    });
                }
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::File { path } => {
                let media_url = join_url(&root, &path);
                let stem = media_url
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .unwrap_or_else(|| "file".into());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "lolisafe".into());
                fields.insert("id".into(), stem.clone());
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&media_url).unwrap_or_else(|| "bin".into()),
                );
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(url.to_string()),
                    }],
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
    fn parses_album_paths_only_when_explicitly_selected() {
        let album = Url::parse("https://files.example.com/a/AbC123").unwrap();
        assert!(matches!(parse_mode(&album), Some(Mode::Album { .. })));
        assert!(!LolisafeExtractor.matches(&album));

        let file = Url::parse("https://files.example.com/f/photo.jpg").unwrap();
        assert!(matches!(parse_mode(&file), Some(Mode::File { .. })));
        assert!(!LolisafeExtractor.matches(&file));

        let page = Url::parse("https://files.example.com/page").unwrap();
        assert!(parse_mode(&page).is_none());
        assert!(!LolisafeExtractor.matches(&page));
    }
}
