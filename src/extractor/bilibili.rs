use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.bilibili.com";
const API_BASE: &str = "https://api.bilibili.com/x/polymer/web-dynamic/v1";

#[derive(Debug, Clone)]
enum Mode {
    Article { id: String },
    UserArticles { uid: String },
    Favlist,
}

pub struct BilibiliExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();

    match host.as_str() {
        "t.bilibili.com" => match segments.as_slice() {
            [id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
                Some(Mode::Article {
                    id: (*id).to_string(),
                })
            }
            _ => None,
        },
        "bilibili.com" | "www.bilibili.com" => match segments.as_slice() {
            ["opus", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
                Some(Mode::Article {
                    id: (*id).to_string(),
                })
            }
            _ => None,
        },
        "space.bilibili.com" => match segments.as_slice() {
            [uid, "article" | "dynamic"] | [uid, "upload", "opus"]
                if !uid.is_empty() && uid.chars().all(|c| c.is_ascii_digit()) =>
            {
                Some(Mode::UserArticles {
                    uid: (*uid).to_string(),
                })
            }
            [uid, "favlist"]
                if !uid.is_empty()
                    && uid.chars().all(|c| c.is_ascii_digit())
                    && url.query_pairs().any(|(k, v)| k == "fid" && v == "opus") =>
            {
                Some(Mode::Favlist)
            }
            _ => None,
        },
        _ => None,
    }
}

fn parse_initial_state(html: &str, article_id: &str) -> Result<Value> {
    let raw = between(html, "window.__INITIAL_STATE__=", "};");
    if raw.is_empty() {
        bail!("bilibili {article_id}: unable to extract window.__INITIAL_STATE__");
    }
    let json_text = format!("{raw}}}");
    serde_json::from_str(&json_text)
        .map_err(|e| anyhow!("bilibili {article_id}: invalid INITIAL_STATE JSON: {e}"))
}

fn collect_article_items(state: &Value, article_id: &str, include_livephoto: bool) -> Vec<MediaItem> {
    let mut username = String::new();
    let mut user_id = String::new();
    let mut pics: Vec<&Value> = Vec::new();

    if let Some(modules) = state.pointer("/detail/modules").and_then(Value::as_array) {
        for module in modules {
            if let Some(author) = module.get("module_author") {
                if let Some(name) = author.get("name").and_then(Value::as_str) {
                    username = name.to_string();
                }
                if let Some(mid) = author.get("mid").and_then(Value::as_u64) {
                    user_id = mid.to_string();
                }
            }
            if let Some(arr) = module
                .pointer("/module_top/display/album/pics")
                .and_then(Value::as_array)
            {
                pics.extend(arr);
            }
            if let Some(paragraphs) = module
                .pointer("/module_content/paragraphs")
                .and_then(Value::as_array)
            {
                for para in paragraphs {
                    if let Some(arr) = para.pointer("/pic/pics").and_then(Value::as_array) {
                        pics.extend(arr);
                    }
                }
            }
        }
    }

    let referer = format!("{ROOT}/opus/{article_id}");
    let mut items = Vec::new();
    for (idx, pic) in pics.into_iter().enumerate() {
        let num = idx + 1;
        let Some(raw_url) = pic.get("url").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let url = join_url(ROOT, raw_url);
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "bilibili".into());
        fields.insert("id".into(), article_id.to_string());
        if !username.is_empty() {
            fields.insert("username".into(), username.clone());
        }
        if !user_id.is_empty() {
            fields.insert("user_id".into(), user_id.clone());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{article_id}_{num}"));
        if let Some(ext) = extension_from_url(&url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url,
            fields: fields.clone(),
            referer: Some(referer.clone()),
        });

        if include_livephoto {
            if let Some(live_raw) = pic
                .get("live_url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let live_url = join_url(ROOT, live_raw);
                let mut live_fields = fields;
                live_fields.insert("filename".into(), format!("{article_id}_{num}l"));
                if let Some(ext) = extension_from_url(&live_url) {
                    live_fields.insert("extension".into(), ext);
                }
                items.push(MediaItem {
                    url: live_url,
                    fields: live_fields,
                    referer: Some(referer.clone()),
                });
            }
        }
    }

    items
}

