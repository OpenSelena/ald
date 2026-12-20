use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://fuskator.com";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Gallery { hash: String },
    Search { path_and_query: String },
}

pub struct FuskatorExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("fuskator.com") | Some("www.fuskator.com")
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
        ["thumbs" | "expanded", hash, ..] if !hash.is_empty() => Some(Mode::Gallery {
            hash: (*hash).to_string(),
        }),
        ["search" | "page", rest, ..] if !rest.is_empty() => {
            let mut path_and_query = url.path().to_string();
            if let Some(q) = url.query() {
                path_and_query.push('?');
                path_and_query.push_str(q);
            }
            Some(Mode::Search { path_and_query })
        }
        _ => None,
    }
}

fn build_gal_url(auth: &str, gallery_hash: &str, timestamp: u64) -> String {
    let ts = timestamp.to_string();
    let mut ser = Serializer::new(String::new());
    ser.append_pair("X-Auth", auth);
    ser.append_pair("hash", gallery_hash);
    ser.append_pair("_", &ts);
    format!("{ROOT}/ajax/gal.aspx?{}", ser.finish())
}

fn scalar_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn parse_gallery_title(page: &str) -> (String, String) {
    let raw_title = between(page, "<title>", "</title>").trim();
    let (title_part, gallery_id) = match raw_title.rsplit_once('#') {
        Some((t, gid)) => (t, gid.trim()),
        None => (raw_title, ""),
    };
    let char_len = title_part.chars().count();
    let trimmed = if char_len > 15 {
        title_part.chars().take(char_len - 15).collect::<String>()
    } else {
        String::new()
    };
    (
        gallery_id.to_string(),
        unescape_html(trimmed.trim_end()),
    )
}

fn parse_gallery_items(
    page: &str,
    data: &Value,
    gallery_hash: &str,
    page_url: &str,
    page_reverse: bool,
) -> Vec<MediaItem> {
    let (gallery_id, title) = parse_gallery_title(page);
    let views = data.get("hits").and_then(scalar_string).unwrap_or_default();
    let score = data.get("rating").and_then(scalar_string).unwrap_or_default();
    let tags = data
        .get("tags")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let Some(images) = data.get("images").and_then(Value::as_array) else {
        return Vec::new();
    };
    let count = images.len();
    let mut items = Vec::with_capacity(count);

    for (idx, image) in images.iter().enumerate() {
        let Some(raw_url) = image.get("imageUrl").and_then(Value::as_str) else {
            continue;
        };
        if raw_url.is_empty() {
            continue;
        }
        let media_url = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
            raw_url.to_string()
        } else if raw_url.starts_with("//") {
            format!("https:{raw_url}")
        } else {
            join_url(ROOT, raw_url)
        };
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "fuskator".into());
        fields.insert("gallery_id".into(), gallery_id.clone());
        fields.insert("gallery_hash".into(), gallery_hash.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("views".into(), views.clone());
        fields.insert("score".into(), score.clone());
        fields.insert("tags".into(), tags.clone());
        if let Some(obj) = image.as_object() {
            for (k, v) in obj {
                if let Some(s) = scalar_string(v) {
                    fields.insert(k.clone(), s);
                }
            }
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("fuskator_{gallery_id}_{num:03}"));
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }

    if page_reverse {
        items.reverse();
    }
    items
}

fn parse_search_page(html: &str) -> (Vec<String>, Option<String>) {
    let mut links = Vec::new();
    let mut rest = html;
    let marker = "class=\"pic_pad\"><a href=\"";
    while let Some(pos) = rest.find(marker).map(|i| i + marker.len()) {
        let after = &rest[pos..];
        let Some(end) = after.find('"') else {
            break;
        };
        let href = &after[..end];
        if !href.is_empty() {
            links.push(join_url(ROOT, &unescape_html(href)));
        }
        rest = &after[end + 1..];
    }

    let pages = {
        let single = between(html, "class=\"pages\"><span>", ">&gt;<");
        if !single.is_empty() {
            single
        } else {
            between(html, "class=\"pages\"><span>", ">&gt;&gt;<")
        }
    };
    let next = if pages.is_empty() {
        None
    } else {
        pages
            .rsplit_once("href=\"")
            .and_then(|(_, tail)| tail.split('"').next())
            .filter(|s| !s.is_empty())
            .map(|href| join_url(ROOT, &unescape_html(href)))
    };
    (links, next)
}

