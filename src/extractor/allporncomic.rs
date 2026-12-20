use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://allporncomic.com";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Chapter {
        path: String,
        manga_slug: String,
        chapter_part: Option<String>,
        title_slug: String,
    },
    Manga {
        slug: String,
    },
    Tag {
        url: String,
    },
}

pub struct AllporncomicExtractor;

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    fn next(&mut self, begin: &str, end: &str) -> &'a str {
        let Some(start) = self.rest.find(begin).map(|p| p + begin.len()) else {
            return "";
        };
        let after = &self.rest[start..];
        let Some(stop) = after.find(end) else {
            return "";
        };
        self.rest = &after[stop + end.len()..];
        &after[..stop]
    }
}

fn chapter_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^/porncomic/([^/?#]+)/(\d+(?:-\d+)?)?([^/?#]+)(?:/.*)?$").unwrap()
    })
}

fn manga_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/porncomic/([^/?#]+)/?$").unwrap())
}

fn tag_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^/(?:porncomic-)?(?:genre|series|group|artist|characters)/[^/?#]+(?:/page/\d+)?/?$",
        )
        .unwrap()
    })
}

fn manga_title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(.+?)(?: \([^)]+\))?(?: \[[^\]]+\])?\s*$").unwrap())
}

fn chapter_title_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:\s*\d+(?:\.\d+)?\s*\.|\[[^\]]+\])\s").unwrap())
}

fn chapter_title_suffix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?:\s+-)?(?:\s+[Cc]hapter \d+(?:\s+[Ee]xtras)?)?(?:\s+\([^)]+\))?(?:\s+(?:-\s+)?\[[^\]]+\])?\s*$",
        )
        .unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("allporncomic.com") | Some("www.allporncomic.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if let Some(caps) = chapter_path_re().captures(path) {
        let manga_slug = caps[1].to_string();
        let chapter_part = caps.get(2).map(|m| m.as_str().to_string());
        let tail = &caps[3];
        let full_path = format!(
            "/porncomic/{manga_slug}/{}{tail}",
            chapter_part.as_deref().unwrap_or("")
        );
        return Some(Mode::Chapter {
            path: full_path,
            manga_slug,
            chapter_part,
            title_slug: tail.trim_start_matches('-').to_string(),
        });
    }
    if let Some(caps) = manga_path_re().captures(path) {
        return Some(Mode::Manga {
            slug: caps[1].to_string(),
        });
    }
    if tag_path_re().is_match(path) {
        let clean = path.trim_end_matches('/');
        let built = match url.query().filter(|q| !q.is_empty()) {
            Some(q) => {
                let slash = if path.ends_with('/') { "/" } else { "" };
                format!("{ROOT}{clean}{slash}?{q}")
            }
            None => format!("{ROOT}{clean}/"),
        };
        return Some(Mode::Tag { url: built });
    }
    None
}

fn split_html(fragment: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = fragment;
    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            let text = unescape_html(&rest[..lt]);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            let after_lt = &rest[lt + 1..];
            match after_lt.find('>') {
                Some(gt) => rest = &after_lt[gt + 1..],
                None => break,
            }
        } else {
            let text = unescape_html(rest);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            break;
        }
    }
    parts
}

fn join_even_entries(fragment: &str) -> String {
    split_html(fragment)
        .into_iter()
        .step_by(2)
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_int_str(raw: &str) -> String {
    raw.trim()
        .replace(',', "")
        .parse::<i64>()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "0".to_string())
}

