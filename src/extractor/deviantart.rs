use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://www.deviantart.com";

enum Mode {
    Gallery { user: String },
    Deviation { user: String, slug: String },
}

pub struct DeviantartExtractor;

fn is_host(url: &Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    host == "deviantart.com" || host.ends_with(".deviantart.com")
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<String> = url
        .path_segments()?
        .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let host_user = host.strip_suffix(".deviantart.com").map(str::to_string);
    let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
    match refs.as_slice() {
        [user, "gallery"] | [user, "gallery", ..] => Some(Mode::Gallery {
            user: (*user).to_string(),
        }),
        [user, slug] if host_user.is_none() => Some(Mode::Deviation {
            user: (*user).to_string(),
            slug: (*slug).to_string(),
        }),
        [user, "art", slug] => Some(Mode::Deviation {
            user: (*user).to_string(),
            slug: (*slug).to_string(),
        }),
        ["art", slug] => host_user.clone().map(|user| Mode::Deviation {
            user,
            slug: (*slug).to_string(),
        }),
        [slug] => host_user.map(|user| Mode::Deviation {
            user,
            slug: (*slug).to_string(),
        }),
        [] => host_user.map(|user| Mode::Gallery { user }),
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

fn unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    let pos = html.find(&marker)?;
    let rest = &html[pos..];
    let content_pos = rest.find("content=")?;
    let after = &rest[content_pos + 8..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(unescape(&after[..end]))
}

fn rss_items(xml: &str, user: &str) -> Vec<MediaItem> {
    let mut items = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<item>") {
        let after = &rest[pos..];
        let Some(end_pos) = after.find("</item>") else {
            break;
        };
        let item_xml = &after[..end_pos];
        let link = unescape(between(item_xml, "<link>", "</link>").trim());
        let media = between(item_xml, "<media:content url=\"", "\"");
        let thumbnail = between(item_xml, "<media:thumbnail url=\"", "\"");
        let url = if !media.is_empty() { media } else { thumbnail };
        if !url.is_empty() {
            let title = unescape(between(item_xml, "<title>", "</title>").trim());
            let stem = url
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| title.clone());
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "deviantart".into());
            fields.insert("user".into(), user.to_string());
            fields.insert("username".into(), user.to_string());
            fields.insert("title".into(), title);
            fields.insert("id".into(), stem.clone());
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(url).unwrap_or_else(|| "jpg".into()),
            );
            fields.insert("url".into(), link.clone());
            items.push(MediaItem {
                url: url.to_string(),
                fields,
                referer: if link.is_empty() { None } else { Some(link) },
            });
        }
        rest = &after[end_pos..];
    }
    items
}

#[async_trait]
impl Extractor for DeviantartExtractor {
    fn name(&self) -> &'static str {
        "DeviantArt (galleries via RSS, single deviations)"
    }

    fn category(&self) -> &'static str {
        "deviantart"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported deviantart URL"))?;
        match mode {
            Mode::Gallery { user } => {
                let query = Serializer::new(String::new())
                    .append_pair("q", &format!("gallery:{user}"))
                    .append_pair("type", "rss")
                    .finish();
                let xml = ctx
                    .client
                    .get_text(&format!("https://backend.deviantart.com/rss.xml?{query}"), &[])
                    .await?;
                Ok(Extraction {
                    items: rss_items(&xml, &user),
                    queue: Vec::new(),
                })
            }
            Mode::Deviation { user, slug } => {
                let page_url = format!("{ROOT}/{user}/{slug}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let Some(media_url) = og_value(&html, "og:image") else {
                    return Ok(Extraction::default());
                };
                let media_url = join_url(ROOT, &media_url);
                let stem = media_url
                    .split('?')
                    .next()
                    .unwrap_or(&media_url)
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .unwrap_or_else(|| slug.clone());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "deviantart".into());
                fields.insert("user".into(), user.clone());
                fields.insert("username".into(), user.clone());
                fields.insert("title".into(), og_value(&html, "og:title").unwrap_or_default());
                fields.insert("id".into(), slug.clone());
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
                );
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(page_url),
                    }],
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/gallery").unwrap()),
            Some(Mode::Gallery { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.deviantart.com/art/Blue-Wolf-123456").unwrap()),
            Some(Mode::Deviation { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/bob/art/Sunset-999").unwrap()),
            Some(Mode::Deviation { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/alice/gallery").unwrap()).is_none());
    }

    #[test]
    fn parses_rss_items() {
        let xml = r#"<rss><channel><item><title>Blue Wolf</title>
        <link>https://www.deviantart.com/alice/art/Blue-Wolf-1</link>
        <media:content url="https://images.example/blue.jpg" type="image/jpeg"/>
        <media:thumbnail url="https://images.example/thumb.jpg"/></item></channel></rss>"#;
        let items = rss_items(xml, "alice");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://images.example/blue.jpg");
        assert_eq!(items[0].fields.get("title").map(String::as_str), Some("Blue Wolf"));
    }
}
