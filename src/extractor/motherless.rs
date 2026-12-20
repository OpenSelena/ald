use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://motherless.com";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Media { path: String },
    Gallery { kind: String, gid: String },
    Group { kind: String, gid: String },
}

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let Some(start) = self.rest.find(begin).map(|i| i + begin.len()) else {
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

pub struct MotherlessExtractor;

fn gallery_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/G([IVG])?([A-Z0-9]+)/?$").unwrap())
}

fn group_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/g([iv]?)/?([a-z0-9_]+)/?$").unwrap())
}

fn media_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/((?:g/[^/?#]+/|G[IV]?[A-Z0-9]+/)?([A-Z0-9]+))$").unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("motherless.com") | Some("www.motherless.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if let Some(cap) = gallery_re().captures(path) {
        return Some(Mode::Gallery {
            kind: cap.get(1).map(|m| m.as_str()).unwrap_or("").to_string(),
            gid: cap[2].to_string(),
        });
    }
    if let Some(cap) = group_re().captures(path) {
        return Some(Mode::Group {
            kind: cap[1].to_string(),
            gid: cap[2].to_string(),
        });
    }
    if let Some(cap) = media_re().captures(path).filter(|c| !c[2].starts_with('G')) {
        return Some(Mode::Media {
            path: cap[1].to_string(),
        });
    }
    None
}

fn parse_short_month(m: &str) -> Option<&'static str> {
    match m.to_ascii_lowercase().as_str() {
        "jan" => Some("01"),
        "feb" => Some("02"),
        "mar" => Some("03"),
        "apr" => Some("04"),
        "may" => Some("05"),
        "jun" => Some("06"),
        "jul" => Some("07"),
        "aug" => Some("08"),
        "sep" => Some("09"),
        "oct" => Some("10"),
        "nov" => Some("11"),
        "dec" => Some("12"),
        _ => None,
    }
}

fn format_motherless_date(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    let [day, month, year] = parts.as_slice() else {
        return None;
    };
    let d = day.parse::<u32>().ok()?;
    let m = parse_short_month(month)?;
    let y = year.parse::<u32>().ok()?;
    Some(format!("{y:04}-{m}-{d:02}"))
}

fn parse_motherless_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains(" ago") {
        return trimmed.to_string();
    }
    format_motherless_date(trimmed).unwrap_or_else(|| trimmed.to_string())
}

fn is_not_found(html: &str) -> bool {
    html.contains("<div class=\"error-page")
        || html.contains(">The page you're looking for cannot be found.<")
}

fn remove_html(raw: &str) -> String {
    let mut parts = Vec::new();
    for seg in raw.split('<') {
        let text = match seg.split_once('>') {
            Some((_, after)) => after,
            None => seg,
        };
        let cleaned = unescape_html(text.trim());
        if !cleaned.is_empty() {
            parts.push(cleaned);
        }
    }
    parts.join(" ")
}

fn extract_all<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    while let Some(start) = text.find(begin).map(|i| i + begin.len()) {
        let after = &text[start..];
        let Some(stop) = after.find(end) else {
            break;
        };
        out.push(&after[..stop]);
        text = &after[stop + end.len()..];
    }
    out
}

fn extract_gallery_title(gallery_id: &str, page: &str) -> String {
    let h1 = between(page, "<h1 class=\"content-title\">", "</h1>");
    let from = between(h1, "From the gallery:", "<").trim();
    if !from.is_empty() {
        return unescape_html(from);
    }
    let needle = format!(" href=\"/G{gallery_id}\"");
    if page.contains(&needle) {
        let raw_title = between(page, "<title>", "<");
        let trimmed = match raw_title.rfind(" | ") {
            Some(pos) => &raw_title[..pos],
            None => raw_title,
        };
        return unescape_html(trimmed);
    }
    String::new()
}

fn extract_group_title(page: &str) -> String {
    let h1 = between(page, "<h1 class=\"group-bio-name\">", "</h1>");
    let title = between(h1, ">", "<").trim();
    unescape_html(title)
}

