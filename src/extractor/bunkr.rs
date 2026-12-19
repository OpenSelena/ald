use anyhow::Result;
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};

enum Mode {
    Album { id: String },
    File { path: String },
}

pub struct BunkrExtractor;

fn is_bunkr_host(url: &Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if host == "get.bunkrr.su" {
        return true;
    }
    let stripped = host.strip_prefix("app.").unwrap_or(&host);
    let Some((name, tld)) = stripped.split_once('.') else {
        return false;
    };
    let name_ok = name
        .strip_prefix("bunkr")
        .is_some_and(|rest| rest.chars().all(|ch| ch == 'r'));
    let tld_ok = matches!(
        tld,
        "ac" | "ax"
            | "black"
            | "cat"
            | "ci"
            | "cr"
            | "fi"
            | "is"
            | "la"
            | "media"
            | "org"
            | "ph"
            | "pk"
            | "ps"
            | "red"
            | "ru"
            | "si"
            | "site"
            | "sk"
            | "su"
            | "to"
            | "ws"
    );
    name_ok && tld_ok
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_bunkr_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["a", id] => Some(Mode::Album { id: (*id).to_string() }),
        ["f", ..] | ["v", ..] | ["i", ..] | ["d", ..] => Some(Mode::File {
            path: url.path().to_string(),
        }),
        _ => None,
    }
}

fn file_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="((?:https?://[^"]+)?/(?:f|v|i|d)/[^"]+)""#).unwrap())
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    let pos = html.find(&marker)?;
    let rest = &html[pos..];
    let content_pos = rest.find("content=")?;
    let after = &rest[content_pos + 8..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(after[..end].replace("&amp;", "&"))
}

fn direct_media_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:src|href)="(https://[^"]+\.(?:jpg|jpeg|png|gif|webp|mp4|webm|mov)(?:\?[^"]*)?)""#).unwrap()
    })
}

#[async_trait]
impl Extractor for BunkrExtractor {
    fn name(&self) -> &'static str {
        "Bunkr"
    }

    fn category(&self) -> &'static str {
        "bunkr"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported bunkr URL"))?;
        let host_root = format!(
            "{}://{}",
            url.scheme(),
            url.host_str().unwrap_or("")
        );
        match mode {
            Mode::Album { id } => {
                let page_url = url.to_string();
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for cap in file_link_re().captures_iter(&html) {
                    let absolute = join_url(&host_root, &cap[1]);
                    if seen.insert(absolute.clone()) {
                        queue.push(absolute);
                    }
                }
                if queue.is_empty() {
                    // JS-rendered albums embed direct media URLs in the page.
                    for cap in direct_media_re().captures_iter(&html) {
                        let absolute = cap[1].to_string();
                        if seen.insert(absolute.clone()) {
                            queue.push(absolute);
                        }
                    }
                }
                let _ = id;
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::File { path } => {
                let page_url = format!("{host_root}{path}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let media = og_value(&html, "og:video")
                    .or_else(|| og_value(&html, "og:image"));
                let Some(media_url) = media else {
                    return Ok(Extraction::default());
                };
                let stem = media_url
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .unwrap_or_else(|| "file".into());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "bunkr".into());
                fields.insert(
                    "id".into(),
                    path.rsplit('/').next().unwrap_or("").to_string(),
                );
                fields.insert("slug".into(), stem.clone());
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&media_url).unwrap_or_else(|| "bin".into()),
                );
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(page_url),
                    }],
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_album_and_file_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://bunkr.si/a/AbC123").unwrap()),
            Some(Mode::Album { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://bunkr.cr/f/name.jpg").unwrap()),
            Some(Mode::File { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/a/x").unwrap()).is_none());
    }
}
