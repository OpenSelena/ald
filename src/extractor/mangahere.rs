use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.mangahere.cc";
const MOBILE_ROOT: &str = "https://m.mangahere.cc";

enum Mode {
    Manga { slug: String },
    Chapter { part: String, volume: String, chapter: String },
}

pub struct MangahereExtractor;

fn is_host(url: &Url) -> bool {
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    matches!(
        host.as_str(),
        "mangahere.cc"
            | "www.mangahere.cc"
            | "m.mangahere.cc"
            | "mangahere.co"
            | "www.mangahere.co"
            | "m.mangahere.co"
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
    if segments.first().copied() != Some("manga") || segments.len() < 2 {
        return None;
    }
    let slug = segments[1].to_string();
    match &segments[2..] {
        [] => Some(Mode::Manga { slug }),
        [part] if part.starts_with('c') => Some(Mode::Chapter {
            part: format!("{slug}/{part}"),
            volume: String::new(),
            chapter: part[1..].to_string(),
        }),
        [part, _] if part.starts_with('c') => Some(Mode::Chapter {
            part: format!("{slug}/{part}"),
            volume: String::new(),
            chapter: part[1..].to_string(),
        }),
        [vol, chap, ..] if vol.starts_with('v') && chap.starts_with('c') => Some(Mode::Chapter {
            part: format!("{slug}/{vol}/{chap}"),
            volume: vol[1..].trim_start_matches('0').to_string(),
            chapter: chap[1..].to_string(),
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

fn parse_chapter_links(html: &str) -> Vec<(String, String)> {
    let list_html = between(html, "id=\"chapterlist\"", "class=\"detail-main-list-more\"");
    let scope = if list_html.is_empty() { html } else { list_html };
    let mut out = Vec::new();
    let mut rest = scope;
    while let Some(pos) = rest.find("href=\"") {
        let after = &rest[pos + 6..];
        let Some(end) = after.find('"') else { break };
        let href = &after[..end];
        let info = between(&after[end..], "class=\"title3\">", "<");
        if href.contains("/manga/") {
            let abs = if href.starts_with("http") {
                href.to_string()
            } else {
                format!("{ROOT}{}", if href.starts_with('/') { href.to_string() } else { format!("/{href}") })
            };
            out.push((abs, info.to_string()));
        }
        rest = &after[end..];
    }
    out
}

fn parse_mobile_images(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<img src=\"") {
        let after = &rest[pos + 10..];
        let Some(end) = after.find('"') else { break };
        let raw = &after[..end];
        let clean = raw.split(['?', '#']).next().unwrap_or(raw);
        let ext = clean.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        if let Some(ext) = ext {
            if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "avif") {
                let url = if raw.starts_with("http") {
                    raw.to_string()
                } else if let Some(s) = raw.strip_prefix("//") {
                    format!("https://{s}")
                } else {
                    format!("{MOBILE_ROOT}/{}", raw.trim_start_matches('/'))
                };
                if !urls.contains(&url) {
                    urls.push(url);
                }
            }
        }
        rest = &after[end..];
    }
    urls
}

#[async_trait]
impl Extractor for MangahereExtractor {
    fn name(&self) -> &'static str {
        "MangaHere"
    }

    fn category(&self) -> &'static str {
        "mangahere"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported mangahere URL"))?;
        match mode {
            Mode::Manga { slug } => {
                let page_url = format!("{ROOT}/manga/{slug}/");
                let html = ctx
                    .client
                    .get_text(&page_url, &[("Cookie", "isAdult=1")])
                    .await?;
                let queue = parse_chapter_links(&html)
                    .into_iter()
                    .map(|(u, _)| u)
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Chapter {
                part,
                volume,
                chapter,
            } => {
                let base = format!("{MOBILE_ROOT}/manga/{part}/");
                let referer = format!("{MOBILE_ROOT}/");
                let first_html = ctx
                    .client
                    .get_text(&format!("{base}1.html"), &[("Referer", &referer)])
                    .await?;
                let manga = between(&first_html, "\"name\":\"", "\"")
                    .replace("\\\"", "\"");
                let manga_id = between(&first_html, "series_id = ", ";").trim().to_string();
                let chapter_id = between(&first_html, "chapter_id = ", ";").trim().to_string();
                let select_part = first_html.split("</select>").next().unwrap_or("");
                let count_hint: usize = select_part
                    .rsplit('>')
                    .nth(1)
                    .and_then(|s| s.split('<').next())
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);

                let (ch_major, ch_minor) = match chapter.split_once('.') {
                    Some((a, b)) => (a.trim_start_matches('0').to_string(), format!(".{b}")),
                    None => (chapter.trim_start_matches('0').to_string(), String::new()),
                };

                let mut page_urls = parse_mobile_images(&first_html);
                let mut pnum = 3usize;
                let max_pages = if count_hint > 0 { count_hint } else { 200 };
                while pnum <= max_pages {
                    let next_url = format!("{base}{pnum}.html");
                    let Ok(html) = ctx
                        .client
                        .get_text(&next_url, &[("Referer", &referer)])
                        .await
                    else {
                        break;
                    };
                    let found = parse_mobile_images(&html);
                    if found.is_empty() {
                        break;
                    }
                    let mut added = 0;
                    for u in found {
                        if !page_urls.contains(&u) {
                            page_urls.push(u);
                            added += 1;
                        }
                    }
                    if added == 0 {
                        break;
                    }
                    pnum += 2;
                }

                let total = page_urls.len();
                let mut items = Vec::with_capacity(total);
                for (idx, img_url) in page_urls.into_iter().enumerate() {
                    let num = idx + 1;
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "mangahere".into());
                    fields.insert("manga".into(), manga.clone());
                    fields.insert("manga_id".into(), manga_id.clone());
                    fields.insert("volume".into(), volume.clone());
                    fields.insert("chapter".into(), ch_major.clone());
                    fields.insert("chapter_minor".into(), ch_minor.clone());
                    fields.insert("chapter_id".into(), chapter_id.clone());
                    fields.insert("id".into(), format!("{chapter_id}_{num}"));
                    fields.insert("page".into(), num.to_string());
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), total.to_string());
                    fields.insert("filename".into(), format!("{num:03}"));
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&img_url).unwrap_or_else(|| "jpg".into()),
                    );
                    items.push(MediaItem {
                        url: img_url,
                        fields,
                        referer: Some(referer.clone()),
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
    fn matches_mangahere_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.mangahere.cc/manga/one_piece/").unwrap()),
            Some(Mode::Manga { slug }) if slug == "one_piece"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.mangahere.cc/manga/one_piece/v99/c1000.5/1.html").unwrap()),
            Some(Mode::Chapter { volume, chapter, .. }) if volume == "99" && chapter == "1000.5"
        ));
        assert!(parse_mode(&Url::parse("https://example.com/manga/a").unwrap()).is_none());
    }

    #[test]
    fn parses_chapter_links_and_images() {
        let html = r#"<div id="chapterlist"><ul><li><a href="/manga/test/c001/1.html">Ch 1</a><span class="title3">Ch.001</span></li></ul><div class="detail-main-list-more">"#;
        let links = parse_chapter_links(html);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].0, "https://www.mangahere.cc/manga/test/c001/1.html");

        let reader = r#"<img src="//zjcdn.mangahere.org/store/manga/1/001.jpg?t=1" /><img src="https://zjcdn.mangahere.org/store/manga/1/002.png" />"#;
        let imgs = parse_mobile_images(reader);
        assert_eq!(imgs.len(), 2);
        assert!(imgs[0].starts_with("https://zjcdn.mangahere.org/"));
    }
}
