use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.pornpics.com";

pub struct PornpicsExtractor;

enum Mode {
    Gallery { full_id: String, gallery_id: String },
    Tag { tag: String },
    Search { query: String },
    Listing { listing: String },
    Category { category: String },
}

fn gallery_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/\w\w)?/galleries/((?:[^/?#]+-)?(\d+))").unwrap())
}

fn tag_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/\w\w)?/tags/([^/?#]+)").unwrap())
}

fn search_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/\w\w)?/(?:pornstars|channels)/([^/&#]+)").unwrap())
}

fn root_or_lang_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/\w\w)?/?$").unwrap())
}

fn listing_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:/\w\w)?/(popular|recent|rating|likes|views|comments)/?$").unwrap()
    })
}

fn category_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:/\w\w)?/([^/?#]+)/?$").unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("pornpics.com") | Some("www.pornpics.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if let Some(caps) = gallery_path_re().captures(path) {
        return Some(Mode::Gallery {
            full_id: caps[1].to_string(),
            gallery_id: caps[2].to_string(),
        });
    }
    if let Some(caps) = tag_path_re().captures(path) {
        return Some(Mode::Tag {
            tag: caps[1].to_string(),
        });
    }
    if root_or_lang_re().is_match(path) {
        if let Some((_, q)) = url.query_pairs().find(|(k, _)| k == "q") {
            let cleaned = q.replace('-', " ");
            if !cleaned.is_empty() {
                return Some(Mode::Search { query: cleaned });
            }
        }
    }
    if let Some(caps) = search_path_re().captures(path) {
        let decoded = percent_decode_str(&caps[1]).decode_utf8_lossy();
        return Some(Mode::Search {
            query: decoded.replace('-', " "),
        });
    }
    if let Some(caps) = listing_path_re().captures(path) {
        return Some(Mode::Listing {
            listing: caps[1].to_string(),
        });
    }
    if let Some(caps) = category_path_re().captures(path) {
        let cat = &caps[1];
        if !matches!(
            cat,
            "galleries" | "tags" | "pornstars" | "channels" | "search"
        ) {
            return Some(Mode::Category {
                category: cat.to_string(),
            });
        }
    }
    None
}

struct Cursor<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let rest = &self.text[self.pos..];
        let Some(rel_start) = rest.find(begin) else {
            return "";
        };
        let after_begin_idx = self.pos + rel_start + begin.len();
        let after_begin = &self.text[after_begin_idx..];
        let Some(rel_end) = after_begin.find(end) else {
            return "";
        };
        self.pos = after_begin_idx + rel_end + end.len();
        &after_begin[..rel_end]
    }
}

fn extract_all_between<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    if begin.is_empty() || end.is_empty() {
        return Vec::new();
    }
    let mut results = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after_begin = &text[pos + begin.len()..];
        let Some(stop) = after_begin.find(end) else {
            break;
        };
        results.push(&after_begin[..stop]);
        text = &after_begin[stop + end.len()..];
    }
    results
}

fn split_html(html: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            let text_part = unescape_html(rest[..lt].trim());
            let trimmed = text_part.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            let after_lt = &rest[lt + 1..];
            if let Some(gt) = after_lt.find('>') {
                rest = &after_lt[gt + 1..];
            } else {
                break;
            }
        } else {
            let text_part = unescape_html(rest.trim());
            let trimmed = text_part.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            break;
        }
    }
    parts
}

fn parse_gallery_html(
    full_id: &str,
    gallery_id: &str,
    html: &str,
    page_reverse: bool,
) -> Vec<MediaItem> {
    let page_url = format!("{ROOT}/galleries/{full_id}/");
    let mut cur = Cursor::new(html);
    let slug = cur
        .extr("/galleries/", "/")
        .rsplit_once('-')
        .map_or("", |(s, _)| s)
        .to_string();
    let title = unescape_html(cur.extr("<h1>", "<").trim());
    let channel = split_html(cur.extr(">Channel:&nbsp;", "</div>")).join(", ");
    let models = split_html(cur.extr(">Models:", "<span class=\"suggest")).join(", ");
    let categories = split_html(cur.extr(">Categories:", "<span class=\"suggest")).join(", ");
    let tags = split_html(cur.extr(">Tags List:", " </div>")).join(", ");
    let views = cur
        .extr(">Views:", "<")
        .replace(',', "")
        .trim()
        .parse::<u64>()
        .map_or_else(|_| "0".to_string(), |n| n.to_string());

    let urls: Vec<String> = extract_all_between(html, "class='rel-link' href='", "'")
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(|raw| join_url(ROOT, raw))
        .collect();

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = if page_reverse { count - idx } else { idx + 1 };
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "pornpics".into());
        fields.insert("gallery_id".into(), gallery_id.to_string());
        fields.insert("id".into(), format!("{gallery_id}_{num}"));
        fields.insert("slug".into(), slug.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("channel".into(), channel.clone());
        fields.insert("models".into(), models.clone());
        fields.insert("categories".into(), categories.clone());
        fields.insert("tags".into(), tags.clone());
        fields.insert("views".into(), views.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("pornpics_{gallery_id}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.clone()),
        });
    }
    items
}

fn build_pagination_url(base_url: &str, search_query: Option<&str>, offset: usize) -> String {
    let mut ser = Serializer::new(String::new());
    if let Some(q) = search_query {
        ser.append_pair("q", q);
        ser.append_pair("lang", "en");
    }
    ser.append_pair("offset", &offset.to_string());
    ser.append_pair("limit", "20");
    format!("{base_url}?{}", ser.finish())
}

