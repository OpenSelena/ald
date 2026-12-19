use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const API_ROOT: &str = "https://sankakuapi.com";

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
}

enum Mode {
    Search { tags: String },
    Post { id: String },
    Pool { id: String },
    Books { tags: String },
}

pub struct SankakuExtractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.to_ascii_lowercase();
    let stripped = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("beta."))
        .or_else(|| host.strip_prefix("black."))
        .or_else(|| host.strip_prefix("white."))
        .unwrap_or(&host);
    match stripped {
        "sankaku.app" | "chan.sankakucomplex.com" | "sankakucomplex.com" => Some(Instance {
            category: "sankaku",
            root: if stripped == "sankaku.app" {
                "https://sankaku.app"
            } else {
                "https://chan.sankakucomplex.com"
            },
        }),
        "idol.sankakucomplex.com" => Some(Instance {
            category: "sankaku",
            root: "https://idol.sankakucomplex.com",
        }),
        "idolcomplex.com" => Some(Instance {
            category: "idolcomplex",
            root: "https://idolcomplex.com",
        }),
        _ => None,
    }
}

fn strip_lang_prefix(segments: Vec<&str>) -> Vec<&str> {
    match segments.first() {
        Some(seg)
            if (seg.len() == 2 && seg.chars().all(|c| c.is_ascii_lowercase()))
                || (seg.len() == 5
                    && (seg.as_bytes()[2] == b'_' || seg.as_bytes()[2] == b'-')
                    && seg[0..2].chars().all(|c| c.is_ascii_lowercase())
                    && seg[3..5].chars().all(|c| c.is_ascii_uppercase())) =>
        {
            segments[1..].to_vec()
        }
        _ => segments,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    resolve(url)?;
    let raw_segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    let segments = strip_lang_prefix(raw_segments);
    let tags_param = || {
        url.query_pairs()
            .find(|(k, _)| k == "tags")
            .map(|(_, v)| v.into_owned())
    };
    match segments.as_slice() {
        [] | ["posts"] | ["post"] => tags_param().map(|tags| Mode::Search { tags }),
        ["posts", id] | ["post", "show", id] | ["posts", "show", id] => {
            Some(Mode::Post { id: (*id).to_string() })
        }
        ["pools", id] | ["pools", "show", id] | ["pool", "show", id] | ["books", id] => {
            Some(Mode::Pool { id: (*id).to_string() })
        }
        ["books"] => tags_param().map(|tags| Mode::Books { tags }),
        _ => None,
    }
}

fn epoch_to_iso(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn headers_for(inst: &Instance) -> Vec<(&'static str, String)> {
    vec![
        ("Accept", "application/vnd.sankaku.api+json;v=2".into()),
        ("Api-Version", "2".into()),
        ("Origin", inst.root.to_string()),
    ]
}

fn header_refs<'a>(headers: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    headers.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

fn https_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        url.to_string()
    }
}

