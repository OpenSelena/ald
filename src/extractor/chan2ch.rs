use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

#[derive(Debug, Clone)]
enum Mode {
    Thread {
        root: String,
        board: String,
        thread: String,
    },
    Board {
        root: String,
        board: String,
    },
}

pub struct Chan2chExtractor;

fn resolve_root(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    match host.as_str() {
        "2ch.org" | "2ch.hk" => Some("https://2ch.org".to_string()),
        "2ch.su" => Some("https://2ch.su".to_string()),
        "2ch.life" => Some("https://2ch.life".to_string()),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let root = resolve_root(url)?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [board, "res", raw_thread, ..] if !board.is_empty() => {
            let thread: String = raw_thread
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if thread.is_empty() {
                None
            } else {
                Some(Mode::Thread {
                    root,
                    board: (*board).to_string(),
                    thread,
                })
            }
        }
        [board] if !board.is_empty() => Some(Mode::Board {
            root,
            board: (*board).to_string(),
        }),
        _ => None,
    }
}

fn value_str(value: Option<&Value>) -> String {
    value
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_i64().map(|n| n.to_string()))
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default()
}

fn epoch_to_iso(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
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
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_thread_json(json: &Value, root: &str, board: &str, thread: &str) -> Result<Vec<MediaItem>> {
    let posts = json
        .pointer("/threads/0/posts")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("2ch thread {board}/{thread} missing posts"))?;

    let op = posts.first();
    let raw_title = op
        .and_then(|p| {
            p.get("subject")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| p.get("comment").and_then(Value::as_str).map(strip_html_tags))
        })
        .unwrap_or_default();
    let title: String = unescape_html(&raw_title).chars().take(50).collect();
    let referer = format!("{root}/{board}/res/{thread}.html");

    let mut items = Vec::new();
    for post in posts {
        let Some(files) = post
            .get("files")
            .and_then(Value::as_array)
            .filter(|arr| !arr.is_empty())
        else {
            continue;
        };

        let post_name = post
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let date = post
            .get("timestamp")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .map(epoch_to_iso)
            .unwrap_or_default();
        let post_num = value_str(post.get("num"));

        for file in files {
            let Some(path) = file
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let media_url = join_url(root, path);
            let fullname = file.get("fullname").and_then(Value::as_str).unwrap_or("");
            let orig_stem = fullname
                .rsplit_once('.')
                .map(|(s, _)| s)
                .unwrap_or(fullname);
            let stored_name = file.get("name").and_then(Value::as_str).unwrap_or("");
            let (tim, raw_ext) = stored_name.rsplit_once('.').unwrap_or((stored_name, ""));
            let ext = if raw_ext.is_empty() {
                extension_from_url(&media_url).unwrap_or_default()
            } else {
                raw_ext.to_ascii_lowercase()
            };

            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "2ch".into());
            fields.insert("board".into(), board.to_string());
            fields.insert("thread".into(), thread.to_string());
            fields.insert("title".into(), title.clone());
            fields.insert("post_name".into(), post_name.clone());
            if !date.is_empty() {
                fields.insert("date".into(), date.clone());
            }
            if !post_num.is_empty() {
                fields.insert("num".into(), post_num.clone());
            }
            fields.insert("id".into(), tim.to_string());
            fields.insert("tim".into(), tim.to_string());
            if !fullname.is_empty() {
                fields.insert("fullname".into(), fullname.to_string());
            }
            fields.insert(
                "filename".into(),
                if orig_stem.is_empty() {
                    tim.to_string()
                } else {
                    format!("{tim} {orig_stem}")
                },
            );
            if !ext.is_empty() {
                fields.insert("extension".into(), ext);
            }
            let md5 = value_str(file.get("md5"));
            if !md5.is_empty() {
                fields.insert("md5".into(), md5);
            }

            items.push(MediaItem {
                url: media_url,
                fields,
                referer: Some(referer.clone()),
            });
        }
    }

    Ok(items)
}