#[async_trait]
impl Extractor for FuskatorExtractor {
    fn name(&self) -> &'static str {
        "Fuskator"
    }

    fn category(&self) -> &'static str {
        "fuskator"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported fuskator URL: {url}"))?;
        match mode {
            Mode::Gallery { hash } => {
                let page_url = format!("{ROOT}/thumbs/{hash}/index.html");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let ajax_headers = [
                    ("Referer", page_url.as_str()),
                    ("X-Requested-With", "XMLHttpRequest"),
                ];
                let auth_bytes = ctx
                    .client
                    .post_form(&format!("{ROOT}/ajax/auth.aspx"), &[], &ajax_headers)
                    .await?;
                let auth = String::from_utf8_lossy(&auth_bytes).into_owned();
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let gal_url = build_gal_url(&auth, &hash, ts);
                let data = ctx.client.get_json(&gal_url, &ajax_headers).await?;
                let page_reverse = ctx
                    .config
                    .extractor_value("fuskator", "page-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let items = parse_gallery_items(&page, &data, &hash, &page_url, page_reverse);
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Search { path_and_query } => {
                let mut current_url = join_url(ROOT, &path_and_query);
                let mut visited = HashSet::new();
                let mut seen_galleries = HashSet::new();
                let mut queue = Vec::new();

                for _ in 0..500 {
                    if !visited.insert(current_url.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&current_url, &[]).await?;
                    let (links, next) = parse_search_page(&html);
                    for link in links {
                        if seen_galleries.insert(link.clone()) {
                            queue.push(link);
                        }
                    }
                    let Some(next_url) = next else {
                        break;
                    };
                    current_url = next_url;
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
    use serde_json::json;

    #[test]
    fn matches_gallery_and_search_routes() {
        assert_eq!(
            parse_mode(&Url::parse("https://fuskator.com/thumbs/abc123/index.html").unwrap()),
            Some(Mode::Gallery {
                hash: "abc123".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://fuskator.com/expanded/xyz789/").unwrap()),
            Some(Mode::Gallery {
                hash: "xyz789".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://fuskator.com/search/test/?sort=1").unwrap()),
            Some(Mode::Search {
                path_and_query: "/search/test/?sort=1".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://fuskator.com/page/2/").unwrap()),
            Some(Mode::Search {
                path_and_query: "/page/2/".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://example.com/thumbs/abc").unwrap()).is_none());
    }

    #[test]
    fn parses_gallery_and_search_responses() {
        let html = "<title>Cool Gallery - Fuskator.com #4201</title>";
        let data = json!({
            "hits": 123,
            "rating": 4.5,
            "tags": "tag1,tag2",
            "images": [
                {"imageUrl": "//pics.fuskator.com/1.jpg", "width": 800},
                {"imageUrl": "//pics.fuskator.com/2.png", "width": 1000}
            ]
        });
        let items = parse_gallery_items(
            html,
            &data,
            "h123",
            "https://fuskator.com/thumbs/h123/index.html",
            false,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://pics.fuskator.com/1.jpg");
        assert_eq!(items[0].fields["gallery_id"], "4201");
        assert_eq!(items[0].fields["title"], "Cool Gallery");
        assert_eq!(items[1].fields["extension"], "png");
        assert_eq!(items[1].fields["num"], "2");

        let rev = parse_gallery_items(
            html,
            &data,
            "h123",
            "https://fuskator.com/thumbs/h123/index.html",
            true,
        );
        assert_eq!(rev[0].url, "https://pics.fuskator.com/2.png");
        assert_eq!(rev[0].fields["num"], "2");

        let search_html = r#"
            <div class="pic_pad"><a href="/thumbs/aaa/"></a></div>
            <div class="pic_pad"><a href="/thumbs/bbb/"></a></div>
            <div class="pages"><span><a href="/search/tag/2">&gt;</a><a href="/search/tag/9">&gt;&gt;</a></span></div>
        "#;
        let (links, next) = parse_search_page(search_html);
        assert_eq!(
            links,
            vec![
                "https://fuskator.com/thumbs/aaa/",
                "https://fuskator.com/thumbs/bbb/"
            ]
        );
        assert_eq!(
            next.as_deref(),
            Some("https://fuskator.com/search/tag/2")
        );
    }
}