fn parse_post(
    post: &Value,
    inst: &Instance,
    extra: &BTreeMap<String, String>,
) -> Option<MediaItem> {
    let id = match post.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    let raw_url = post
        .get("file_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let url = https_url(raw_url);
    let md5 = post
        .get("md5")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let created = match post.get("created_at") {
        Some(Value::Object(map)) => map
            .get("s")
            .and_then(Value::as_i64)
            .map(epoch_to_iso)
            .unwrap_or_default(),
        Some(Value::Number(n)) => n.as_i64().map(epoch_to_iso).unwrap_or_default(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let tags: Vec<String> = post
        .get("tag_names")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), inst.category.to_string());
    fields.insert("id".into(), id.clone());
    fields.insert("md5".into(), md5.clone());
    fields.insert(
        "filename".into(),
        if md5.is_empty() { id.clone() } else { md5 },
    );
    fields.insert(
        "extension".into(),
        extension_from_url(&url).unwrap_or_else(|| "bin".into()),
    );
    fields.insert("created_at".into(), created.clone());
    fields.insert("date".into(), created);
    fields.insert("tags".into(), tags.join(" "));
    fields.insert("tag_string".into(), tags.join(" "));
    fields.insert(
        "rating".into(),
        post.get("rating").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert(
        "source".into(),
        post.get("source_url")
            .or_else(|| post.get("source"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    fields.insert(
        "width".into(),
        post.get("width")
            .or_else(|| post.get("image_width"))
            .map(|v| v.to_string())
            .unwrap_or_default(),
    );
    fields.insert(
        "height".into(),
        post.get("height")
            .or_else(|| post.get("image_height"))
            .map(|v| v.to_string())
            .unwrap_or_default(),
    );
    for (key, value) in extra {
        fields.insert(key.clone(), value.clone());
    }

    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{}/posts/{id}", inst.root)),
    })
}

fn extract_books_queue(data: &Value, root: &str) -> (Vec<String>, Option<String>) {
    let mut urls = Vec::new();
    let arr = match data {
        Value::Array(list) => list.as_slice(),
        Value::Object(map) => map
            .get("data")
            .and_then(Value::as_array)
            .map(|v| v.as_slice())
            .unwrap_or(&[]),
        _ => &[],
    };
    for pool in arr {
        if let Some(id) = pool.get("id").and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        }) {
            if !id.is_empty() {
                urls.push(format!("{root}/books/{id}"));
            }
        }
    }
    let next = data
        .get("meta")
        .and_then(|m| m.get("next"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (urls, next)
}

#[async_trait]
impl Extractor for SankakuExtractor {
    fn name(&self) -> &'static str {
        "Sankaku / IdolComplex"
    }

    fn category(&self) -> &'static str {
        "sankaku"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_sankaku_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_sankaku_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{md5}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

async fn extract_sankaku_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported sankaku host"))?;
    let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported sankaku URL"))?;
    let owned_headers = headers_for(&inst);
    let headers = header_refs(&owned_headers);
    let header_slice: &[(&str, &str)] = &headers;
    let mut items = Vec::new();
    let mut queue = Vec::new();

    match mode {
        Mode::Post { id } => {
            let tag_arg = if id.len() == 32 {
                format!("md5:{id}")
            } else {
                format!("id_range:{id}")
            };
            let query = Serializer::new(String::new())
                .append_pair("lang", "en")
                .append_pair("page", "1")
                .append_pair("limit", "1")
                .append_pair("tags", &tag_arg)
                .finish();
            let data = ctx
                .client
                .get_json(&format!("{API_ROOT}/v2/posts?{query}"), header_slice)
                .await?;
            let posts: Vec<Value> = match &data {
                Value::Array(list) => list.clone(),
                Value::Object(map) => map
                    .get("data")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            let mut extra = BTreeMap::new();
            extra.insert("_archive_format".into(), "{id}".into());
            for post in &posts {
                if let Some(item) = parse_post(post, &inst, &extra) {
                    items.push(item);
                }
            }
        }
        Mode::Pool { id } => {
            let data = ctx
                .client
                .get_json(&format!("{API_ROOT}/pools/{id}?lang=en"), header_slice)
                .await?;
            let pool = data.get("pool").unwrap_or(&data);
            let mut extra = BTreeMap::new();
            let pool_name = pool
                .get("name_en")
                .or_else(|| pool.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            extra.insert(
                "pool".into(),
                serde_json::json!({"id": id, "name_en": pool_name.clone()}).to_string(),
            );
            extra.insert("pool_name".into(), pool_name);
            extra.insert("_directory_format".into(), "{category}/pool/{pool[id]} {pool[name_en]}".into());
            extra.insert("_archive_format".into(), "p_{pool[id]}_{id}".into());
            if let Some(posts) = pool.get("posts").and_then(Value::as_array) {
                for (index, post) in posts.iter().enumerate() {
                    let mut item_extra = extra.clone();
                    item_extra.insert("num".into(), (index + 1).to_string());
                    if let Some(item) = parse_post(post, &inst, &item_extra) {
                        if let Some(sender) = tx {
                            if sender.send(item).is_err() {
                                break;
                            }
                        } else {
                            items.push(item);
                        }
                    }
                }
            }
        }
        Mode::Search { tags } => {
            let mut extra = BTreeMap::new();
            extra.insert("search_tags".into(), tags.clone());
            extra.insert("_directory_format".into(), "{category}/{search_tags}".into());
            extra.insert("_archive_format".into(), "t_{search_tags}_{id}".into());
            let mut page = 1u64;
            loop {
                let query = Serializer::new(String::new())
                    .append_pair("lang", "en")
                    .append_pair("tags", &tags)
                    .append_pair("page", &page.to_string())
                    .append_pair("limit", "100")
                    .finish();
                let data = ctx
                    .client
                    .get_json(&format!("{API_ROOT}/v2/posts?{query}"), header_slice)
                    .await?;
                let posts: Vec<Value> = match &data {
                    Value::Array(list) => list.clone(),
                    Value::Object(map) => map
                        .get("data")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                if posts.is_empty() {
                    break;
                }
                let count = posts.len();
                let mut closed = false;
                for post in &posts {
                    if let Some(item) = parse_post(post, &inst, &extra) {
                        if let Some(sender) = tx {
                            if sender.send(item).is_err() {
                                closed = true;
                                break;
                            }
                        } else {
                            items.push(item);
                        }
                    }
                }
                if closed || count < 100 || page >= 100_000 {
                    break;
                }
                page += 1;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        Mode::Books { tags } => {
            let mut next_cursor: Option<String> = None;
            for _ in 0..10_000 {
                let query = {
                    let mut ser = Serializer::new(String::new());
                    ser.append_pair("lang", "en")
                        .append_pair("tags", &tags)
                        .append_pair("pool_type", "0")
                        .append_pair("limit", "100");
                    if let Some(ref next) = next_cursor {
                        ser.append_pair("next", next);
                    }
                    ser.finish()
                };
                let data = ctx
                    .client
                    .get_json(&format!("{API_ROOT}/v2/pools/keyset?{query}"), header_slice)
                    .await?;
                let (urls, next) = extract_books_queue(&data, inst.root);
                if urls.is_empty() {
                    break;
                }
                queue.extend(urls);
                let Some(cursor) = next else {
                    break;
                };
                next_cursor = Some(cursor);
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }
    Ok(Extraction { items, queue })
}

const NEWS_ROOT: &str = "https://news.sankakucomplex.com";

enum NewsMode {
    Article { path: String },
    Tag { path: String },
}

pub struct SankakucomplexExtractor;

fn parse_news_mode(url: &Url) -> Option<NewsMode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "news.sankakucomplex.com" && host != "www.sankakucomplex.com" {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        [y, m, d, slug, ..]
            if y.len() == 4
                && y.chars().all(|c| c.is_ascii_digit())
                && m.len() == 2
                && m.chars().all(|c| c.is_ascii_digit())
                && d.len() == 2
                && d.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(NewsMode::Article {
                path: format!("{y}/{m}/{d}/{slug}"),
            })
        }
        ["tag" | "category" | "author", name, ..] if !name.is_empty() => Some(NewsMode::Tag {
            path: format!("{}/{name}", segments[0]),
        }),
        _ => None,
    }
}

#[async_trait]
impl Extractor for SankakucomplexExtractor {
    fn name(&self) -> &'static str {
        "Sankaku Complex News"
    }

    fn category(&self) -> &'static str {
        "sankakucomplex"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_news_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_news_mode(&url)
            .ok_or_else(|| anyhow::anyhow!("unsupported sankakucomplex URL"))?;
        match mode {
            NewsMode::Article { path } => {
                let page_url = format!("{NEWS_ROOT}/{path}/?pg=X");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let title = unescape_html(between(&html, "property=\"og:title\" content=\"", "\""));
                let desc = unescape_html(between(&html, "property=\"og:description\" content=\"", "\""));
                let date = between(&html, "property=\"article:published_time\" content=\"", "\"").to_string();
                let content = between(&html, "<div class=\"entry-content\">", "</article>");
                let scope = if content.is_empty() { &html } else { content };

                let thumb_re = regex::Regex::new(r"-\d+x\d+\.").unwrap();
                let mut urls = Vec::new();
                let mut seen = std::collections::HashSet::new();
                let mut rest = scope;
                while let Some(pos) = rest.find("data-lazy-src=\"") {
                    let after = &rest[pos + "data-lazy-src=\"".len()..];
                    let Some(end) = after.find('"') else { break };
                    let orig = thumb_re.replace(&after[..end], ".").into_owned();
                    let full = join_url(NEWS_ROOT, &orig);
                    if seen.insert(full.clone()) {
                        urls.push(full);
                    }
                    rest = &after[end..];
                }
                if ctx
                    .config
                    .extractor_value("sankakucomplex", "videos")
                    .and_then(Value::as_bool)
                    .unwrap_or(true)
                {
                    let vid_re = regex::Regex::new(r#"<source\s[^>]*src=["']([^"']+)["']"#).unwrap();
                    for cap in vid_re.captures_iter(scope) {
                        let full = join_url(NEWS_ROOT, &cap[1]);
                        if seen.insert(full.clone()) {
                            urls.push(full);
                        }
                    }
                }
                let count = urls.len();
                let mut items = Vec::with_capacity(count);
                for (idx, media_url) in urls.into_iter().enumerate() {
                    let stem = media_url
                        .split('?')
                        .next()
                        .unwrap_or(&media_url)
                        .rsplit('/')
                        .next()
                        .and_then(|s| s.rsplit_once('.'))
                        .map(|(s, _)| s.to_string())
                        .unwrap_or_else(|| format!("article_{}", idx + 1));
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "sankakucomplex".into());
                    fields.insert("id".into(), format!("{path}_{}", idx + 1));
                    fields.insert("title".into(), title.clone());
                    fields.insert("description".into(), desc.clone());
                    fields.insert("date".into(), date.clone());
                    fields.insert("num".into(), (idx + 1).to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("filename".into(), stem);
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
                    );
                    items.push(MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(page_url.clone()),
                    });
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            NewsMode::Tag { path } => {
                let mut queue = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for pnum in 1..=100u32 {
                    let page_url = format!("{NEWS_ROOT}/{path}/page/{pnum}/");
                    let (status, html) = ctx.client.get_text_status(&page_url, &[]).await?;
                    if status >= 400 {
                        break;
                    }
                    let mut fresh = 0usize;
                    let mut rest = html.as_str();
                    while let Some(pos) = rest.find("data-direct=\"") {
                        let after = &rest[pos + "data-direct=\"".len()..];
                        let Some(end) = after.find('"') else { break };
                        let link = after[..end].to_string();
                        if !link.is_empty() && seen.insert(link.clone()) {
                            queue.push(link);
                            fresh += 1;
                        }
                        rest = &after[end..];
                    }
                    if fresh == 0 {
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
        "{category}/{date:%Y-%m-%d} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{date:%Y%m%d}_{filename}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://chan.sankakucomplex.com/posts?tags=wolf").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://sankaku.app/en/post/show/abc123").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://sankaku.app/?tags=canine").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://idolcomplex.com/post/show/12345").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://chan.sankakucomplex.com/pools/42").unwrap()),
            Some(Mode::Pool { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://sankaku.app/books?tags=wolf").unwrap()),
            Some(Mode::Books { tags }) if tags == "wolf"
        ));
        let (book_urls, next) = extract_books_queue(
            &json!({
                "data": [{"id": "b1"}, {"id": 42}],
                "meta": {"next": "cur2"}
            }),
            "https://sankaku.app",
        );
        assert_eq!(
            book_urls,
            vec!["https://sankaku.app/books/b1", "https://sankaku.app/books/42"]
        );
        assert_eq!(next.as_deref(), Some("cur2"));
        assert!(parse_mode(&Url::parse("https://example.org/posts?tags=x").unwrap()).is_none());
        assert!(parse_news_mode(&Url::parse("https://news.sankakucomplex.com/2026/01/02/demo-article/").unwrap()).is_some());
        assert!(parse_news_mode(&Url::parse("https://news.sankakucomplex.com/tag/anime/").unwrap()).is_some());
    }

    #[test]
    fn parses_v2_posts() {
        let inst = Instance { category: "sankaku", root: "https://chan.sankakucomplex.com" };
        let post = json!({
            "id": "98765",
            "file_url": "http://cs.sankakucomplex.com/data/ab/cd/file.jpg",
            "md5": "aabbcc",
            "created_at": {"s": 0},
            "tag_names": ["wolf", "canine"],
            "rating": "q",
            "width": 800,
            "height": 600
        });
        let extra = BTreeMap::new();
        let item = parse_post(&post, &inst, &extra).unwrap();
        assert_eq!(item.url, "https://cs.sankakucomplex.com/data/ab/cd/file.jpg");
        assert_eq!(item.fields.get("date").map(String::as_str), Some("1970-01-01T00:00:00Z"));
        assert_eq!(item.fields.get("tags").map(String::as_str), Some("wolf canine"));
    }
}
