use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{range_cap, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://picazor.com";

pub struct PicazorExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("picazor.com") | Some("www.picazor.com")
    )
}

fn parse_user(url: &Url) -> Option<String> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        [lang, user, ..]
            if lang.len() == 2
                && lang.bytes().all(|b| b.is_ascii_lowercase())
                && !user.is_empty() =>
        {
            Some((*user).to_string())
        }
        _ => None,
    }
}

fn json_scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn nameext_from_url(raw_url: &str, default_ext: &str) -> (String, String) {
    let without_frag = raw_url.split('#').next().unwrap_or(raw_url);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let last_seg = without_query.rsplit('/').next().unwrap_or("");
    let cleaned_seg = last_seg.split(':').next().unwrap_or(last_seg);
    let decoded = percent_decode_str(cleaned_seg).decode_utf8_lossy();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    (decoded.into_owned(), default_ext.to_string())
}

fn parse_files_page(
    user: &str,
    referer: &str,
    data: &Value,
    seen_paths: &mut HashSet<String>,
    count_value: &mut Option<String>,
    items: &mut Vec<MediaItem>,
) -> usize {
    let Some(entries) = data.as_array() else {
        return 0;
    };
    let mut added = 0usize;
    for entry in entries {
        let Some(path) = entry.get("path").and_then(Value::as_str) else {
            continue;
        };
        if path.is_empty() || !seen_paths.insert(path.to_string()) {
            continue;
        }

        let order = entry
            .get("order")
            .and_then(json_scalar)
            .unwrap_or_else(|| (items.len() + 1).to_string());
        if count_value.is_none() {
            *count_value = Some(order.clone());
        }
        let id = entry
            .get("id")
            .and_then(json_scalar)
            .unwrap_or_else(|| (items.len() + 1).to_string());

        let file_url = if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else if path.starts_with('/') {
            format!("{ROOT}{path}")
        } else {
            format!("{ROOT}/{path}")
        };
        let (stem, ext) = nameext_from_url(&file_url, "jpg");

        let mut fields = BTreeMap::new();
        if let Some(obj) = entry.as_object() {
            for (k, v) in obj {
                if k == "blurDataURL" || k == "path" {
                    continue;
                }
                if let Some(s) = json_scalar(v) {
                    fields.insert(k.clone(), s);
                }
            }
        }
        fields.insert("category".into(), "picazor".into());
        fields.insert("user".into(), user.to_string());
        fields.insert("id".into(), id);
        fields.insert("num".into(), order);
        if let Some(count) = count_value {
            fields.insert("count".into(), count.clone());
        }
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: file_url,
            fields,
            referer: Some(referer.to_string()),
        });
        added += 1;
    }
    added
}

#[async_trait]
impl Extractor for PicazorExtractor {
    fn name(&self) -> &'static str {
        "Picazor"
    }

    fn category(&self) -> &'static str {
        "picazor"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_user(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let raw_user = parse_user(&url).ok_or_else(|| anyhow!("unsupported picazor URL: {url}"))?;
        let user_display = percent_decode_str(&raw_user).decode_utf8_lossy().into_owned();
        let referer = format!("{ROOT}/en/{raw_user}");
        let mut seen_paths = HashSet::new();
        let mut count_value = None;
        let mut items = Vec::new();

        for page in 1..=1000 {
            let api_url = format!("{ROOT}/api/files/{raw_user}/sfiles?page={page}");
            let data = ctx
                .client
                .get_json(&api_url, &[("Referer", referer.as_str())])
                .await?;
            match data.as_array() {
                Some(arr) if !arr.is_empty() => {}
                _ => break,
            }
            let added = parse_files_page(
                &user_display,
                &referer,
                &data,
                &mut seen_paths,
                &mut count_value,
                &mut items,
            );
            if added == 0 {
                break;
            }
            if range_cap(ctx).is_some_and(|cap| items.len() >= cap) {
                break;
            }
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
            parse_user(&Url::parse("https://picazor.com/en/USERNAME").unwrap()).as_deref(),
            Some("USERNAME")
        );
        assert_eq!(
            parse_user(&Url::parse("https://www.picazor.com/fr/alice").unwrap()).as_deref(),
            Some("alice")
        );
        assert!(parse_user(&Url::parse("https://picazor.com/api/files/alice/sfiles").unwrap()).is_none());
        assert!(parse_user(&Url::parse("https://picazor.com/en/").unwrap()).is_none());
    }

    #[test]
    fn parses_sfiles_json() {
        let data = json!([
            {
                "id": 991,
                "order": 2,
                "subject": "Album A",
                "path": "/media/991/photo.webp",
                "blurDataURL": "data:image/png;base64,AAA"
            },
            {
                "id": 992,
                "order": 1,
                "subject": "Album A",
                "path": "/media/992/clip.mp4"
            }
        ]);
        let mut seen = HashSet::new();
        let mut count = None;
        let mut items = Vec::new();
        let added = parse_files_page("alice", "https://picazor.com/en/alice", &data, &mut seen, &mut count, &mut items);
        assert_eq!(added, 2);
        assert_eq!(items[0].url, "https://picazor.com/media/991/photo.webp");
        assert_eq!(items[0].fields["num"], "2");
        assert_eq!(items[0].fields["count"], "2");
        assert_eq!(items[0].fields["subject"], "Album A");
        assert!(!items[0].fields.contains_key("blurDataURL"));
        assert_eq!(items[1].fields["extension"], "mp4");
        assert_eq!(items[1].fields["num"], "1");
    }
}
