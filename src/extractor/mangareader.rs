use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://mangareader.to";

enum Mode {
    Chapter {
        manga_path: String,
        lang: String,
        kind: String,
        ch_str: String,
    },
    Manga {
        manga_path: String,
    },
}

pub struct MangareaderExtractor;

fn data_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"data-url=["']([^"']+)["']"#).unwrap())
}

fn chap_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href=["'](/read/[^"']+)["']"#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("mangareader.to") | Some("www.mangareader.to")
    )
}

fn has_numeric_suffix(slug: &str) -> bool {
    slug.rsplit_once('-')
        .is_some_and(|(_, id)| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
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
        ["read", manga_path, lang, ch_seg] if has_numeric_suffix(manga_path) => {
            let (kind, ch_str) = if let Some(c) = ch_seg.strip_prefix("chapter-") {
                ("chap", c)
            } else {
                ("vol", ch_seg.strip_prefix("volume-")?)
            };
            Some(Mode::Chapter {
                manga_path: (*manga_path).to_string(),
                lang: (*lang).to_string(),
                kind: kind.to_string(),
                ch_str: ch_str.to_string(),
            })
        }
        [manga_path] if has_numeric_suffix(manga_path) => Some(Mode::Manga {
            manga_path: (*manga_path).to_string(),
        }),
        _ => None,
    }
}

fn parse_chapter_images(cid: &str, manga_path: &str, ch_str: &str, ajax_html: &str) -> Vec<MediaItem> {
    let urls: Vec<String> = data_url_re()
        .captures_iter(ajax_html)
        .map(|c| c[1].to_string())
        .collect();
    let count = urls.len();
    let manga_id = manga_path
        .rsplit_once('-')
        .map(|(_, id)| id.to_string())
        .unwrap_or_default();
    let (chapter_major, chapter_minor) = match ch_str.split_once('.') {
        Some((major, minor)) => (
            major.trim_start_matches('0').to_string(),
            format!(".{minor}"),
        ),
        None => (ch_str.trim_start_matches('0').to_string(), String::new()),
    };
    let mut items = Vec::with_capacity(count);
    for (idx, img_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&img_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "mangareader".into());
        fields.insert("id".into(), cid.to_string());
        fields.insert("manga".into(), manga_path.to_string());
        fields.insert("manga_id".into(), manga_id.clone());
        fields.insert("chapter_id".into(), cid.to_string());
        fields.insert("volume".into(), "0".into());
        fields.insert("title".into(), String::new());
        fields.insert("chapter".into(), chapter_major.clone());
        fields.insert("chapter_minor".into(), chapter_minor.clone());
        fields.insert("page".into(), num.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("mangareader_{cid}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(format!("{ROOT}/")),
        });
    }
    items
}

fn parse_manga_chapters(html: &str, preferred_lang: &str) -> Vec<String> {
    let marker = format!("id=\"{preferred_lang}-chapters\"");
    let block = between(html, &marker, "</ul>");
    let scope = if block.is_empty() {
        let list_section = between(html, "class=\"chapters-list-ul\"", "</div>");
        between(list_section, "-chapters\"", "</ul>")
    } else {
        block
    };
    chap_href_re()
        .captures_iter(scope)
        .map(|c| join_url(ROOT, &c[1]))
        .collect()
}

#[async_trait]
impl Extractor for MangareaderExtractor {
    fn name(&self) -> &'static str {
        "MangaReader"
    }

    fn category(&self) -> &'static str {
        "mangareader"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}/{manga}/{volume:?v/ />02}{chapter:?c//>03}{chapter_minor:?//}{title:?: //}"
    }

    fn filename_format(&self) -> &'static str {
        "{manga}{volume:?_v//>02}{chapter:?_c//>03}{chapter_minor:?//}_{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{manga_id}_{chapter_id}_{page}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported mangareader URL"))?;
        match mode {
            Mode::Chapter {
                manga_path,
                lang,
                kind,
                ch_str,
            } => {
                let seg = if kind == "chap" { "chapter" } else { "volume" };
                let page_url = format!("{ROOT}/read/{manga_path}/{lang}/{seg}-{ch_str}");
                let settings_cookie = r#"mr_settings={"readingMode":"vertical","readingDirection":"rtl","quality":"high"}"#;
                let html = ctx
                    .client
                    .get_text(&page_url, &[("Cookie", settings_cookie)])
                    .await?;
                let cid = between(&html, "data-reading-id=\"", "\"");
                if cid.is_empty() {
                    return Err(anyhow!("mangareader: missing data-reading-id"));
                }
                let ajax_url = format!(
                    "{ROOT}/ajax/image/list/{kind}/{cid}?mode=vertical,&quality=high,&hozPageSize=1,"
                );
                let resp = ctx
                    .client
                    .get_json(
                        &ajax_url,
                        &[
                            ("X-Requested-With", "XMLHttpRequest"),
                            ("Referer", &page_url),
                        ],
                    )
                    .await?;
                let ajax_html = resp
                    .get("html")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("mangareader: missing html in AJAX response"))?;
                Ok(Extraction {
                    items: parse_chapter_images(cid, &manga_path, &ch_str, ajax_html),
                    queue: Vec::new(),
                })
            }
            Mode::Manga { manga_path } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/{manga_path}"), &[])
                    .await?;
                let lang = ctx
                    .config
                    .extractor_value("mangareader", "lang")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("en");
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_manga_chapters(&html, lang),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(parse_mode(&Url::parse("https://mangareader.to/one-piece-3").unwrap()).is_some());
        assert!(parse_mode(
            &Url::parse("https://mangareader.to/read/one-piece-3/en/chapter-1000").unwrap()
        )
        .is_some());
        assert!(
            parse_mode(&Url::parse("https://mangareader.to/read/one-piece-3/ja/volume-1").unwrap())
                .is_some()
        );
        assert!(parse_mode(&Url::parse("https://mangareader.to/search").unwrap()).is_none());
    }

    #[test]
    fn parses_ajax_and_chapter_list() {
        let ajax = r#"<div class="iv-card" data-url="https://cdn.example/1.jpg"></div><div class="iv-card" data-url="https://cdn.example/2.png"></div>"#;
        let items = parse_chapter_images("7788", "test-1", "10", ajax);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.example/1.jpg");
        assert_eq!(items[1].fields["extension"], "png");

        let manga_html = r#"
            <div class="chapters-list-ul">
                <ul id="en-chapters">
                    <li><a href="/read/test-1/en/chapter-2">Ch 2</a></li>
                    <li><a href="/read/test-1/en/chapter-1">Ch 1</a></li>
                </ul>
                <ul id="ja-chapters">
                    <li><a href="/read/test-1/ja/chapter-1">Ch 1 JA</a></li>
                </ul>
            </div>
        "#;
        assert_eq!(
            parse_manga_chapters(manga_html, "en"),
            vec![
                "https://mangareader.to/read/test-1/en/chapter-2",
                "https://mangareader.to/read/test-1/en/chapter-1",
            ]
        );
    }
}
