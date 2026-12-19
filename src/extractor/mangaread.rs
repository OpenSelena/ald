use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.mangaread.org";

enum Mode {
    Chapter { slug: String, ch: String },
    Manga { slug: String },
}

pub struct MangareadExtractor;

fn chap_heading_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:(.+?)\s*-\s*)?[Cc]hapter\s*(\d+)(\.\d+)?(?:\s*-\s*(.+))?").unwrap())
}

fn wp_chap_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<li\s+class="wp-manga-chapter[^"]*">\s*<a\s+href="([^"]+)""#).unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("mangaread.org") | Some("www.mangaread.org")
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
        ["manga", slug] if !slug.is_empty() => Some(Mode::Manga {
            slug: (*slug).to_string(),
        }),
        ["manga", slug, ch, ..] if !slug.is_empty() && !ch.is_empty() => Some(Mode::Chapter {
            slug: (*slug).to_string(),
            ch: (*ch).to_string(),
        }),
        _ => None,
    }
}

fn parse_chapter_html(slug: &str, ch: &str, html: &str) -> Result<Vec<MediaItem>> {
    let heading = unescape_html(between(html, "<h1 id=\"chapter-heading\">", "</h1>").trim());
    if heading.is_empty() && html.contains("error404") {
        return Err(anyhow!("mangaread {slug}/{ch}: chapter not found"));
    }
    let (manga, chap_num, chap_minor, chap_title) =
        if let Some(caps) = chap_heading_re().captures(&heading) {
            (
                caps.get(1)
                    .map(|m| m.as_str().trim().to_string())
                    .unwrap_or_else(|| slug.to_string()),
                caps[2].to_string(),
                caps.get(3).map(|m| m.as_str().to_string()).unwrap_or_default(),
                caps.get(4).map(|m| m.as_str().to_string()).unwrap_or_default(),
            )
        } else {
            (slug.to_string(), ch.to_string(), String::new(), String::new())
        };

    let scope = {
        let rc = between(html, "<div class=\"reading-content\">", "<div class=\"entry-header");
        if rc.is_empty() {
            between(html, "<div class=\"reading-content\">", "</div>\n</div>")
        } else {
            rc
        }
    };
    let urls: Vec<String> = scope
        .split("<img id=\"image-")
        .skip(1)
        .filter_map(|chunk| {
            let block = chunk.split('>').next()?;
            let src = between(block, "src=\"", "\"").trim();
            (!src.is_empty()).then(|| join_url(ROOT, src))
        })
        .collect();

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "mangaread".into());
        fields.insert("id".into(), format!("{slug}_{ch}"));
        fields.insert("manga".into(), manga.clone());
        fields.insert("title".into(), chap_title.clone());
        fields.insert("chapter".into(), chap_num.clone());
        fields.insert("chapter_minor".into(), chap_minor.clone());
        fields.insert("page".into(), num.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("mangaread_{slug}_{ch}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/manga/{slug}/{ch}/")),
        });
    }
    Ok(items)
}

fn parse_manga_chapters(html: &str) -> Result<Vec<String>> {
    if html.contains("class=\"error404") {
        return Err(anyhow!("mangaread: manga not found"));
    }
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for caps in wp_chap_href_re().captures_iter(html) {
        let u = join_url(ROOT, &caps[1]);
        if seen.insert(u.clone()) {
            queue.push(u);
        }
    }
    Ok(queue)
}

#[async_trait]
impl Extractor for MangareadExtractor {
    fn name(&self) -> &'static str {
        "MangaRead"
    }

    fn category(&self) -> &'static str {
        "mangaread"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported mangaread URL"))?;
        match mode {
            Mode::Chapter { slug, ch } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/manga/{slug}/{ch}/"), &[])
                    .await?;
                Ok(Extraction {
                    items: parse_chapter_html(&slug, &ch, &html)?,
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
                    queue: parse_manga_chapters(&html)?,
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
    fn route_and_html_parsing() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.mangaread.org/manga/solo-max/chapter-01/").unwrap()),
            Some(Mode::Chapter { slug, ch }) if slug == "solo-max" && ch == "chapter-01"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.mangaread.org/manga/solo-max/").unwrap()),
            Some(Mode::Manga { slug }) if slug == "solo-max"
        ));

        let ch_html = r#"
            <h1 id="chapter-heading">Solo Max - Chapter 1</h1>
            <div class="reading-content">
                <img id="image-0" src=" https://cdn.mangaread.org/1.jpg ">
                <img id="image-1" src="https://cdn.mangaread.org/2.png">
            </div><div class="entry-header"></div>
        "#;
        let items = parse_chapter_html("solo-max", "chapter-01", ch_html).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.mangaread.org/1.jpg");
        assert_eq!(items[0].fields["manga"], "Solo Max");

        let m_html = r#"<li class="wp-manga-chapter"><a href="https://www.mangaread.org/manga/solo-max/chapter-01/">Ch 1</a></li>"#;
        assert_eq!(
            parse_manga_chapters(m_html).unwrap(),
            vec!["https://www.mangaread.org/manga/solo-max/chapter-01/"]
        );
    }
}
