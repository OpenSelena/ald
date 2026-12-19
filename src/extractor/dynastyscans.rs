use anyhow::Result;
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://dynasty-scans.com";

enum Mode {
    Chapter { slug: String },
    Series { slug: String },
    Anthology { slug: String },
    Image { id: String },
    Search { query: String },
}

pub struct DynastyscansExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("dynasty-scans.com") | Some("www.dynasty-scans.com")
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
        ["chapters", slug] => Some(Mode::Chapter { slug: (*slug).to_string() }),
        ["series", slug] => Some(Mode::Series { slug: (*slug).to_string() }),
        ["anthologies", slug] => Some(Mode::Anthology { slug: (*slug).to_string() }),
        ["images", id] => Some(Mode::Image { id: (*id).to_string() }),
        ["images"] => {
            let raw_query = url.query().unwrap_or("");
            Some(Mode::Search {
                query: raw_query.to_string(),
            })
        }
        _ => None,
    }
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&apos;", "'")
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

fn pages_json_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)var pages\s*=\s*(\[.*?\]);").unwrap())
}

fn parse_pages(html: &str) -> Vec<String> {
    let Some(cap) = pages_json_re().captures(html) else {
        return Vec::new();
    };
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(&cap[1]) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|img| img.get("image").and_then(Value::as_str))
        .map(|path| format!("{ROOT}{path}"))
        .collect()
}

fn chapter_metadata(html: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let title_html = between(html, "<h3 id='chapter-title'><b>", "</b>");
    let title_text = strip_tags(title_html);
    // "Manga Name ch12: Chapter Title" / "Manga Name ch12.5"
    if let Some(pos) = title_text.find(" ch") {
        fields.insert("manga".into(), title_text[..pos].trim().to_string());
        let rest = title_text[pos + 3..].trim_start();
        let chapter: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        fields.insert("chapter".into(), chapter);
        fields.insert("title".into(), String::new());
    } else {
        fields.insert("manga".into(), title_text);
        fields.insert("chapter".into(), String::new());
        fields.insert("title".into(), String::new());
    }
    fields.insert(
        "author".into(),
        unescape(strip_tags(between(html, " by ", "</a>")).trim()),
    );
    fields.insert(
        "group".into(),
        unescape(strip_tags(between(html, "\"icon-print\"></i> ", "</span>")).trim()),
    );
    fields.insert(
        "date".into(),
        between(html, "\"icon-calendar\"></i> ", "<").trim().to_string(),
    );
    fields.insert("lang".into(), "en".into());
    fields
}

