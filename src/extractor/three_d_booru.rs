use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://behoimi.org";
const PER_PAGE: &str = "100";

#[derive(Debug, Clone)]
enum Mode {
    TagSearch { tags: String },
    Post(String),
    Pool(String),
    Popular { scale: String, params: Vec<(String, String)> },
}

pub struct ThreeDBooruExtractor;

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn query_value(url: &Url, key: &str) -> String {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "behoimi.org" && host != "www.behoimi.org" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["post"] | ["post", "index"] => Some(Mode::TagSearch {
            tags: query_value(url, "tags"),
        }),
        ["post", "show", id] if is_digits(id) => Some(Mode::Post((*id).to_string())),
        ["pool", "show", id] if is_digits(id) => Some(Mode::Pool((*id).to_string())),
        ["post", scale_segment] if scale_segment.starts_with("popular_") => {
            let scale = &scale_segment["popular_".len()..];
            if matches!(scale, "by_day" | "by_week" | "by_month" | "recent") {
                Some(Mode::Popular {
                    scale: scale.to_string(),
                    params: url
                        .query_pairs()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect(),
                })
            } else {
                None
            }
        }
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

fn parse_post(post: &Value, extra: &BTreeMap<String, String>) -> Option<MediaItem> {
    let id = match post.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    let file_url = post.get("file_url")?.as_str()?.to_string();
    if file_url.is_empty() {
        return None;
    }
    let md5 = post.get("md5").and_then(Value::as_str).unwrap_or("").to_string();
    let sha1 = post.get("sha1").and_then(Value::as_str).unwrap_or("").to_string();
    let extension = extension_from_url(&file_url).unwrap_or_else(|| {
        post.get("extension")
            .and_then(Value::as_str)
            .unwrap_or("bin")
            .to_string()
    });
    let filename = if !md5.is_empty() {
        md5.clone()
    } else if !sha1.is_empty() {
        sha1.clone()
    } else {
        id.clone()
    };
    let created = match post.get("created_at") {
        Some(Value::Number(n)) => n.as_i64().map(epoch_to_iso).unwrap_or_else(|| n.to_string()),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let tags = match post.get("tags") {
        Some(Value::String(s)) => s.split_whitespace().map(str::to_string).collect::<Vec<_>>(),
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "3dbooru".into());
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
        "score".into(),
        post.get("score").map(|v| v.to_string()).unwrap_or_default(),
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
        url: file_url,
        fields,
        referer: Some(format!("{ROOT}/post/show/{id}")),
    })
}

fn index_endpoint(tags: &str, page: u64) -> String {
    let query = Serializer::new(String::new())
        .append_pair("tags", tags)
        .append_pair("page", &page.to_string())
        .append_pair("limit", PER_PAGE)
        .finish();
    format!("{ROOT}/post/index.json?{query}")
}

fn popular_endpoint(scale: &str, params: &[(String, String)]) -> String {
    let mut url = format!("{ROOT}/post/popular_{scale}.json");
    if !params.is_empty() {
        let mut serializer = Serializer::new(String::new());
        for (key, value) in params {
            serializer.append_pair(key, value);
        }
        url.push('?');
        url.push_str(&serializer.finish());
    }
    url
}

