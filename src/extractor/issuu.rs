use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{unescape_html, Ctx, Extraction, Extractor, MediaItem};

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

fn extract_balanced_json(s: &str, open: char, close: char) -> Option<&str> {
    let start = s.find(open)?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in s[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(&s[start..start + idx + 1]);
            }
        }
    }
    None
}

fn find_json_string_end(s: &str) -> Option<usize> {
    let mut escaped = false;
    for (idx, ch) in s.char_indices().skip(1) {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(idx);
        }
    }
    None
}

fn find_json_by_key_in_next_f(html: &str, key: &str, open: char, close: char) -> Option<String> {
    let needle = format!("\"{key}\":");
    let mut rest = html;
    while let Some(pos) = rest.find("self.__next_f.push([1,\"") {
        let lit = &rest[pos + "self.__next_f.push([1,".len()..];
        let Some(end) = find_json_string_end(lit) else {
            break;
        };
        rest = &lit[end + 1..];
        let Ok(decoded) = serde_json::from_str::<String>(&lit[..=end]) else {
            continue;
        };
        let Some(key_pos) = decoded.find(&needle) else {
            continue;
        };
        let after = &decoded[key_pos + needle.len()..];
        if let Some(slice) = extract_balanced_json(after, open, close) {
            return Some(slice.to_string());
        }
    }

    let escaped_needle = format!(r#"\"{key}\":"#);
    let idx = html.find(&escaped_needle)?;
    let tail = html[idx + escaped_needle.len()..]
        .split("\n\"])</script>")
        .next()
        .unwrap_or("");
    let unescaped = unescape_html(&tail.replace(r#"\""#, "\""));
    extract_balanced_json(&unescaped, open, close).map(str::to_string)
}

fn parse_initial_document_data(html: &str) -> Result<Value> {
    let json_str = find_json_by_key_in_next_f(html, "initialDocumentData", '{', '}')
        .ok_or_else(|| anyhow!("issuu publication metadata not found"))?;
    serde_json::from_str::<Value>(&json_str)
        .map_err(|e| anyhow!("invalid issuu document JSON: {e}"))
}

fn parse_publication_items(html: &str) -> Result<Vec<MediaItem>> {
    let init_data = parse_initial_document_data(html)?;
    let doc = init_data
        .get("document")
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
    let date = doc
        .get("originalPublishDateInISOString")
        .and_then(Value::as_str)
        .unwrap_or("");
    let document_json = serde_json::json!({
        "username": username,
        "title": title,
        "publicationId": pub_id,
        "date": date,
    })
    .to_string();

    let mut items = Vec::new();
    for num in 1..=page_count {
        let img_url = format!("https://image.isu.pub/{rev_id}-{pub_id}/jpg/page_{num}.jpg");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "issuu".into());
        fields.insert("publicationId".into(), pub_id.to_string());
        fields.insert("document".into(), document_json.clone());
        if !username.is_empty() {
            fields.insert("username".into(), username.to_string());
        }
        if !title.is_empty() {
            fields.insert("title".into(), title.to_string());
        }
        if !date.is_empty() {
            fields.insert("date".into(), date.to_string());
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
    let Some(json_arr) = find_json_by_key_in_next_f(html, "docs", '[', ']') else {
        return Vec::new();
    };
    let Ok(docs) = serde_json::from_str::<Vec<Value>>(&json_arr) else {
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

        fn directory_format(&self) -> &'static str {
        "{category}/{document[username]}/{document[date]:%Y-%m-%d} {document[title]}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{document[publicationId]}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Issuu URL"))?;
        match mode {
            Mode::Publication { path } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}{path}"), &[("User-Agent", "ald/0.1")])
                    .await?;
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
                    let Ok(html) = ctx
                        .client
                        .get_text(&page_url, &[("User-Agent", "ald/0.1")])
                        .await
                    else {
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

        let seo_html = r#"<script>self.__next_f.push([1,"[\"$\",\"$L2a\",null,{\"seoText\":{\"sanitizedHtml\":\"\"},\"initialDocumentData\":{\"document\":{\"revisionId\":\"rev9\",\"publicationId\":\"pub8\",\"pageCount\":1,\"username\":\"alice\",\"title\":\"Issue 2\"}},\"experiments\":[]}]\n"])</script>"#;
        let seo_items = parse_publication_items(seo_html).unwrap();
        assert_eq!(seo_items.len(), 1);
        assert_eq!(seo_items[0].url, "https://image.isu.pub/rev9-pub8/jpg/page_1.jpg");

        let user_html = r#"<script>push([1,"\"docs\":[{\"uri\":\"alice/docs/zine1\"}]\n"])</script>"#;
        assert_eq!(parse_user_docs(user_html), vec!["https://issuu.com/alice/docs/zine1"]);

        let user_next_html = r#"<script>self.__next_f.push([1,"[\"$\",\"$L1\",null,{\"docs\":[{\"uri\":\"issuu/docs/motions-1-2019\"}],\"featuredPublications\":[]}]\n"])</script>"#;
        assert_eq!(
            parse_user_docs(user_next_html),
            vec!["https://issuu.com/issuu/docs/motions-1-2019"]
        );
    }
}