fn parse_manga_info(slug: &str, page: &str) -> BTreeMap<String, String> {
    let mut extr = Cursor::new(page);
    let lang_raw = extr.next("property=\"og:locale\" content=\"", "\"");
    let title = unescape_html(extr.next("property=\"og:title\" content=\"", "\""));
    let manga = manga_title_re()
        .captures(&title)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();
    let description = unescape_html(extr.next("property=\"og:description\" content=\"", "\""));
    let manga_cover = extr.next("property=\"og:image\" content=\"", "\"").to_string();
    let manga_date = extr.next("\"datePublished\":\"", "\"").to_string();
    let manga_date_updated = extr.next("\"dateModified\":\"", "\"").to_string();
    let manga_id = parse_int_str(extr.next("postid-", " "));
    let rating = extr.next("total_votes\">", "<").trim().to_string();
    let votes = parse_int_str(extr.next("id=\"countrate\">", "<"));
    let characters = join_even_entries(extr.next("class=\"author-content\">", "</div>"));
    let parody = join_even_entries(extr.next("class=\"author-content\">", "</div>"));
    let group = join_even_entries(extr.next("class=\"author-content\">", "</div>"));
    let artist = join_even_entries(extr.next("class=\"artist-content\">", "</div>"));
    let tags = join_even_entries(extr.next("class=\"genres-content\">", "</div>"));
    let item_type = extr.next("class=\"summary-content\">", "<").trim().to_string();
    let status = extr.next("class=\"summary-content\">", "<").trim().to_string();
    let comments = parse_int_str(extr.next("<span>", " "));
    let bookmarks = parse_int_str(extr.next("class=\"action_detail\"><span>", " "));
    let lang = lang_raw.split('_').next().unwrap_or("").to_string();

    let mut map = BTreeMap::new();
    map.insert("description".into(), description);
    map.insert("manga".into(), manga);
    map.insert("manga_slug".into(), slug.to_string());
    map.insert("manga_cover".into(), manga_cover);
    map.insert("manga_date".into(), manga_date);
    map.insert("manga_date_updated".into(), manga_date_updated);
    map.insert("manga_id".into(), manga_id);
    map.insert("rating".into(), rating);
    map.insert("votes".into(), votes);
    map.insert("characters".into(), characters);
    map.insert("parody".into(), parody);
    map.insert("group".into(), group);
    map.insert("artist".into(), artist);
    map.insert("tags".into(), tags);
    map.insert("type".into(), item_type);
    map.insert("status".into(), status);
    map.insert("comments".into(), comments);
    map.insert("bookmarks".into(), bookmarks);
    map.insert("lang".into(), lang);
    map
}

fn extract_iter<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after = &text[pos + begin.len()..];
        let Some(stop) = after.find(end) else {
            break;
        };
        out.push(&after[..stop]);
        text = &after[stop + end.len()..];
    }
    out
}

fn parse_chapter_html(
    page: &str,
    manga_info: &BTreeMap<String, String>,
    manga_slug: &str,
    chapter_part: Option<&str>,
    title_slug: &str,
    referer: &str,
    page_reverse: bool,
) -> Vec<MediaItem> {
    let (chapter, chapter_minor) = match chapter_part {
        Some(raw) => {
            let (ch, minor) = raw.split_once('-').unwrap_or((raw, ""));
            let minor_fmt = if minor.is_empty() {
                String::new()
            } else {
                format!(".{minor}")
            };
            (parse_int_str(ch), minor_fmt)
        }
        None => ("0".to_string(), String::new()),
    };

    let (media, needle) = if page.contains("<source src=\"") {
        ("video", "<source src=\"")
    } else {
        ("image", " data-src=\"")
    };

    let path_parts = split_html(between(page, "<ol class=\"breadcrumb", "</ol>"));
    let raw_title = path_parts.last().map(String::as_str).unwrap_or("");
    let title_no_prefix = chapter_title_prefix_re().replace(raw_title, "");
    let title = chapter_title_suffix_re()
        .replace(&title_no_prefix, "")
        .to_string();

    let chapter_id = parse_int_str(between(page, "manga_chapter_id\" value=\"", "\""));
    let path_segments: &[String] = if path_parts.len() > 3 {
        &path_parts[3..]
    } else {
        &[]
    };

    let urls: Vec<String> = extract_iter(page, needle, "\"")
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| join_url(ROOT, s))
        .collect();
    let count = urls.len();

    let mut base_fields = manga_info.clone();
    base_fields.insert("category".into(), "allporncomic".into());
    if base_fields.get("manga").map(String::is_empty).unwrap_or(true) {
        base_fields.insert("manga".into(), manga_slug.to_string());
    }
    base_fields.insert("path".into(), serde_json::json!(path_segments).to_string());
    base_fields.insert("media".into(), media.to_string());
    base_fields.insert("title".into(), title);
    base_fields.insert("title_slug".into(), title_slug.to_string());
    base_fields.insert("chapter".into(), chapter);
    base_fields.insert("chapter_id".into(), chapter_id);
    base_fields.insert("chapter_minor".into(), chapter_minor);
    base_fields.insert("count".into(), count.to_string());

    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let page_num = if page_reverse { count - idx } else { idx + 1 };
        let mut fields = base_fields.clone();
        fields.insert("page".into(), page_num.to_string());
        fields.insert("filename".into(), format!("{page_num:03}"));
        let ext = extension_from_url(&media_url).unwrap_or_else(|| {
            if media == "video" {
                "mp4".to_string()
            } else {
                "jpg".to_string()
            }
        });
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }
    items
}