fn parse_media_page(path: &str, page: &str, page_url: &str) -> Result<MediaItem> {
    if is_not_found(page) {
        bail!("motherless page not found: {page_url}");
    }
    let (prefix, media_id) = match path.rsplit_once('/') {
        Some((p, id)) => (p, id),
        None => ("", path),
    };

    let mut c = Cursor::new(page);
    let raw_title = c.extr("<title>", "<");
    let title_part = match raw_title.rfind(" | ") {
        Some(pos) => &raw_title[..pos],
        None => raw_title,
    };
    let title = unescape_html(title_part);
    let media_type = c.extr("__mediatype = '", "'").to_string();
    let group = c.extr("__group = '", "'").to_string();
    let file_url = c.extr("__fileurl = '", "'").to_string();
    if file_url.is_empty() {
        bail!("motherless {path}: __fileurl not found");
    }

    let tags_block = c.extr("class=\"media-meta-tags\">", "</div>");
    let tags = extract_all(tags_block, ">#", "<")
        .into_iter()
        .map(unescape_html)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(", ");

    let views = c
        .extr("class=\"count\">", " ")
        .replace(',', "")
        .trim()
        .to_string();
    let favorites = c
        .extr("class=\"count\">", " ")
        .replace(',', "")
        .trim()
        .to_string();
    let date = parse_motherless_date(c.extr("class=\"count\">", "<"));
    let uploader = unescape_html(c.extr("class=\"username\">", "<").trim());

    let ext = extension_from_url(&file_url).unwrap_or_else(|| {
        if media_type == "video" {
            "mp4".to_string()
        } else {
            "jpg".to_string()
        }
    });

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "motherless".into());
    fields.insert("id".into(), media_id.to_string());
    fields.insert("title".into(), title.clone());
    fields.insert("type".into(), media_type);
    fields.insert("group".into(), group);
    fields.insert("url".into(), file_url.clone());
    if !tags.is_empty() {
        fields.insert("tags".into(), tags);
    }
    if !views.is_empty() {
        fields.insert("views".into(), views);
    }
    if !favorites.is_empty() {
        fields.insert("favorites".into(), favorites);
    }
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    fields.insert("uploader".into(), uploader);

    if let Some(gid) = prefix.strip_prefix('G') {
        fields.insert("gallery_id".into(), gid.to_string());
        fields.insert("gallery_title".into(), extract_gallery_title(gid, page));
    } else if let Some(gid) = prefix.strip_prefix("g/") {
        fields.insert("group_id".into(), gid.to_string());
        fields.insert("group_title".into(), extract_group_title(page));
    }

    fields.insert("filename".into(), format!("{media_id} {title}"));
    fields.insert("extension".into(), ext);

    Ok(MediaItem {
        url: file_url,
        fields,
        referer: Some(page_url.to_string()),
    })
}

struct ParentData {
    kind: &'static str,
    id: String,
    title: String,
    creator: String,
    count: String,
}

fn parse_parent_data(page: &str, kind: &'static str, gid: &str) -> ParentData {
    let title = if kind == "gallery" {
        extract_gallery_title(gid, page)
    } else {
        extract_group_title(page)
    };
    let creator_marker = format!("class=\"{kind}-member-username\">");
    let creator = remove_html(between(page, &creator_marker, "</"));
    let active = between(page, "<span class=\"active\">", ")");
    let count = active
        .rsplit_once('(')
        .map(|(_, n)| n)
        .unwrap_or("")
        .replace(',', "")
        .trim()
        .to_string();
    ParentData {
        kind,
        id: gid.to_string(),
        title,
        creator,
        count,
    }
}

fn parse_thumbs(page: &str) -> (Vec<(String, String)>, Option<String>) {
    let mut thumbs = Vec::new();
    for block in extract_all(page, "class=\"thumb-container", "</div>") {
        let mut c = Cursor::new(block);
        let id = c.extr("data-codename=\"", "\"");
        let _ = c.extr("data-mediatype=\"", "\"");
        let thumbnail = c.extr("class=\"static\" src=\"", "\"");
        if !id.is_empty() {
            thumbs.push((id.to_string(), unescape_html(thumbnail)));
        }
    }
    let next_raw = between(page, "<link rel=\"next\" href=\"", "\"");
    let next = (!next_raw.is_empty()).then(|| join_url(ROOT, &unescape_html(next_raw)));
    (thumbs, next)
}

async fn extract_media(ctx: &Ctx<'_>, path: &str) -> Result<MediaItem> {
    let page_url = format!("{ROOT}/{path}");
    let page = ctx.client.get_text(&page_url, &[]).await?;
    parse_media_page(path, &page, &page_url)
}

async fn extract_collection(
    ctx: &Ctx<'_>,
    start_url: &str,
    kind: &'static str,
    gid: &str,
) -> Result<Vec<MediaItem>> {
    let mut page = ctx.client.get_text(start_url, &[]).await?;
    if is_not_found(&page) {
        bail!("motherless {kind} {gid} not found");
    }
    let parent = parse_parent_data(&page, kind, gid);

    let mut thumb_entries = Vec::new();
    let mut seen_thumbs = HashSet::new();
    let mut visited_pages = HashSet::new();
    visited_pages.insert(start_url.to_string());

    for _ in 0..500 {
        let (thumbs, next_opt) = parse_thumbs(&page);
        for (id, thumb_url) in thumbs {
            if seen_thumbs.insert(id.clone()) {
                thumb_entries.push((id, thumb_url));
            }
        }
        let Some(next_url) = next_opt else {
            break;
        };
        if !visited_pages.insert(next_url.clone()) {
            break;
        }
        page = ctx.client.get_text(&next_url, &[]).await?;
        if is_not_found(&page) {
            break;
        }
    }

    let mut items = Vec::with_capacity(thumb_entries.len());
    for (idx, (media_id, thumbnail)) in thumb_entries.into_iter().enumerate() {
        let mut item = extract_media(ctx, &media_id).await?;
        let num = idx + 1;
        item.fields
            .insert(format!("{}_id", parent.kind), parent.id.clone());
        item.fields
            .insert(format!("{}_title", parent.kind), parent.title.clone());
        item.fields
            .insert(format!("{}_creator", parent.kind), parent.creator.clone());
        if !parent.count.is_empty() {
            item.fields.insert("count".into(), parent.count.clone());
        }
        item.fields.insert("num".into(), num.to_string());
        item.fields.insert("thumbnail".into(), thumbnail);
        if parent.kind == "group" {
            item.fields.insert("group".into(), parent.id.clone());
            item.fields.insert(
                "_directory_format".into(),
                "{category}/{uploader}/{group_id} {group_title}".into(),
            );
            item.fields
                .insert("_archive_format".into(), "{group_id}_{id}".into());
        } else {
            item.fields.insert(
                "_directory_format".into(),
                "{category}/{uploader}/{gallery_id} {gallery_title}".into(),
            );
            item.fields
                .insert("_archive_format".into(), "{gallery_id}_{id}".into());
        }
        items.push(item);
    }

    Ok(items)
}

