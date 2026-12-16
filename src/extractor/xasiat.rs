use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{
    extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.xasiat.com";

#[derive(Debug, Clone)]
enum Mode {
    Album { path: String, album_id: String },
    Listing { path: String },
}

pub struct XasiatExtractor;

fn item_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="item\s*">\s*<a href="([^"]+)""#).unwrap())
}

fn category_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"categories/[^"]+">\s*(.+?)\s*</a"#).unwrap())
}

fn model_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"top_models1"></i>\s*(.+?)\s*</span"#).unwrap())
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"tags/[^"]+">\s*(.+?)\s*</a"#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("xasiat.com" | "www.xasiat.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let (lang, rest) = match segments.first().copied() {
        Some("fr") => ("/fr", &segments[1..]),
        Some("ja") => ("/ja", &segments[1..]),
        _ => ("", segments.as_slice()),
    };
    match rest {
        ["albums", id, slug, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && !slug.is_empty() => {
            Some(Mode::Album {
                path: format!("{lang}/albums/{id}/{slug}"),
                album_id: (*id).to_string(),
            })
        }
        ["albums", kind @ ("tags" | "categories" | "models"), slug, ..] if !slug.is_empty() => {
            Some(Mode::Listing {
                path: format!("{lang}/albums/{kind}/{slug}"),
            })
        }
        _ => None,
    }
}

fn extract_hrefs(block: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = block;
    let marker = "href=\"";
    while let Some(pos) = rest.find(marker) {
        rest = &rest[pos + marker.len()..];
        let Some(end) = rest.find('"') else {
            break;
        };
        let raw = &rest[..end];
        if !raw.is_empty() {
            urls.push(join_url(ROOT, &unescape_html(raw)));
        }
        rest = &rest[end + 1..];
    }
    urls
}

fn advance_between<'a>(cursor: &mut &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = cursor.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &cursor[start..];
    match rest.find(end) {
        Some(stop) => {
            *cursor = &rest[stop + end.len()..];
            &rest[..stop]
        }
        None => "",
    }
}

fn parse_album(html: &str, album_id: &str, album_url: &str) -> Vec<MediaItem> {
    let mut cursor = html;
    let title = unescape_html(advance_between(&mut cursor, "<h1>", "<").trim());
    let info = advance_between(&mut cursor, "class=\"info-content\"", "</div>");
    let images_block = advance_between(&mut cursor, "class=\"images\"", "</div>");

    let urls = extract_hrefs(images_block);
    let categories: Vec<String> = category_re()
        .captures_iter(info)
        .map(|c| unescape_html(c[1].trim()))
        .collect();
    let models: Vec<String> = model_re()
        .captures_iter(info)
        .map(|c| unescape_html(c[1].trim()))
        .collect();
    let tags: Vec<String> = tag_re()
        .captures_iter(info)
        .map(|c| unescape_html(c[1].trim()))
        .collect();

    let album_category = categories.into_iter().next().unwrap_or_default();
    let model_str = models.join(", ");
    let tags_str = tags.join(", ");
    let count = urls.len();

    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let trimmed = media_url.trim_end_matches('/');
        let ext = extension_from_url(trimmed).unwrap_or_else(|| "jpg".to_string());
        let stem = trimmed
            .split(['?', '#'])
            .next()
            .unwrap_or(trimmed)
            .rsplit('/')
            .next()
            .unwrap_or("")
            .rsplit_once('.')
            .map_or_else(|| format!("xasiat_{album_id}_{num:03}"), |(s, _)| s.to_string());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "xasiat".into());
        fields.insert(
            "title".into(),
            if title.is_empty() {
                album_id.to_string()
            } else {
                title.clone()
            },
        );
        fields.insert("model".into(), model_str.clone());
        fields.insert("tags".into(), tags_str.clone());
        fields.insert("album_category".into(), album_category.clone());
        fields.insert("album_url".into(), album_url.to_string());
        fields.insert("album_id".into(), album_id.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(album_url.to_string()),
        });
    }
    items
}

