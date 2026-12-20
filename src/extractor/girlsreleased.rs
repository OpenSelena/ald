use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor};

const ROOT: &str = "https://girlsreleased.com";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Set { id: String },
    Model { path: String },
    Site { path: String },
}

pub struct GirlsreleasedExtractor;

fn model_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/model/(\d+(?:/.+)?)$").unwrap())
}

fn site_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/site/([^/?#]+(?:/model/\d+/?.*)?)$").unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("girlsreleased.com") | Some("www.girlsreleased.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if let ["set", id, ..] = segments.as_slice() {
        if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
            return Some(Mode::Set {
                id: (*id).to_string(),
            });
        }
    }
    if let Some(cap) = model_re().captures(path) {
        return Some(Mode::Model {
            path: cap[1].to_string(),
        });
    }
    if let Some(cap) = site_re().captures(path) {
        return Some(Mode::Site {
            path: cap[1].to_string(),
        });
    }
    None
}

fn scalar_id(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_set_queue(json: &Value) -> Vec<String> {
    let Some(images) = json.pointer("/set/images").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for image in images {
        let Some(url) = image.get(3).and_then(Value::as_str) else {
            continue;
        };
        if !url.is_empty() && seen.insert(url.to_string()) {
            queue.push(url.to_string());
        }
    }
    queue
}

fn parse_sets_page(json: &Value, pnum: usize) -> (Vec<String>, usize) {
    let Some(sets) = json.get("sets").and_then(Value::as_array) else {
        return (Vec::new(), 0);
    };
    let raw_len = sets.len();
    let slice = if pnum > 0 && !sets.is_empty() {
        &sets[1..]
    } else {
        sets.as_slice()
    };
    let mut ids = Vec::new();
    for entry in slice {
        if let Some(id) = entry.as_array().and_then(|a| a.first()).and_then(scalar_id) {
            ids.push(format!("{ROOT}/set/{id}"));
        }
    }
    (ids, raw_len)
}

async fn extract_listing(ctx: &Ctx<'_>, api_kind: &str, path: &str) -> Result<Extraction> {
    let mut queue = Vec::new();
    let mut seen = HashSet::new();

    for pnum in 0usize..1000 {
        let api_url = format!("{ROOT}/api/0.2/sets/{api_kind}/{path}/page/{pnum}");
        let json = ctx.client.get_json(&api_url, &[]).await?;
        let (links, raw_len) = parse_sets_page(&json, pnum);
        if raw_len == 0 {
            break;
        }
        let mut added = 0usize;
        for link in links {
            if seen.insert(link.clone()) {
                queue.push(link);
                added += 1;
            }
        }
        if raw_len < 80 || (pnum > 0 && added == 0) {
            break;
        }
    }

    Ok(Extraction {
        items: Vec::new(),
        queue,
    })
}

#[async_trait]
impl Extractor for GirlsreleasedExtractor {
    fn name(&self) -> &'static str {
        "GirlsReleased"
    }

    fn category(&self) -> &'static str {
        "girlsreleased"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn archive_format(&self) -> &'static str {
        ""
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported girlsreleased URL: {url}"))?;
        match mode {
            Mode::Set { id } => {
                let api_url = format!("{ROOT}/api/0.2/set/{id}");
                let json = ctx.client.get_json(&api_url, &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_set_queue(&json),
                })
            }
            Mode::Model { path } => extract_listing(ctx, "model", &path).await,
            Mode::Site { path } => extract_listing(ctx, "site", &path).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_girlsreleased_routes() {
        assert_eq!(
            parse_mode(&Url::parse("https://girlsreleased.com/set/12345").unwrap()),
            Some(Mode::Set { id: "12345".into() })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://www.girlsreleased.com/model/123/Jane").unwrap()),
            Some(Mode::Model {
                path: "123/Jane".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://girlsreleased.com/site/example.com/model/9").unwrap()),
            Some(Mode::Site {
                path: "example.com/model/9".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://girlsreleased.com/site/a/other").unwrap()).is_none());
    }

    #[test]
    fn parses_set_and_listing_json() {
        let set_json = json!({
            "set": {
                "id": "12345",
                "images": [
                    [0, 0, 0, "https://imgbox.com/aaa", 0, "001.jpg"],
                    [0, 0, 0, "https://imgbox.com/bbb", 0, "002.jpg"]
                ]
            }
        });
        assert_eq!(
            parse_set_queue(&set_json),
            vec!["https://imgbox.com/aaa", "https://imgbox.com/bbb"]
        );

        let page0 = json!({
            "sets": [["101"], ["102"]]
        });
        let (links0, len0) = parse_sets_page(&page0, 0);
        assert_eq!(len0, 2);
        assert_eq!(
            links0,
            vec![
                "https://girlsreleased.com/set/101",
                "https://girlsreleased.com/set/102"
            ]
        );

        let (links1, len1) = parse_sets_page(&page0, 1);
        assert_eq!(len1, 2);
        assert_eq!(links1, vec!["https://girlsreleased.com/set/102"]);
    }
}
