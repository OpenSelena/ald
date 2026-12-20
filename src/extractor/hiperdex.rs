use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Chapter {
        root: String,
        path: String,
        manga: String,
        chapter: String,
    },
    Manga {
        root: String,
        path: String,
    },
    Artist {
        root: String,
        path: String,
    },
}

pub struct HiperdexExtractor;

fn host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:www\.)?(?:1st)?hiper(?:dex|toon)\d?\.(?:com|net|info|top)$").unwrap()
    })
}

fn image_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"id="image-\d+"\s+(?:data-)?src=['"]([^'"]+)['"]"#).unwrap())
}

fn href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href=['"]([^'"]+)['"]"#).unwrap())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !host_re().is_match(&host) {
        return None;
    }
    let root = format!("https://{host}");
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [seg @ ("manga" | "mangas"), manga, ch] if !manga.is_empty() && !ch.is_empty() => {
            Some(Mode::Chapter {
                root,
                path: format!("/{seg}/{manga}/{ch}"),
                manga: (*manga).to_string(),
                chapter: (*ch).to_string(),
            })
        }
        [seg @ ("manga" | "mangas"), manga] if !manga.is_empty() => Some(Mode::Manga {
            root,
            path: format!("/{seg}/{manga}"),
        }),
        [seg @ ("manga-artist" | "manga-author"), name] if !name.is_empty() => Some(Mode::Artist {
            root,
            path: format!("/{seg}/{name}"),
        }),
        _ => None,
    }
}

fn split_chapter_parts(raw: &str) -> (String, String) {
    let trimmed = raw.strip_prefix("chapter-").unwrap_or(raw);
    let (ch, minor) = trimmed.split_once('-').unwrap_or((trimmed, ""));
    let chapter_minor = if !minor.is_empty() && minor != "end" {
        format!(".{minor}")
    } else {
        String::new()
    };
    (ch.to_string(), chapter_minor)
}

fn parse_chapter_images(
    html: &str,
    root: &str,
    manga_slug: &str,
    chapter_slug: &str,
) -> Vec<MediaItem> {
    let manga_title = {
        let name_attr = unescape_html(between(html, r#" property="name" title=""#, "\""))
            .trim()
            .to_string();
        if !name_attr.is_empty() {
            name_attr
        } else {
            unescape_html(between(html, r#"property="og:title" content=""#, "\""))
                .trim()
                .to_string()
        }
    };
    let (ch, ch_minor) = split_chapter_parts(chapter_slug);

    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for caps in image_re().captures_iter(html) {
        let Some(m) = caps.get(1) else {
            continue;
        };
        let img_url = join_url(root, unescape_html(m.as_str()).trim());
        if img_url.is_empty() || !seen.insert(img_url.clone()) {
            continue;
        }
        let idx = items.len() + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "hiperdex".into());
        fields.insert(
            "manga".into(),
            if manga_title.is_empty() {
                manga_slug.to_string()
            } else {
                manga_title.clone()
            },
        );
        fields.insert("chapter".into(), ch.clone());
        fields.insert("chapter_minor".into(), ch_minor.clone());
        fields.insert("volume".into(), "0".into());
        fields.insert("title".into(), String::new());
        fields.insert("page".into(), idx.to_string());
        fields.insert("filename".into(), format!("hiperdex_{manga_slug}_c{ch}{ch_minor}_{idx:03}"));
        if let Some(ext) = extension_from_url(&img_url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(format!("{root}/")),
        });
    }
    items
}

fn collect_block_hrefs(
    html: &str,
    start_marker: &str,
    end_marker: &str,
    root: &str,
) -> Vec<String> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(pos) = rest.find(start_marker) {
        rest = &rest[pos + 1..];
        let block = match rest.find(end_marker) {
            Some(end) => &rest[..end],
            None => rest,
        };
        if let Some(raw_href) = href_re().captures(block).and_then(|c| c.get(1)) {
            let link = join_url(root, &unescape_html(raw_href.as_str()));
            if seen.insert(link.clone()) {
                links.push(link);
            }
        }
    }
    links
}

fn parse_chapter_links(fragment: &str, root: &str) -> Vec<String> {
    let mut links = collect_block_hrefs(fragment, r#"<li class="wp-manga-chapter"#, "</li>", root);
    links.reverse();
    links
}

fn parse_artist_manga_links(html: &str, root: &str) -> Vec<String> {
    collect_block_hrefs(html, r#"id="manga-item-"#, "<img", root)
}

#[async_trait]
impl Extractor for HiperdexExtractor {
    fn name(&self) -> &'static str {
        "Hiperdex"
    }

    fn category(&self) -> &'static str {
        "hiperdex"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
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
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Hiperdex URL"))?;
        match mode {
            Mode::Chapter {
                root,
                path,
                manga,
                chapter,
            } => {
                let page_url = format!("{root}{path}/");
                let html = ctx
                    .client
                    .get_text(&page_url, &[("Referer", &format!("{root}/"))])
                    .await?;
                Ok(Extraction {
                    items: parse_chapter_images(&html, &root, &manga, &chapter),
                    queue: Vec::new(),
                })
            }
            Mode::Manga { root, path } => {
                let fallback_url = format!("{root}{path}/");
                let html = ctx.client.get_text(&fallback_url, &[]).await?;
                let og_url = unescape_html(between(&html, r#"property="og:url" content=""#, "\""));
                let mut page_url = if og_url.is_empty() {
                    fallback_url
                } else {
                    join_url(&root, &og_url)
                };
                if !page_url.ends_with('/') {
                    page_url.push('/');
                }

                let ajax_url = format!("{page_url}ajax/chapters/");
                let headers = [
                    ("Accept", "*/*"),
                    ("X-Requested-With", "XMLHttpRequest"),
                    ("Origin", root.as_str()),
                    ("Referer", page_url.as_str()),
                ];
                let bytes = ctx.client.post_form(&ajax_url, &[], &headers).await?;
                let fragment = String::from_utf8_lossy(&bytes);
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_chapter_links(&fragment, &root),
                })
            }
            Mode::Artist { root, path } => {
                let page_url = format!("{root}{path}/");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_artist_manga_links(&html, &root),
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
        for raw in [
            "https://hiperdex.com/manga/sample-work/chapter-12/",
            "https://1sthiperdex.net/mangas/sample-work/",
            "https://hipertoon2.top/manga-artist/alice/",
        ] {
            let url = Url::parse(raw).unwrap();
            assert!(HiperdexExtractor.matches(&url), "failed {raw}");
        }
    }

    #[test]
    fn extracts_images_and_chapters() {
        let html = r#"<img id="image-0" data-src=" https://cdn.hiper/01.jpg "><img id="image-1" src="https://cdn.hiper/02.png">"#;
        let items = parse_chapter_images(html, "https://hiperdex.com", "sample", "chapter-3-end");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.hiper/01.jpg");
        assert_eq!(items[1].fields.get("extension").map(String::as_str), Some("png"));

        let ajax = r#"<li class="wp-manga-chapter"><a href="https://hiperdex.com/manga/sample/chapter-2/">2</a></li><li class="wp-manga-chapter"><a href="https://hiperdex.com/manga/sample/chapter-1/">1</a></li>"#;
        assert_eq!(
            parse_chapter_links(ajax, "https://hiperdex.com"),
            vec![
                "https://hiperdex.com/manga/sample/chapter-1/",
                "https://hiperdex.com/manga/sample/chapter-2/",
            ]
        );
    }
}
