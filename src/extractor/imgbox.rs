use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://imgbox.com";

enum Mode {
    Gallery { key: String },
    Image { key: String },
}

pub struct ImgboxExtractor;

fn gallery_thumb_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<a\s+href="/([^"]+)"><img\s+alt=""#).unwrap())
}

fn is_alnum_len(s: &str, len: usize) -> bool {
    s.len() == len && s.chars().all(|c| c.is_ascii_alphanumeric())
}

fn is_hex2(s: &str) -> bool {
    s.len() == 2 && s.chars().all(|c| c.is_ascii_hexdigit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();

    if matches!(host.as_str(), "imgbox.com" | "www.imgbox.com" | "i.imgbox.com") {
        match segments.as_slice() {
            ["g", key] if is_alnum_len(key, 10) => Some(Mode::Gallery {
                key: (*key).to_string(),
            }),
            [raw] => {
                let key = raw.split('.').next().unwrap_or(raw);
                is_alnum_len(key, 8).then(|| Mode::Image {
                    key: key.to_string(),
                })
            }
            _ => None,
        }
    } else if host.starts_with("images") && host.ends_with(".imgbox.com") {
        match segments.as_slice() {
            [a, b, key] if is_hex2(a) && is_hex2(b) => {
                let stem = key.split('.').next().unwrap_or(key);
                let id = stem.split('_').next().unwrap_or(stem);
                is_alnum_len(id, 8).then(|| Mode::Image {
                    key: id.to_string(),
                })
            }
            _ => None,
        }
    } else {
        None
    }
}

fn parse_image_page(key: &str, html: &str, gallery_key: &str, gallery_title: &str) -> Result<MediaItem> {
    let media_url = unescape_html(between(html, "property=\"og:image\" content=\"", "\""));
    if media_url.is_empty() {
        return Err(anyhow!("imgbox {key}: image not found"));
    }
    let container = html
        .find("class=\"image-container\"")
        .map(|p| &html[p..])
        .unwrap_or(html);
    let orig_name = unescape_html(between(container, " title=\"", "\""));
    let stem = orig_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .filter(|s| !s.is_empty())
        .unwrap_or(key);
    let ext = orig_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e.len() <= 8)
        .or_else(|| extension_from_url(&media_url))
        .unwrap_or_else(|| "jpg".to_string());

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "imgbox".into());
    fields.insert("id".into(), key.to_string());
    fields.insert("image_key".into(), key.to_string());
    if !gallery_key.is_empty() {
        fields.insert("gallery_key".into(), gallery_key.to_string());
        fields.insert("title".into(), gallery_title.to_string());
    }
    fields.insert("filename".into(), stem.to_string());
    fields.insert("extension".into(), ext);
    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}/{key}")),
    })
}

fn parse_gallery_html(key: &str, html: &str) -> Result<(String, Vec<String>)> {
    if html.contains("The specified gallery could not be found.") {
        return Err(anyhow!("imgbox gallery {key}: not found"));
    }
    let h1 = unescape_html(between(html, "<h1>", "</h1>").trim());
    let title = h1
        .rsplit_once(" - ")
        .map(|(t, _)| t.trim().to_string())
        .unwrap_or(h1);
    let keys = gallery_thumb_re()
        .captures_iter(html)
        .map(|c| c[1].to_string())
        .collect();
    Ok((title, keys))
}

#[async_trait]
impl Extractor for ImgboxExtractor {
    fn name(&self) -> &'static str {
        "Imgbox"
    }

    fn category(&self) -> &'static str {
        "imgbox"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imgbox URL"))?;
        match mode {
            Mode::Image { key } => {
                let html = ctx.client.get_text(&format!("{ROOT}/{key}"), &[]).await?;
                let mut item = parse_image_page(&key, &html, "", "")?;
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
            Mode::Gallery { key } => {
                let gal_html = ctx.client.get_text(&format!("{ROOT}/g/{key}"), &[]).await?;
                let (title, keys) = parse_gallery_html(&key, &gal_html)?;
                let count = keys.len();
                let mut items = Vec::with_capacity(count);
                for (idx, img_key) in keys.into_iter().enumerate() {
                    let num = idx + 1;
                    let html = ctx
                        .client
                        .get_text(&format!("{ROOT}/{img_key}"), &[])
                        .await?;
                    if let Ok(mut item) = parse_image_page(&img_key, &html, &key, &title) {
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
        "{category}/{title} - {gallery_key}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}-{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_key}_{image_key}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_html_parsing() {
        for raw in [
            "https://imgbox.com/g/12345abcde",
            "https://imgbox.com/1234abcd",
            "https://images2.imgbox.com/aa/bb/1234abcd_o.png",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let gal_html = r#"<h1>Trip Pics - 2 images</h1><a href="/1234abcd"><img alt="1"></a><a href="/5678efgh"><img alt="2"></a>"#;
        let (title, keys) = parse_gallery_html("12345abcde", gal_html).unwrap();
        assert_eq!(title, "Trip Pics");
        assert_eq!(keys, vec!["1234abcd", "5678efgh"]);

        let img_html = r#"<meta property="og:image" content="https://images2.imgbox.com/aa/bb/1234abcd_o.png"><div class="image-container"><img title="photo_one.png"></div>"#;
        let item = parse_image_page("1234abcd", img_html, "12345abcde", "Trip Pics").unwrap();
        assert_eq!(item.url, "https://images2.imgbox.com/aa/bb/1234abcd_o.png");
        assert_eq!(item.fields["filename"], "photo_one");
        assert_eq!(item.fields["extension"], "png");
    }
}
