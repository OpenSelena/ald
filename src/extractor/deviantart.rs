use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::oauth::{DEVIANTART_DEFAULT_CLIENT_ID, DEVIANTART_DEFAULT_CLIENT_SECRET};
use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};
use crate::oauth::{oauth2_refresh_bearer, resolve_token_value};

const ROOT: &str = "https://www.deviantart.com";

enum Mode {
    Gallery { user: String },
    Deviation { user: String, slug: String },
    Stash { id: String, legacy: bool },
}

pub struct DeviantartExtractor;

fn is_host(url: &Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    host == "deviantart.com" || host.ends_with(".deviantart.com") || host == "sta.sh"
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
    if host == "sta.sh" {
        return match segments.as_slice() {
            [id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
                Some(Mode::Stash {
                    id: id.clone(),
                    legacy: true,
                })
            }
            _ => None,
        };
    }
    let host_user = host.strip_suffix(".deviantart.com").map(str::to_string);
    let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
    match refs.as_slice() {
        ["stash", id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Some(Mode::Stash {
                id: (*id).to_string(),
                legacy: false,
            })
        }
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

fn oauth_gallery_items(data: &Value, fallback_user: &str) -> Vec<MediaItem> {
    let mut items = Vec::new();
    let Some(results) = data.get("results").and_then(Value::as_array) else {
        return items;
    };
    for res in results {
        let url = res
            .pointer("/content/src")
            .and_then(Value::as_str)
            .or_else(|| res.pointer("/preview/src").and_then(Value::as_str))
            .unwrap_or("");
        if url.is_empty() {
            continue;
        }
        let link = res.get("url").and_then(Value::as_str).unwrap_or("");
        let title = res.get("title").and_then(Value::as_str).unwrap_or("");
        let author = res
            .pointer("/author/username")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_user);
        let stem = url
            .split('?')
            .next()
            .unwrap_or(url)
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| title.to_string());
        let id = res
            .get("deviationid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&stem);
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "deviantart".into());
        fields.insert("user".into(), author.to_string());
        fields.insert("username".into(), author.to_string());
        fields.insert("title".into(), title.to_string());
        fields.insert("id".into(), id.to_string());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(url).unwrap_or_else(|| "jpg".into()),
        );
        fields.insert("url".into(), link.to_string());
        items.push(MediaItem {
            url: url.to_string(),
            fields,
            referer: if link.is_empty() {
                None
            } else {
                Some(link.to_string())
            },
        });
    }
    items
}

