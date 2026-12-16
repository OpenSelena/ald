use anyhow::Result;
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

enum Mode {
    Post { shortcode: String },
    User { username: String },
}

pub struct InstagramExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("instagram.com") | Some("www.instagram.com")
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
        ["p", code, ..] | ["reel", code, ..] | ["reels", code, ..] => {
            Some(Mode::Post { shortcode: (*code).to_string() })
        }
        [user] if !matches!(*user, "p" | "reel" | "reels" | "explore" | "accounts") => {
            Some(Mode::User { username: (*user).to_string() })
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
    Some(after[..end].replace("&amp;", "&"))
}

#[async_trait]
impl Extractor for InstagramExtractor {
    fn name(&self) -> &'static str {
        "Instagram (single posts)"
    }

    fn category(&self) -> &'static str {
        "instagram"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported instagram URL"))?;
        if let Mode::User { username } = &mode {
            // Profile pages embed the first posts' shortcodes in page data
            // (requires a logged-in session for full results). Queue each
            // post through the single-post extractor.
            let html = ctx
                .client
                .get_text(&format!("https://www.instagram.com/{username}/"), &[])
                .await?;
            static SHORTCODE_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            let re = SHORTCODE_RE.get_or_init(|| {
                regex::Regex::new(r#""shortcode"\s*:\s*"([^"]+)""#).unwrap()
            });
            let mut seen = std::collections::HashSet::new();
            let mut queue = Vec::new();
            for cap in re.captures_iter(&html) {
                if seen.insert(cap[1].to_string()) {
                    queue.push(format!("https://www.instagram.com/p/{}/", &cap[1]));
                }
                if queue.len() >= 100 {
                    break;
                }
            }
            return Ok(Extraction { items: Vec::new(), queue });
        }
        let shortcode = match mode {
            Mode::Post { shortcode } => shortcode,
            Mode::User { .. } => unreachable!(),
        };
        let embed_url = format!("https://www.instagram.com/p/{shortcode}/embed/captioned/");
        let html = ctx.client.get_text(&embed_url, &[]).await?;
        let media_url = og_value(&html, "og:video")
            .or_else(|| og_value(&html, "og:image"));
        let Some(media_url) = media_url else {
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
            .unwrap_or_else(|| shortcode.clone());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "instagram".into());
        fields.insert("id".into(), shortcode.clone());
        fields.insert("shortcode".into(), shortcode.clone());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
        );
        fields.insert("description".into(), og_value(&html, "og:description").unwrap_or_default());
        Ok(Extraction {
            items: vec![MediaItem {
                url: media_url,
                fields,
                referer: Some(url.to_string()),
            }],
            queue: Vec::new(),
        })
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
    fn matches_post_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/p/ABC123/").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/reel/XYZ/").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.instagram.com/alice/").unwrap()),
            Some(Mode::User { .. })
        ));
    }

    #[test]
    fn reads_og_tags() {
        let html = r#"<meta property="og:image" content="https://cdn.example/a.jpg?x=1&amp;y=2">"#;
        assert_eq!(
            og_value(html, "og:image").as_deref(),
            Some("https://cdn.example/a.jpg?x=1&y=2")
        );
    }
}