#[async_trait]
impl Extractor for BilibiliExtractor {
    fn name(&self) -> &'static str {
        "Bilibili"
    }

    fn category(&self) -> &'static str {
        "bilibili"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Bilibili URL"))?;
        let livephoto = ctx
            .config
            .extractor_value("bilibili", "livephoto")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        match mode {
            Mode::Article { id } => {
                let page_url = format!("{ROOT}/opus/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let state = parse_initial_state(&html, &id)?;
                Ok(Extraction {
                    items: collect_article_items(&state, &id, livephoto),
                    queue: Vec::new(),
                })
            }
            Mode::UserArticles { uid } => {
                let mut queue = Vec::new();
                let mut offset = String::new();
                for _ in 0..200 {
                    let api_url = if offset.is_empty() {
                        format!("{API_BASE}/opus/feed/space?host_mid={uid}")
                    } else {
                        format!("{API_BASE}/opus/feed/space?host_mid={uid}&offset={offset}")
                    };
                    let resp = ctx.client.get_json(&api_url, &[]).await?;
                    if resp.get("code").and_then(Value::as_i64) != Some(0) {
                        bail!("bilibili API error for user {uid}: {resp}");
                    }
                    let Some(arr) = resp.pointer("/data/items").and_then(Value::as_array) else {
                        break;
                    };
                    for item in arr {
                        if let Some(opus_id) = item.get("opus_id").and_then(Value::as_str) {
                            offset = opus_id.to_string();
                            queue.push(format!("{ROOT}/opus/{opus_id}"));
                        }
                    }
                    if !resp
                        .pointer("/data/has_more")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        || arr.is_empty()
                    {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Favlist => {
                if ctx.client.cookie_value(ROOT, "SESSDATA").is_none() {
                    bail!("bilibili favlist requires SESSDATA cookie (--cookies-from-browser or --cookies)");
                }
                let mut queue = Vec::new();
                for page in 1..=200 {
                    let api_url = format!("{API_BASE}/opus/feed/fav?page={page}&page_size=20");
                    let resp = ctx.client.get_json(&api_url, &[]).await?;
                    if resp.get("code").and_then(Value::as_i64) != Some(0) {
                        bail!("bilibili favlist API error: {resp}");
                    }
                    let Some(arr) = resp.pointer("/data/items").and_then(Value::as_array) else {
                        break;
                    };
                    for item in arr {
                        if let Some(opus_id) = item.get("opus_id").and_then(Value::as_str) {
                            queue.push(format!("{ROOT}/opus/{opus_id}"));
                        }
                    }
                    if !resp
                        .pointer("/data/has_more")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        || arr.is_empty()
                    {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://www.bilibili.com/opus/987654321",
            "https://t.bilibili.com/987654321",
            "https://space.bilibili.com/12345/article",
            "https://space.bilibili.com/12345/upload/opus",
            "https://space.bilibili.com/12345/favlist?fid=opus",
        ] {
            assert!(BilibiliExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_article_modules_and_livephoto() {
        let html = r#"<script>window.__INITIAL_STATE__={"detail":{"modules":[{"module_author":{"name":"alice","mid":42}},{"module_top":{"display":{"album":{"pics":[{"url":"//i0.hdslb.com/a.jpg","live_url":"https://i0.hdslb.com/a.mp4"}]}}}},{"module_content":{"paragraphs":[{"pic":{"pics":[{"url":"https://i0.hdslb.com/b.png"}]}}]}}]}};</script>"#;
        let state = parse_initial_state(html, "100").unwrap();
        let items = collect_article_items(&state, "100", true);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].url, "https://i0.hdslb.com/a.jpg");
        assert_eq!(items[1].url, "https://i0.hdslb.com/a.mp4");
        assert_eq!(items[2].url, "https://i0.hdslb.com/b.png");
    }
}
