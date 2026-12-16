pub mod bluesky;
pub mod directlink;
pub mod e621;
pub mod safebooru;

use anyhow::Result;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::config::RuntimeConfig;
use crate::http::Client;

#[derive(Debug, Clone)]
pub struct MediaItem {
    pub url: String,
    pub fields: BTreeMap<String, String>,
    pub referer: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Extraction {
    pub items: Vec<MediaItem>,
}

pub struct Ctx<'a> {
    pub client: &'a Client,
    pub config: &'a RuntimeConfig,
}

#[async_trait]
pub trait Extractor: Send + Sync {
    fn name(&self) -> &'static str;
    fn category(&self) -> &'static str;
    fn matches(&self, url: &Url) -> bool;
    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction>;

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

fn registry() -> &'static Vec<Box<dyn Extractor>> {
    static REGISTRY: OnceLock<Vec<Box<dyn Extractor>>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        vec![
            Box::new(bluesky::BlueskyExtractor::default()),
            Box::new(e621::E621Extractor),
            Box::new(safebooru::SafebooruExtractor),
            Box::new(directlink::DirectlinkExtractor),
        ]
    })
}

pub fn find(url: &Url) -> Option<&'static dyn Extractor> {
    registry().iter().map(|e| e.as_ref()).find(|e| e.matches(url))
}

pub fn list() -> Vec<(&'static str, &'static str)> {
    registry().iter().map(|e| (e.category(), e.name())).collect()
}

pub fn extension_from_url(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let segment = parsed.path_segments()?.last()?;
    let (_, ext) = segment.rsplit_once('.')?;
    if ext.is_empty() || ext.len() > 10 {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_extension_from_url() {
        assert_eq!(
            extension_from_url("https://example.com/a/b/file.JPG?x=1").as_deref(),
            Some("jpg")
        );
        assert_eq!(extension_from_url("https://example.com/a/b/file"), None);
    }

    #[test]
    fn directlink_is_fallback() {
        let url = Url::parse("https://example.com/image.png").unwrap();
        let found = find(&url).unwrap();
        assert_eq!(found.category(), "directlink");
    }
}