fn popular_date(params: &[(String, String)]) -> String {
    let get = |key: &str| {
        params
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let year = get("year");
    if !year.is_empty() {
        let month = get("month");
        let day = get("day");
        return format!(
            "{year:0>4}-{:0>2}-{:0>2}",
            if month.is_empty() { "01" } else { &month },
            if day.is_empty() { "01" } else { &day }
        );
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as i64;
    epoch_to_iso(secs).chars().take(10).collect()
}

#[async_trait]
impl Extractor for ThreeDBooruExtractor {
    fn name(&self) -> &'static str {
        "3DBooru (behoimi.org)"
    }

    fn category(&self) -> &'static str {
        "3dbooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported 3dbooru URL"))?;
        let headers = [
            ("Referer", "https://behoimi.org/post/show/"),
            ("Accept-Encoding", "identity"),
            ("Accept", "application/json"),
        ];
        let mut items = Vec::new();

        if let Mode::Popular { scale, params } = &mode {
            let clean_scale = scale.strip_prefix("by_").unwrap_or(scale).to_string();
            let mut extra = BTreeMap::new();
            extra.insert("search_tags".into(), format!("popular_{clean_scale}"));
            extra.insert("scale".into(), clean_scale.clone());
            extra.insert("date".into(), popular_date(params));
            extra.insert("_directory_format".into(), "{category}/popular/{scale}/{date}".into());
            extra.insert("_archive_format".into(), "P_{scale[0]}_{date}_{id}".into());
            let _ = &clean_scale;
            let data = ctx
                .client
                .get_json(&popular_endpoint(scale, params), &headers)
                .await?;
            if let Some(posts) = data.as_array() {
                for post in posts {
                    if let Some(item) = parse_post(post, &extra) {
                        items.push(item);
                    }
                }
            }
            return Ok(Extraction { items, queue: Vec::new() });
        }

        let (tags_query, extra, single) = match &mode {
            Mode::TagSearch { tags } => {
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), tags.clone());
                extra.insert("_directory_format".into(), "{category}/{search_tags}".into());
                extra.insert("_archive_format".into(), "t_{search_tags}_{id}".into());
                (tags.clone(), extra, false)
            }
            Mode::Post(id) => {
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), String::new());
                extra.insert("_archive_format".into(), "{id}".into());
                (format!("id:{id}"), extra, true)
            }
            Mode::Pool(pool_id) => {
                let mut extra = BTreeMap::new();
                extra.insert("pool_id".into(), pool_id.clone());
                extra.insert("pool".into(), pool_id.clone());
                extra.insert("search_tags".into(), format!("pool/{pool_id}"));
                extra.insert("_directory_format".into(), "{category}/pool/{pool}".into());
                extra.insert("_archive_format".into(), "p_{pool}_{id}".into());
                (format!("pool:{pool_id}"), extra, false)
            }
            Mode::Popular { .. } => unreachable!(),
        };
        let mut page = 1u64;
        loop {
            let data = ctx
                .client
                .get_json(&index_endpoint(&tags_query, page), &headers)
                .await?;
            let posts = data.as_array().cloned().unwrap_or_default();
            if posts.is_empty() {
                break;
            }
            let count = posts.len();
            for post in &posts {
                if let Some(item) = parse_post(post, &extra) {
                    items.push(item);
                }
            }
            if single || count < 100 || page >= 100_000 {
                break;
            }
            page += 1;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(Extraction { items, queue: Vec::new() })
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_urls() {
        assert!(parse_mode(&Url::parse("http://behoimi.org/post?tags=wolf").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("http://behoimi.org/post/index?tags=wolf").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://behoimi.org/post/show/12").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://behoimi.org/pool/show/3").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://behoimi.org/post/popular_by_month?year=2024&month=2").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://example.org/post?tags=x").unwrap()).is_none());
    }

    #[test]
    fn parses_posts_and_endpoints() {
        let post = json!({
            "id": 9,
            "file_url": "https://behoimi.org/files/abc.jpg",
            "md5": "ff00",
            "tags": "wolf canine",
            "created_at": 0,
            "rating": "q",
            "width": 10,
            "height": 20
        });
        let extra = BTreeMap::new();
        let item = parse_post(&post, &extra).unwrap();
        assert_eq!(item.fields["category"], "3dbooru");
        assert_eq!(item.fields["date"], "1970-01-01T00:00:00Z");
        assert!(index_endpoint("wolf", 2).contains("/post/index.json?tags=wolf&page=2"));
        assert_eq!(
            popular_date(&[
                ("year".to_string(), "2024".to_string()),
                ("month".to_string(), "2".to_string()),
            ]),
            "2024-02-01"
        );
    }
}