async fn api_bearer_header(ctx: &Ctx<'_>) -> Result<Option<String>> {
    let client_id = ctx
        .config
        .extractor_value("deviantart", "client-id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEVIANTART_DEFAULT_CLIENT_ID);
    let client_secret = ctx
        .config
        .extractor_value("deviantart", "client-secret")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(if client_id == DEVIANTART_DEFAULT_CLIENT_ID {
            DEVIANTART_DEFAULT_CLIENT_SECRET
        } else {
            ""
        });
    let Some(rt) = resolve_token_value(
        ctx.config,
        "deviantart",
        "refresh-token",
        &format!("deviantart:refresh-token:#{client_id}"),
    ) else {
        return Ok(None);
    };
    let cache_key = format!("deviantart:bearer:{client_id}");
    if let Some(cached) = ctx.cache_get(&cache_key) {
        return Ok(Some(cached));
    }
    let bearer = oauth2_refresh_bearer(
        ctx.client.raw(),
        "https://www.deviantart.com/oauth2/token",
        client_id,
        client_secret,
        &rt,
        None,
    )
    .await?;
    ctx.cache_set(&cache_key, &bearer, Some(3500));
    Ok(Some(bearer))
}

#[async_trait]
impl Extractor for DeviantartExtractor {
    fn name(&self) -> &'static str {
        "DeviantArt (galleries via RSS/OAuth, single deviations)"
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
                if let Some(bearer) = api_bearer_header(ctx).await? {
                    let mut items = Vec::new();
                    let mut offset = 0u64;
                    let headers = [
                        ("Authorization", bearer.as_str()),
                        ("Accept", "application/json"),
                    ];
                    for _ in 0..100 {
                        let query = Serializer::new(String::new())
                            .append_pair("username", &user)
                            .append_pair("mature_content", "true")
                            .append_pair("offset", &offset.to_string())
                            .append_pair("limit", "24")
                            .finish();
                        let data = ctx
                            .client
                            .get_json(
                                &format!("https://www.deviantart.com/api/v1/oauth2/gallery/all?{query}"),
                                &headers,
                            )
                            .await?;
                        items.extend(oauth_gallery_items(&data, &user));
                        let has_more = data
                            .get("has_more")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let next_offset = data.get("next_offset").and_then(Value::as_u64);
                        match (has_more, next_offset) {
                            (true, Some(next)) if next > offset => offset = next,
                            _ => break,
                        }
                    }
                    return Ok(Extraction {
                        items,
                        queue: Vec::new(),
                    });
                }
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
            Mode::Stash { id, legacy } => {
                let (stash_id, html, page_url) = if legacy && id.starts_with('2') {
                    let (body, final_url) = ctx
                        .client
                        .get_text_final(&format!("https://sta.sh/{id}"), &[])
                        .await?;
                    let resolved = final_url
                        .path_segments()
                        .and_then(|mut s| s.next_back().map(str::to_string))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| id.clone());
                    (resolved, body, final_url.to_string())
                } else {
                    let u = format!("{ROOT}/stash/{id}");
                    let body = ctx.client.get_text(&u, &[]).await?;
                    (id.clone(), body, u)
                };

                let mut items = Vec::new();
                let mut queue = Vec::new();
                if stash_id.starts_with('0') {
                    let uuid = between(&html, "//deviation/", "\"");
                    if !uuid.is_empty() {
                        if let Ok(Some(bearer)) = api_bearer_header(ctx).await {
                            let headers = [("Authorization", bearer.as_str()), ("Accept", "application/json")];
                            if let Ok(dev) = ctx
                                .client
                                .get_json(
                                    &format!("https://www.deviantart.com/api/v1/oauth2/deviation/{uuid}"),
                                    &headers,
                                )
                                .await
                            {
                                let wrapped = serde_json::json!({ "results": [dev] });
                                items.extend(oauth_gallery_items(&wrapped, ""));
                            }
                        }
                    }
                    if items.is_empty() {
                        if let Some(media_url) = og_value(&html, "og:image") {
                            let media_url = join_url(ROOT, &media_url);
                            let stem = media_url
                                .split('?')
                                .next()
                                .unwrap_or(&media_url)
                                .rsplit('/')
                                .next()
                                .and_then(|name| name.rsplit_once('.'))
                                .map(|(s, _)| s.to_string())
                                .unwrap_or_else(|| stash_id.clone());
                            let mut fields = BTreeMap::new();
                            fields.insert("category".into(), "deviantart".into());
                            fields.insert("stash_id".into(), stash_id.clone());
                            fields.insert("id".into(), stash_id);
                            fields.insert("title".into(), og_value(&html, "og:title").unwrap_or_default());
                            fields.insert("filename".into(), stem);
                            fields.insert(
                                "extension".into(),
                                extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
                            );
                            items.push(MediaItem {
                                url: media_url,
                                fields,
                                referer: Some(page_url),
                            });
                        }
                    } else {
                        for it in &mut items {
                            it.fields.insert("stash_id".into(), stash_id.clone());
                        }
                    }
                } else {
                    let marker = "href=\"https://www.deviantart.com/stash/";
                    let mut rest = html.as_str();
                    let mut seen = std::collections::HashSet::new();
                    while let Some(pos) = rest.find(marker) {
                        let after = &rest[pos + marker.len()..];
                        let Some(end) = after.find('"') else { break };
                        let sid = &after[..end];
                        if sid != stash_id && !sid.ends_with("#comments") && !sid.is_empty() && seen.insert(sid.to_string()) {
                            queue.push(format!("{ROOT}/stash/{sid}"));
                        }
                        rest = &after[end..];
                    }
                }
                Ok(Extraction { items, queue })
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
        assert!(matches!(
            parse_mode(&Url::parse("https://sta.sh/0abc123").unwrap()),
            Some(Mode::Stash { legacy: true, .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/stash/0abc123").unwrap()),
            Some(Mode::Stash { legacy: false, .. })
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

    #[test]
    fn parses_oauth_gallery_json() {
        let data = serde_json::json!({
            "has_more": false,
            "results": [{
                "deviationid": "uuid-123",
                "title": "Night Sky",
                "url": "https://www.deviantart.com/bob/art/Night-Sky-123",
                "author": {"username": "bob"},
                "content": {"src": "https://images-wixmp.example/full.png?token=1"}
            }]
        });
        let items = oauth_gallery_items(&data, "bob");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://images-wixmp.example/full.png?token=1");
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("uuid-123"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("png"));
    }
}
