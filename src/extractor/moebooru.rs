use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const PER_PAGE: &str = "100";

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
    hosts: &'static [&'static str],
}

const INSTANCES: &[Instance] = &[
    Instance { category: "yandere", root: "https://yande.re", hosts: &["yande.re"] },
    Instance { category: "konachan", root: "https://konachan.com", hosts: &["konachan.com", "konachan.net"] },
    Instance { category: "sakugabooru", root: "https://www.sakugabooru.com", hosts: &["sakugabooru.com", "www.sakugabooru.com"] },
    Instance { category: "lolibooru", root: "https://lolibooru.moe", hosts: &["lolibooru.moe"] },
];

enum Mode {
    TagSearch { tags: String },
    Post(String),
    Pool(String),
    Popular { scale: String, query: String },
}

pub struct MoebooruExtractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.to_ascii_lowercase();
    INSTANCES
        .iter()
        .find(|inst| inst.hosts.contains(&host.as_str()))
        .copied()
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    resolve(url)?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["post"] => {
            let tags = url
                .query_pairs()
                .find(|(k, _)| k == "tags")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            Some(Mode::TagSearch { tags })
        }
        ["post", "show", id] if is_digits(id) => Some(Mode::Post((*id).to_string())),
        ["post", seg]
            if matches!(
                *seg,
                "popular_by_day" | "popular_by_week" | "popular_by_month" | "popular_recent"
            ) =>
        {
            Some(Mode::Popular {
                scale: (*seg).to_string(),
                query: url.query().unwrap_or("").to_string(),
            })
        }
        ["pool", "show", id] if is_digits(id) => Some(Mode::Pool((*id).to_string())),
        _ => None,
    }
}

fn endpoint(root: &str, tags: &str, page: u64) -> String {
    let query = Serializer::new(String::new())
        .append_pair("tags", tags)
        .append_pair("page", &page.to_string())
        .append_pair("limit", PER_PAGE)
        .finish();
    format!("{root}/post.json?{query}")
}

fn popular_endpoint_url(root: &str, scale: &str, query: &str) -> String {
    if query.is_empty() {
        format!("{root}/post/{scale}.json")
    } else {
        format!("{root}/post/{scale}.json?{query}")
    }
}

