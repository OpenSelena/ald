use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://yourlesbians.com";

pub struct YourlesbiansExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("yourlesbians.com" | "www.yourlesbians.com")
    )
}

fn parse_album_slug(url: &Url) -> Option<String> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["album", slug] if !slug.is_empty() => Some((*slug).to_string()),
        _ => None,
    }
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

fn split_html_text(fragment: &str) -> Vec<String> {
    let trimmed = fragment.split_once('>').map_or(fragment, |(_, r)| r);
    let mut parts = Vec::new();
    for chunk in trimmed.split('<') {
        let text = chunk.split_once('>').map_or(chunk, |(_, r)| r).trim();
        if !text.is_empty() {
            parts.push(unescape_html(text));
        }
    }
    parts
}

fn nameext_from_album_url(raw_url: &str, num: usize) -> (String, String) {
    let clean = raw_url.split(['?', '#']).next().unwrap_or(raw_url);
    let segs: Vec<&str> = clean.rsplitn(3, '/').collect();
    if segs.len() >= 2 {
        if let Some((name, ext)) = segs[1].rsplit_once('.') {
            if !name.is_empty() && !ext.is_empty() {
                return (name.to_string(), ext.to_ascii_lowercase());
            }
        }
    }
    if let Some((name, ext)) = segs
        .first()
        .and_then(|last| last.rsplit_once('.'))
    {
        if !name.is_empty() && !ext.is_empty() {
            return (name.to_string(), ext.to_ascii_lowercase());
        }
    }
    let ext = extension_from_url(clean).unwrap_or_else(|| "jpg".to_string());
    (format!("{num:03}"), ext)
}

fn parse_album_html(html: &str, slug: &str, page_url: &str) -> Vec<MediaItem> {
    let mut cursor = html;
    let album_url = unescape_html(advance_between(
        &mut cursor,
        "property=\"og:url\" content=\"",
        "\"",
    ));
    let raw_title = advance_between(&mut cursor, "property=\"og:title\" content=\"", "\"");
    let char_len = raw_title.chars().count();
    let trimmed_title: String = if char_len > 8 {
        raw_title.chars().take(char_len - 8).collect()
    } else {
        String::new()
    };
    let parsed_title = unescape_html(trimmed_title.trim_end());
    let title = if parsed_title.is_empty() {
        slug.to_string()
    } else {
        parsed_title
    };

    let album_thumbnail = unescape_html(advance_between(
        &mut cursor,
        "property=\"og:image\" content=\"",
        "\"",
    ));
    let raw_desc = unescape_html(advance_between(
        &mut cursor,
        "property=\"og:description\" content=\"",
        "\"",
    ));
    let description = if raw_desc.ends_with(", right after.") {
        String::new()
    } else {
        raw_desc
    };
    let tags_html = advance_between(&mut cursor, "tags-row", "</div>");
    let tag_parts = split_html_text(tags_html);
    let tags = if tag_parts.len() > 1 {
        tag_parts[1..].join(", ")
    } else {
        String::new()
    };

    let album_inner = advance_between(&mut cursor, "class=\"album-inner", "</div>");
    let mut raw_urls = Vec::new();
    let mut rest = album_inner;
    let marker = "<a href=\"";
    while let Some(pos) = rest.find(marker) {
        rest = &rest[pos + marker.len()..];
        let Some(end) = rest.find('"') else {
            break;
        };
        let href = &rest[..end];
        if !href.is_empty() {
            raw_urls.push(unescape_html(href));
        }
        rest = &rest[end + 1..];
    }

    let count = raw_urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, raw_url) in raw_urls.into_iter().enumerate() {
        let num = idx + 1;
        let media_url = join_url(ROOT, &raw_url);
        let (filename, extension) = nameext_from_album_url(&media_url, num);

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "yourlesbians".into());
        fields.insert(
            "album_url".into(),
            if album_url.is_empty() {
                page_url.to_string()
            } else {
                album_url.clone()
            },
        );
        fields.insert("title".into(), title.clone());
        fields.insert("album_thumbnail".into(), album_thumbnail.clone());
        fields.insert("description".into(), description.clone());
        fields.insert("tags".into(), tags.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), extension);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }

    items
}

#[async_trait]
impl Extractor for YourlesbiansExtractor {
    fn name(&self) -> &'static str {
        "YourLesbians"
    }

    fn category(&self) -> &'static str {
        "yourlesbians"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_album_slug(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let slug = parse_album_slug(&url).ok_or_else(|| anyhow!("unsupported yourlesbians URL"))?;
        let page_url = format!("{ROOT}/album/{slug}/");
        let html = ctx.client.get_text(&page_url, &[]).await?;
        let items = parse_album_html(&html, &slug, &page_url);
        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{title}/{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert_eq!(
            parse_album_slug(&Url::parse("https://yourlesbians.com/album/SLUG/").unwrap()).as_deref(),
            Some("SLUG")
        );
        assert_eq!(
            parse_album_slug(&Url::parse("https://www.yourlesbians.com/album/demo-set").unwrap())
                .as_deref(),
            Some("demo-set")
        );
        assert!(parse_album_slug(&Url::parse("https://yourlesbians.com/tags/x").unwrap()).is_none());
        assert!(parse_album_slug(&Url::parse("https://example.com/album/SLUG/").unwrap()).is_none());
    }

    #[test]
    fn parses_album_metadata_and_images() {
        let html = r#"
            <meta property="og:url" content="https://yourlesbians.com/album/test/">
            <meta property="og:title" content="Summer Set - 12345">
            <meta property="og:image" content="https://yourlesbians.com/thumb.jpg">
            <meta property="og:description" content="Watch this, right after.">
            <div class="tags-row"><span>Tags:</span><a>Tag1</a><a>Tag2</a></div>
            <div class="album-inner">
                <a href="https://yourlesbians.com/content/01.jpg/">1</a>
                <a href="/content/02.png/view">2</a>
            </div>
        "#;
        let items = parse_album_html(html, "test", "https://yourlesbians.com/album/test/");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["title"], "Summer Set");
        assert_eq!(items[0].fields["description"], "");
        assert_eq!(items[0].fields["tags"], "Tag1, Tag2");
        assert_eq!(items[0].fields["filename"], "01");
        assert_eq!(items[0].fields["extension"], "jpg");
        assert_eq!(items[1].fields["filename"], "02");
        assert_eq!(items[1].fields["extension"], "png");
    }
}
