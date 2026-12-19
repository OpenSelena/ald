use anyhow::Result;
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://sizebooru.com";

enum Mode {
    Post { id: String },
    Listing { path: String },
}

pub struct SizebooruExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("sizebooru.com") | Some("www.sizebooru.com")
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
        ["Details", id] => Some(Mode::Post { id: (*id).to_string() }),
        ["Search", ..] | ["Galleries", "List", ..] | ["Profile", "Uploads", ..]
        | ["Profile", "Favorites", ..] => Some(Mode::Listing {
            path: url.path().trim_end_matches('/').to_string(),
        }),
        _ => None,
    }
}

fn details_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"Details/(\d+)"#).unwrap())
}

fn alt_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"" alt="([^"]+)""#).unwrap())
}

async fn fetch_post(ctx: &Ctx<'_>, id: &str) -> Option<MediaItem> {
    let page_url = format!("{ROOT}/Details/{id}");
    let html = ctx.client.get_text(&page_url, &[]).await.ok()?;
    let alt_name = alt_re()
        .captures(&html)
        .map(|cap| cap[1].to_string())
        .unwrap_or_default();
    let (filename, extension) = alt_name
        .rsplit_once('.')
        .map(|(stem, ext)| (stem.to_string(), ext.to_ascii_lowercase()))
        .unwrap_or_else(|| (id.to_string(), String::new()));
    let file_url = format!("{ROOT}/Picture/{id}");
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "sizebooru".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("filename".into(), filename);
    fields.insert(
        "extension".into(),
        if extension.is_empty() {
            extension_from_url(&file_url).unwrap_or_else(|| "jpg".into())
        } else {
            extension
        },
    );
    Some(MediaItem {
        url: file_url,
        fields,
        referer: Some(page_url),
    })
}

#[async_trait]
impl Extractor for SizebooruExtractor {
    fn name(&self) -> &'static str {
        "Sizebooru"
    }

    fn category(&self) -> &'static str {
        "sizebooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported sizebooru URL"))?;
        let mut items = Vec::new();
        match mode {
            Mode::Post { id } => {
                if let Some(item) = fetch_post(ctx, &id).await {
                    items.push(item);
                }
            }
            Mode::Listing { path } => {
                let mut seen: HashSet<String> = HashSet::new();
                let mut page = 1usize;
                loop {
                    let page_url = if page == 1 {
                        format!("{ROOT}{path}")
                    } else {
                        format!("{ROOT}{path}?page={page}")
                    };
                    let html = match ctx.client.get_text(&page_url, &[]).await {
                        Ok(html) => html,
                        Err(_) => break,
                    };
                    let ids: Vec<String> = details_re()
                        .captures_iter(&html)
                        .map(|cap| cap[1].to_string())
                        .collect();
                    let mut fresh = Vec::new();
                    for id in ids {
                        if seen.insert(id.clone()) {
                            fresh.push(id);
                        }
                    }
                    if fresh.is_empty() {
                        break;
                    }
                    for id in &fresh {
                        if let Some(item) = fetch_post(ctx, id).await {
                            items.push(item);
                        }
                    }
                    page += 1;
                    if page > 1000 {
                        break;
                    }
                }
            }
        }
        Ok(Extraction { items, queue: Vec::new() })
    }

    fn filename_format(&self) -> &'static str {
        "{id}.{extension}"
    }
    fn archive_format(&self) -> &'static str {
        "{id}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://sizebooru.com/Details/123").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://sizebooru.com/Search/giantess").unwrap()),
            Some(Mode::Listing { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/Details/1").unwrap()).is_none());
    }
}
