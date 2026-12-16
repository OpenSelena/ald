use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
struct Instance {
    category: String,
    root: String,
    custom_scheme: bool,
}

#[derive(Debug, Clone)]
enum Mode {
    Thread {
        inst: Instance,
        board: String,
        thread: String,
    },
    Board {
        inst: Instance,
        board: String,
    },
}

pub struct JschanExtractor;

fn resolve_instance(url: &Url) -> Option<(Instance, Url)> {
    if url.scheme() == "jschan" {
        let inner_raw = url.as_str().strip_prefix("jschan:")?;
        let inner = Url::parse(inner_raw).ok()?;
        let host = inner.host_str()?.to_ascii_lowercase();
        let root = match inner.port() {
            Some(port) => format!("{}://{host}:{port}", inner.scheme()),
            None => format!("{}://{host}", inner.scheme()),
        };
        return Some((
            Instance {
                category: host,
                root,
                custom_scheme: true,
            },
            inner,
        ));
    }

    let host = url.host_str()?.to_ascii_lowercase();
    if host == "94chan.org" {
        return Some((
            Instance {
                category: "94chan".to_string(),
                root: "https://94chan.org".to_string(),
                custom_scheme: false,
            },
            url.clone(),
        ));
    }
    None
}

fn is_board_tail(tail: &str) -> bool {
    if tail == "index.html" || tail == "catalog.html" {
        return true;
    }
    match tail.strip_suffix(".html") {
        Some(stem) => !stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (inst, inner) = resolve_instance(url)?;
    let segments: Vec<&str> = inner.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [board, "thread", raw_thread] if !board.is_empty() => {
            let thread = raw_thread.strip_suffix(".html")?;
            if thread.is_empty() || !thread.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            Some(Mode::Thread {
                inst,
                board: (*board).to_string(),
                thread: thread.to_string(),
            })
        }
        [board] | [board, _]
            if !board.is_empty() && (segments.len() == 1 || is_board_tail(segments[1])) =>
        {
            Some(Mode::Board {
                inst,
                board: (*board).to_string(),
            })
        }
        _ => None,
    }
}

fn value_str(value: Option<&Value>) -> String {
    value
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default()
}

fn collect_post_files(
    post: &Value,
    inst: &Instance,
    board: &str,
    thread_id: &str,
    title: &str,
    subject: &str,
) -> Vec<MediaItem> {
    let Some(files) = post.get("files").and_then(Value::as_array) else {
        return Vec::new();
    };
    let post_id = {
        let pid = value_str(post.get("postId"));
        if pid.is_empty() {
            thread_id.to_string()
        } else {
            pid
        }
    };
    let count = files.len();
    let referer = format!("{}/{board}/thread/{thread_id}.html", inst.root);

    let mut items = Vec::new();
    for (num, file) in files.iter().enumerate() {
        let Some(site_filename) = file
            .get("filename")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let media_url = format!("{}/file/{site_filename}", inst.root);
        let original_filename = file
            .get("originalFilename")
            .and_then(Value::as_str)
            .unwrap_or(site_filename);
        let (stem, raw_ext) = original_filename
            .rsplit_once('.')
            .unwrap_or((original_filename, ""));
        let ext = if raw_ext.is_empty() {
            extension_from_url(&media_url).unwrap_or_default()
        } else {
            raw_ext.to_ascii_lowercase()
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), inst.category.clone());
        fields.insert("board".into(), board.to_string());
        fields.insert("threadId".into(), thread_id.to_string());
        fields.insert("postId".into(), post_id.clone());
        fields.insert("id".into(), post_id.clone());
        fields.insert("title".into(), title.to_string());
        if !subject.is_empty() {
            fields.insert("subject".into(), subject.to_string());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("siteFilename".into(), site_filename.to_string());
        fields.insert("originalFilename".into(), original_filename.to_string());
        fields.insert(
            "filename".into(),
            if stem.is_empty() {
                post_id.clone()
            } else if num == 0 {
                format!("{post_id} {stem}")
            } else {
                format!("{post_id}-{num} {stem}")
            },
        );
        if !ext.is_empty() {
            fields.insert("extension".into(), ext);
        }

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.clone()),
        });
    }
    items
}

