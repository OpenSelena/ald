use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

pub struct HentaicosplaysExtractor;

fn host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:\w{2}\.)?(?:hentai-?cosplays?(?:-xxx)?|hentai-?img(?:-xxx)?|porn-?images?(?:-xxx)?)\.(?:com|xyz)$",
        )
        .unwrap()
    })
}

fn amp_img_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<amp-img\s+class="auto-style"\s+src="([^"]+)""#).unwrap())
}

fn site_root(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    host_re().is_match(&host).then(|| format!("https://{host}"))
}

fn parse_slug(url: &Url) -> Option<(String, String)> {
    let root = site_root(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["image" | "story", slug, ..] if !slug.is_empty() => Some((root, (*slug).to_string())),
        _ => None,
    }
}

fn parse_story_html(root: &str, slug: &str, html: &str) -> Vec<MediaItem> {
    let raw_title = unescape_html(between(html, "<title>", "</title>").trim());
    let title = raw_title
        .rsplit_once(" Story Viewer - ")
        .map(|(t, _)| t.to_string())
        .unwrap_or(raw_title);

    let urls: Vec<String> = amp_img_re()
        .captures_iter(html)
        .map(|c| {
            let u = &c[1];
            if let Some(rest) = u.strip_prefix("http://") {
                format!("https://{rest}")
            } else {
                u.to_string()
            }
        })
        .collect();

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let leaf = Url::parse(&media_url)
            .ok()
            .and_then(|u| {
                u.path_segments()
                    .and_then(|mut segs| segs.next_back().map(str::to_string))
            })
            .unwrap_or_default();
        let stem = leaf
            .rsplit_once('.')
            .map(|(s, _)| s.to_string())
            .unwrap_or(leaf);
        let site = root
            .split_once("://")
            .map(|(_, r)| r)
            .unwrap_or(root)
            .rsplit_once('.')
            .map(|(s, _)| s)
            .unwrap_or(root)
            .to_string();
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "hentaicosplays".into());
        fields.insert("id".into(), slug.to_string());
        fields.insert("site".into(), site);
        fields.insert("title".into(), title.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{root}/story/{slug}/")),
        });
    }
    items
}

#[async_trait]
impl Extractor for HentaicosplaysExtractor {
    fn name(&self) -> &'static str {
        "HentaiCosplays"
    }

    fn category(&self) -> &'static str {
        "hentaicosplays"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_slug(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{site}/{title}"
    }

    fn archive_format(&self) -> &'static str {
        "{title}_{filename}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (root, slug) = parse_slug(&url).ok_or_else(|| anyhow!("unsupported hentaicosplays URL"))?;
        let page_url = format!("{root}/story/{slug}/");
        let html = ctx
            .client
            .get_text(&page_url, &[("Referer", &page_url)])
            .await?;
        Ok(Extraction {
            items: parse_story_html(&root, &slug, &html),
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_story_parsing() {
        for raw in [
            "https://hentai-cosplay-xxx.com/image/demo-set/",
            "https://hentai-img-xxx.com/story/demo-set/",
            "https://hentaiimg.com/image/demo-set/",
            "https://porn-image.com/image/demo-set/",
            "https://pornimage.xyz/story/demo-set/",
            "https://fr.hentai-cosplays.com/image/demo-set/",
        ] {
            assert!(parse_slug(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let html = r#"<title>Cosplay Set Story Viewer - Hentai</title><amp-img class="auto-style" src="http://cdn.site/01.jpg"><amp-img class="auto-style" src="https://cdn.site/02.png">"#;
        let items = parse_story_html("https://hentai-cosplay-xxx.com", "demo-set", html);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.site/01.jpg");
        assert_eq!(items[0].fields["title"], "Cosplay Set");
    }
}
