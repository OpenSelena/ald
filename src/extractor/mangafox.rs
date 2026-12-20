use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const MOBILE_ROOT: &str = "https://m.fanfox.net";

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "mangafox", root: "https://fanfox.net" },
    Instance { category: "mangafox", root: "https://mangafox.me" },
];

enum Mode {
    Chapter { manga_slug: String, chapter_slug: String },
    Manga { slug: String },
}

pub struct MangafoxExtractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("m."))
        .unwrap_or(&host);
    INSTANCES.iter().find(|inst| {
        Url::parse(inst.root)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_string()))
            .map(|h| h == host)
            .unwrap_or(false)
    }).copied()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    resolve(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["manga", slug] => Some(Mode::Manga { slug: (*slug).into() }),
        ["manga", slug, chapter] => Some(Mode::Chapter {
            manga_slug: (*slug).into(),
            chapter_slug: (*chapter).into(),
        }),
        ["manga", slug, vol, chapter] | ["manga", slug, vol, chapter, _]
            if vol.starts_with('v') && chapter.starts_with('c') =>
        {
            Some(Mode::Chapter {
                manga_slug: (*slug).into(),
                chapter_slug: format!("{vol}/{chapter}"),
            })
        }
        ["manga", slug, chapter, page_html]
            if chapter.starts_with('c') && page_html.ends_with(".html") =>
        {
            Some(Mode::Chapter {
                manga_slug: (*slug).into(),
                chapter_slug: (*chapter).into(),
            })
        }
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

fn split_chapter_slug(slug: &str) -> (String, String, String) {
    // e.g. "c001_v01_ch12" / "c012" / "v01_c012.5_p13"
    let mut volume = String::new();
    let mut chapter = String::new();
    let mut minor = String::new();
    for part in slug.split(['_', '/']) {
        if let Some(digits) = part.strip_prefix('v') {
            volume = digits.to_string();
        } else if let Some(rest) = part.strip_prefix('c') {
            match rest.split_once('.') {
                Some((major, rest_minor)) => {
                    chapter = major.to_string();
                    minor = format!(".{}", rest_minor.chars().take_while(|c| c.is_ascii_digit()).collect::<String>());
                }
                None => chapter = rest.to_string(),
            }
        }
    }
    (volume.trim_start_matches('0').to_string(), chapter.trim_start_matches('0').to_string(), minor)
}

fn parse_reader_page_count(html: &str) -> Option<usize> {
    let end = html.find("</select>")?;
    let start = end.saturating_sub(80);
    let snippet = &html[start..end];
    snippet
        .rsplit('<')
        .find_map(|part| {
            let text = part.split('>').nth(1)?.trim();
            text.parse::<usize>().ok()
        })
}

fn parse_chapter_pages(html: &str, root: &str) -> Vec<String> {
    // Pages are <img src="..."> inside the reader; take them in order.
    let mut urls = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<img src=\"") {
        let after = &rest[pos + "<img src=\"".len()..];
        let Some(end) = after.find('"') else { break };
        let candidate = &after[..end];
        let clean = candidate.split(['?', '#']).next().unwrap_or(candidate);
        let ext = clean
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase());
        if let Some(ext) = ext {
            if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "avif") {
                let absolute = if candidate.starts_with("http") {
                    candidate.to_string()
                } else if let Some(stripped) = candidate.strip_prefix("//") {
                    format!("https://{stripped}")
                } else {
                    format!("{root}/{candidate}")
                };
                urls.push(absolute);
                let _ = clean;
            }
        }
        rest = &after[end..];
    }
    urls
}

