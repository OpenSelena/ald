use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://raw.senmanga.com";

pub struct SenmangaExtractor;

fn pic_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<img\s+class="picture"\s+src="([^"]+)""#).unwrap())
}

fn parse_chapter_path(url: &Url) -> Option<(String, String, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "raw.senmanga.com" {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        [manga, chapter, ..] if !manga.is_empty() && !chapter.is_empty() => Some((
            format!("/{manga}/{chapter}"),
            (*manga).to_string(),
            (*chapter).to_string(),
        )),
        _ => None,
    }
}

fn parse_chapter_html(path: &str, manga_slug: &str, chapter_slug: &str, html: &str) -> Vec<MediaItem> {
    let title_tag = unescape_html(between(html, "<title>", "</title>").trim());
    let (manga, chapter) = if let Some((m, rest)) = title_tag.split_once(" - Chapter ") {
        (
            m.replace('-', " "),
            rest.split(" - Page ").next().unwrap_or(chapter_slug).to_string(),
        )
    } else {
        (manga_slug.replace('-', " "), chapter_slug.to_string())
    };

    let urls: Vec<String> = pic_re()
        .captures_iter(html)
        .map(|c| join_url(ROOT, &c[1]))
        .collect();
    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "senmanga".into());
        fields.insert("id".into(), format!("{manga_slug}_{chapter_slug}"));
        fields.insert("manga".into(), manga.clone());
        fields.insert("chapter".into(), chapter.clone());
        fields.insert("chapter_minor".into(), String::new());
        fields.insert("volume".into(), "0".into());
        fields.insert("title".into(), String::new());
        fields.insert("page".into(), num.to_string());
        fields.insert("lang".into(), "ja".into());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert(
            "filename".into(),
            format!("senmanga_{manga_slug}_{chapter_slug}_{num:03}"),
        );
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}{path}")),
        });
    }
    items
}

#[async_trait]
impl Extractor for SenmangaExtractor {
    fn name(&self) -> &'static str {
        "SenManga"
    }

    fn category(&self) -> &'static str {
        "senmanga"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_chapter_path(url).is_some()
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

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (path, manga, chapter) =
            parse_chapter_path(&url).ok_or_else(|| anyhow!("unsupported senmanga URL"))?;
        let page_url = format!("{ROOT}{path}");
        let html = ctx
            .client
            .get_text(
                &page_url,
                &[("Cookie", "viewer=1"), ("Referer", &page_url)],
            )
            .await?;
        Ok(Extraction {
            items: parse_chapter_html(&path, &manga, &chapter, &html),
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_html_parsing() {
        assert!(parse_chapter_path(
            &Url::parse("https://raw.senmanga.com/Manga-Title/001").unwrap()
        )
        .is_some());
        assert!(parse_chapter_path(&Url::parse("https://raw.senmanga.com/Manga-Title").unwrap())
            .is_none());

        let html = r#"<title>My-Manga - Chapter 12 - Page 1</title><img class="picture" src="https://raw.senmanga.com/img/01.jpg"><img class="picture" src="//raw.senmanga.com/img/02.png">"#;
        let items = parse_chapter_html("/My-Manga/12", "My-Manga", "12", html);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["manga"], "My Manga");
        assert_eq!(items[1].url, "https://raw.senmanga.com/img/02.png");
    }
}
