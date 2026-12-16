use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://comicvine.gamespot.com";
const PER_PAGE: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    path: String,
    object_name: String,
    object_id: String,
}

pub struct ComicvineExtractor;

fn path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/([^/?#]+)/(\d+-\d+)/images/.*$").unwrap())
}

fn parse_target(url: &Url) -> Option<Target> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "comicvine.gamespot.com" {
        return None;
    }
    let path = url.path();
    let caps = path_re().captures(path)?;
    Some(Target {
        path: path.to_string(),
        object_name: caps[1].to_string(),
        object_id: caps[2].to_string(),
    })
}

fn build_query_url(images_id: &str, start: usize, object_id: &str) -> String {
    let query = Serializer::new(String::new())
        .append_pair("images", images_id)
        .append_pair("start", &start.to_string())
        .append_pair("count", &PER_PAGE.to_string())
        .append_pair("object", object_id)
        .finish();
    format!("{ROOT}/js/image-data.json?{query}")
}

fn parse_comicvine_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Format: "%a, %b %d %Y" e.g. "Mon, Jan 02 2023"
    let after_weekday = trimmed
        .split_once(',')
        .map(|(_, rest)| rest.trim())
        .unwrap_or(trimmed);
    let parts: Vec<&str> = after_weekday.split_whitespace().collect();
    if parts.len() == 3 {
        let month = match parts[0].to_ascii_lowercase().as_str() {
            "jan" | "january" => Some(1),
            "feb" | "february" => Some(2),
            "mar" | "march" => Some(3),
            "apr" | "april" => Some(4),
            "may" => Some(5),
            "jun" | "june" => Some(6),
            "jul" | "july" => Some(7),
            "aug" | "august" => Some(8),
            "sep" | "september" => Some(9),
            "oct" | "october" => Some(10),
            "nov" | "november" => Some(11),
            "dec" | "december" => Some(12),
            _ => None,
        };
        if let (Some(m), Ok(d), Ok(y)) = (month, parts[1].parse::<u32>(), parts[2].parse::<i32>()) {
            return format!("{y:04}-{m:02}-{d:02}T00:00:00Z");
        }
    }
    trimmed.to_string()
}

fn value_as_string(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn stem_from_url(url: &str) -> String {
    let segment = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("");
    let decoded = percent_decode_str(segment).decode_utf8_lossy();
    decoded
        .rsplit_once('.')
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| decoded.into_owned())
}

fn parse_posts(
    json: &Value,
    tag_name: &str,
    referer: &str,
    url_keys: &[String],
    seen: &mut HashSet<String>,
) -> (Vec<MediaItem>, usize, bool) {
    let Some(images) = json.get("images").and_then(Value::as_array) else {
        return (Vec::new(), 0, false);
    };
    let count = images.len();
    let mut items = Vec::new();
    let mut added_any = false;

    for post in images {
        let raw_url = url_keys
            .iter()
            .filter_map(|k| post.get(k.as_str()).and_then(Value::as_str))
            .find(|s| !s.is_empty())
            .unwrap_or("");
        if raw_url.is_empty() {
            continue;
        }
        let file_url = join_url(ROOT, raw_url);
        let id = post
            .get("id")
            .and_then(value_as_string)
            .unwrap_or_else(|| file_url.clone());
        if !seen.insert(id.clone()) {
            continue;
        }
        added_any = true;

        let mut fields = BTreeMap::new();
        if let Some(obj) = post.as_object() {
            for (k, v) in obj {
                if let Some(s) = value_as_string(v) {
                    fields.insert(k.clone(), s);
                }
            }
        }

        let date_raw = post
            .get("dateCreated")
            .and_then(Value::as_str)
            .unwrap_or("");
        let tags = post
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.get("name").and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();

        let stem = stem_from_url(&file_url);
        let ext = extension_from_url(&file_url).unwrap_or_else(|| "jpg".to_string());

        fields.insert("category".into(), "comicvine".into());
        fields.insert("tag".into(), tag_name.to_string());
        fields.insert("id".into(), id);
        fields.insert(
            "filename".into(),
            if stem.is_empty() {
                "image".to_string()
            } else {
                stem
            },
        );
        fields.insert("extension".into(), ext);
        fields.insert("date".into(), parse_comicvine_date(date_raw));
        fields.insert("tags".into(), tags);

        items.push(MediaItem {
            url: file_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }

    (items, count, added_any)
}

#[async_trait]
impl Extractor for ComicvineExtractor {
    fn name(&self) -> &'static str {
        "Comic Vine"
    }

    fn category(&self) -> &'static str {
        "comicvine"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{tag}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported Comic Vine URL"))?;
        let page_url = format!("{ROOT}{}", target.path);
        let html = ctx.client.get_text(&page_url, &[]).await?;
        let gallery_id = between(&html, "data-gallery-id=\"", "\"").trim().to_string();
        if gallery_id.is_empty() {
            bail!("missing data-gallery-id on {page_url}");
        }

        let url_keys: Vec<String> = match ctx.config.extractor_value("comicvine", "url") {
            Some(Value::String(k)) if !k.is_empty() => vec![k.clone()],
            Some(Value::Array(arr)) => {
                let keys: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if keys.is_empty() {
                    vec!["original".to_string()]
                } else {
                    keys
                }
            }
            _ => vec!["original".to_string()],
        };

        let tag_name = percent_decode_str(&target.object_name)
            .decode_utf8_lossy()
            .into_owned();
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let mut start = 0usize;

        loop {
            let api_url = build_query_url(&gallery_id, start, &target.object_id);
            let json = ctx.client.get_json(&api_url, &[]).await?;
            let (page_items, count, added_any) =
                parse_posts(&json, &tag_name, &page_url, &url_keys, &mut seen);
            items.extend(page_items);
            if count < PER_PAGE || !added_any {
                break;
            }
            start += PER_PAGE;
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert_eq!(
            parse_target(&Url::parse("https://comicvine.gamespot.com/batman/4005-1699/images/").unwrap()),
            Some(Target {
                path: "/batman/4005-1699/images/".into(),
                object_name: "batman".into(),
                object_id: "4005-1699".into(),
            })
        );
        assert!(parse_target(
            &Url::parse("https://comicvine.gamespot.com/batman/4005-1699/").unwrap()
        )
        .is_none());
    }

    #[test]
    fn parses_json_posts_and_dates() {
        let json = json!({
            "images": [
                {
                    "id": 12345,
                    "original": "https://comicvine.gamespot.com/a/uploads/original/1/12345-cover.jpg",
                    "dateCreated": "Mon, Jan 02 2023",
                    "tags": [{"name": "Cover"}, {"name": ""}]
                }
            ]
        });
        let mut seen = HashSet::new();
        let (items, count, added) = parse_posts(
            &json,
            "batman",
            "https://comicvine.gamespot.com/batman/4005-1699/images/",
            &["original".to_string()],
            &mut seen,
        );
        assert_eq!(count, 1);
        assert!(added);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].fields["id"], "12345");
        assert_eq!(items[0].fields["filename"], "12345-cover");
        assert_eq!(items[0].fields["extension"], "jpg");
        assert_eq!(items[0].fields["date"], "2023-01-02T00:00:00Z");
        assert_eq!(items[0].fields["tags"], "Cover");
    }
}
