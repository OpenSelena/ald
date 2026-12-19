use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.imagebam.com";
const COOKIE_HDR: &str = "nsfw_inter=1; sfw_inter=1";

enum Mode {
    Gallery { path: String, key: String },
    Image { path: String },
}

pub struct ImagebamExtractor;

fn thumb_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<a\s+href="https://www\.imagebam\.com(/(?:image/|view/M)[a-zA-Z0-9]+)""#)
            .unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    lower == "imagebam.com" || lower.ends_with(".imagebam.com")
}

fn is_hex2(seg: &str) -> bool {
    seg.len() == 2 && seg.chars().all(|c| c.is_ascii_hexdigit())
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
        ["gallery", key, ..] if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Some(Mode::Gallery {
                path: format!("/gallery/{key}"),
                key: (*key).to_string(),
            })
        }
        ["view", key, ..]
            if key.starts_with('G') && key.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            Some(Mode::Gallery {
                path: format!("/view/{key}"),
                key: (*key).to_string(),
            })
        }
        ["image", key, ..] if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Some(Mode::Image {
                path: format!("/image/{key}"),
            })
        }
        ["view", key, ..]
            if key.starts_with('M') && key.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            Some(Mode::Image {
                path: format!("/view/{key}"),
            })
        }
        [a, b, c, key, ..]
            if is_hex2(a)
                && is_hex2(b)
                && is_hex2(c)
                && key
                    .split('.')
                    .next()
                    .is_some_and(|k| !k.is_empty() && k.chars().all(|ch| ch.is_ascii_alphanumeric())) =>
        {
            let clean_key = key.split('.').next().unwrap_or(key);
            let path = if clean_key.starts_with('M') {
                format!("/view/{clean_key}")
            } else {
                format!("/image/{clean_key}")
            };
            Some(Mode::Image { path })
        }
        _ => None,
    }
}

fn parse_image_html(path: &str, html: &str) -> Result<MediaItem> {
    let rest_url = between(html, "<img src=\"https://images", "\"");
    if rest_url.is_empty() {
        return Err(anyhow!("imagebam {path}: image URL not found"));
    }
    let media_url = format!("https://images{rest_url}");
    let key = path.rsplit('/').next().unwrap_or("").to_string();
    let alt_name = unescape_html(between(html, "alt=\"", "\"").trim());
    let (alt_stem, alt_ext) = alt_name
        .rsplit_once('.')
        .map(|(s, e)| (s.to_string(), e.to_ascii_lowercase()))
        .unwrap_or_else(|| (alt_name.clone(), String::new()));
    let stem = if alt_stem.is_empty() {
        key.clone()
    } else {
        alt_stem
    };
    let ext = if !alt_ext.is_empty() && alt_ext.len() <= 8 {
        alt_ext
    } else {
        extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "imagebam".into());
    fields.insert("id".into(), key.clone());
    fields.insert("image_key".into(), key);
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}{path}")),
    })
}

fn next_gallery_url(html: &str) -> Option<String> {
    let pos = html.find("rel=\"next\" aria-label=\"Next")?;
    let before = &html[..pos];
    let href_pos = before.rfind("href=\"")?;
    let after_href = &before[href_pos + 6..];
    let end = after_href.find('"')?;
    let raw = &after_href[..end];
    (!raw.is_empty()).then(|| join_url(ROOT, raw))
}

#[async_trait]
impl Extractor for ImagebamExtractor {
    fn name(&self) -> &'static str {
        "ImageBam"
    }

    fn category(&self) -> &'static str {
        "imagebam"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imagebam URL"))?;
        match mode {
            Mode::Image { path } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}{path}"), &[("Cookie", COOKIE_HDR)])
                    .await?;
                let mut item = parse_image_html(&path, &html)?;
                item.fields.insert("_directory_format".into(), "{category}".into());
                item.fields
                    .insert("_filename_format".into(), "{filename}.{extension}".into());
                item.fields
                    .insert("_archive_format".into(), "{image_key}".into());
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::Gallery { path, key } => {
                let mut page_url = format!("{ROOT}{path}");
                let mut page_html = ctx
                    .client
                    .get_text(&page_url, &[("Cookie", COOKIE_HDR)])
                    .await?;
                let gallery_title = unescape_html(
                    between(&page_html, "id=\"gallery-name\">", "<").trim(),
                );
                let mut image_paths = Vec::new();
                for _ in 0..100 {
                    for caps in thumb_link_re().captures_iter(&page_html) {
                        image_paths.push(caps[1].to_string());
                    }
                    let Some(next) = next_gallery_url(&page_html) else {
                        break;
                    };
                    if next == page_url {
                        break;
                    }
                    page_url = next;
                    page_html = ctx
                        .client
                        .get_text(&page_url, &[("Cookie", COOKIE_HDR)])
                        .await?;
                }
                image_paths.reverse();

                let count = image_paths.len();
                let mut items = Vec::with_capacity(count);
                for (idx, img_path) in image_paths.into_iter().enumerate() {
                    let num = idx + 1;
                    let html = ctx
                        .client
                        .get_text(&format!("{ROOT}{img_path}"), &[("Cookie", COOKIE_HDR)])
                        .await?;
                    if let Ok(mut item) = parse_image_html(&img_path, &html) {
                        item.fields.insert("gallery_key".into(), key.clone());
                        item.fields.insert("gallery".into(), gallery_title.clone());
                        item.fields.insert("title".into(), gallery_title.clone());
                        item.fields.insert("num".into(), num.to_string());
                        item.fields.insert("count".into(), count.to_string());
                        items.push(item);
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{title} {gallery_key}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_key}_{image_key}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://www.imagebam.com/view/G1234AB",
            "https://www.imagebam.com/gallery/abc123",
            "https://www.imagebam.com/view/M5678CD",
            "https://www.imagebam.com/image/xyz999",
            "https://thumbs4.imagebam.com/aa/bb/cc/M9999AA",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }
    }

    #[test]
    fn parses_image_and_gallery_links() {
        let html = r#"<img src="https://images4.imagebam.com/aa/bb/pic.png" alt="photo.png">"#;
        let item = parse_image_html("/view/M123", html).unwrap();
        assert_eq!(item.url, "https://images4.imagebam.com/aa/bb/pic.png");
        assert_eq!(item.fields["extension"], "png");

        let ghtml = r#"<a href="https://www.imagebam.com/view/M1">1</a><a href="https://www.imagebam.com/view/M2">2</a><a href="https://www.imagebam.com/view/G1?page=2" rel="next" aria-label="Next">Next</a>"#;
        let paths: Vec<String> = thumb_link_re()
            .captures_iter(ghtml)
            .map(|c| c[1].to_string())
            .collect();
        assert_eq!(paths, vec!["/view/M1", "/view/M2"]);
        assert_eq!(
            next_gallery_url(ghtml).as_deref(),
            Some("https://www.imagebam.com/view/G1?page=2")
        );
    }
}
