use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor, MediaItem};

enum Mode {
    Thread { board: String, thread: String },
    Board { board: String },
}

pub struct Chan4Extractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("boards.4chan.org") | Some("boards.4channel.org")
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
        [board, "thread", thread, ..] if thread.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Thread {
                board: (*board).to_string(),
                thread: (*thread).to_string(),
            })
        }
        [board] => Some(Mode::Board {
            board: (*board).to_string(),
        }),
        [board, page] if page.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Board {
            board: (*board).to_string(),
        }),
        _ => None,
    }
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut inside = false;
    for ch in input.chars() {
        match ch {
            '<' => inside = true,
            '>' => {
                inside = false;
                out.push(' ');
            }
            _ if !inside => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_thread_items(board: &str, thread: &str, json: &Value) -> Vec<MediaItem> {
    let Some(posts) = json.get("posts").and_then(Value::as_array) else {
        return Vec::new();
    };
    let op = posts.first();
    let title: String = op
        .and_then(|p| {
            p.get("sub")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| p.get("com").and_then(Value::as_str).map(strip_html_tags))
        })
        .unwrap_or_default()
        .chars()
        .take(50)
        .collect();

    let mut items = Vec::new();
    for post in posts {
        let Some(fname) = post.get("filename").and_then(Value::as_str) else {
            continue;
        };
        let Some(ext_raw) = post.get("ext").and_then(Value::as_str) else {
            continue;
        };
        let Some(tim) = post.get("tim").and_then(Value::as_u64).map(|n| n.to_string()) else {
            continue;
        };
        let ext = ext_raw.trim_start_matches('.').to_ascii_lowercase();
        let clean_name = fname
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&#039;", "'");
        let url = format!("https://i.4cdn.org/{board}/{tim}{ext_raw}");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "4chan".into());
        fields.insert("board".into(), board.to_string());
        fields.insert("thread".into(), thread.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("id".into(), tim.clone());
        fields.insert("tim".into(), tim.clone());
        fields.insert("filename".into(), format!("{tim} {clean_name}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("https://boards.4chan.org/{board}/thread/{thread}")),
        });
    }
    items
}

#[async_trait]
impl Extractor for Chan4Extractor {
    fn name(&self) -> &'static str {
        "4chan"
    }

    fn category(&self) -> &'static str {
        "4chan"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported 4chan URL"))?;
        match mode {
            Mode::Thread { board, thread } => {
                let api_url = format!("https://a.4cdn.org/{board}/thread/{thread}.json");
                let json = ctx.client.get_json(&api_url, &[]).await?;
                Ok(Extraction {
                    items: extract_thread_items(&board, &thread, &json),
                    queue: Vec::new(),
                })
            }
            Mode::Board { board } => {
                let api_url = format!("https://a.4cdn.org/{board}/threads.json");
                let pages = ctx.client.get_json(&api_url, &[]).await?;
                let mut queue = Vec::new();
                if let Some(arr) = pages.as_array() {
                    for page in arr {
                        if let Some(threads) = page.get("threads").and_then(Value::as_array) {
                            for th in threads {
                                if let Some(no) = th.get("no").and_then(Value::as_u64) {
                                    queue.push(format!("https://boards.4chan.org/{board}/thread/{no}/"));
                                }
                            }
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
        "{category}/{board}/{thread} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{board}_{thread}_{tim}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_4chan_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://boards.4chan.org/w/thread/123456/slug").unwrap()),
            Some(Mode::Thread { board, thread }) if board == "w" && thread == "123456"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://boards.4channel.org/a/").unwrap()),
            Some(Mode::Board { board }) if board == "a"
        ));
    }

    #[test]
    fn extracts_thread_media() {
        let payload = json!({
            "posts": [
                { "no": 1, "sub": "Art Thread", "tim": 17000001, "filename": "cover", "ext": ".png" },
                { "no": 2, "com": "nice" },
                { "no": 3, "tim": 17000002, "filename": "pic", "ext": ".jpg" }
            ]
        });
        let items = extract_thread_items("w", "1", &payload);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://i.4cdn.org/w/17000001.png");
        assert_eq!(items[1].url, "https://i.4cdn.org/w/17000002.jpg");
    }
}