/// Convert epoch seconds to an ISO timestamp (UTC).
fn epoch_to_iso(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // civil from days (Hinnant)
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

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn popular_date(query: &str, scale: &str) -> String {
    let params: std::collections::HashMap<String, String> =
        url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
    let (y, mo, d) = if let Some(year) = params.get("year") {
        (
            year.parse::<i64>().unwrap_or(1970),
            params.get("month").and_then(|v| v.parse().ok()).unwrap_or(1),
            params.get("day").and_then(|v| v.parse().ok()).unwrap_or(1),
        )
    } else {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|t| t.as_secs() as i64)
            .unwrap_or(0);
        let iso = epoch_to_iso(secs);
        (
            iso.get(0..4).and_then(|v| v.parse().ok()).unwrap_or(1970),
            iso.get(5..7).and_then(|v| v.parse().ok()).unwrap_or(1),
            iso.get(8..10).and_then(|v| v.parse().ok()).unwrap_or(1),
        )
    };
    if scale == "week" {
        let days = days_from_civil(y, mo, d);
        // 1970-01-01 (day 0) was a Thursday; weekday with Monday=0:
        let weekday = (days + 3).rem_euclid(7);
        let monday_secs = (days - weekday) * 86400;
        return epoch_to_iso(monday_secs)[..10].to_string();
    }
    let full = format!("{y:04}-{mo:02}-{d:02}");
    if scale == "month" {
        full[..7].to_string()
    } else {
        full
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
    let file_url = post
        .get("file_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let md5 = post
        .get("md5")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let sha1 = post
        .get("sha1")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let extension = extension_from_url(file_url)
        .unwrap_or_else(|| post.get("extension").and_then(Value::as_str).unwrap_or("bin").to_string());
    let filename = if !md5.is_empty() {
        md5.clone()
    } else if !sha1.is_empty() {
        sha1.clone()
    } else {
        id.clone()
    };

    let created = match post.get("created_at") {
        Some(Value::Number(n)) => n
            .as_i64()
            .map(epoch_to_iso)
            .unwrap_or_else(|| n.to_string()),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };

    let mut tags: Vec<String> = Vec::new();
    match post.get("tags") {
        Some(Value::String(s)) => tags = s.split_whitespace().map(str::to_string).collect(),
        Some(Value::Array(list)) => {
            for tag in list {
                if let Some(tag) = tag.as_str() {
                    tags.push(tag.to_string());
                }
            }
        }
        _ => {}
    }

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), inst.category.to_string());
    fields.insert("id".into(), id.clone());
    fields.insert("md5".into(), md5);
    fields.insert("sha1".into(), sha1);
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), extension);
    fields.insert("created_at".into(), created.clone());
    fields.insert("date".into(), created);
    fields.insert("tags".into(), tags.join(" "));
    fields.insert(
        "rating".into(),
        post.get("rating").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert(
        "width".into(),
        post.get("width").map(|v| v.to_string()).unwrap_or_default(),
    );
    fields.insert(
        "height".into(),
        post.get("height").map(|v| v.to_string()).unwrap_or_default(),
    );
    fields.insert(
        "source".into(),
        post.get("source").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    for (key, value) in extra {
        fields.insert(key.clone(), value.clone());
    }

    Some(MediaItem {
        url: file_url.to_string(),
        fields,
        referer: Some(format!("{}/post/show/{id}", inst.root)),
    })
}

#[async_trait]
impl Extractor for MoebooruExtractor {
    fn name(&self) -> &'static str {
        "Moebooru sites (Yande.re, Konachan, Sakugabooru, Lolibooru)"
    }

    fn category(&self) -> &'static str {
        "moebooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_moebooru_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_moebooru_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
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

async fn extract_moebooru_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported moebooru host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported moebooru URL"))?;
        let headers = [("Accept", "application/json")];
        let mut items = Vec::new();

        if let Mode::Popular { scale, query } = mode {
            let short_scale = scale
                .strip_prefix("popular_")
                .unwrap_or(&scale)
                .strip_prefix("by_")
                .unwrap_or_else(|| scale.strip_prefix("popular_").unwrap_or(&scale))
                .to_string();
            let mut extra = BTreeMap::new();
            extra.insert("scale".into(), short_scale.clone());
            extra.insert("date".into(), popular_date(&query, &short_scale));
            extra.insert("search_tags".into(), format!("popular/{short_scale}"));
            extra.insert("_directory_format".into(), "{category}/popular/{scale}/{date}".into());
            extra.insert("_archive_format".into(), "P_{scale[0]}_{date}_{id}".into());
            let data = ctx
                .client
                .get_json(&popular_endpoint_url(inst.root, &scale, &query), &headers)
                .await?;
            if let Value::Array(posts) = data {
                for post in &posts {
                    if let Some(item) = parse_post(post, &inst, &extra) {
                        items.push(item);
                    }
                }
            }
            return Ok(Extraction { items, queue: Vec::new() });
        }

        let (tags, search_tags, single, extra) = match mode {
            Mode::Post(id) => {
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), String::new());
                extra.insert("_archive_format".into(), "{id}".into());
                (format!("id:{id}"), String::new(), true, extra)
            }
            Mode::TagSearch { tags } => {
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), tags.clone());
                extra.insert("_directory_format".into(), "{category}/{search_tags}".into());
                extra.insert("_archive_format".into(), "t_{search_tags}_{id}".into());
                (tags.clone(), tags, false, extra)
            }
            Mode::Pool(pool_id) => {
                let mut extra = BTreeMap::new();
                extra.insert("pool_id".into(), pool_id.clone());
                extra.insert("pool".into(), pool_id.clone());
                extra.insert("_directory_format".into(), "{category}/pool/{pool}".into());
                extra.insert("_archive_format".into(), "p_{pool}_{id}".into());
                extra.insert("search_tags".into(), format!("pool/{pool_id}"));
                // best-effort pool metadata
                if let Ok(data) = ctx
                    .client
                    .get_json(
                        &format!("{}/pool/show/{pool_id}.json", inst.root),
                        &headers,
                    )
                    .await
                {
                    let pool = data.get("pool").unwrap_or(&data);
                    if let Some(name) = pool.get("name").and_then(Value::as_str) {
                        extra.insert("pool_name".into(), name.replace('_', " "));
                    }
                }
                (format!("pool:{pool_id}"), extra.get("search_tags").cloned().unwrap_or_default(), false, extra)
            }
            Mode::Popular { .. } => unreachable!(),
        };
        let _ = search_tags;

        let mut page = 1u64;
        let mut produced = 0usize;
        loop {
            let data = match ctx
                .client
                .get_json(&endpoint(inst.root, &tags, page), &headers)
                .await
            {
                Ok(data) => data,
                Err(err) if tx.is_some() && produced > 0 => {
                    eprintln!(
                        "[{}] {tags}: page {page} failed ({err:#}), keeping {produced} emitted items",
                        inst.category
                    );
                    break;
                }
                Err(err) => return Err(err),
            };
            let posts: Vec<Value> = match &data {
                Value::Array(list) => list.clone(),
                _ => Vec::new(),
            };
            if posts.is_empty() {
                break;
            }
            let count = posts.len();
            let mut batch = Vec::new();
            for post in &posts {
                if let Some(item) = parse_post(post, &inst, &extra) {
                    batch.push(item);
                }
            }
            if tx.is_some() {
                let sent = batch.len();
                produced += sent;
                eprintln!(
                    "[{}] {tags}: fetched page {page} (+{sent} items, {produced} total)",
                    inst.category
                );
                if let Some(sender) = tx {
                    for item in batch {
                        if sender.send(item).is_err() {
                            return Ok(Extraction { items: Vec::new(), queue: Vec::new() });
                        }
                    }
                }
            } else {
                items.extend(batch);
            }
            if single || count < 100 || page >= 100_000 {
                break;
            }
            page += 1;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(Extraction { items, queue: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_posts() {
        let inst = INSTANCES[0];
        let post = json!({
            "id": 5,
            "file_url": "https://files.example/abc.jpg",
            "md5": "ff00",
            "tags": "wolf canine",
            "created_at": 0,
            "rating": "q",
            "width": 10,
            "height": 20
        });
        let extra = BTreeMap::new();
        let item = parse_post(&post, &inst, &extra).unwrap();
        assert_eq!(item.fields.get("category").map(String::as_str), Some("yandere"));
        assert_eq!(item.fields.get("date").map(String::as_str), Some("1970-01-01T00:00:00Z"));
        assert_eq!(item.fields.get("tags").map(String::as_str), Some("wolf canine"));

        let post2 = json!({
            "id": 6,
            "file_url": "https://files.example/def.png",
            "tags": ["a", "b"],
            "created_at": "2026-12-16T00:00:00Z"
        });
        let item2 = parse_post(&post2, &inst, &extra).unwrap();
        assert_eq!(item2.fields.get("filename").map(String::as_str), Some("6"));
        assert_eq!(item2.fields.get("tags").map(String::as_str), Some("a b"));
    }

    #[test]
    fn matches_urls() {
        assert!(parse_mode(&Url::parse("https://yande.re/post?tags=wolf").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://konachan.net/post/show/1").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://yande.re/pool/show/3").unwrap()).is_some());
        assert!(matches!(
            parse_mode(&Url::parse("https://yande.re/post/popular_by_month?year=2026&month=12").unwrap()),
            Some(Mode::Popular { scale, query }) if scale == "popular_by_month" && query == "year=2026&month=12"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://konachan.com/post/popular_recent").unwrap()),
            Some(Mode::Popular { scale, .. }) if scale == "popular_recent"
        ));
        assert_eq!(
            popular_endpoint_url("https://yande.re", "popular_by_day", "year=2026"),
            "https://yande.re/post/popular_by_day.json?year=2026"
        );
        assert!(parse_mode(&Url::parse("https://example.org/post?tags=x").unwrap()).is_none());
    }

    #[test]
    fn epoch_conversion() {
        assert_eq!(epoch_to_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(epoch_to_iso(86400), "1970-01-02T00:00:00Z");
        assert_eq!(epoch_to_iso(951782400), "2000-02-29T00:00:00Z");
    }
}
