use anyhow::Result;
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

enum Mode {
    Post { creator: String, id: String },
    Creator { creator: String },
}

pub struct PatreonExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("patreon.com") | Some("www.patreon.com")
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
        ["posts", id] => Some(Mode::Post {
            creator: String::new(),
            id: (*id).to_string(),
        }),
        [creator, "posts", id] => Some(Mode::Post {
            creator: (*creator).to_string(),
            id: (*id).to_string(),
        }),
        [creator] if !matches!(*creator, "posts" | "collection" | "login" | "join") => {
            Some(Mode::Creator {
                creator: (*creator).to_string(),
            })
        }
        _ => None,
    }
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    let pos = html.find(&marker)?;
    let rest = &html[pos..];
    let content_pos = rest.find("content=")?;
    let after = &rest[content_pos + 8..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(after[..end].replace("&amp;", "&").replace("&quot;", "\""))
}

fn post_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"/posts/(\d+)"#).unwrap())
}

#[async_trait]
impl Extractor for PatreonExtractor {
    fn name(&self) -> &'static str {
        "Patreon (single posts)"
    }

    fn category(&self) -> &'static str {
        "patreon"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported patreon URL"))?;
        match mode {
            Mode::Creator { creator } => {
                let html = ctx
                    .client
                    .get_text(&format!("https://www.patreon.com/{creator}"), &[])
                    .await?;
                let mut seen = HashSet::new();
                let mut queue = Vec::new();
                for cap in post_id_re().captures_iter(&html) {
                    if seen.insert(cap[1].to_string()) {
                        queue.push(format!("https://www.patreon.com/{creator}/posts/{}", &cap[1]));
                    }
                    if queue.len() >= 200 {
                        break;
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Post { creator, id } => {
                let page_url = if creator.is_empty() {
                    format!("https://www.patreon.com/posts/{id}")
                } else {
                    format!("https://www.patreon.com/{creator}/posts/{id}")
                };
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let Some(media_url) = og_value(&html, "og:video")
                    .or_else(|| og_value(&html, "og:image"))
                else {
                    return Ok(Extraction::default());
                };
                let stem = media_url
                    .split('?')
                    .next()
                    .unwrap_or(&media_url)
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .unwrap_or_else(|| id.clone());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "patreon".into());
                fields.insert("id".into(), id.clone());
                fields.insert("creator".into(), creator.clone());
                fields.insert("user".into(), creator.clone());
                fields.insert("title".into(), og_value(&html, "og:title").unwrap_or_default());
                fields.insert("description".into(), og_value(&html, "og:description").unwrap_or_default());
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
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
        "{category}/{creator}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.patreon.com/alice/posts/12345").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.patreon.com/posts/999").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.patreon.com/alice").unwrap()),
            Some(Mode::Creator { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/alice/posts/1").unwrap()).is_none());
    }
}
