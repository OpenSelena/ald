use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    comic: String,
    path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NextStrategy {
    Needle(String),
    LinkNext,
    IdNext,
    Lastblood,
    Brawl,
}

#[derive(Debug, Clone)]
struct ComicLayout {
    first_url: Option<String>,
    image_marker: &'static str,
    next_strategy: NextStrategy,
}

pub struct KeenspotExtractor;

fn parse_target(url: &Url) -> Option<Target> {
    let host = url.host_str()?.to_ascii_lowercase();
    let subdomain = host.strip_suffix(".keenspot.com")?;
    if subdomain.is_empty()
        || subdomain == "www"
        || subdomain == "forums"
        || !subdomain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    let raw_path = url.path();
    let tail = match url.query().filter(|q| !q.is_empty()) {
        Some(q) => format!("{raw_path}?{q}"),
        None => raw_path.to_string(),
    };
    let path = if tail.len() > 1 { Some(tail) } else { None };
    Some(Target {
        comic: subdomain.to_string(),
        path,
    })
}

fn rextr(text: &str, begin: &str, end: &str, pos: usize) -> Option<String> {
    let prefix = text.get(..pos)?;
    let start = prefix.rfind(begin)? + begin.len();
    let rest = &prefix[start..];
    let stop = rest.find(end)?;
    Some(rest[..stop].to_string())
}

fn extract_from_pos(text: &str, begin: &str, end: &str, pos: usize) -> Option<(String, usize)> {
    let slice = text.get(pos..)?;
    let rel_start = slice.find(begin)? + begin.len();
    let after = &slice[rel_start..];
    let stop = after.find(end)?;
    Some((after[..stop].to_string(), pos + rel_start + stop + end.len()))
}

fn detect_layout(comic: &str, page: &str) -> Option<ComicLayout> {
    if comic == "brawlinthefamily" {
        return Some(ComicLayout {
            first_url: Some("http://brawlinthefamily.keenspot.com/comic/theshowdown/".to_string()),
            image_marker: "<div id=\"comic\">",
            next_strategy: NextStrategy::Brawl,
        });
    }

    let first_link = between(page, "<link rel=\"first\" href=\"", "\"");
    if !first_link.is_empty() {
        let next_strategy = if comic == "porcelain" {
            NextStrategy::Needle("id=\"porArchivetop_\"".to_string())
        } else {
            NextStrategy::LinkNext
        };
        return Some(ComicLayout {
            first_url: Some(unescape_html(first_link)),
            image_marker: "class=\"ksc\"",
            next_strategy,
        });
    }

    if let Some(pos) = page.find("id=\"first_day1\"") {
        return Some(ComicLayout {
            first_url: rextr(page, "href=\"", "\"", pos).map(|u| unescape_html(&u)),
            image_marker: "class=\"ksc\"",
            next_strategy: NextStrategy::IdNext,
        });
    }

    if let Some(pos) = page.find(">FIRST PAGE<") {
        let (image_marker, next_strategy) = if comic == "lastblood" {
            ("<div id=\"comic\">", NextStrategy::Lastblood)
        } else {
            ("class=\"ksc\"", NextStrategy::IdNext)
        };
        return Some(ComicLayout {
            first_url: rextr(page, "href=\"", "\"", pos).map(|u| unescape_html(&u)),
            image_marker,
            next_strategy,
        });
    }

    if let Some(pos) = page.find("<div id=\"kscomicpart\"") {
        return Some(ComicLayout {
            first_url: extract_from_pos(page, "href=\"", "\"", pos).map(|(u, _)| unescape_html(&u)),
            image_marker: "class=\"ksc\"",
            next_strategy: NextStrategy::Needle("<a href=\"/archive.html".to_string()),
        });
    }

    if let Some(pos) = page.find(">First Comic<") {
        return Some(ComicLayout {
            first_url: rextr(page, "href=\"", "\"", pos).map(|u| unescape_html(&u)),
            image_marker: "</header>",
            next_strategy: NextStrategy::Needle("class=\"navarchive\"".to_string()),
        });
    }

    if let Some(pos) = page.find("id=\"flip_FirstDay\"") {
        return Some(ComicLayout {
            first_url: rextr(page, "href=\"", "\"", pos).map(|u| unescape_html(&u)),
            image_marker: "class=\"flip_Pages ksc\"",
            next_strategy: NextStrategy::Needle("id=\"flip_ArcButton\"".to_string()),
        });
    }

    None
}

fn find_next(page: &str, strategy: &NextStrategy) -> Option<String> {
    let raw = match strategy {
        NextStrategy::Needle(needle) => {
            let pos = page.find(needle.as_str())? + needle.len();
            extract_from_pos(page, "href=\"", "\"", pos).map(|(u, _)| u)
        }
        NextStrategy::LinkNext => {
            let u = between(page, "<link rel=\"next\" href=\"", "\"");
            if u.is_empty() {
                None
            } else {
                Some(u.to_string())
            }
        }
        NextStrategy::IdNext => {
            let pos = page.find("id=\"next_")?;
            rextr(page, "href=\"", "\"", pos)
        }
        NextStrategy::Lastblood => {
            let pos = page.find("link rel='next'")?;
            extract_from_pos(page, "href='", "'", pos).map(|(u, _)| u)
        }
        NextStrategy::Brawl => {
            let pos = page.find("comic-nav-next")?;
            rextr(page, "href=\"", "\"", pos).filter(|u| !u.contains("?random"))
        }
    }?;
    let trimmed = unescape_html(raw.trim());
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn stem_and_ext(url: &str) -> (String, String) {
    if let Some(orig) = url.strip_prefix("ytdl:") {
        let seg = orig
            .split(['?', '#'])
            .next()
            .unwrap_or(orig)
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("video");
        return (seg.to_string(), "mp4".to_string());
    }
    let seg = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("");
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    let stem = decoded
        .rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| decoded.into_owned());
    let ext = extension_from_url(url).unwrap_or_else(|| "jpg".to_string());
    (stem, ext)
}