fn parse_thread_json(
    thread: &Value,
    inst: &Instance,
    url_board: &str,
    url_thread: &str,
) -> Vec<MediaItem> {
    let thread_id = {
        let tid = value_str(thread.get("postId"));
        if tid.is_empty() {
            url_thread.to_string()
        } else {
            tid
        }
    };
    let board = thread
        .get("board")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(url_board);
    let subject = thread
        .get("subject")
        .and_then(Value::as_str)
        .unwrap_or("");
    let nomarkup = thread
        .get("nomarkup")
        .and_then(Value::as_str)
        .unwrap_or("");
    let title: String = if !subject.is_empty() {
        subject
    } else {
        nomarkup
    }
    .chars()
    .take(50)
    .collect();

    let mut items = collect_post_files(thread, inst, board, &thread_id, &title, subject);
    if let Some(replies) = thread.get("replies").and_then(Value::as_array) {
        for post in replies {
            items.extend(collect_post_files(
                post, inst, board, &thread_id, &title, subject,
            ));
        }
    }
    items
}

fn parse_board_json(threads: &Value, inst: &Instance, board: &str) -> Vec<String> {
    let Some(arr) = threads.as_array() else {
        return Vec::new();
    };
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for thread in arr {
        let pid = value_str(thread.get("postId"));
        if pid.is_empty() {
            continue;
        }
        let raw_url = format!("{}/{board}/thread/{pid}.html", inst.root);
        let queued = if inst.custom_scheme {
            format!("jschan:{raw_url}")
        } else {
            raw_url
        };
        if seen.insert(queued.clone()) {
            queue.push(queued);
        }
    }
    queue
}

#[async_trait]
impl Extractor for JschanExtractor {
    fn name(&self) -> &'static str {
        "jschan"
    }

    fn category(&self) -> &'static str {
        "jschan"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{board}/{threadId} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{board}_{postId}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported jschan URL: {url}"))?;
        match mode {
            Mode::Thread {
                inst,
                board,
                thread,
            } => {
                let api_url = format!("{}/{board}/thread/{thread}.json", inst.root);
                let data = ctx.client.get_json(&api_url, &[]).await?;
                Ok(Extraction {
                    items: parse_thread_json(&data, &inst, &board, &thread),
                    queue: Vec::new(),
                })
            }
            Mode::Board { inst, board } => {
                let api_url = format!("{}/{board}/catalog.json", inst.root);
                let data = ctx.client.get_json(&api_url, &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_board_json(&data, &inst, &board),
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
            parse_mode(&Url::parse("https://94chan.org/a/thread/12345.html").unwrap()),
            Some(Mode::Thread { inst, board, thread })
            if inst.category == "94chan" && board == "a" && thread == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://94chan.org/a/catalog.html").unwrap()),
            Some(Mode::Board { board, .. }) if board == "a"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://94chan.org/a/2.html").unwrap()),
            Some(Mode::Board { board, .. }) if board == "a"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("jschan:https://example.org/b/thread/77.html").unwrap()),
            Some(Mode::Thread { inst, board, thread })
            if inst.custom_scheme && inst.category == "example.org" && board == "b" && thread == "77"
        ));
    }

    #[test]
    fn parses_thread_and_catalog_json() {
        let inst = Instance {
            category: "94chan".into(),
            root: "https://94chan.org".into(),
            custom_scheme: false,
        };
        let thread = json!({
            "postId": 100,
            "board": "a",
            "subject": "",
            "nomarkup": "Thread body text",
            "files": [
                { "filename": "abc123.png", "originalFilename": "cover.png" },
                { "filename": "def456.webm", "originalFilename": "clip.webm" }
            ],
            "replies": [
                {
                    "postId": 105,
                    "files": [
                        { "filename": "ghi789.jpg", "originalFilename": "reply.jpg" }
                    ]
                }
            ]
        });
        let items = parse_thread_json(&thread, &inst, "a", "100");
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].url, "https://94chan.org/file/abc123.png");
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("100 cover"));
        assert_eq!(items[1].fields.get("filename").map(String::as_str), Some("100-1 clip"));
        assert_eq!(items[2].fields.get("filename").map(String::as_str), Some("105 reply"));
        assert_eq!(
            items[0].fields.get("title").map(String::as_str),
            Some("Thread body text")
        );

        let catalog = json!([{ "postId": 100 }, { "postId": 200 }]);
        assert_eq!(
            parse_board_json(&catalog, &inst, "a"),
            vec![
                "https://94chan.org/a/thread/100.html",
                "https://94chan.org/a/thread/200.html"
            ]
        );
    }
}
