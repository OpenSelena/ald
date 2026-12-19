use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "nelomanga", root: "https://www.nelomanga.net" },
    Instance { category: "natomanga", root: "https://www.natomanga.com" },
    Instance { category: "manganato", root: "https://www.manganato.gg" },
    Instance { category: "mangakakalot", root: "https://www.mangakakalot.gg" },
];

enum Mode {
    Chapter { manga_slug: String, chapter_slug: String },
    Manga { slug: String },
    Bookmark,
}

pub struct ManganeloExtractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    INSTANCES.iter().find(|inst| {
        Url::parse(inst.root)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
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
        ["bookmark"] => Some(Mode::Bookmark),
        ["manga", slug] => Some(Mode::Manga { slug: (*slug).into() }),
        ["manga", slug, chapter] if chapter.starts_with("chapter-") => Some(Mode::Chapter {
            manga_slug: (*slug).into(),
            chapter_slug: (*chapter).into(),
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

fn parse_chapter_images(html: &str) -> Vec<String> {
    let raw = between(html, "var chapterImages =", ";");
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(raw.trim()) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|img| img.as_str().map(str::to_string))
        .collect()
}

fn chapter_number_from_slug(slug: &str) -> (String, String) {
    // chapter-12-3 -> ("12", ".3"); chapter-12 -> ("12", "")
    let rest = slug.strip_prefix("chapter-").unwrap_or(slug);
    match rest.split_once('-') {
        Some((major, minor)) => {
            let minor: String = minor.chars().take_while(|c| c.is_ascii_digit()).collect();
            (major.to_string(), format!(".{minor}"))
        }
        None => (rest.to_string(), String::new()),
    }
}

#[async_trait]
impl Extractor for ManganeloExtractor {
    fn name(&self) -> &'static str {
        "Manganelo family (Manganato, Mangakakalot, Natomanga, Nelomanga)"
    }

    fn category(&self) -> &'static str {
        "manganelo"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported manganelo host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported manganelo URL"))?;
        match mode {
            Mode::Chapter { manga_slug, chapter_slug } => {
                let page_url = format!("{}/manga/{manga_slug}/{chapter_slug}", inst.root);
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let images = parse_chapter_images(&html);
                let (chapter_no, chapter_minor) = chapter_number_from_slug(&chapter_slug);
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), inst.category.to_string());
                fields.insert("manga".into(), manga_slug.clone());
                fields.insert("manga_slug".into(), manga_slug);
                fields.insert("chapter".into(), chapter_no);
                fields.insert("chapter_minor".into(), chapter_minor);
                fields.insert("chapter_slug".into(), chapter_slug.clone());
                fields.insert("id".into(), chapter_slug);
                fields.insert(
                    "title".into(),
                    between(&html, "chapter_name =", ";").trim().trim_matches('"').to_string(),
                );

                let mut items = Vec::new();
                for (index, image_url) in images.iter().enumerate() {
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
                        extension_from_url(image_url).unwrap_or_else(|| "jpg".into()),
                    );
                    items.push(MediaItem {
                        url: image_url.clone(),
                        fields: item_fields,
                        referer: Some(page_url.clone()),
                    });
                }
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Manga { slug } => {
                let data = ctx
                    .client
                    .get_json(&format!("{}/api/manga/{slug}/chapters?limit=-1", inst.root), &[])
                    .await?;
                let mut queue = Vec::new();
                if let Some(chapters) = data.get("chapters").and_then(Value::as_array) {
                    for ch in chapters {
                        if let Some(cs) = ch.get("chapter_slug").and_then(Value::as_str) {
                            queue.push(format!("{}/manga/{slug}/{cs}", inst.root));
                        }
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Bookmark => {
                let mut queue = Vec::new();
                for page in 1..=200u32 {
                    let html = ctx
                        .client
                        .get_text(&format!("{}/bookmark?page={page}", inst.root), &[])
                        .await?;
                    let urls = parse_bookmark_urls(&html, inst.root);
                    if urls.is_empty() {
                        if page == 1 && html.to_ascii_lowercase().contains("login") {
                            anyhow::bail!("manganelo bookmarks require authenticated cookies");
                        }
                        break;
                    }
                    for u in urls {
                        if !queue.contains(&u) {
                            queue.push(u);
                        }
                    }
                    let last = between(&html, ">Last(", ")")
                        .trim()
                        .parse::<u32>()
                        .unwrap_or(1);
                    if page >= last {
                        break;
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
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

fn parse_bookmark_urls(html: &str, root: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = html;
    let marker = "class=\"user-bookmark-item ";
    while let Some(pos) = rest.find(marker) {
        let block = &rest[pos + marker.len()..];
        let chunk = block.split("</a>").next().unwrap_or(block);
        let href = between(chunk, " href=\"", "\"").trim();
        if !href.is_empty() {
            let abs = if href.starts_with("http://") || href.starts_with("https://") {
                href.to_string()
            } else {
                format!("{root}{href}")
            };
            if !urls.contains(&abs) {
                urls.push(abs);
            }
        }
        rest = block;
    }
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.mangakakalot.gg/manga/one-piece").unwrap()),
            Some(Mode::Manga { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.manganato.gg/manga/one-piece/chapter-12").unwrap()),
            Some(Mode::Chapter { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.mangakakalot.gg/bookmark").unwrap()),
            Some(Mode::Bookmark)
        ));
        assert!(parse_mode(&Url::parse("https://example.org/manga/x/chapter-1").unwrap()).is_none());
    }

    #[test]
    fn parses_chapter_images_and_numbers() {
        let html = r#"var chapterImages = ["https://img.example/1.jpg","https://img.example/2.png"];"#;
        assert_eq!(parse_chapter_images(html).len(), 2);
        assert_eq!(chapter_number_from_slug("chapter-12-3"), ("12".into(), ".3".into()));
        assert_eq!(chapter_number_from_slug("chapter-7"), ("7".into(), String::new()));

        let bm = r#"<div class="user-bookmark-item col"><a href="/manga/solo">Solo</a></div>
            <div class="user-bookmark-item col"><a href="https://www.mangakakalot.gg/manga/duo">Duo</a></div>"#;
        assert_eq!(
            parse_bookmark_urls(bm, "https://www.mangakakalot.gg"),
            vec![
                "https://www.mangakakalot.gg/manga/solo",
                "https://www.mangakakalot.gg/manga/duo",
            ]
        );
    }
}
