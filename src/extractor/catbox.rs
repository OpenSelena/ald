use anyhow::Result;
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

pub struct CatboxExtractor;

#[derive(Clone)]
enum Mode {
    Album { id: String },
    File { url: String, stem: String, ext: String },
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let raw_host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if matches!(
        raw_host.as_str(),
        "files.catbox.moe" | "litter.catbox.moe" | "de.catbox.moe"
    ) {
        if let [leaf] = segments.as_slice() {
            if !leaf.is_empty() {
                let (stem, ext) = leaf
                    .rsplit_once('.')
                    .map(|(s, e)| (s.to_string(), e.to_ascii_lowercase()))
                    .unwrap_or_else(|| ((*leaf).to_string(), "bin".to_string()));
                return Some(Mode::File {
                    url: format!("https://{raw_host}/{leaf}"),
                    stem,
                    ext,
                });
            }
        }
        return None;
    }

    let host = raw_host.trim_start_matches("www.");
    if host != "catbox.moe" {
        return None;
    }
    match segments.as_slice() {
        ["c", id] => Some(Mode::Album { id: (*id).to_string() }),
        _ => None,
    }
}

fn unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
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

#[async_trait]
impl Extractor for CatboxExtractor {
    fn name(&self) -> &'static str {
        "Catbox albums"
    }

    fn category(&self) -> &'static str {
        "catbox"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported catbox URL"))?;
        match mode {
            Mode::File { url, stem, ext } => {
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "catbox".into());
                fields.insert("id".into(), stem.clone());
                fields.insert("filename".into(), stem);
                fields.insert("extension".into(), ext);
                fields.insert("_directory_format".into(), "{category}".into());
                fields.insert("_archive_format".into(), "{filename}".into());
                return Ok(Extraction {
                    items: vec![MediaItem {
                        url,
                        fields,
                        referer: None,
                    }],
                    queue: Vec::new(),
                });
            }
            Mode::Album { id } => {
                let page_url = url.to_string();
                let html = ctx.client.get_text(&page_url, &[]).await?;

                let album_name = unescape(between(&html, "<h1>", "<").trim());
                let description = unescape(between(&html, "<p>", "<").trim());

                let mut items = Vec::new();
                let mut rest = html.as_str();
                while let Some(pos) = rest.find(">https://files.catbox.moe/") {
                    let after = &rest[pos + ">https://files.catbox.moe/".len()..];
                    let Some(end) = after.find('<') else { break };
                    let name = after[..end].trim();
                    if !name.is_empty() {
                        let file_url = format!("https://files.catbox.moe/{name}");
                        let stem = name
                            .rsplit_once('.')
                            .map(|(stem, _)| stem.to_string())
                            .unwrap_or_else(|| name.to_string());
                        let mut fields = BTreeMap::new();
                        fields.insert("category".into(), "catbox".into());
                        fields.insert("album_id".into(), id.clone());
                        fields.insert("album_name".into(), album_name.clone());
                        fields.insert("description".into(), description.clone());
                        fields.insert("id".into(), stem.clone());
                        fields.insert("filename".into(), stem);
                        fields.insert(
                            "extension".into(),
                            extension_from_url(&file_url).unwrap_or_else(|| "bin".into()),
                        );
                        items.push(MediaItem {
                            url: file_url,
                            fields,
                            referer: Some(page_url.clone()),
                        });
                    }
                    rest = &after[end..];
                }
                Ok(Extraction { items, queue: Vec::new() })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{album_name} ({album_id})"
    }

    fn archive_format(&self) -> &'static str {
        "{album_id}_{filename}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_album_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://catbox.moe/c/AbC123").unwrap()),
            Some(Mode::Album { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://files.catbox.moe/abc.jpg").unwrap()),
            Some(Mode::File { stem, ext, .. }) if stem == "abc" && ext == "jpg"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://litter.catbox.moe/xyz.bin").unwrap()),
            Some(Mode::File { stem, ext, .. }) if stem == "xyz" && ext == "bin"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://de.catbox.moe/doc.txt").unwrap()),
            Some(Mode::File { stem, ext, .. }) if stem == "doc" && ext == "txt"
        ));
        assert!(parse_mode(&Url::parse("https://example.org/c/x").unwrap()).is_none());
    }
}
