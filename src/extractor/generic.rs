use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};

const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "avif", "bmp", "svg",
];

pub struct GenericExtractor;

fn attr_after(page: &str, marker: &str, attr: &str) -> Option<String> {
    let pos = page.find(marker)?;
    let rest = &page[pos..];
    let attr_pos = rest.find(attr)?;
    let after = &rest[attr_pos + attr.len()..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(unescape(&after[..end]))
}

fn unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&apos;", "'")
}

fn find_image_links(page: &str) -> Vec<String> {
    let mut found = Vec::new();
    for attr in ["href=\"", "src=\""] {
        let mut rest = page;
        while let Some(pos) = rest.find(attr) {
            let after = &rest[pos + attr.len()..];
            let Some(end) = after.find('"') else { break };
            let candidate = &after[..end];
            let ext = extension_from_url(candidate).or_else(|| {
                let clean = candidate.split(['?', '#']).next().unwrap_or(candidate);
                clean.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())
            });
            if let Some(ext) = ext {
                if IMAGE_EXTS.contains(&ext.as_str()) {
                    found.push(candidate.to_string());
                }
            }
            rest = &after[end..];
        }
    }
    found
}

fn pick_image(page: &str, base: &str) -> Option<String> {
    if let Some(url) = attr_after(page, "og:image", "content=") {
        return Some(join_url(base, &url));
    }
    if let Some(url) = attr_after(page, "twitter:image", "content=") {
        return Some(join_url(base, &url));
    }
    let mut links = find_image_links(page);
    // Prefer the largest-looking URL (longest path often the full-size one);
    // this is a heuristic fallback for simple gallery pages.
    links.sort_by_key(|link| std::cmp::Reverse(link.len()));
    links.into_iter().next().map(|link| join_url(base, &link))
}

#[async_trait]
impl Extractor for GenericExtractor {
    fn name(&self) -> &'static str {
        "Generic HTML gallery pages"
    }

    fn category(&self) -> &'static str {
        "generic"
    }

    fn matches(&self, url: &Url) -> bool {
        matches!(url.scheme(), "http" | "https")
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let page_url = url.to_string();
        let page = ctx.client.get_text(&page_url, &[]).await?;
        let root = format!(
            "{}://{}",
            url.scheme(),
            url.host_str().unwrap_or("")
        );
        let Some(image_url) = pick_image(&page, &root) else {
            return Ok(Extraction::default());
        };
        let decoded = percent_decode_str(&image_url).decode_utf8_lossy().into_owned();
        let stem = decoded
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| "image".into());
        let extension = extension_from_url(&image_url).unwrap_or_else(|| "jpg".into());
        let host = url.host_str().unwrap_or("").to_string();
        let labels: Vec<&str> = host.split('.').collect();
        let domain = if labels.len() >= 2 {
            labels[labels.len() - 2..].join(".")
        } else {
            host.clone()
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "generic".into());
        fields.insert("domain".into(), domain);
        fields.insert("url".into(), page_url.clone());
        fields.insert("filename".into(), stem.clone());
        fields.insert("id".into(), stem);
        fields.insert("extension".into(), extension);

        Ok(Extraction {
            items: vec![MediaItem {
                url: image_url,
                fields,
                referer: Some(page_url),
            }],
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{domain}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{domain}_{filename}.{extension}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_og_image_first() {
        let page = r#"<meta property="og:image" content="https://cdn.example/full.jpg">
        <img src="https://cdn.example/thumb.jpg">"#;
        assert_eq!(
            pick_image(page, "https://example.org").as_deref(),
            Some("https://cdn.example/full.jpg")
        );
    }

    #[test]
    fn picks_relative_image_link() {
        let page = r#"<a href="/images/big/long-name-here.png">x</a><img src="/t.jpg">"#;
        assert_eq!(
            pick_image(page, "https://example.org").as_deref(),
            Some("https://example.org/images/big/long-name-here.png")
        );
    }
}
