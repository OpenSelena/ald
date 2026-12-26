use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, queue_cap, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://tapas.io";
const AGE_COOKIE: &str = "birthDate=1981-02-03; adjustedBirthDate=1981-02-03";

enum Mode {
    Episode { id: String },
    Series { slug: String },
    Creator { user: String },
}

pub struct TapasExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("tapas.io") | Some("www.tapas.io")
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
        ["episode", id] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Episode {
            id: (*id).to_string(),
        }),
        ["series", slug, ..] => Some(Mode::Series {
            slug: (*slug).to_string(),
        }),
        [user] | [user, "series"]
            if !matches!(*user, "series" | "episode" | "account" | "comics" | "novels") =>
        {
            Some(Mode::Creator {
                user: (*user).to_string(),
            })
        }
        _ => None,
    }
}

fn between<'a>(text: &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = text.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &text[start..];
    match rest.find(end) {
        Some(stop) => &rest[..stop],
        None => "",
    }
}

fn data_src_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"data-src="([^"]+)""#).unwrap())
}

fn href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="([^"]+)""#).unwrap())
}

fn api_headers() -> [(&'static str, &'static str); 2] {
    [
        ("Accept", "application/json, text/javascript, */*;"),
        ("Cookie", AGE_COOKIE),
    ]
}

#[async_trait]
impl Extractor for TapasExtractor {
    fn name(&self) -> &'static str {
        "Tapas"
    }

    fn category(&self) -> &'static str {
        "tapas"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported tapas URL"))?;
        match mode {
            Mode::Episode { id } => {
                let resp = ctx
                    .client
                    .get_json(&format!("{ROOT}/episode/{id}"), &api_headers())
                    .await?;
                let data = resp
                    .get("data")
                    .ok_or_else(|| anyhow!("tapas episode {id}: missing data"))?;
                let ep = data
                    .get("episode")
                    .ok_or_else(|| anyhow!("tapas episode {id}: missing episode"))?;
                let free = ep.get("free").and_then(Value::as_bool).unwrap_or(false);
                let unlocked = ep.get("unlocked").and_then(Value::as_bool).unwrap_or(false);
                let title = ep
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !free && !unlocked {
                    return Err(anyhow!("tapas episode {id} ('{title}') is not unlocked"));
                }
                let html = data.get("html").and_then(Value::as_str).unwrap_or("");
                let series_id = html
                    .split("data-series-id=\"")
                    .nth(1)
                    .and_then(|s| s.split('"').next())
                    .unwrap_or("");
                let series_title = if !series_id.is_empty() {
                    ctx.client
                        .get_json(&format!("{ROOT}/series/{series_id}"), &api_headers())
                        .await
                        .ok()
                        .and_then(|v| v.pointer("/data/title").and_then(Value::as_str).map(str::to_string))
                        .unwrap_or_default()
                } else {
                    String::new()
                };

                let imgs: Vec<String> = data_src_re()
                    .captures_iter(html)
                    .map(|c| c[1].replace("&amp;", "&"))
                    .collect();
                let count = imgs.len();
                let mut items = Vec::with_capacity(count);
                for (idx, img_url) in imgs.into_iter().enumerate() {
                    let num = idx + 1;
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "tapas".into());
                    fields.insert("id".into(), id.clone());
                    fields.insert(
                        "series".into(),
                        serde_json::json!({"title": series_title}).to_string(),
                    );
                    fields.insert("series_title".into(), series_title.clone());
                    fields.insert("title".into(), title.clone());
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("filename".into(), format!("{num:02}"));
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&img_url).unwrap_or_else(|| "jpg".into()),
                    );
                    items.push(MediaItem {
                        url: img_url,
                        fields,
                        referer: Some(format!("{ROOT}/episode/{id}")),
                    });
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Series { slug } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/series/{slug}"), &[("Cookie", AGE_COOKIE)])
                    .await?;
                let meta = between(&html, "content=\"tapastic://series/", "\"");
                let (series_id, ep_id) = match meta.split_once("/episodes/") {
                    Some((s, e)) => (s, e),
                    None => (meta, ""),
                };
                if series_id.is_empty() {
                    return Err(anyhow!("tapas series {slug}: unable to find series_id"));
                }

                let mut queue = Vec::new();
                for page in 1..=200u32 {
                    let api_url = format!(
                        "{ROOT}/series/{series_id}/episodes?eid={ep_id}&page={page}&sort=OLDEST&last_access=0&max_limit=20"
                    );
                    let resp = ctx.client.get_json(&api_url, &api_headers()).await?;
                    let Some(data) = resp.get("data") else { break };
                    if let Some(eps) = data.get("episodes").and_then(Value::as_array) {
                        for ep in eps {
                            if let Some(eid) = ep.get("id").and_then(Value::as_u64) {
                                queue.push(format!("{ROOT}/episode/{eid}"));
                            }
                        }
                    }
                    if queue_cap(ctx).is_some_and(|cap| queue.len() >= cap) {
                        break;
                    }
                    let has_next = data
                        .pointer("/pagination/has_next")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !has_next {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Creator { user } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/{user}/series"), &[("Cookie", AGE_COOKIE)])
                    .await?;
                let list_html = between(&html, "<ul class=\"content-list-wrap", "</ul>");
                let mut queue = Vec::new();
                for cap in href_re().captures_iter(list_html) {
                    let href = &cap[1];
                    if href.starts_with("/series/") {
                        let abs = format!("{ROOT}{href}");
                        if !queue.contains(&abs) {
                            queue.push(abs);
                        }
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
        "{category}/{series[title]}/{id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_tapas_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://tapas.io/episode/12345").unwrap()),
            Some(Mode::Episode { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://tapas.io/series/my-comic/info").unwrap()),
            Some(Mode::Series { slug }) if slug == "my-comic"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://tapas.io/alice").unwrap()),
            Some(Mode::Creator { user }) if user == "alice"
        ));
    }
}