fn build_listing_url(path: &str, pnum: usize) -> Result<String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let mut parsed = Url::parse(&format!("{ROOT}{path}/"))?;
    let pnum_s = pnum.to_string();
    let ts_s = ts.to_string();
    parsed
        .query_pairs_mut()
        .append_pair("mode", "async")
        .append_pair("function", "get_block")
        .append_pair("block_id", "list_albums_common_albums_list")
        .append_pair("sort_by", "post_date")
        .append_pair("from", &pnum_s)
        .append_pair("_", &ts_s);
    Ok(parsed.into())
}

fn extract_listing_albums(html: &str) -> Vec<String> {
    item_re()
        .captures_iter(html)
        .map(|cap| join_url(ROOT, &unescape_html(&cap[1])))
        .collect()
}

#[async_trait]
impl Extractor for XasiatExtractor {
    fn name(&self) -> &'static str {
        "xasiat"
    }

    fn category(&self) -> &'static str {
        "xasiat"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported xasiat URL"))?;
        match mode {
            Mode::Album { path, album_id } => {
                let page_url = format!("{ROOT}{path}/");
                let (html, final_url) = ctx.client.get_text_final(&page_url, &[]).await?;
                let items = parse_album(&html, &album_id, final_url.as_str());
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Listing { path } => {
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for pnum in 1..=1000 {
                    let api_url = build_listing_url(&path, pnum)?;
                    let page = ctx.client.get_text(&api_url, &[]).await?;
                    let mut fresh = 0usize;
                    for album_url in extract_listing_albums(&page) {
                        if seen.insert(album_url.clone()) {
                            fresh += 1;
                            queue.push(album_url);
                        }
                    }
                    if page.contains("<span>Next</span>") || fresh == 0 {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{title}"
    }

    fn archive_format(&self) -> &'static str {
        "{album_url}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.xasiat.com/albums/12345/TITLE/").unwrap()),
            Some(Mode::Album { ref album_id, .. }) if album_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://xasiat.com/fr/albums/tags/TAG/").unwrap()),
            Some(Mode::Listing { ref path }) if path == "/fr/albums/tags/TAG"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.xasiat.com/ja/albums/categories/CAT/").unwrap()),
            Some(Mode::Listing { ref path }) if path == "/ja/albums/categories/CAT"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.xasiat.com/albums/models/MODEL/").unwrap()),
            Some(Mode::Listing { ref path }) if path == "/albums/models/MODEL"
        ));
        assert!(parse_mode(&Url::parse("https://www.xasiat.com/videos/123").unwrap()).is_none());
    }

    #[test]
    fn parses_album_and_listing() {
        let album_html = r#"
            <h1>Asian Gallery</h1>
            <div class="info-content">
                <a href="/albums/categories/gravure/">Gravure</a>
                <i class="top_models1"></i>Alice</span>
                <a href="/albums/tags/dress/">Dress</a>
            </div>
            <div class="images">
                <a href="https://www.xasiat.com/get_image/1/001.jpg/">1</a>
                <a href="https://www.xasiat.com/get_image/1/002.png/">2</a>
            </div>
        "#;
        let items = parse_album(
            album_html,
            "12345",
            "https://www.xasiat.com/albums/12345/asian-gallery/",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["title"], "Asian Gallery");
        assert_eq!(items[0].fields["album_category"], "Gravure");
        assert_eq!(items[0].fields["model"], "Alice");
        assert_eq!(items[0].fields["tags"], "Dress");
        assert_eq!(items[0].fields["filename"], "001");
        assert_eq!(items[0].fields["extension"], "jpg");
        assert_eq!(items[1].fields["extension"], "png");

        let listing_html = r#"
            <div class="item  "><a href="https://www.xasiat.com/albums/111/one/">a</a></div>
            <div class="item  "><a href="/albums/222/two/">b</a></div>
        "#;
        assert_eq!(
            extract_listing_albums(listing_html),
            vec![
                "https://www.xasiat.com/albums/111/one/",
                "https://www.xasiat.com/albums/222/two/",
            ]
        );
    }
}