async fn chapter_items(ctx: &Ctx<'_>, slug: &str) -> Result<Vec<MediaItem>> {
    let page_url = format!("{ROOT}/chapters/{slug}");
    let html = ctx.client.get_text(&page_url, &[]).await?;
    let mut fields = chapter_metadata(&html);
    let chapter_raw = fields.get("chapter").cloned().unwrap_or_default();
    let (ch_major, ch_minor) = match chapter_raw.split_once('.') {
        Some((a, b)) => (a.to_string(), format!(".{b}")),
        None => (chapter_raw.clone(), String::new()),
    };
    fields.insert(
        "chapter".into(),
        if ch_major.is_empty() { "0".to_string() } else { ch_major },
    );
    fields.insert("chapter_minor".into(), ch_minor);
    fields.insert("category".into(), "dynastyscans".into());
    fields.insert("chapter_slug".into(), slug.to_string());
    fields.insert("id".into(), slug.to_string());

    let mut items = Vec::new();
    for (index, image_url) in parse_pages(&html).into_iter().enumerate() {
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
    Ok(items)
}

#[async_trait]
impl Extractor for DynastyscansExtractor {
    fn name(&self) -> &'static str {
        "Dynasty Scans"
    }

    fn category(&self) -> &'static str {
        "dynastyscans"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported dynasty-scans URL"))?;
        match mode {
            Mode::Chapter { slug } => {
                let items = chapter_items(ctx, &slug).await?;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Image { id } => {
                // Image pages embed a `var pages` list as well.
                let page_url = format!("{ROOT}/images/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut out = Vec::new();
                for image_url in parse_pages(&html) {
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "dynastyscans".into());
                    fields.insert("image_id".into(), id.clone());
                    fields.insert("_directory_format".into(), "{category}/Images".into());
                    fields.insert("_filename_format".into(), "{image_id}.{extension}".into());
                    fields.insert("_archive_format".into(), "i_{image_id}".into());
                    fields.insert("id".into(), id.clone());
                    let stem = image_url
                        .rsplit('/')
                        .next()
                        .and_then(|name| name.rsplit_once('.'))
                        .map(|(stem, _)| stem.to_string())
                        .unwrap_or_else(|| id.clone());
                    fields.insert("filename".into(), stem);
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&image_url).unwrap_or_else(|| "jpg".into()),
                    );
                    out.push(MediaItem {
                        url: image_url,
                        fields,
                        referer: Some(page_url.clone()),
                    });
                }
                Ok(Extraction { items: out, queue: Vec::new() })
            }
            Mode::Series { slug } => {
                let page_url = format!("{ROOT}/series/{slug}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                let mut rest = html.as_str();
                while let Some(pos) = rest.find("<dd>\n<a href=\"") {
                    let after = &rest[pos + "<dd>\n<a href=\"".len()..];
                    let Some(end) = after.find('"') else { break };
                    let path = &after[..end];
                    let absolute = format!("{ROOT}{path}");
                    if seen.insert(absolute.clone()) {
                        queue.push(absolute);
                    }
                    rest = &after[end..];
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Anthology { slug } => {
                let atom_url = format!("{ROOT}/anthologies/{slug}.atom");
                let xml = ctx.client.get_text(&atom_url, &[]).await?;
                let queue = parse_anthology_atom_urls(&xml)?;
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Search { query } => {
                let page_url = format!("{ROOT}/images?{query}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                let mut rest = html.as_str();
                while let Some(pos) = rest.find("\"/images/") {
                    let after = &rest[pos + "\"/images/".len()..];
                    let end = after.find('"').unwrap_or(after.len());
                    let id = &after[..end];
                    if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                        let absolute = format!("{ROOT}/images/{id}");
                        if seen.insert(absolute.clone()) {
                            queue.push(absolute);
                        }
                    }
                    rest = &after[end..];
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

fn parse_anthology_atom_urls(xml: &str) -> Result<Vec<String>> {
    let doc = roxmltree::Document::parse(xml)?;
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for entry in doc
        .root_element()
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "entry")
    {
        let raw_href = entry
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "link")
            .find_map(|link| {
                link.attribute("href")
                    .or_else(|| link.text())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        if let Some(raw) = raw_href {
            let abs = if raw.starts_with("http://") || raw.starts_with("https://") {
                raw.to_string()
            } else {
                format!("{ROOT}{raw}")
            };
            if seen.insert(abs.clone()) {
                queue.push(abs);
            }
        }
    }
    Ok(queue)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://dynasty-scans.com/chapters/manga_ch12").unwrap()),
            Some(Mode::Chapter { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://dynasty-scans.com/series/manga").unwrap()),
            Some(Mode::Series { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://dynasty-scans.com/images/123").unwrap()),
            Some(Mode::Image { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://dynasty-scans.com/anthologies/sample_anthology").unwrap()),
            Some(Mode::Anthology { slug }) if slug == "sample_anthology"
        ));
        assert!(parse_mode(&Url::parse("https://example.org/chapters/x").unwrap()).is_none());
    }

    #[test]
    fn parses_anthology_atom() {
        let atom = r#"<?xml version="1.0" encoding="UTF-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom">
          <title>Sample</title>
          <entry>
            <id>tag:dynasty-scans.com,2005:Chapter/1</id>
            <link rel="alternate" type="text/html" href="https://dynasty-scans.com/chapters/ch_1"/>
          </entry>
          <entry>
            <link>/chapters/ch_2</link>
          </entry>
        </feed>"#;
        let urls = parse_anthology_atom_urls(atom).unwrap();
        assert_eq!(
            urls,
            vec![
                "https://dynasty-scans.com/chapters/ch_1",
                "https://dynasty-scans.com/chapters/ch_2",
            ]
        );
    }

    #[test]
    fn parses_pages_and_metadata() {
        let html = r#"<h3 id='chapter-title'><b>My Manga ch12.5</b></h3>
        <script>var pages = [{"image":"/images/a/1.jpg"},{"image":"/images/a/2.png"}];
        </script>"#;
        let pages = parse_pages(html);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[1], "https://dynasty-scans.com/images/a/2.png");
        let fields = chapter_metadata(html);
        assert_eq!(fields.get("manga").map(String::as_str), Some("My Manga"));
        assert_eq!(fields.get("chapter").map(String::as_str), Some("12.5"));
    }
}