fn parse_galleries_json(data: &Value) -> Vec<String> {
    data.as_array().map_or_else(Vec::new, |arr| {
        arr.iter()
            .filter_map(|item| item.get("g_url").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(|raw| join_url(ROOT, raw))
            .collect()
    })
}

async fn paginate_galleries(
    ctx: &Ctx<'_>,
    url: &str,
    search_query: Option<&str>,
) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut queue = Vec::new();
    let mut offset = if search_query.is_some() { 0usize } else { 20usize };

    if search_query.is_none() {
        let html = ctx.client.get_text(url, &[]).await?;
        for raw in extract_all_between(&html, "class=\"rel-link\" href=\"", "\"") {
            if !raw.is_empty() {
                let u = join_url(ROOT, raw);
                if seen.insert(u.clone()) {
                    queue.push(u);
                }
            }
        }
    }

    let step = 10usize;
    for _ in 0..1000 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let referer = if offset == 0 {
            format!("{ROOT}/")
        } else {
            url.to_string()
        };
        let req_url = build_pagination_url(url, search_query, offset);
        let data = ctx
            .client
            .get_json(
                &req_url,
                &[
                    ("Accept", "application/json, text/javascript, */*; q=0.01"),
                    ("Referer", referer.as_str()),
                    ("X-Requested-With", "XMLHttpRequest"),
                ],
            )
            .await?;

        let batch = parse_galleries_json(&data);
        let batch_len = batch.len();
        let mut any_new = false;
        for u in batch {
            if seen.insert(u.clone()) {
                queue.push(u);
                any_new = true;
            }
        }
        if batch_len < step || !any_new {
            break;
        }
        offset += step;
    }

    Ok(queue)
}

#[async_trait]
impl Extractor for PornpicsExtractor {
    fn name(&self) -> &'static str {
        "PornPics"
    }

    fn category(&self) -> &'static str {
        "pornpics"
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
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported pornpics URL: {url}"))?;
        match mode {
            Mode::Gallery {
                full_id,
                gallery_id,
            } => {
                let page_url = format!("{ROOT}/galleries/{full_id}/");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let page_reverse = ctx
                    .config
                    .extractor_value("pornpics", "page-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(Extraction {
                    items: parse_gallery_html(&full_id, &gallery_id, &html, page_reverse),
                    queue: Vec::new(),
                })
            }
            Mode::Tag { tag } => {
                let page_url = format!("{ROOT}/tags/{tag}/");
                let queue = paginate_galleries(ctx, &page_url, None).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { query } => {
                let search_url = format!("{ROOT}/search/srch.php");
                let queue = paginate_galleries(ctx, &search_url, Some(&query)).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Listing { listing } => {
                let page_url = format!("{ROOT}/{listing}/");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let mut seen = HashSet::new();
                let mut queue = Vec::new();
                for raw in extract_all_between(&html, "class='rel-link' href='", "'") {
                    if !raw.is_empty() {
                        let u = join_url(ROOT, raw);
                        if seen.insert(u.clone()) {
                            queue.push(u);
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Category { category } => {
                let page_url = format!("{ROOT}/{category}/");
                let queue = paginate_galleries(ctx, &page_url, None).await?;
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
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornpics.com/galleries/TITLE-12345/").unwrap()),
            Some(Mode::Gallery { full_id, gallery_id }) if full_id == "TITLE-12345" && gallery_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornpics.com/de/tags/blonde/").unwrap()),
            Some(Mode::Tag { tag }) if tag == "blonde"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornpics.com/?q=red-head").unwrap()),
            Some(Mode::Search { query }) if query == "red head"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornpics.com/pornstars/jane-doe").unwrap()),
            Some(Mode::Search { query }) if query == "jane doe"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornpics.com/popular/").unwrap()),
            Some(Mode::Listing { listing }) if listing == "popular"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornpics.com/ass/").unwrap()),
            Some(Mode::Category { category }) if category == "ass"
        ));
    }

    #[test]
    fn parses_gallery_and_json() {
        let html = r#"
            <link rel="canonical" href="https://www.pornpics.com/galleries/demo-title-12345/">
            <h1>Demo &amp; Title</h1>
            <div>Channel:&nbsp;<a>Studio X</a></div>
            <div>Models:<a>Model A</a><a>Model B</a><span class="suggest"></span></div>
            <div>Categories:<a>Cat 1</a><span class="suggest"></span></div>
            <div>Tags List:<a>tag1</a><a>tag2</a> </div>
            <div>Views: 12,345<</div>
            <a class='rel-link' href='https://cdni.pornpics.com/1.jpg'></a>
            <a class='rel-link' href='https://cdni.pornpics.com/2.webp'></a>
        "#;
        let items = parse_gallery_html("demo-title-12345", "12345", html, false);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["slug"], "demo-title");
        assert_eq!(items[0].fields["title"], "Demo & Title");
        assert_eq!(items[0].fields["channel"], "Studio X");
        assert_eq!(items[0].fields["models"], "Model A, Model B");
        assert_eq!(items[0].fields["categories"], "Cat 1");
        assert_eq!(items[0].fields["tags"], "tag1, tag2");
        assert_eq!(items[0].fields["views"], "12345");
        assert_eq!(items[1].fields["extension"], "webp");

        let json = json!([
            {"g_url": "/galleries/a-1/"},
            {"g_url": "https://www.pornpics.com/galleries/b-2/"}
        ]);
        assert_eq!(
            parse_galleries_json(&json),
            vec![
                "https://www.pornpics.com/galleries/a-1/",
                "https://www.pornpics.com/galleries/b-2/"
            ]
        );
    }
}
