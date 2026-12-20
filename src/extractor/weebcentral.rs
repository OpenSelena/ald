use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://weebcentral.com";

enum Mode {
    Series { manga_id: String },
    Chapter { chapter_id: String },
}

pub struct WeebcentralExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("weebcentral.com") | Some("www.weebcentral.com")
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
        ["series", manga_id, ..] => Some(Mode::Series {
            manga_id: (*manga_id).to_string(),
        }),
        ["chapters", chapter_id, ..] => Some(Mode::Chapter {
            chapter_id: (*chapter_id).to_string(),
        }),
        _ => None,
    }
}

fn between<'a>(text: &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = text.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &text[start..];
    match rest.find(end) {
        Some(stop) => &rest[..stop],
        None => "",
    }
}

fn unescape_html(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .trim()
        .to_string()
}

fn parse_chapter_list(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    let needle = "/chapters/";
    while let Some(pos) = rest.find(needle) {
        let after = &rest[pos + needle.len()..];
        let Some(end) = after.find('"') else { break };
        let cid = &after[..end];
        if !cid.is_empty() && cid.chars().all(|c| c.is_ascii_alphanumeric()) {
            let url = format!("{ROOT}/chapters/{cid}");
            if !out.contains(&url) {
                out.push(url);
            }
        }
        rest = &after[end..];
    }
    out
}

fn parse_chapter_images(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("src=\"") {
        let after = &rest[pos + 5..];
        let Some(end) = after.find('"') else { break };
        let src = &after[..end];
        if src.starts_with("http") {
            urls.push(src.to_string());
        }
        rest = &after[end..];
    }
    urls
}

#[async_trait]
impl Extractor for WeebcentralExtractor {
    fn name(&self) -> &'static str {
        "WeebCentral"
    }

    fn category(&self) -> &'static str {
        "weebcentral"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported weebcentral URL"))?;
        match mode {
            Mode::Series { manga_id } => {
                let referer = format!("{ROOT}/series/{manga_id}");
                let list_url = format!("{referer}/full-chapter-list");
                let html = ctx
                    .client
                    .get_text(
                        &list_url,
                        &[
                            ("Accept", "*/*"),
                            ("Referer", &referer),
                            ("HX-Request", "true"),
                            ("HX-Target", "chapter-list"),
                            ("HX-Current-URL", &referer),
                        ],
                    )
                    .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_chapter_list(&html),
                })
            }
            Mode::Chapter { chapter_id } => {
                let page_url = format!("{ROOT}/chapters/{chapter_id}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let manga_id = between(&page, "'series_id': '", "'").to_string();
                let chapter_type = between(&page, "'chapter_type': '", "'").to_string();
                let raw_num = between(&page, "'number': '", "'");
                let (ch_major, ch_minor) = match raw_num.split_once('.') {
                    Some((a, b)) => (a.to_string(), format!(".{b}")),
                    None => (raw_num.to_string(), String::new()),
                };

                let manga_title = if !manga_id.is_empty() {
                    ctx.client
                        .get_text(&format!("{ROOT}/series/{manga_id}"), &[])
                        .await
                        .ok()
                        .map(|s| unescape_html(between(&s, "<title>", " | Weeb Central")))
                        .unwrap_or_default()
                } else {
                    String::new()
                };

                let images_url = format!(
                    "{page_url}/images?is_prev=False&current_page=1&reading_style=long_strip"
                );
                let imgs_html = ctx
                    .client
                    .get_text(
                        &images_url,
                        &[
                            ("Accept", "*/*"),
                            ("Referer", &page_url),
                            ("HX-Request", "true"),
                            ("HX-Current-URL", &page_url),
                        ],
                    )
                    .await?;
                let img_urls = parse_chapter_images(&imgs_html);
                let total = img_urls.len();
                let mut items = Vec::with_capacity(total);
                for (idx, img_url) in img_urls.into_iter().enumerate() {
                    let num = idx + 1;
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "weebcentral".into());
                    fields.insert("manga".into(), manga_title.clone());
                    fields.insert("manga_id".into(), manga_id.clone());
                    fields.insert("chapter".into(), ch_major.clone());
                    fields.insert("chapter_minor".into(), ch_minor.clone());
                    fields.insert("chapter_type".into(), chapter_type.clone());
                    fields.insert("chapter_id".into(), chapter_id.clone());
                    fields.insert("volume".into(), "0".into());
                    fields.insert("title".into(), String::new());
                    fields.insert("page".into(), num.to_string());
                    fields.insert("id".into(), format!("{chapter_id}_{num}"));
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), total.to_string());
                    fields.insert("filename".into(), format!("{num:03}"));
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&img_url).unwrap_or_else(|| "png".into()),
                    );
                    items.push(MediaItem {
                        url: img_url,
                        fields,
                        referer: Some(page_url.clone()),
                    });
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}"
    }

    fn filename_format(&self) -> &'static str {
        "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{manga}_{chapter}{chapter_minor}_{page}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_weebcentral_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://weebcentral.com/series/01J7ABC/Title").unwrap()),
            Some(Mode::Series { manga_id }) if manga_id == "01J7ABC"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://weebcentral.com/chapters/01JHXYZ").unwrap()),
            Some(Mode::Chapter { chapter_id }) if chapter_id == "01JHXYZ"
        ));
        assert!(parse_mode(&Url::parse("https://example.com/series/1").unwrap()).is_none());
    }

    #[test]
    fn parses_chapter_list_and_images() {
        let list_html = r#"<a href="https://weebcentral.com/chapters/01JH111">Ch 1</a><a href="/chapters/01JH222">Ch 2</a>"#;
        let links = parse_chapter_list(list_html);
        assert_eq!(links, vec![
            "https://weebcentral.com/chapters/01JH111",
            "https://weebcentral.com/chapters/01JH222",
        ]);
        let imgs_html = r#"<img src="https://cdn.weebcentral.com/1.png" width="800"><img src="https://cdn.weebcentral.com/2.jpg">"#;
        let imgs = parse_chapter_images(imgs_html);
        assert_eq!(imgs.len(), 2);
    }
}
