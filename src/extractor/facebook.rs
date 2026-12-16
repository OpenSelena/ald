use anyhow::Result;
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

enum Mode {
    Single { id: String },
}

pub struct FacebookExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("facebook.com")
            | Some("www.facebook.com")
            | Some("m.facebook.com")
            | Some("web.facebook.com")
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
    let fbid = url
        .query_pairs()
        .find(|(k, _)| k == "fbid" || k == "v")
        .map(|(_, v)| v.into_owned());
    match segments.as_slice() {
        [user, "posts", id] => Some(Mode::Single { id: (*id).to_string() }),
        [user, "videos", id] => Some(Mode::Single { id: (*id).to_string() }),
        ["photo"] | ["watch"] | ["reel"] => fbid.map(|id| Mode::Single { id }),
        ["reel", id] => Some(Mode::Single { id: (*id).to_string() }),
        _ => None,
    }
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    letpos(html, &marker).and_then(|pos| {
        let rest = &html[pos..];
        let content_pos = rest.find("content=")?;
        let after = &rest[content_pos + 8..];
        let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
        let end = after.find('"').or_else(|| after.find('\''))?;
        Some(after[..end].replace("&amp;", "&").replace("&quot;", "\""))
    })
}

fn letpos(html: &str, marker: &str) -> Option<usize> {
    html.find(marker)
}

#[async_trait]
impl Extractor for FacebookExtractor {
    fn name(&self) -> &'static str {
        "Facebook (single posts/photos/videos)"
    }

    fn category(&self) -> &'static str {
        "facebook"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let Mode::Single { id } =
            parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported facebook URL"))?;
        let page_url = url.to_string();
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
        fields.insert("category".into(), "facebook".into());
        fields.insert("id".into(), id.clone());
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
    fn matches_single_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/alice/posts/12345").unwrap()),
            Some(Mode::Single { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/photo/?fbid=999").unwrap()),
            Some(Mode::Single { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.facebook.com/watch/?v=555").unwrap()),
            Some(Mode::Single { .. })
        ));
        assert!(parse_mode(&Url::parse("https://www.facebook.com/alice").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.org/alice/posts/1").unwrap()).is_none());
    }
}
