use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.slideshare.net";

pub struct SlideshareExtractor;

fn parse_presentation(url: &Url) -> Option<(String, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "slideshare.net" && host != "www.slideshare.net" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let sliced = match segments.first().copied() {
        Some("mobile") => &segments[1..],
        _ => &segments[..],
    };
    match sliced {
        [user, pres]
            if !user.is_empty()
                && !pres.is_empty()
                && !matches!(*user, "login" | "signup" | "upload" | "search") =>
        {
            Some(((*user).to_string(), (*pres).to_string()))
        }
        _ => None,
    }
}

fn extract_next_data(html: &str) -> Result<Value> {
    let raw = {
        let exact = between(
            html,
            r#"<script id="__NEXT_DATA__" type="application/json">"#,
            "</script>",
        );
        if !exact.is_empty() {
            exact
        } else {
            let block = between(html, r#"id="__NEXT_DATA__""#, "</script>");
            block.split_once('>').map(|(_, r)| r).unwrap_or("")
        }
    };
    if raw.is_empty() {
        return Err(anyhow!("slideshare __NEXT_DATA__ missing"));
    }
    serde_json::from_str(raw).map_err(|e| anyhow!("invalid slideshare __NEXT_DATA__: {e}"))
}

fn parse_slideshow_items(next_data: &Value, fallback_user: &str, presentation: &str) -> Result<Vec<MediaItem>> {
    let slideshow = next_data
        .pointer("/props/pageProps/slideshow")
        .ok_or_else(|| anyhow!("slideshare slideshow payload missing"))?;

    let user = slideshow
        .get("username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_user);
    let title = slideshow
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let description = slideshow
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let date = slideshow
        .get("createdAt")
        .and_then(Value::as_str)
        .map(|s| s.chars().take(19).collect::<String>())
        .unwrap_or_default();
    let total_slides = slideshow
        .get("totalSlides")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let slides = slideshow
        .get("slides")
        .ok_or_else(|| anyhow!("slideshare slides metadata missing"))?;
    let host_raw = slides
        .get("host")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("slideshare slide host missing"))?;
    let host = if host_raw.starts_with("http://") || host_raw.starts_with("https://") {
        host_raw.trim_end_matches('/').to_string()
    } else {
        format!("https://{}", host_raw.trim_end_matches('/'))
    };
    let image_location = slides
        .get("imageLocation")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_matches('/');
    let slides_title = slides
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("");

    let total_slides = total_slides.min(10_000);
    let mut items = Vec::with_capacity(total_slides as usize);
    for num in 1..=total_slides {
        let slide_url = format!("{host}/{image_location}/95/{slides_title}-{num}-1024.jpg");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "slideshare".into());
        fields.insert("user".into(), user.to_string());
        fields.insert("presentation".into(), presentation.to_string());
        if !title.is_empty() {
            fields.insert("title".into(), title.to_string());
        }
        if !description.is_empty() {
            fields.insert("description".into(), description.to_string());
        }
        if !date.is_empty() {
            fields.insert("date".into(), date.clone());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{presentation}-{num:02}"));
        fields.insert("extension".into(), "jpg".into());

        items.push(MediaItem {
            url: slide_url,
            fields,
            referer: Some(format!("{ROOT}/{user}/{presentation}")),
        });
    }
    Ok(items)
}

#[async_trait]
impl Extractor for SlideshareExtractor {
    fn name(&self) -> &'static str {
        "SlideShare"
    }

    fn category(&self) -> &'static str {
        "slideshare"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_presentation(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{presentation}-{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{presentation}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (user, presentation) = parse_presentation(&url)
            .ok_or_else(|| anyhow!("unsupported SlideShare URL: {url}"))?;
        let page_url = format!("{ROOT}/{user}/{presentation}");
        let html = ctx.client.get_text(&page_url, &[]).await?;
        let next_data = extract_next_data(&html)?;
        let items = parse_slideshow_items(&next_data, &user, &presentation)?;
        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_slideshare_urls() {
        assert_eq!(
            parse_presentation(&Url::parse("https://www.slideshare.net/alice/rust-intro").unwrap()),
            Some(("alice".to_string(), "rust-intro".to_string()))
        );
        assert_eq!(
            parse_presentation(&Url::parse("https://slideshare.net/mobile/alice/rust-intro").unwrap()),
            Some(("alice".to_string(), "rust-intro".to_string()))
        );
        assert_eq!(
            parse_presentation(&Url::parse("https://www.slideshare.net/alice").unwrap()),
            None
        );
    }

    #[test]
    fn builds_slide_urls_from_next_data() {
        let next_data = json!({
            "props": {
                "pageProps": {
                    "slideshow": {
                        "username": "alice",
                        "title": "Rust Intro",
                        "description": "Overview",
                        "createdAt": "2024-03-10T12:00:00Z",
                        "totalSlides": 3,
                        "slides": {
                            "host": "https://image.slidesharecdn.com",
                            "imageLocation": "rustintro-240310",
                            "title": "rust-intro"
                        }
                    }
                }
            }
        });

        let items = parse_slideshow_items(&next_data, "alice", "rust-intro").unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(
            items[0].url,
            "https://image.slidesharecdn.com/rustintro-240310/95/rust-intro-1-1024.jpg"
        );
        assert_eq!(
            items[2].url,
            "https://image.slidesharecdn.com/rustintro-240310/95/rust-intro-3-1024.jpg"
        );
        assert_eq!(items[0].fields["filename"], "rust-intro-01");
    }
}
