use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, queue_cap, unescape_html, Ctx, Extraction, Extractor,
    MediaItem,
};

const ROOT: &str = "https://booth.pm";
const COOKIE_HDR: &str = "adult=t";

enum Mode {
    Item { id: String },
    Shop { shop_root: String },
    Category { path_and_query: String },
}

pub struct BoothExtractor;

fn origin_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"data-origin="([^"]+)""#).unwrap())
}

fn card_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"item-card__title[\s\S]*?href="([^"]+)""#).unwrap())
}

fn is_lang_segment(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.first().is_some_and(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_lowercase()))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "booth.pm" && !host.ends_with(".booth.pm") {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();

    let tail = match segments.first() {
        Some(first) if is_lang_segment(first) => &segments[1..],
        _ => segments.as_slice(),
    };

    match tail {
        ["items", id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Item {
                id: (*id).to_string(),
            })
        }
        ["browse", ..] if host == "booth.pm" => {
            let mut pq = url.path().to_string();
            if let Some(q) = url.query() {
                pq.push('?');
                pq.push_str(q);
            }
            Some(Mode::Category { path_and_query: pq })
        }
        _ if host != "booth.pm" && host != "www.booth.pm" => Some(Mode::Shop {
            shop_root: format!("https://{host}"),
        }),
        _ => None,
    }
}

fn parse_item_json_and_html(id: &str, json: &Value, html: &str) -> Vec<MediaItem> {
    let name = json
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let shop = json
        .pointer("/shop/name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date = json
        .get("published_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut urls: Vec<String> = origin_re()
        .captures_iter(html)
        .map(|c| unescape_html(&c[1]))
        .collect();
    if urls.is_empty() {
        if let Some(arr) = json.get("images").and_then(Value::as_array) {
            for img in arr {
                if let Some(u) = img.get("original").and_then(Value::as_str) {
                    urls.push(u.replace("_base_resized", ""));
                }
            }
        }
    }

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let file_stem = media_url
            .split(['?', '#'])
            .next()
            .unwrap_or(&media_url)
            .rsplit('/')
            .next()
            .and_then(|part| part.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .filter(|stem| !stem.is_empty())
            .unwrap_or_else(|| format!("booth_{id}_{num:02}"));
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "booth".into());
        fields.insert("id".into(), id.to_string());
        fields.insert("title".into(), name.clone());
        fields.insert("name".into(), name.clone());
        fields.insert("user".into(), shop.clone());
        fields.insert(
            "shop".into(),
            serde_json::json!({"name": shop.clone()}).to_string(),
        );
        fields.insert("date".into(), date.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), file_stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/ja/items/{id}")),
        });
    }
    items
}

fn collect_listing_items(root: &str, html: &str, use_json_attr: bool) -> (Vec<String>, Option<String>) {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    if use_json_attr {
        for chunk in html.split(" data-item=\"").skip(1) {
            let Some(raw) = chunk.split('"').next() else {
                continue;
            };
            let decoded = unescape_html(raw);
            if let Ok(val) = serde_json::from_str::<Value>(&decoded) {
                if let Some(u) = val.get("shop_item_url").and_then(Value::as_str) {
                    if seen.insert(u.to_string()) {
                        links.push(u.to_string());
                    }
                }
            }
        }
    }
    if links.is_empty() {
        for caps in card_href_re().captures_iter(html) {
            let u = join_url(root, &unescape_html(&caps[1]));
            if seen.insert(u.clone()) {
                links.push(u);
            }
        }
    }
    let next_rel = between(html, "rel=\"next\" class=\"nav-item\" href=\"", "\"");
    let next = (!next_rel.is_empty()).then(|| join_url(ROOT, &unescape_html(next_rel)));
    (links, next)
}

#[async_trait]
impl Extractor for BoothExtractor {
    fn name(&self) -> &'static str {
        "Booth"
    }

    fn category(&self) -> &'static str {
        "booth"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported booth URL"))?;
        match mode {
            Mode::Item { id } => {
                let page_url = format!("{ROOT}/ja/items/{id}");
                let html = ctx
                    .client
                    .get_text(&page_url, &[("Cookie", COOKIE_HDR)])
                    .await?;
                let csrf = between(&html, "name=\"csrf-token\" content=\"", "\"");
                let json = ctx
                    .client
                    .get_json(
                        &format!("{page_url}.json"),
                        &[
                            ("Cookie", COOKIE_HDR),
                            ("Accept", "application/json"),
                            ("X-CSRF-Token", csrf),
                            ("Referer", &page_url),
                        ],
                    )
                    .await?;
                Ok(Extraction {
                    items: parse_item_json_and_html(&id, &json, &html),
                    queue: Vec::new(),
                })
            }
            Mode::Shop { shop_root } => {
                let cap = queue_cap(ctx);
                let mut cur = format!("{shop_root}/items");
                let mut seen_pages = HashSet::new();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    if !seen_pages.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[("Cookie", COOKIE_HDR)]).await?;
                    let (links, next) = collect_listing_items(&shop_root, &html, true);
                    queue.extend(links);
                    if cap.is_some_and(|cap| queue.len() >= cap) {
                        break;
                    }
                    let Some(next_url) = next else {
                        break;
                    };
                    cur = next_url;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Category { path_and_query } => {
                let cap = queue_cap(ctx);
                let mut cur = join_url(ROOT, &path_and_query);
                let mut seen_pages = HashSet::new();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    if !seen_pages.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[("Cookie", COOKIE_HDR)]).await?;
                    let (links, next) = collect_listing_items(ROOT, &html, false);
                    queue.extend(links);
                    if cap.is_some_and(|cap| queue.len() >= cap) {
                        break;
                    }
                    let Some(next_url) = next else {
                        break;
                    };
                    cur = next_url;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }


    fn directory_format(&self) -> &'static str {
        "{category}/{shop[name]}/{id} {name}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>02} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{filename}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_and_item_parsing() {
        for raw in [
            "https://booth.pm/ja/items/123456",
            "https://alice.booth.pm/items/123456",
            "https://alice.booth.pm/",
            "https://booth.pm/en/browse/3D%20Models",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let item_json = json!({
            "name": "3D Outfit",
            "published_at": "2024-03-01T00:00:00+09:00",
            "shop": { "name": "AliceShop" },
            "images": [{ "original": "https://booth.pximg.net/c/100_base_resized/img.jpg" }]
        });
        let html = r#"<img data-origin="https://booth.pximg.net/full/img1.png">"#;
        let items = parse_item_json_and_html("123456", &item_json, html);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://booth.pximg.net/full/img1.png");
        assert_eq!(items[0].fields["user"], "AliceShop");

        let fallback = parse_item_json_and_html("123456", &item_json, "");
        assert_eq!(fallback[0].url, "https://booth.pximg.net/c/100/img.jpg");
    }
}
