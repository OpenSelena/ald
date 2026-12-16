use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://issuu.com";

#[derive(Debug, Clone)]
enum Mode {
    Publication { path: String },
    User { user: String, page: u32 },
}

pub struct IssuuExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "issuu.com" && host != "www.issuu.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [user, "docs", doc] if !user.is_empty() && !doc.is_empty() => Some(Mode::Publication {
            path: format!("/{user}/docs/{doc}"),
        }),
        [user] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
            page: 1,
        }),
        [user, page] if !user.is_empty() && page.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::User {
                user: (*user).to_string(),
                page: page.parse::<u32>().unwrap_or(1).max(1),
            })
        }
        _ => None,
    }
}

fn parse_publication_items(html: &str) -> Result<Vec<MediaItem>> {
    let raw_block = between(html, r#"{\"documentTextVersion\":"#, r#"]\n"])</script>"#);
    if raw_block.is_empty() {
        bail!("issuu publication metadata not found");
    }
    let wrapped = format!("{{\"_v\":{}", unescape_html(&raw_block.replace(r#"\""#, "\"")));
    let parsed: Value = serde_json::from_str(&wrapped)
        .map_err(|e| anyhow!("invalid issuu document JSON: {e}"))?;
    let doc = parsed
        .pointer("/initialDocumentData/document")
        .ok_or_else(|| anyhow!("issuu initialDocumentData/document missing"))?;

    let rev_id = doc
        .get("revisionId")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("issuu revisionId missing"))?;
    let pub_id = doc
        .get("publicationId")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("issuu publicationId missing"))?;
    let page_count = doc
        .get("pageCount")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0);
    let username = doc.get("username").and_then(Value::as_str).unwrap_or("");
    let title = doc.get("title").and_then(Value::as_str).unwrap_or("");

    let mut items = Vec::new();
    for num in 1..=page_count {
        let img_url = format!("https://image.isu.pub/{rev_id}-{pub_id}/jpg/page_{num}.jpg");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "issuu".into());
        fields.insert("publicationId".into(), pub_id.to_string());
        if !username.is_empty() {
            fields.insert("username".into(), username.to_string());
        }
        if !title.is_empty() {
            fields.insert("title".into(), title.to_string());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{num:03}"));
        fields.insert("extension".into(), "jpg".into());
        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(format!("{ROOT}/")),
        });
    }
    Ok(items)
}

fn parse_user_docs(html: &str) -> Vec<String> {
    let raw = between(html, r#"\"docs\":"#, r#"}]\n"]"#);
    if raw.is_empty() {
        return Vec::new();
    }
    let json_arr = format!("{raw}}}]");
    let unescaped = json_arr.replace(r#"\""#, "\"");
    let Ok(docs) = serde_json::from_str::<Vec<Value>>(&unescaped) else {
        return Vec::new();
    };
    docs.into_iter()
        .filter_map(|d| d.get("uri").and_then(Value::as_str).map(|u| format!("{ROOT}/{u}")))
        .collect()
}

#[async_trait]
impl Extractor for IssuuExtractor {
    fn name(&self) -> &'static str {
        "Issuu"
    }

    fn category(&self) -> &'static str {
        "issuu"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Issuu URL"))?;
        match mode {
            Mode::Publication { path } => {
                let html = ctx.client.get_text(&format!("{ROOT}{path}"), &[]).await?;
                Ok(Extraction {
                    items: parse_publication_items(&html)?,
                    queue: Vec::new(),
                })
            }
            Mode::User { user, page } => {
                let mut queue = Vec::new();
                for pnum in (page..).take(100) {
                    let page_url = if pnum > 1 {
                        format!("{ROOT}/{user}/{pnum}")
                    } else {
                        format!("{ROOT}/{user}")
                    };
                    let Ok(html) = ctx.client.get_text(&page_url, &[]).await else {
                        break;
                    };
                    let docs = parse_user_docs(&html);
                    let count = docs.len();
                    queue.extend(docs);
                    if count < 48 {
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
        assert!(IssuuExtractor.matches(&Url::parse("https://issuu.com/alice/docs/sample-mag").unwrap()));
        assert!(IssuuExtractor.matches(&Url::parse("https://issuu.com/alice/2").unwrap()));
        assert!(!IssuuExtractor.matches(&Url::parse("https://issuu.com/").unwrap()));
    }

    #[test]
    fn parses_publication_and_user_payloads() {
        let pub_html = r#"<script>self.__next_f.push([1,"{\"documentTextVersion\":\"1\",\"initialDocumentData\":{\"document\":{\"revisionId\":\"rev1\",\"publicationId\":\"pub2\",\"pageCount\":2,\"username\":\"alice\",\"title\":\"Zine\"}}}]\n"])</script>"#;
        let items = parse_publication_items(pub_html).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://image.isu.pub/rev1-pub2/jpg/page_1.jpg");
        assert_eq!(items[1].url, "https://image.isu.pub/rev1-pub2/jpg/page_2.jpg");

        let user_html = r#"<script>push([1,"\"docs\":[{\"uri\":\"alice/docs/zine1\"}]\n"])</script>"#;
        assert_eq!(parse_user_docs(user_html), vec!["https://issuu.com/alice/docs/zine1"]);
    }
}