fn collect_board_threads(
    page: &Value,
    base: &str,
    seen: &mut HashSet<String>,
    queue: &mut Vec<String>,
) {
    let Some(threads) = page.get("threads").and_then(Value::as_array) else {
        return;
    };
    for thread in threads {
        let num = value_str(thread.get("thread_num"));
        if num.is_empty() {
            continue;
        }
        let thread_url = format!("{base}/res/{num}.html");
        if seen.insert(thread_url.clone()) {
            queue.push(thread_url);
        }
    }
}

#[async_trait]
impl Extractor for Chan2chExtractor {
    fn name(&self) -> &'static str {
        "2ch"
    }

    fn category(&self) -> &'static str {
        "2ch"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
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

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported 2ch URL: {url}"))?;
        match mode {
            Mode::Thread {
                root,
                board,
                thread,
            } => {
                let api_url = format!("{root}/{board}/res/{thread}.json");
                let json = ctx.client.get_json(&api_url, &[]).await?;
                Ok(Extraction {
                    items: parse_thread_json(&json, &root, &board, &thread)?,
                    queue: Vec::new(),
                })
            }
            Mode::Board { root, board } => {
                let base = format!("{root}/{board}");
                let index = ctx.client.get_json(&format!("{base}/index.json"), &[]).await?;
                let mut queue = Vec::new();
                let mut seen_threads = HashSet::new();
                collect_board_threads(&index, &base, &mut seen_threads, &mut queue);

                if let Some(pages) = index.get("pages").and_then(Value::as_array) {
                    let mut seen_pages = HashSet::new();
                    for page_val in pages.iter().skip(1) {
                        let page_id = value_str(Some(page_val));
                        if page_id.is_empty() || !seen_pages.insert(page_id.clone()) {
                            continue;
                        }
                        let page_url = format!("{base}/{page_id}.json");
                        if let Ok(page_json) = ctx.client.get_json(&page_url, &[]).await {
                            collect_board_threads(
                                &page_json,
                                &base,
                                &mut seen_threads,
                                &mut queue,
                            );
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://2ch.org/a/res/12345.html").unwrap()),
            Some(Mode::Thread { root, board, thread })
            if root == "https://2ch.org" && board == "a" && thread == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://2ch.hk/b/res/999.html").unwrap()),
            Some(Mode::Thread { root, board, thread })
            if root == "https://2ch.org" && board == "b" && thread == "999"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://2ch.su/vg/").unwrap()),
            Some(Mode::Board { root, board })
            if root == "https://2ch.su" && board == "vg"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://2ch.life/a").unwrap()),
            Some(Mode::Board { root, board })
            if root == "https://2ch.life" && board == "a"
        ));
        assert!(parse_mode(&Url::parse("https://2ch.org/").unwrap()).is_none());
    }

    #[test]
    fn parses_thread_and_board_json() {
        let payload = json!({
            "threads": [{
                "posts": [
                    {
                        "num": 100,
                        "name": "Anon",
                        "subject": "Art &amp; Stuff",
                        "comment": "<p>ignored</p>",
                        "timestamp": 1700000000,
                        "files": [{
                            "name": "1700000000123.png",
                            "fullname": "cover.image.png",
                            "path": "/a/src/100/1700000000123.png",
                            "md5": "deadbeef"
                        }]
                    },
                    {
                        "num": 101,
                        "name": "Reply",
                        "comment": "text",
                        "timestamp": 1700000010,
                        "files": []
                    }
                ]
            }]
        });
        let items = parse_thread_json(&payload, "https://2ch.org", "a", "100").unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://2ch.org/a/src/100/1700000000123.png");
        assert_eq!(
            items[0].fields.get("filename").map(String::as_str),
            Some("1700000000123 cover.image")
        );
        assert_eq!(
            items[0].fields.get("extension").map(String::as_str),
            Some("png")
        );
        assert_eq!(
            items[0].fields.get("title").map(String::as_str),
            Some("Art & Stuff")
        );

        let board = json!({
            "pages": [0, 1],
            "threads": [{"thread_num": 555}, {"thread_num": "556"}]
        });
        let mut seen = HashSet::new();
        let mut queue = Vec::new();
        collect_board_threads(&board, "https://2ch.org/a", &mut seen, &mut queue);
        assert_eq!(
            queue,
            vec![
                "https://2ch.org/a/res/555.html",
                "https://2ch.org/a/res/556.html"
            ]
        );
    }
}