fn parse_manga_chapters(page: &str, chapter_reverse: bool) -> Vec<String> {
    let mut chapters = Vec::new();
    let mut seen = HashSet::new();
    for block in extract_iter(page, "<li class=\"wp-manga-chapter", "</li>") {
        let href = unescape_html(between(block, " href=\"", "\"")).trim().to_string();
        if href.is_empty() {
            continue;
        }
        let full = join_url(ROOT, &href);
        if seen.insert(full.clone()) {
            chapters.push(full);
        }
    }
    if !chapter_reverse {
        chapters.reverse();
    }
    chapters
}

fn parse_tag_page(page: &str) -> (Vec<String>, Option<String>) {
    let mut links = Vec::new();
    for block in extract_iter(page, "id=\"manga-item-", "</div>") {
        let href = unescape_html(between(block, " href=\"", "\"")).trim().to_string();
        if !href.is_empty() {
            links.push(join_url(ROOT, &href));
        }
    }
    let next_raw = unescape_html(between(page, "<link rel=\"next\" href=\"", "\""));
    let next = if next_raw.trim().is_empty() {
        None
    } else {
        Some(join_url(ROOT, next_raw.trim()))
    };
    (links, next)
}

#[async_trait]
impl Extractor for AllporncomicExtractor {
    fn name(&self) -> &'static str {
        "AllPornComic"
    }

    fn category(&self) -> &'static str {
        "allporncomic"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{path[:-1]:I}/{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{manga_id}_{chapter_id}_{page}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported AllPornComic URL"))?;
        match mode {
            Mode::Chapter {
                path,
                manga_slug,
                chapter_part,
                title_slug,
            } => {
                let page_url = format!("{ROOT}{path}/");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let manga_url = format!("{ROOT}/porncomic/{manga_slug}/");
                let manga_info = match ctx.client.get_text(&manga_url, &[]).await {
                    Ok(manga_page) => parse_manga_info(&manga_slug, &manga_page),
                    Err(_) => BTreeMap::new(),
                };
                let page_reverse = ctx
                    .config
                    .extractor_value("allporncomic", "page-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(Extraction {
                    items: parse_chapter_html(
                        &page,
                        &manga_info,
                        &manga_slug,
                        chapter_part.as_deref(),
                        &title_slug,
                        &page_url,
                        page_reverse,
                    ),
                    queue: Vec::new(),
                })
            }
            Mode::Manga { slug } => {
                let page_url = format!("{ROOT}/porncomic/{slug}/");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let chapter_reverse = ctx
                    .config
                    .extractor_value("allporncomic", "chapter-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_manga_chapters(&page, chapter_reverse),
                })
            }
            Mode::Tag { url: start_url } => {
                let mut queue = Vec::new();
                let mut seen_pages = HashSet::new();
                let mut seen_manga = HashSet::new();
                let mut next_url = Some(start_url);
                while let Some(current) = next_url {
                    if !seen_pages.insert(current.clone()) {
                        break;
                    }
                    let page = ctx.client.get_text(&current, &[]).await?;
                    let (links, next) = parse_tag_page(&page);
                    for link in links {
                        if seen_manga.insert(link.clone()) {
                            queue.push(link);
                        }
                    }
                    next_url = next;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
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
        assert_eq!(
            parse_mode(&Url::parse("https://allporncomic.com/porncomic/my-comic/123-ch-title/").unwrap()),
            Some(Mode::Chapter {
                path: "/porncomic/my-comic/123-ch-title".into(),
                manga_slug: "my-comic".into(),
                chapter_part: Some("123".into()),
                title_slug: "ch-title".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://www.allporncomic.com/porncomic/my-comic/").unwrap()),
            Some(Mode::Manga {
                slug: "my-comic".into(),
            })
        );
        assert_eq!(
            parse_mode(
                &Url::parse("https://allporncomic.com/porncomic-genre/action/?m_orderby=views")
                    .unwrap()
            ),
            Some(Mode::Tag {
                url: "https://allporncomic.com/porncomic-genre/action/?m_orderby=views".into(),
            })
        );
        assert!(parse_mode(&Url::parse("https://allporncomic.com/").unwrap()).is_none());
    }

    #[test]
    fn parses_manga_chapter_and_tag_html() {
        let manga_html = r#"
            <meta property="og:locale" content="en_US" />
            <meta property="og:title" content="Cool Comic (2025) [Artist]" />
            <meta property="og:description" content="A &amp; B" />
            <meta property="og:image" content="https://cdn.example/cover.jpg" />
            <script>{"datePublished":"2025-01-01T00:00:00Z","dateModified":"2025-02-01T00:00:00Z"}</script>
            <body class="postid-999 ">
            <span class="total_votes">4.5</span><span id="countrate">12</span>
            <div class="author-content"><a>Alice</a></div>
            <div class="author-content"><a>Parody1</a></div>
            <div class="author-content"><a>Grp</a></div>
            <div class="artist-content"><a>Bob</a></div>
            <div class="genres-content"><a>Action</a>, <a>Comedy</a></div>
            <div class="summary-content">Comic</div>
            <div class="summary-content">Ongoing</div>
            <span>7 comments</span>
            <div class="action_detail"><span>15 bookmarks</span></div>
            <li class="wp-manga-chapter"><a href="/porncomic/cool-comic/2-two/">Ch 2</a></li>
            <li class="wp-manga-chapter"><a href="/porncomic/cool-comic/1-one/">Ch 1</a></li>
        "#;
        let info = parse_manga_info("cool-comic", manga_html);
        assert_eq!(info["manga"], "Cool Comic");
        assert_eq!(info["manga_id"], "999");
        assert_eq!(info["tags"], "Action, Comedy");
        assert_eq!(info["lang"], "en");
        assert_eq!(
            parse_manga_chapters(manga_html, false),
            vec![
                "https://allporncomic.com/porncomic/cool-comic/1-one/",
                "https://allporncomic.com/porncomic/cool-comic/2-two/",
            ]
        );

        let ch_html = r#"
            <ol class="breadcrumb"><li>Home</li><li>Comics</li><li>Cool</li><li>1. One (Part 1)</li></ol>
            <input type="hidden" id="wp-manga-chapter_id" name="manga_chapter_id" value="555" />
            <img data-src=" https://cdn.example/01.jpg " />
            <img data-src="https://cdn.example/02.png" />
        "#;
        let items = parse_chapter_html(
            ch_html,
            &info,
            "cool-comic",
            Some("1-2"),
            "one",
            "https://allporncomic.com/porncomic/cool-comic/1-2-one/",
            false,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["chapter"], "1");
        assert_eq!(items[0].fields["chapter_minor"], ".2");
        assert_eq!(items[0].fields["chapter_id"], "555");
        assert_eq!(items[0].fields["title"], "One");
        assert_eq!(items[1].fields["page"], "2");

        let tag_html = r#"
            <div id="manga-item-1"><a href="/porncomic/cool-comic/">Cool</a></div>
            <link rel="next" href="https://allporncomic.com/porncomic-genre/action/page/2/" />
        "#;
        let (links, next) = parse_tag_page(tag_html);
        assert_eq!(links, vec!["https://allporncomic.com/porncomic/cool-comic/"]);
        assert_eq!(
            next.as_deref(),
            Some("https://allporncomic.com/porncomic-genre/action/page/2/")
        );
    }
}
