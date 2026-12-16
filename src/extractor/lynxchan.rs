use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extraction, Extractor, MediaItem};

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

pub struct LynxchanExtractor;

fn resolve_instance(url: &Url) -> Option<(Instance, Url)> {
    if url.scheme() == "lynxchan" {
        let inner_raw = url.as_str().strip_prefix("lynxchan:")?;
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
    let (category, root) = match host.as_str() {
        "bbw-chan.link" | "bbw-chan.nl" => ("bbw-chan", "https://bbw-chan.link".to_string()),
        "kohlchan.net" => ("kohlchan", "https://kohlchan.net".to_string()),
        "endchan.org" | "endchan.net" | "endchan.gg" => ("endchan", format!("https://{host}")),
        _ => return None,
    };
    Some((
        Instance {
            category: category.to_string(),
            root,
            custom_scheme: false,
        },
        url.clone(),
    ))
}

fn is_board_tail(tail: &str) -> bool {
    let stem = tail.strip_suffix(".html").unwrap_or(tail);
    stem == "index"
        || stem == "catalog"
        || (!stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit()))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (inst, inner) = resolve_instance(url)?;
    let segments: Vec<&str> = inner.path_segments()?.filter(|s| !s.is_empty()).collect();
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
                    inst,
                    board: (*board).to_string(),
                    thread,
                })
            }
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

struct ThreadMeta<'a> {
    board_uri: &'a str,
    thread_id: &'a str,
    title: &'a str,
    subject: &'a str,
}

fn collect_post_files(
    post: &Value,
    inst: &Instance,
    meta: &ThreadMeta<'_>,
    post_id: &str,
) -> Vec<MediaItem> {
    let Some(files) = post.get("files").and_then(Value::as_array) else {
        return Vec::new();
    };
    let referer = format!("{}/{}/res/{}.html", inst.root, meta.board_uri, meta.thread_id);
    let mut items = Vec::new();

    for (num, file) in files.iter().enumerate() {
        let Some(path) = file
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let media_url = join_url(&inst.root, path);
        let original_name = file
            .get("originalName")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (stem, raw_ext) = original_name
            .rsplit_once('.')
            .unwrap_or((original_name, ""));
        let ext = if raw_ext.is_empty() {
            extension_from_url(&media_url).unwrap_or_default()
        } else {
            raw_ext.to_ascii_lowercase()
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), inst.category.clone());
        fields.insert("boardUri".into(), meta.board_uri.to_string());
        fields.insert("threadId".into(), meta.thread_id.to_string());
        fields.insert("postId".into(), post_id.to_string());
        fields.insert("id".into(), post_id.to_string());
        fields.insert("title".into(), meta.title.to_string());
        if !meta.subject.is_empty() {
            fields.insert("subject".into(), meta.subject.to_string());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("originalName".into(), original_name.to_string());
        fields.insert(
            "filename".into(),
            if stem.is_empty() {
                post_id.to_string()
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
        let tid = value_str(thread.get("threadId"));
        if tid.is_empty() {
            url_thread.to_string()
        } else {
            tid
        }
    };
    let board_uri = thread
        .get("boardUri")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(url_board);
    let subject = thread
        .get("subject")
        .and_then(Value::as_str)
        .unwrap_or("");
    let message = thread
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("");
    let title: String = if !subject.is_empty() {
        subject
    } else {
        message
    }
    .chars()
    .take(50)
    .collect();

    let meta = ThreadMeta {
        board_uri,
        thread_id: &thread_id,
        title: &title,
        subject,
    };
    let mut items = collect_post_files(thread, inst, &meta, &thread_id);
    if let Some(posts) = thread.get("posts").and_then(Value::as_array) {
        for post in posts {
            let pid = {
                let p = value_str(post.get("postId"));
                if p.is_empty() {
                    thread_id.clone()
                } else {
                    p
                }
            };
            items.extend(collect_post_files(post, inst, &meta, &pid));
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
        let tid = value_str(thread.get("threadId"));
        if tid.is_empty() {
            continue;
        }
        let raw_url = format!("{}/{board}/res/{tid}.html", inst.root);
        let queued = if inst.custom_scheme {
            format!("lynxchan:{raw_url}")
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
impl Extractor for LynxchanExtractor {
    fn name(&self) -> &'static str {
        "LynxChan"
    }

    fn category(&self) -> &'static str {
        "lynxchan"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{boardUri}/{threadId} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{boardUri}_{postId}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported LynxChan URL: {url}"))?;
        match mode {
            Mode::Thread {
                inst,
                board,
                thread,
            } => {
                let api_url = format!("{}/{board}/res/{thread}.json", inst.root);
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
            parse_mode(&Url::parse("https://endchan.org/a/res/12345.html").unwrap()),
            Some(Mode::Thread { inst, board, thread })
            if inst.category == "endchan" && inst.root == "https://endchan.org" && board == "a" && thread == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://endchan.gg/b/catalog.html").unwrap()),
            Some(Mode::Board { inst, board })
            if inst.category == "endchan" && inst.root == "https://endchan.gg" && board == "b"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://bbw-chan.nl/x/2").unwrap()),
            Some(Mode::Board { inst, board })
            if inst.category == "bbw-chan" && inst.root == "https://bbw-chan.link" && board == "x"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://kohlchan.net/b/").unwrap()),
            Some(Mode::Board { inst, board })
            if inst.category == "kohlchan" && board == "b"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("lynxchan:https://custom.chan/v/res/99.html").unwrap()),
            Some(Mode::Thread { inst, board, thread })
            if inst.custom_scheme && inst.category == "custom.chan" && board == "v" && thread == "99"
        ));
    }

    #[test]
    fn parses_thread_and_catalog_json() {
        let inst = Instance {
            category: "endchan".into(),
            root: "https://endchan.org".into(),
            custom_scheme: false,
        };
        let thread = json!({
            "threadId": 500,
            "boardUri": "a",
            "subject": "Art",
            "files": [
                { "path": "/.media/abc.png", "originalName": "op.png" }
            ],
            "posts": [
                {
                    "postId": 501,
                    "files": [
                        { "path": "/.media/def.jpg", "originalName": "r1.jpg" },
                        { "path": "/.media/ghi.webm", "originalName": "r2.webm" }
                    ]
                }
            ]
        });
        let items = parse_thread_json(&thread, &inst, "a", "500");
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].url, "https://endchan.org/.media/abc.png");
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("500 op"));
        assert_eq!(items[1].fields.get("filename").map(String::as_str), Some("501 r1"));
        assert_eq!(items[2].fields.get("filename").map(String::as_str), Some("501-1 r2"));

        let catalog = json!([{ "threadId": 500 }, { "threadId": 600 }]);
        assert_eq!(
            parse_board_json(&catalog, &inst, "a"),
            vec![
                "https://endchan.org/a/res/500.html",
                "https://endchan.org/a/res/600.html"
            ]
        );
    }
}
