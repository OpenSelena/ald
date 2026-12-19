use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.mangatown.com";

enum Mode {
    Chapter {
        base_path: String,
        chapter: String,
    },
    Manga {
        slug: String,
    },
}

pub struct MangatownExtractor;

fn ch_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<a\s+href="([^"]+)""#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("mangatown.com") | Some("www.mangatown.com")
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
        ["manga", slug] => Some(Mode::Manga {
            slug: (*slug).to_string(),
        }),
        ["manga", slug, vol_seg, ch_seg, ..]
            if vol_seg.starts_with('v') && ch_seg.starts_with('c') =>
        {
            ch_seg
                .strip_prefix('c')
                .filter(|c| c.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
                .map(|c| Mode::Chapter {
                    base_path: format!("/manga/{slug}/{vol_seg}/{ch_seg}/"),
                    chapter: c.to_string(),
                })
        }
        ["manga", slug, ch_seg, ..] => ch_seg
            .strip_prefix('c')
            .filter(|c| c.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
            .map(|c| Mode::Chapter {
                base_path: format!("/manga/{slug}/{ch_seg}/"),
                chapter: c.to_string(),
            }),
        _ => None,
    }
}

fn extract_page_image(html: &str) -> Option<String> {
    let raw = {
        let main = between(html, "id=\"image\" src=\"", "\"");
        if !main.is_empty() {
            main
        } else {
            between(html, "<img src=\"", "\"")
        }
    };
    (!raw.is_empty()).then(|| join_url(ROOT, raw))
}

fn parse_manga_chapters(html: &str) -> Vec<String> {
    let list = between(html, "class=\"chapter_list\"", "</ul>");
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for caps in ch_href_re().captures_iter(list) {
        let u = join_url(ROOT, &caps[1]);
        if seen.insert(u.clone()) {
            queue.push(u);
        }
    }
    queue
}

#[async_trait]
impl Extractor for MangatownExtractor {
    fn name(&self) -> &'static str {
        "MangaTown"
    }

    fn category(&self) -> &'static str {
        "mangatown"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_mangatown_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_mangatown_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }
}

async fn extract_mangatown_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported mangatown URL"))?;
    match mode {
        Mode::Chapter { base_path, chapter } => {
            let base_url = format!("{ROOT}{base_path}");
            let p1_url = format!("{base_url}1.html");
            let first_html = ctx.client.get_text(&p1_url, &[]).await?;
            let manga = unescape_html(
                between(&first_html, "property=\"og:title\" content=\"", "\"").trim(),
            );
            let total: usize = between(&first_html, "total_pages = ", ";")
                .trim()
                .parse()
                .unwrap_or(0);
            let chapter_id = between(&first_html, "chapter_id=", ";")
                .trim()
                .to_string();

            let (ch_major, ch_minor) = match chapter.split_once('.') {
                Some((a, b)) => (a.to_string(), format!(".{b}")),
                None => (chapter.clone(), String::new()),
            };
            let build_item = |num: usize, media_url: String| {
                let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "mangatown".into());
                fields.insert("id".into(), chapter_id.clone());
                fields.insert("manga".into(), manga.clone());
                fields.insert("chapter".into(), ch_major.clone());
                fields.insert("chapter_minor".into(), ch_minor.clone());
                fields.insert("page".into(), num.to_string());
                fields.insert("num".into(), num.to_string());
                if total > 0 {
                    fields.insert("count".into(), total.to_string());
                }
                fields.insert("filename".into(), format!("mangatown_c{chapter}_{num:03}"));
                fields.insert("extension".into(), ext);
                MediaItem {
                    url: media_url,
                    fields,
                    referer: Some(base_url.clone()),
                }
            };

            let mut items = Vec::new();
            if let Some(u) = extract_page_image(&first_html) {
                let item = build_item(1, u);
                if let Some(sender) = tx {
                    if sender.send(item).is_err() {
                        return Ok(Extraction::default());
                    }
                } else {
                    items.push(item);
                }
            }
            let max_page = if total > 0 { total.min(500) } else { 500 };
            for pnum in 2..=max_page {
                let Ok(page_html) = ctx.client.get_text(&format!("{base_url}{pnum}.html"), &[]).await
                else {
                    break;
                };
                let Some(u) = extract_page_image(&page_html) else {
                    break;
                };
                let item = build_item(pnum, u);
                if let Some(sender) = tx {
                    if sender.send(item).is_err() {
                        return Ok(Extraction::default());
                    }
                } else {
                    items.push(item);
                }
            }

            if tx.is_none() && total == 0 {
                let final_count = items.len().to_string();
                for item in &mut items {
                    item.fields.insert("count".into(), final_count.clone());
                }
            }
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Manga { slug } => {
            let html = ctx
                .client
                .get_text(&format!("{ROOT}/manga/{slug}/"), &[])
                .await?;
            Ok(Extraction {
                items: Vec::new(),
                queue: parse_manga_chapters(&html),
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
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.mangatown.com/manga/naruto").unwrap()),
            Some(Mode::Manga { slug }) if slug == "naruto"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.mangatown.com/manga/naruto/v01/c005/1.html").unwrap()),
            Some(Mode::Chapter { chapter, .. }) if chapter == "005"
        ));
    }

    #[test]
    fn parses_page_image_and_chapters() {
        let p_html = r#"<img id="image" src="//zjcdn.mangahere.org/store/manga/naruto/001.jpg">"#;
        assert_eq!(
            extract_page_image(p_html).as_deref(),
            Some("https://zjcdn.mangahere.org/store/manga/naruto/001.jpg")
        );

        let m_html = r#"<ul class="chapter_list"><li><a href="/manga/naruto/c001/">Ch 1</a></li></ul>"#;
        assert_eq!(
            parse_manga_chapters(m_html),
            vec!["https://www.mangatown.com/manga/naruto/c001/"]
        );
    }
}
