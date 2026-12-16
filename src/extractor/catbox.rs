use anyhow::Result;
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

pub struct CatboxExtractor;

#[derive(Clone)]
enum Mode {
    Album { id: String },
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    if host != "catbox.moe" {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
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
        let Mode::Album { id } =
            parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported catbox URL"))?;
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
        assert!(parse_mode(&Url::parse("https://files.catbox.moe/abc.jpg").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.org/c/x").unwrap()).is_none());
    }
}
