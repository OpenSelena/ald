use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{Ctx, Extractor, Extraction, MediaItem};

pub struct GenericExtractor;

fn meta_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<meta\s+([^>]+)>").unwrap())
}

fn attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)([a-z0-9_:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#).unwrap()
    })
}

fn title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap())
}

fn src_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)<(?:img|video|source)\s[^>]*?\bsrc(?:set)?\s*=\s*["']?([^"'\s>]+)"#)
            .unwrap()
    })
}

fn ext_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)(?:[^?&#"'>\s]+)\.(?:jpe?g|jpe|png|gif|web[mp]|mp4|mkv|og[gmv]|opus)(?:[^"'<>\s]*)?"#,
        )
        .unwrap()
    })
}

fn base_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)<base\s+[^>]*href\s*=\s*["']?([^"' >]+)"#).unwrap())
}

fn unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn meta_value(page: &str, key: &str, value: &str) -> String {
    for caps in meta_tag_re().captures_iter(page) {
        let attrs = caps[1].to_string();
        let mut found_key = false;
        let mut content = None;
        for attr in attr_re().captures_iter(&attrs) {
            let name = attr[1].to_ascii_lowercase();
            let val = attr
                .get(2)
                .or_else(|| attr.get(3))
                .or_else(|| attr.get(4))
                .map(|m| m.as_str())
                .unwrap_or("");
            if name == key && val.eq_ignore_ascii_case(value) {
                found_key = true;
            } else if name == "content" {
                content = Some(unescape(val));
            }
        }
        if found_key {
            if let Some(content) = content {
                return content;
            }
        }
    }
    String::new()
}

fn page_metadata(page: &str, url: &Url) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let title = title_re()
        .captures(page)
        .map(|caps| unescape(caps[1].trim()))
        .unwrap_or_default();
    let pairs = [
        ("title", title),
        ("description", meta_value(page, "name", "description")),
        ("keywords", meta_value(page, "name", "keywords")),
        ("language", meta_value(page, "name", "language")),
        ("name", meta_value(page, "itemprop", "name")),
        ("copyright", meta_value(page, "name", "copyright")),
        ("og_site", meta_value(page, "property", "og:site")),
        ("og_site_name", meta_value(page, "property", "og:site_name")),
        ("og_title", meta_value(page, "property", "og:title")),
        (
            "og_description",
            meta_value(page, "property", "og:description"),
        ),
    ];
    for (key, value) in pairs {
        if !value.is_empty() {
            fields.insert(key.to_string(), value);
        }
    }
    fields.insert("path".into(), url.path().replace('/', ""));
    fields.insert("pageurl".into(), url.to_string());
    fields
}

fn collect_images(page: &str, url: &Url) -> Vec<String> {
    let mut raw_urls = Vec::new();
    for caps in src_re().captures_iter(page) {
        raw_urls.push(caps[1].to_string());
    }
    for mat in ext_url_re().find_iter(page) {
        raw_urls.push(mat.as_str().to_string());
    }

    let scheme = url.scheme();
    let root = format!("{}://{}", scheme, url.host_str().unwrap_or(""));
    let base_url = if let Some(caps) = base_re().captures(page) {
        url.join(&caps[1])
            .map(|u| u.to_string().trim_end_matches('/').to_string())
            .unwrap_or_else(|_| {
                caps[1]
                    .trim_end_matches('/')
                    .to_string()
            })
    } else if url.path().ends_with('/') {
        url.as_str().trim_end_matches('/').to_string()
    } else {
        url.as_str()
            .rsplit_once('/')
            .map(|(dir, _)| dir.to_string())
            .unwrap_or_else(|| url.to_string())
    };

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for raw in raw_urls {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let absolute = if raw.starts_with("http://") || raw.starts_with("https://") {
            raw.to_string()
        } else if let Some(rest) = raw.strip_prefix("//") {
            format!("{scheme}://{rest}")
        } else if raw.starts_with('/') {
            format!("{root}{raw}")
        } else {
            format!("{base_url}/{raw}")
        };
        if seen.insert(absolute.clone()) {
            out.push(absolute);
        }
    }
    out
}

fn pick_image(page: &str, base: &str) -> Option<String> {
    for property in ["og:image", "twitter:image"] {
        let url = meta_value(page, "property", property);
        if !url.is_empty() {
            return Some(if url.starts_with("http") {
                url
            } else {
                format!("{}/{}", base.trim_end_matches('/'), url.trim_start_matches('/'))
            });
        }
    }
    let url = Url::parse(&format!("{base}/")).ok()?;
    let mut links = collect_images(page, &url);
    links.sort_by_key(|link| std::cmp::Reverse(link.len()));
    links.into_iter().next()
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
        let root = format!("{}://{}", url.scheme(), url.host_str().unwrap_or(""));
        let mut images = collect_images(&page, &url);
        if images.is_empty() {
            if let Some(image) = pick_image(&page, &root) {
                images.push(image);
            }
        }
        let mut metadata = page_metadata(&page, &url);
        let host = url.host_str().unwrap_or("").to_string();
        metadata.insert("category".into(), "generic".into());
        metadata.insert("subcategory".into(), host);
        metadata.insert("count".into(), images.len().to_string());

        let mut items = Vec::new();
        for (index, image_url) in images.into_iter().enumerate() {
            let decoded = percent_decode_str(&image_url).decode_utf8_lossy().into_owned();
            let filename_part = decoded
                .split(['?', '#'])
                .next()
                .unwrap_or(&decoded)
                .rsplit('/')
                .next()
                .unwrap_or("image");
            let (stem, ext) = filename_part
                .rsplit_once('.')
                .map(|(stem, ext)| (stem.to_string(), ext.to_ascii_lowercase()))
                .unwrap_or_else(|| ("image".into(), "jpg".into()));
            let mut fields = metadata.clone();
            fields.insert("num".into(), (index + 1).to_string());
            fields.insert("imageurl".into(), image_url.clone());
            fields.insert("filename".into(), stem);
            fields.insert("extension".into(), ext);
            items.push(MediaItem {
                url: image_url,
                fields,
                referer: Some(page_url.clone()),
            });
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{subcategory}/{path}"
    }

    fn archive_format(&self) -> &'static str {
        "{imageurl}"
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

    #[test]
    fn extracts_metadata_and_multiple_images() {
        let page = r#"<html><head><title>My Page</title>
            <meta name="description" content="A desc">
            <base href="https://cdn.example/assets/">
            </head><body><img src="one.jpg"><a href="two.png">x</a></body></html>"#;
        let url = Url::parse("https://example.org/path/page.html").unwrap();
        let metadata = page_metadata(page, &url);
        assert_eq!(metadata.get("title").map(String::as_str), Some("My Page"));
        assert_eq!(metadata.get("description").map(String::as_str), Some("A desc"));
        assert_eq!(metadata.get("path").map(String::as_str), Some("pathpage.html"));
        let images = collect_images(page, &url);
        assert_eq!(
            images,
            vec![
                "https://cdn.example/assets/one.jpg",
                "https://cdn.example/assets/two.png"
            ]
        );
    }
}
