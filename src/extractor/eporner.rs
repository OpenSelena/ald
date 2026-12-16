use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.eporner.com";

pub struct EpornerExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("eporner.com" | "www.eporner.com")
    )
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn is_slug(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn parse_gallery(url: &Url) -> Option<(String, Option<String>)> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["gallery", gid] if is_word(gid) => Some(((*gid).to_string(), None)),
        ["gallery", gid, slug, ..] if is_word(gid) && is_slug(slug) => {
            Some(((*gid).to_string(), Some((*slug).to_string())))
        }
        _ => None,
    }
}

struct GalleryMeta {
    title: String,
    slug: String,
    description: String,
    tags: String,
}

fn parse_metadata(page: &str) -> Result<GalleryMeta> {
    let head: String = page.chars().take(240).collect();
    if head.contains("Age Verification<") {
        bail!("eporner: age verification required for gallery");
    }

    let raw_title = between(page, "<title>", " - EPORNER</title>");
    let stripped_title = raw_title
        .strip_suffix(" Photo Gallery")
        .unwrap_or(raw_title);
    let title = unescape_html(stripped_title);

    let gallery_href = between(page, "/gallery/", "/\"");
    let slug = gallery_href
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();

    let description = unescape_html(between(page, "name=\"description\" content=\"", "\""));
    let keywords = between(page, "EP.ads.keywords = \"", "\"");
    let tags = keywords
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");

    Ok(GalleryMeta {
        title,
        slug,
        description,
        tags,
    })
}

struct ImageEntry {
    url: String,
    id: String,
}

fn parse_images(page: &str) -> Vec<ImageEntry> {
    let album = between(page, "class=\"photosgrid gallerygrid\"", "id='gallerySlideBox'");
    let mut results = Vec::new();
    for chunk in album.split(" src=\"").skip(1) {
        let Some(raw_src) = chunk.split('"').next() else {
            continue;
        };
        if raw_src.is_empty() {
            continue;
        }
        let abs = join_url(ROOT, raw_src);
        let Some((base, ext)) = abs.rsplit_once('.') else {
            continue;
        };
        let slash_pos = base.rfind('/').unwrap_or(0);
        let full_base = match base[slash_pos..].rfind('_') {
            Some(rel_us) => &base[..slash_pos + rel_us],
            None => base,
        };
        let name = full_base[slash_pos.min(full_base.len())..].trim_start_matches('/');
        let id = name
            .split_once('-')
            .map(|(left, _)| left)
            .unwrap_or("")
            .to_string();
        results.push(ImageEntry {
            url: format!("{full_base}.{ext}"),
            id,
        });
    }
    results
}

fn nameext_from_url(url: &str) -> (String, String) {
    let path_part = url.split(['?', '#']).next().unwrap_or(url);
    let seg = path_part.rsplit('/').next().unwrap_or("");
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (decoded.into_owned(), String::new()),
    }
}

fn build_items(
    gallery_id: &str,
    meta: &GalleryMeta,
    entries: Vec<ImageEntry>,
    page_url: &str,
    page_reverse: bool,
) -> Vec<MediaItem> {
    let count = entries.len();
    let mut items = Vec::with_capacity(count);
    for (idx, entry) in entries.into_iter().enumerate() {
        let num = idx + 1;
        let (stem, ext) = nameext_from_url(&entry.url);
        let ext = if ext.is_empty() {
            extension_from_url(&entry.url).unwrap_or_else(|| "jpg".to_string())
        } else {
            ext
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "eporner".into());
        fields.insert("gallery_id".into(), gallery_id.to_string());
        fields.insert("id".into(), entry.id);
        fields.insert("title".into(), meta.title.clone());
        fields.insert("slug".into(), meta.slug.clone());
        fields.insert("description".into(), meta.description.clone());
        fields.insert("tags".into(), meta.tags.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: entry.url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    if page_reverse {
        items.reverse();
    }
    items
}

#[async_trait]
impl Extractor for EpornerExtractor {
    fn name(&self) -> &'static str {
        "Eporner"
    }

    fn category(&self) -> &'static str {
        "eporner"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_gallery(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (gid, slug) =
            parse_gallery(&url).ok_or_else(|| anyhow!("unsupported eporner URL"))?;
        let page_reverse = ctx
            .config
            .extractor_value("eporner", "page-reverse")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let page_url = match slug {
            Some(s) => format!("{ROOT}/gallery/{gid}/{s}/"),
            None => format!("{ROOT}/gallery/{gid}/"),
        };
        let page = ctx.client.get_text(&page_url, &[]).await?;
        let meta = parse_metadata(&page)?;
        let entries = parse_images(&page);

        Ok(Extraction {
            items: build_items(&gid, &meta, entries, &page_url, page_reverse),
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert_eq!(
            parse_gallery(&Url::parse("https://www.eporner.com/gallery/AbC12/my-slug/").unwrap()),
            Some(("AbC12".to_string(), Some("my-slug".to_string())))
        );
        assert_eq!(
            parse_gallery(&Url::parse("https://eporner.com/gallery/AbC12").unwrap()),
            Some(("AbC12".to_string(), None))
        );
        assert!(parse_gallery(&Url::parse("https://www.eporner.com/hd-porn/123/").unwrap()).is_none());
        assert!(parse_gallery(&Url::parse("https://example.com/gallery/AbC12/").unwrap()).is_none());
    }

    #[test]
    fn parses_gallery_metadata_and_strips_resolution_suffix() {
        let html = r#"
            <title>Cool Set Photo Gallery - EPORNER</title>
            <meta name="description" content="Nice &amp; Clean">
            <link rel="canonical" href="https://www.eporner.com/gallery/AbC12/cool-set/">
            <script>EP.ads.keywords = "tag1,tag2";</script>
            <div class="photosgrid gallerygrid">
                <img src="https://static-cdn.eporner.com/gallery/11208293-image-3_296x1000.jpg">
                <img src="https://static-cdn.eporner.com/gallery/11208294-image-4_296x1000.png">
            </div>
            <div id='gallerySlideBox'></div>
        "#;
        let meta = parse_metadata(html).unwrap();
        assert_eq!(meta.title, "Cool Set");
        assert_eq!(meta.slug, "cool-set");
        assert_eq!(meta.description, "Nice & Clean");
        assert_eq!(meta.tags, "tag1, tag2");

        let imgs = parse_images(html);
        assert_eq!(imgs.len(), 2);
        assert_eq!(
            imgs[0].url,
            "https://static-cdn.eporner.com/gallery/11208293-image-3.jpg"
        );
        assert_eq!(imgs[0].id, "11208293");
        assert_eq!(
            imgs[1].url,
            "https://static-cdn.eporner.com/gallery/11208294-image-4.png"
        );
    }

    #[test]
    fn detects_age_verification_gate() {
        let gate = "<html><title>Age Verification</title></html>";
        assert!(parse_metadata(gate).is_err());
    }
}