#[async_trait]
impl Extractor for MangafoxExtractor {
    fn name(&self) -> &'static str {
        "MangaFox / FanFox"
    }

    fn category(&self) -> &'static str {
        "mangafox"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported mangafox host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported mangafox URL"))?;
        match mode {
            Mode::Manga { slug } => {
                let mobile = if url.host_str().is_some_and(|h| h.contains("mangafox.me")) {
                    inst.root
                } else {
                    MOBILE_ROOT
                };
                let page_url = format!("{mobile}/manga/{slug}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut queue = Vec::new();
                let mut seen = std::collections::HashSet::new();
                let needle_rel = format!("href=\"/manga/{slug}/");
                let mut rest = html.as_str();
                while let Some(pos) = rest.find(&needle_rel) {
                    let after = &rest[pos + needle_rel.len()..];
                    let Some(end) = after.find('"') else { break };
                    let chapter = &after[..end];
                    if !chapter.is_empty() {
                        let absolute = format!("{mobile}/manga/{slug}/{chapter}");
                        if seen.insert(absolute.clone()) {
                            queue.push(absolute);
                        }
                    }
                    rest = &after[end..];
                }
                let needle_proto = format!("/manga/{slug}/");
                let mut rest2 = html.as_str();
                while let Some(pos) = rest2.find("href=\"//") {
                    let after = &rest2[pos + "href=\"//".len()..];
                    let Some(end) = after.find('"') else { break };
                    let href = &after[..end];
                    if let Some((_, ch)) = href.split_once(&needle_proto) {
                        if !ch.is_empty() {
                            let absolute = format!("https://{href}");
                            if seen.insert(absolute.clone()) {
                                queue.push(absolute);
                            }
                        }
                    }
                    rest2 = &after[end..];
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Chapter { manga_slug, chapter_slug } => {
                let mobile = if url.host_str().is_some_and(|h| h.contains("mangafox.me")) {
                    inst.root
                } else {
                    MOBILE_ROOT
                };
                let base_chapter_url = format!("{mobile}/manga/{manga_slug}/{chapter_slug}");
                let page_url = format!("{base_chapter_url}/1.html");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let total_pages = parse_reader_page_count(&html);
                let (volume, chapter, minor) = split_chapter_slug(&chapter_slug);
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), inst.category.to_string());
                fields.insert("manga".into(), manga_slug.clone());
                fields.insert("manga_slug".into(), manga_slug);
                fields.insert("volume".into(), volume);
                fields.insert("chapter".into(), chapter);
                fields.insert("chapter_minor".into(), minor);
                fields.insert("chapter_slug".into(), chapter_slug.clone());
                fields.insert("id".into(), chapter_slug);
                fields.insert(
                    "title".into(),
                    percent_decode_str(
                        between(&html, "<title>", "</title>")
                            .split('|')
                            .next()
                            .unwrap_or("")
                            .trim(),
                    )
                    .decode_utf8_lossy()
                    .into_owned(),
                );

                let mut raw_urls = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for img_url in parse_chapter_pages(&html, mobile) {
                    let clean = unescape_html(&img_url);
                    if seen.insert(clean.clone()) {
                        raw_urls.push(clean);
                    }
                }
                if let Some(limit) = total_pages {
                    let mut pnum = 3usize;
                    while raw_urls.len() < limit && pnum <= limit + 2 {
                        let next_url = format!("{base_chapter_url}/{pnum}.html");
                        let Ok(next_html) = ctx.client.get_text(&next_url, &[]).await else {
                            break;
                        };
                        let mut added = 0usize;
                        for img_url in parse_chapter_pages(&next_html, mobile) {
                            let clean = unescape_html(&img_url);
                            if seen.insert(clean.clone()) {
                                raw_urls.push(clean);
                                added += 1;
                            }
                        }
                        if added == 0 {
                            break;
                        }
                        pnum += 2;
                    }
                }

                let mut items = Vec::new();
                for (index, image_url) in raw_urls.into_iter().enumerate() {
                    let mut item_fields = fields.clone();
                    item_fields.insert("num".into(), (index + 1).to_string());
                    item_fields.insert("page".into(), (index + 1).to_string());
                    let stem = image_url
                        .rsplit('/')
                        .next()
                        .and_then(|name| name.rsplit_once('.'))
                        .map(|(stem, _)| stem.to_string())
                        .unwrap_or_else(|| (index + 1).to_string());
                    item_fields.insert("filename".into(), stem);
                    item_fields.insert(
                        "extension".into(),
                        extension_from_url(&image_url).unwrap_or_else(|| "jpg".into()),
                    );
                    items.push(MediaItem {
                        url: image_url,
                        fields: item_fields,
                        referer: Some(page_url.clone()),
                    });
                }
                Ok(Extraction { items, queue: Vec::new() })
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
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://fanfox.net/manga/one-piece").unwrap()),
            Some(Mode::Manga { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://mangafox.me/manga/one-piece/c001").unwrap()),
            Some(Mode::Chapter { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://m.fanfox.net/manga/one-piece/v01/c001/1.html").unwrap()),
            Some(Mode::Chapter { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/manga/x/c001").unwrap()).is_none());
    }

    #[test]
    fn splits_chapter_slugs() {
        assert_eq!(split_chapter_slug("c001"), ("".into(), "1".into(), "".into()));
        assert_eq!(split_chapter_slug("v02_c012.5"), ("2".into(), "12".into(), ".5".into()));
        assert_eq!(split_chapter_slug("c1000"), ("".into(), "1000".into(), "".into()));
    }

    #[test]
    fn parses_reader_images() {
        let html = r#"<img src="https://img.example/1.jpg"><img src="/2.png"><img src="logo.gif">x<img src="https://img.example/3.webp">"#;
        let urls = parse_chapter_pages(html, "https://fanfox.net");
        assert_eq!(urls.len(), 4);
        assert_eq!(urls[0], "https://img.example/1.jpg");
        assert_eq!(urls[1], "https://fanfox.net//2.png");
        let sel = r#"<select class="mangaread-page"><option value="1">1</option><option value="24">24</option></select>"#;
        assert_eq!(parse_reader_page_count(sel), Some(24));
    }
}