fn extract_comic_images(
    page: &str,
    root: &str,
    comic: &str,
    image_marker: &str,
    referer: &str,
) -> Vec<MediaItem> {
    let mut items = Vec::new();
    let mut pos = 0usize;
    let ilen = image_marker.len();

    while let Some(rel) = page[pos..].find(image_marker) {
        let search_from = pos + rel + ilen;
        let Some((raw_img, next_pos)) = extract_from_pos(page, "src=\"", "\"", search_from) else {
            break;
        };
        pos = next_pos;

        let img = unescape_html(raw_img.trim());
        if img.is_empty() || img.ends_with(".js") {
            continue;
        }
        let resolved = if let Some(stripped) = img.strip_prefix("//") {
            let scheme = root.split("://").next().filter(|s| *s == "http" || *s == "https").unwrap_or("https");
            format!("{scheme}://{stripped}")
        } else if img.starts_with('/') {
            format!("{root}{img}")
        } else {
            img
        };
        let media_url = if resolved.contains("youtube.com/") {
            format!("ytdl:{resolved}")
        } else {
            resolved
        };

        let (filename, extension) = stem_and_ext(&media_url);
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "keenspot".into());
        fields.insert("comic".into(), comic.to_string());
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), extension);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }
    items
}

fn origin_from_url(url: &Url, fallback: &str) -> String {
    match url.host_str() {
        Some(host) => match url.port() {
            Some(port) => format!("{}://{host}:{port}", url.scheme()),
            None => format!("{}://{host}", url.scheme()),
        },
        None => fallback.to_string(),
    }
}

#[async_trait]
impl Extractor for KeenspotExtractor {
    fn name(&self) -> &'static str {
        "Keenspot"
    }

    fn category(&self) -> &'static str {
        "keenspot"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{comic}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{comic}_{filename}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported Keenspot URL"))?;
        let mut root = format!("http://{}.keenspot.com", target.comic);
        let (index_page, final_url) = ctx.client.get_text_final(&format!("{root}/"), &[]).await?;
        root = origin_from_url(&final_url, &root);

        let layout = detect_layout(&target.comic, &index_page);
        let (image_marker, next_strategy, initial_url) = match layout {
            Some(l) => (l.image_marker, Some(l.next_strategy), l.first_url),
            None => ("class=\"ksc\"", None, None),
        };

        let mut next_url = match target.path {
            Some(path) => Some(format!("{root}{path}")),
            None => initial_url,
        };

        let mut items = Vec::new();
        let mut seen_pages = HashSet::new();
        while let Some(raw_next) = next_url {
            let full_url = join_url(&root, &raw_next);
            if !seen_pages.insert(full_url.clone()) || seen_pages.len() > 10_000 {
                break;
            }
            let page = ctx.client.get_text(&full_url, &[]).await?;
            items.extend(extract_comic_images(
                &page,
                &root,
                &target.comic,
                image_marker,
                &full_url,
            ));
            next_url = next_strategy
                .as_ref()
                .and_then(|strat| find_next(&page, strat));
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert_eq!(
            parse_target(&Url::parse("http://twokinds.keenspot.com/").unwrap()),
            Some(Target {
                comic: "twokinds".into(),
                path: None,
            })
        );
        assert_eq!(
            parse_target(&Url::parse("https://FlipSide.keenspot.com/comic.php?p=5").unwrap()),
            Some(Target {
                comic: "flipside".into(),
                path: Some("/comic.php?p=5".into()),
            })
        );
        assert!(parse_target(&Url::parse("https://www.keenspot.com/").unwrap()).is_none());
        assert!(parse_target(&Url::parse("https://forums.keenspot.com/").unwrap()).is_none());
    }

    #[test]
    fn parses_layouts_images_and_next_links() {
        let index_html = r#"<link rel="first" href="/d/20050101.html">"#;
        let layout = detect_layout("mycomic", index_html).unwrap();
        assert_eq!(layout.first_url.as_deref(), Some("/d/20050101.html"));
        assert_eq!(layout.next_strategy, NextStrategy::LinkNext);

        let page_html = r#"
            <link rel="next" href="/d/20050102.html">
            <img class="ksc" src="/comics/01.jpg">
            <img class="ksc" src="//www.youtube.com/embed/dQw4w9WgXcQ">
        "#;
        let items = extract_comic_images(
            page_html,
            "https://mycomic.keenspot.com",
            "mycomic",
            layout.image_marker,
            "https://mycomic.keenspot.com/d/20050101.html",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://mycomic.keenspot.com/comics/01.jpg");
        assert_eq!(items[1].url, "ytdl:https://www.youtube.com/embed/dQw4w9WgXcQ");
        assert_eq!(items[1].fields["extension"], "mp4");
        assert_eq!(
            find_next(page_html, &layout.next_strategy).as_deref(),
            Some("/d/20050102.html")
        );

        let http_items = extract_comic_images(
            r#"<img class="ksc" src="//cdn.example.com/a.jpg">"#,
            "http://mycomic.keenspot.com",
            "mycomic",
            layout.image_marker,
            "http://mycomic.keenspot.com/d/20050101.html",
        );
        assert_eq!(http_items[0].url, "http://cdn.example.com/a.jpg");

        let twokinds_index = r#"<a href="/comic/1/">First Comic</a>"#;
        let tk = detect_layout("twokinds", twokinds_index).unwrap();
        assert_eq!(tk.first_url.as_deref(), Some("/comic/1/"));
        assert_eq!(tk.image_marker, "</header>");
    }
}