#[async_trait]
impl Extractor for MotherlessExtractor {
    fn name(&self) -> &'static str {
        "Motherless"
    }

    fn category(&self) -> &'static str {
        "motherless"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{id} {title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported motherless URL: {url}"))?;
        match mode {
            Mode::Media { path } => {
                let item = extract_media(ctx, &path).await?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::Gallery { kind, gid } => {
                if kind.is_empty() {
                    return Ok(Extraction {
                        items: Vec::new(),
                        queue: vec![format!("{ROOT}/GI{gid}"), format!("{ROOT}/GV{gid}")],
                    });
                }
                let start_url = format!("{ROOT}/G{kind}{gid}");
                let items = extract_collection(ctx, &start_url, "gallery", &gid).await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Group { kind, gid } => {
                if kind.is_empty() {
                    return Ok(Extraction {
                        items: Vec::new(),
                        queue: vec![format!("{ROOT}/gi/{gid}"), format!("{ROOT}/gv/{gid}")],
                    });
                }
                let start_url = format!("{ROOT}/g{kind}/{gid}");
                let items = extract_collection(ctx, &start_url, "group", &gid).await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_motherless_routes() {
        assert_eq!(
            parse_mode(&Url::parse("https://motherless.com/ABC123").unwrap()),
            Some(Mode::Media {
                path: "ABC123".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://motherless.com/GABC123/XYZ99").unwrap()),
            Some(Mode::Media {
                path: "GABC123/XYZ99".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://motherless.com/GABC123").unwrap()),
            Some(Mode::Gallery {
                kind: "".into(),
                gid: "ABC123".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://motherless.com/GIABC123").unwrap()),
            Some(Mode::Gallery {
                kind: "I".into(),
                gid: "ABC123".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://motherless.com/g/abc123").unwrap()),
            Some(Mode::Group {
                kind: "".into(),
                gid: "abc123".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://motherless.com/gv/abc123").unwrap()),
            Some(Mode::Group {
                kind: "v".into(),
                gid: "abc123".into()
            })
        );
    }

    #[test]
    fn parses_media_and_gallery_thumbs() {
        let media_html = r#"
            <title>Cool Pic &amp; More | Motherless</title>
            <script>
                __mediatype = 'image';
                __group = '';
                __fileurl = 'https://cdn5.motherlessmedia.com/images/ABC123.jpg';
            </script>
            <div class="media-meta-tags"><a href="/t/a">#tag1</a><a href="/t/b">#tag2</a></div>
            <span class="count">1,234 Views</span>
            <span class="count">56 Favorites</span>
            <span class="count">12  May  2024</span>
            <span class="username">Uploader1</span>
        "#;
        let item = parse_media_page(
            "ABC123",
            media_html,
            "https://motherless.com/ABC123",
        )
        .unwrap();
        assert_eq!(item.url, "https://cdn5.motherlessmedia.com/images/ABC123.jpg");
        assert_eq!(item.fields["title"], "Cool Pic & More");
        assert_eq!(item.fields["tags"], "tag1, tag2");
        assert_eq!(item.fields["views"], "1234");
        assert_eq!(item.fields["favorites"], "56");
        assert_eq!(item.fields["uploader"], "Uploader1");

        let gallery_html = r#"
            <title>My Gallery | Motherless</title>
            <a href="/GABC123"></a>
            <span class="gallery-member-username"><a href="/m/alice">alice</a></span>
            <span class="active">Images (2)</span>
            <div class="thumb-container" data-codename="M1" data-mediatype="image"><img class="static" src="https://t.motherless.com/1.jpg"></div>
            <link rel="next" href="/GIABC123?page=2">
        "#;
        let parent = parse_parent_data(gallery_html, "gallery", "ABC123");
        assert_eq!(parent.title, "My Gallery");
        assert_eq!(parent.creator, "alice");
        assert_eq!(parent.count, "2");

        let (thumbs, next) = parse_thumbs(gallery_html);
        assert_eq!(
            thumbs,
            vec![("M1".into(), "https://t.motherless.com/1.jpg".into())]
        );
        assert_eq!(next.as_deref(), Some("https://motherless.com/GIABC123?page=2"));
    }
}
