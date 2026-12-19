use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

pub struct ItchioExtractor;

fn parse_route(url: &Url) -> Option<(String, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    let user = host.strip_suffix(".itch.io")?;
    if user.is_empty() || user == "www" || user.contains('/') {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [slug] if !slug.is_empty() => Some((user.to_string(), (*slug).to_string())),
        _ => None,
    }
}

fn upload_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"data-upload_id="(\d+)""#).unwrap())
}

fn extract_upload_ids(html: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for caps in upload_id_re().captures_iter(html) {
        if let Some(m) = caps.get(1) {
            let id = m.as_str().to_string();
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    ids
}

fn extract_game_title(html: &str, slug: &str) -> String {
    let og = unescape_html(between(html, r#"property="og:title" content=""#, "\"")).trim().to_string();
    if !og.is_empty() {
        return og;
    }
    let after_cls = between(html, r#"class="game_title""#, "</h1>");
    let h1 = unescape_html(after_cls.split_once('>').map(|(_, rest)| rest).unwrap_or(after_cls))
        .trim()
        .to_string();
    if !h1.is_empty() {
        h1
    } else {
        slug.to_string()
    }
}

#[async_trait]
impl Extractor for ItchioExtractor {
    fn name(&self) -> &'static str {
        "itch.io"
    }

    fn category(&self) -> &'static str {
        "itchio"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_route(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{game[title]} ({id}).{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (user, slug) = parse_route(&url).ok_or_else(|| anyhow!("unsupported itch.io URL"))?;
        let origin = format!("https://{user}.itch.io");
        let game_url = format!("{origin}/{slug}");

        let html = ctx.client.get_text(&game_url, &[]).await?;
        let upload_ids = extract_upload_ids(&html);
        if upload_ids.is_empty() {
            return Ok(Extraction::default());
        }

        let token = ctx
            .client
            .cookie_value(&game_url, "itchio_token")
            .map(|raw| percent_decode_str(&raw).decode_utf8_lossy().into_owned())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| {
                unescape_html(between(&html, r#"name="csrf_token" value=""#, "\""))
            });
        if token.is_empty() {
            bail!("missing itchio_token CSRF cookie for {game_url}");
        }

        let title = extract_game_title(&html, &slug);
        let headers = [
            ("X-Requested-With", "XMLHttpRequest"),
            ("Origin", origin.as_str()),
            ("Referer", game_url.as_str()),
        ];

        let mut items = Vec::new();
        for upload_id in upload_ids {
            let file_endpoint = format!(
                "{game_url}/file/{upload_id}?source=view_game&as_props=1&after_download_lightbox=true"
            );
            let bytes = ctx
                .client
                .post_form(&file_endpoint, &[("csrf_token", token.as_str())], &headers)
                .await?;
            let info: Value = serde_json::from_slice(&bytes)?;
            let Some(raw_url) = info.get("url").and_then(Value::as_str).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let download_url = join_url(&origin, raw_url);
            let mut game_obj = info
                .pointer("/lightbox/game")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| serde_json::json!({"title": title}));
            if game_obj.get("title").is_none() {
                game_obj["title"] = Value::String(title.clone());
            }
            let mut user_obj = info
                .pointer("/lightbox/user")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| serde_json::json!({"name": user}));
            if user_obj.get("name").is_none() {
                user_obj["name"] = Value::String(user.clone());
            }
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "itchio".into());
            fields.insert("user".into(), user_obj.to_string());
            fields.insert("game".into(), game_obj.to_string());
            fields.insert("title".into(), title.clone());
            fields.insert("id".into(), upload_id.clone());
            fields.insert("filename".into(), format!("itchio_{slug}_{upload_id}"));
            if let Some(ext) = extension_from_url(&download_url) {
                fields.insert("extension".into(), ext);
            }

            items.push(MediaItem {
                url: download_url,
                fields,
                referer: Some(game_url.clone()),
            });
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

    #[test]
    fn route_matching() {
        assert!(ItchioExtractor.matches(&Url::parse("https://alice.itch.io/my-cool-game").unwrap()));
        assert!(!ItchioExtractor.matches(&Url::parse("https://www.itch.io/games").unwrap()));
        assert!(!ItchioExtractor.matches(&Url::parse("https://alice.itch.io/").unwrap()));
    }

    #[test]
    fn extracts_uploads() {
        let html = r#"
            <div class="upload"><a data-upload_id="101">dl</a></div>
            <div class="upload"><a data-upload_id="202">dl</a></div>
            <div class="upload"><a data-upload_id="101">dup</a></div>
        "#;
        assert_eq!(extract_upload_ids(html), vec!["101", "202"]);
    }
}
