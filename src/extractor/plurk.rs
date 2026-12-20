use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor};

const ROOT: &str = "https://www.plurk.com";

#[derive(Debug, Clone)]
enum Mode {
    Timeline { user: String },
    Post { id: String },
}

pub struct PlurkExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "plurk.com" && host != "www.plurk.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["p", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Some(Mode::Post {
                id: (*id).to_string(),
            })
        }
        [user]
            if *user != "p"
                && !user.is_empty()
                && user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            Some(Mode::Timeline {
                user: (*user).to_string(),
            })
        }
        _ => None,
    }
}

fn new_date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"new Date\(([^)]+)\)").unwrap())
}

fn parse_plurk_json(raw: &str) -> Option<Value> {
    let normalized = new_date_re().replace_all(raw.trim(), "$1");
    serde_json::from_str(&normalized).ok()
}

fn extract_content_hrefs(obj: &Value, seen: &mut HashSet<String>, queue: &mut Vec<String>) {
    let Some(content) = obj.get("content").and_then(Value::as_str) else {
        return;
    };
    for chunk in content.split(r#" href=""#).skip(1) {
        let href = unescape_html(chunk.split('"').next().unwrap_or(""));
        if (href.starts_with("http://") || href.starts_with("https://")) && seen.insert(href.clone()) {
            queue.push(href);
        }
    }
}

fn parse_posted_iso(posted: &str) -> Option<String> {
    // Expected RFC-2822-ish timestamp like "Fri, 01 Dec 2023 12:34:56 GMT"
    let parts: Vec<&str> = posted.split_whitespace().collect();
    if parts.len() < 5 {
        return None;
    }
    let day: u32 = parts[1].parse().ok()?;
    let month = match parts[2] {
        "Jan" => "01",
        "Feb" => "02",
        "Mar" => "03",
        "Apr" => "04",
        "May" => "05",
        "Jun" => "06",
        "Jul" => "07",
        "Aug" => "08",
        "Sep" => "09",
        "Oct" => "10",
        "Nov" => "11",
        "Dec" => "12",
        _ => return None,
    };
    let year = parts[3];
    let hms = parts[4];
    Some(format!("{year}-{month}-{day:02}T{hms}.000Z"))
}

async fn collect_comments(
    ctx: &Ctx<'_>,
    plurk_id: &str,
    seen: &mut HashSet<String>,
    queue: &mut Vec<String>,
) -> Result<()> {
    let headers = [
        ("Origin", ROOT),
        ("Referer", ROOT),
        ("X-Requested-With", "XMLHttpRequest"),
    ];
    let mut from_id: Option<u64> = None;
    let mut use_count = true;

    for _ in 0..100 {
        let from_str = from_id.map(|n| n.to_string());
        let mut form = vec![("plurk_id", plurk_id)];
        if use_count {
            form.push(("count", "200"));
        }
        if let Some(ref f) = from_str {
            form.push(("from_response_id", f.as_str()));
        }
        let bytes = ctx
            .client
            .post_form(&format!("{ROOT}/Responses/get"), &form, &headers)
            .await?;
        let info: Value = serde_json::from_slice(&bytes)?;
        let Some(responses) = info.get("responses").and_then(Value::as_array) else {
            break;
        };
        for resp in responses {
            extract_content_hrefs(resp, seen, queue);
        }
        let has_newer = info.get("has_newer").and_then(Value::as_u64).unwrap_or(0);
        if has_newer == 0 {
            break;
        }
        if has_newer < 200 {
            use_count = false;
        }
        let Some(last_id) = responses.last().and_then(|r| r.get("id")).and_then(Value::as_u64) else {
            break;
        };
        from_id = Some(last_id + 1);
    }
    Ok(())
}

async fn collect_plurk_urls(
    ctx: &Ctx<'_>,
    plurk: &Value,
    include_comments: bool,
    seen: &mut HashSet<String>,
    queue: &mut Vec<String>,
) -> Result<()> {
    extract_content_hrefs(plurk, seen, queue);
    if !include_comments {
        return Ok(());
    }
    if let Some(pid) = plurk.get("id").and_then(Value::as_u64) {
        collect_comments(ctx, &pid.to_string(), seen, queue).await?;
    }
    Ok(())
}

#[async_trait]
impl Extractor for PlurkExtractor {
    fn name(&self) -> &'static str {
        "Plurk"
    }

    fn category(&self) -> &'static str {
        "plurk"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn archive_format(&self) -> &'static str {
        ""
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Plurk URL"))?;
        let include_comments = ctx
            .config
            .extractor_value("plurk", "comments")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut seen = HashSet::new();
        let mut queue = Vec::new();

        match mode {
            Mode::Post { id } => {
                let page_url = format!("{ROOT}/p/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let raw_plurk = between(&html, "plurk =", ";\n");
                let plurk = parse_plurk_json(raw_plurk)
                    .ok_or_else(|| anyhow!("plurk post JSON not found for {id}"))?;
                collect_plurk_urls(ctx, &plurk, include_comments, &mut seen, &mut queue).await?;
            }
            Mode::Timeline { user } => {
                let page_url = format!("{ROOT}/{user}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let uid_block = between(&html, r#""page_user": {"id":"#, ",");
                let uid = uid_block.trim().to_string();
                let raw_plurks = between(&html, "_PLURKS = ", ";\n");
                let Some(Value::Array(mut batch)) = parse_plurk_json(raw_plurks) else {
                    return Ok(Extraction::default());
                };

                let headers = [
                    ("Referer", page_url.as_str()),
                    ("X-Requested-With", "XMLHttpRequest"),
                ];
                for _ in 0..200 {
                    if batch.is_empty() {
                        break;
                    }
                    for plurk in &batch {
                        collect_plurk_urls(ctx, plurk, include_comments, &mut seen, &mut queue)
                            .await?;
                    }
                    let Some(offset_iso) = batch
                        .last()
                        .and_then(|p| p.get("posted"))
                        .and_then(Value::as_str)
                        .and_then(parse_posted_iso)
                    else {
                        break;
                    };
                    let bytes = ctx
                        .client
                        .post_form(
                            &format!("{ROOT}/TimeLine/getPlurks"),
                            &[("user_id", uid.as_str()), ("offset", offset_iso.as_str())],
                            &headers,
                        )
                        .await?;
                    let resp: Value = serde_json::from_slice(&bytes)?;
                    batch = resp
                        .get("plurks")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                }
            }
        }

        Ok(Extraction {
            items: Vec::new(),
            queue,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching_and_plurk_json() {
        assert!(PlurkExtractor.matches(&Url::parse("https://www.plurk.com/p/3f9abc").unwrap()));
        assert!(PlurkExtractor.matches(&Url::parse("https://www.plurk.com/alice").unwrap()));

        let parsed = parse_plurk_json(r#"{"id": 1, "posted": new Date("Fri, 01 Dec 2023 12:34:56 GMT"), "content": "<a href=\"https://images.plurk.com/x.jpg\">img</a>"}"#).unwrap();
        let mut seen = HashSet::new();
        let mut queue = Vec::new();
        extract_content_hrefs(&parsed, &mut seen, &mut queue);
        assert_eq!(queue, vec!["https://images.plurk.com/x.jpg"]);
        assert_eq!(
            parse_posted_iso("Fri, 01 Dec 2023 12:34:56 GMT").as_deref(),
            Some("2023-12-01T12:34:56.000Z")
        );
    }
}
