use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Thread {
        root: String,
        domain: String,
        board: String,
        thread: String,
    },
    Board {
        root: String,
        domain: String,
        board: String,
        page: u32,
    },
}

pub struct Chan8Extractor;

fn site_domain(url: &Url) -> Option<(String, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    match host.as_str() {
        "8chan.moe" | "8chan.se" | "8chan.cc" => Some((format!("https://{host}"), host)),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (root, domain) = site_domain(url)?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [board, "res" | "last", raw_thread] if !board.is_empty() => {
            let thread = raw_thread.strip_suffix(".html").unwrap_or(raw_thread);
            if !thread.is_empty() && thread.chars().all(|c| c.is_ascii_digit()) {
                Some(Mode::Thread {
                    root,
                    domain,
                    board: (*board).to_string(),
                    thread: thread.to_string(),
                })
            } else {
                None
            }
        }
        [board] if !board.is_empty() => Some(Mode::Board {
            root,
            domain,
            board: (*board).to_string(),
            page: 1,
        }),
        [board, raw_page] if !board.is_empty() => {
            let page_str = raw_page.strip_suffix(".html")?;
            let page = page_str.parse::<u32>().ok()?;
            Some(Mode::Board {
                root,
                domain,
                board: (*board).to_string(),
                page,
            })
        }
        _ => None,
    }
}

async fn prepare_cookies(ctx: &Ctx<'_>, root: &str, domain: &str) {
    let confirmed_url = format!("{root}/.static/pages/confirmed.html");
    let disclaimer_url = format!("{root}/.static/pages/disclaimer.html");
    let mut tos_name = "TOS20250418".to_string();
    if let Ok(head) = ctx
        .client
        .head(&confirmed_url, &[("Referer", disclaimer_url.as_str())])
        .await
    {
        for (_, val) in &head.headers {
            if let Some((k, _)) = val.split_once('=') {
                if k.trim().to_ascii_lowercase().starts_with("tos") {
                    tos_name = k.trim().to_string();
                    break;
                }
            }
        }
    }
    ctx.client
        .set_cookie(root, &format!("{tos_name}=1; Domain={domain}; Path=/"));
    let _ = ctx.client.get_text(&format!("{root}/captcha.js"), &[]).await;
}

fn post_files_to_items(
    post: &Value,
    board: &str,
    thread_id: &str,
    post_id: &str,
    subject: &str,
    root: &str,
    referer: &str,
) -> Vec<MediaItem> {
    let Some(files) = post.get("files").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for (num, file) in files.iter().enumerate() {
        let Some(path) = file.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let original = file
            .get("originalName")
            .and_then(Value::as_str)
            .unwrap_or("file");
        let (stem, orig_ext) = original.rsplit_once('.').unwrap_or((original, ""));
        let media_url = format!("{root}{path}");
        let ext = extension_from_url(&media_url).unwrap_or_else(|| orig_ext.to_ascii_lowercase());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "8chan".into());
        fields.insert("boardUri".into(), board.to_string());
        fields.insert("threadId".into(), thread_id.to_string());
        fields.insert("postId".into(), post_id.to_string());
        if !subject.is_empty() {
            fields.insert("subject".into(), subject.to_string());
        }
        fields.insert("num".into(), num.to_string());
        let short_stem: String = stem.chars().take(200).collect();
        fields.insert("filename".into(), short_stem.to_string());
        if !ext.is_empty() {
            fields.insert("extension".into(), ext);
        }

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }
    items
}

fn parse_thread_json(thread: &Value, board: &str, root: &str, referer: &str) -> Vec<MediaItem> {
    let thread_id = thread
        .get("threadId")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();
    let subject = thread.get("subject").and_then(Value::as_str).unwrap_or("");
    let mut items = post_files_to_items(thread, board, &thread_id, &thread_id, subject, root, referer);

    if let Some(posts) = thread.get("posts").and_then(Value::as_array) {
        for post in posts {
            let pid = post
                .get("postId")
                .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
                .unwrap_or_else(|| thread_id.clone());
            items.extend(post_files_to_items(
                post, board, &thread_id, &pid, subject, root, referer,
            ));
        }
    }
    items
}

#[async_trait]
impl Extractor for Chan8Extractor {
    fn name(&self) -> &'static str {
        "8chan"
    }

    fn category(&self) -> &'static str {
        "8chan"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{boardUri}/{threadId} {subject[:50]}"
    }

    fn filename_format(&self) -> &'static str {
        "{postId}{num:?-//} {filename[:200]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{boardUri}_{postId}_{num}"
    }


    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported 8chan URL"))?;
        match mode {
            Mode::Thread {
                root,
                domain,
                board,
                thread,
            } => {
                prepare_cookies(ctx, &root, &domain).await;
                let referer = format!("{root}/{board}/res/{thread}.html");
                let json_url = format!("{root}/{board}/res/{thread}.json");
                let data = ctx
                    .client
                    .get_json(&json_url, &[("Referer", referer.as_str())])
                    .await?;
                Ok(Extraction {
                    items: parse_thread_json(&data, &board, &root, &referer),
                    queue: Vec::new(),
                })
            }
            Mode::Board {
                root,
                domain,
                board,
                page,
            } => {
                prepare_cookies(ctx, &root, &domain).await;
                let mut queue = Vec::new();
                for pnum in (page..).take(100) {
                    let page_url = format!("{root}/{board}/{pnum}.json");
                    let data = ctx.client.get_json(&page_url, &[]).await?;
                    if let Some(threads) = data.get("threads").and_then(Value::as_array) {
                        for thread in threads {
                            if let Some(tid) = thread.get("threadId").and_then(Value::as_u64) {
                                queue.push(format!("{root}/{board}/res/{tid}.html"));
                            }
                        }
                    }
                    let page_count = data.get("pageCount").and_then(Value::as_u64).unwrap_or(1) as u32;
                    if pnum >= page_count {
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
    use serde_json::json;

    #[test]
    fn route_matching() {
        for raw in [
            "https://8chan.moe/a/res/12345.html",
            "https://8chan.se/v/last/98765.html",
            "https://8chan.cc/b/",
            "https://8chan.moe/a/2.html",
        ] {
            assert!(Chan8Extractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_thread_files() {
        let data = json!({
            "threadId": 100,
            "subject": "art",
            "files": [{ "path": "/.media/abc.png", "originalName": "op.png" }],
            "posts": [{
                "postId": 101,
                "files": [{ "path": "/.media/def.webm", "originalName": "reply.webm" }]
            }]
        });
        let items = parse_thread_json(&data, "a", "https://8chan.moe", "https://8chan.moe/a/res/100.html");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://8chan.moe/.media/abc.png");
        assert_eq!(items[1].url, "https://8chan.moe/.media/def.webm");
    }
}
