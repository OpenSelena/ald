use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Thread {
        site: &'static str,
        root: String,
        board: String,
        thread: String,
    },
    Board {
        root: String,
        board: String,
    },
}

pub struct VichanExtractor;

fn site_info(url: &Url) -> Option<(&'static str, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    match host.as_str() {
        "8kun.top" | "www.8kun.top" => Some(("8kun", "https://8kun.top".to_string())),
        "smuglo.li" | "www.smuglo.li" | "smugloli.net" | "www.smugloli.net" => {
            Some(("smugloli", format!("https://{host}")))
        }
        "boards.guro.cx" => Some(("gurochan", "https://boards.guro.cx".to_string())),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (site, root) = site_info(url)?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [board, "res", raw_thread] if !board.is_empty() => {
            let thread = raw_thread.strip_suffix(".html").unwrap_or(raw_thread);
            if !thread.is_empty() && thread.chars().all(|c| c.is_ascii_digit()) {
                Some(Mode::Thread {
                    site,
                    root,
                    board: (*board).to_string(),
                    thread: thread.to_string(),
                })
            } else {
                None
            }
        }
        [board] if !board.is_empty() => Some(Mode::Board {
            root,
            board: (*board).to_string(),
        }),
        [board, tail]
            if !board.is_empty() && {
                let stem = tail.strip_suffix(".html").unwrap_or(tail);
                stem == "index"
                    || stem == "catalog"
                    || stem.chars().all(|c| c.is_ascii_digit())
            } =>
        {
            Some(Mode::Board {
                root,
                board: (*board).to_string(),
            })
        }
        _ => None,
    }
}

fn build_media_url(site: &str, root: &str, board: &str, tim: &str, ext: &str) -> String {
    if site == "8kun" {
        if tim.len() > 16 {
            format!("https://media.128ducks.com/file_store/{tim}{ext}")
        } else {
            format!("https://media.128ducks.com/{board}/src/{tim}{ext}")
        }
    } else {
        format!("{root}/{board}/src/{tim}{ext}")
    }
}

fn extract_attachment(
    entry: &Value,
    site: &str,
    root: &str,
    board: &str,
    thread: &str,
    _post_no: &str,
    num: usize,
) -> Option<MediaItem> {
    let fname = entry.get("filename").and_then(Value::as_str)?;
    let ext = entry.get("ext").and_then(Value::as_str)?;
    let tim = entry
        .get("tim")
        .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))?;

    let url = build_media_url(site, root, board, &tim, ext);
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), site.to_string());
    fields.insert("board".into(), board.to_string());
    fields.insert("thread".into(), thread.to_string());
    fields.insert("tim".into(), tim);
    fields.insert("num".into(), num.to_string());
    let time = entry
        .get("time")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();
    fields.insert("time".into(), time);
    fields.insert("filename".into(), fname.to_string());
    fields.insert("extension".into(), ext.trim_start_matches('.').to_string());

    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{root}/{board}/res/{thread}.html")),
    })
}

fn parse_thread_posts(posts: &[Value], site: &str, root: &str, board: &str, thread: &str) -> Vec<MediaItem> {
    let title = posts
        .first()
        .and_then(|p| {
            p.get("sub")
                .and_then(Value::as_str)
                .or_else(|| p.get("com").and_then(Value::as_str))
        })
        .unwrap_or("")
        .chars()
        .take(50)
        .collect::<String>();
    let mut items = Vec::new();
    for post in posts {
        let post_no = post
            .get("no")
            .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
            .unwrap_or_else(|| thread.to_string());
        if let Some(item) = extract_attachment(post, site, root, board, thread, &post_no, 0) {
            items.push(item);
        }
        if let Some(extras) = post.get("extra_files").and_then(Value::as_array) {
            for (idx, extra) in extras.iter().enumerate() {
                if let Some(item) =
                    extract_attachment(extra, site, root, board, thread, &post_no, idx + 1)
                {
                    items.push(item);
                }
            }
        }
    }
    for item in &mut items {
        item.fields.insert("title".into(), title.clone());
    }
    items
}

#[async_trait]
impl Extractor for VichanExtractor {
    fn name(&self) -> &'static str {
        "Vichan"
    }

    fn category(&self) -> &'static str {
        "vichan"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{board}/{thread} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{time}{num:?-//} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{board}_{thread}_{tim}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported vichan URL"))?;
        match mode {
            Mode::Thread {
                site,
                root,
                board,
                thread,
            } => {
                let api_url = format!("{root}/{board}/res/{thread}.json");
                let resp = ctx.client.get_json(&api_url, &[]).await?;
                let posts = resp
                    .get("posts")
                    .and_then(Value::as_array)
                    .ok_or_else(|| anyhow!("vichan thread {board}/{thread} missing posts"))?;
                Ok(Extraction {
                    items: parse_thread_posts(posts, site, &root, &board, &thread),
                    queue: Vec::new(),
                })
            }
            Mode::Board { root, board } => {
                let api_url = format!("{root}/{board}/threads.json");
                let resp = ctx.client.get_json(&api_url, &[]).await?;
                let mut queue = Vec::new();
                if let Some(pages) = resp.as_array() {
                    for page in pages {
                        if let Some(threads) = page.get("threads").and_then(Value::as_array) {
                            for t in threads {
                                if let Some(no) = t.get("no").and_then(Value::as_u64) {
                                    queue.push(format!("{root}/{board}/res/{no}.html"));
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        for raw in [
            "https://8kun.top/a/res/12345.html",
            "https://8kun.top/a/catalog",
            "https://smuglo.li/g/res/999.html",
            "https://boards.guro.cx/b/",
        ] {
            assert!(VichanExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn resolves_8kun_and_extra_files() {
        let posts = vec![json!({
            "no": 100,
            "filename": "op",
            "ext": ".jpg",
            "tim": "abcdef01234567890",
            "extra_files": [
                { "filename": "second", "ext": ".png", "tim": "123456" }
            ]
        })];
        let items = parse_thread_posts(&posts, "8kun", "https://8kun.top", "a", "100");
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://media.128ducks.com/file_store/abcdef01234567890.jpg"
        );
        assert_eq!(items[1].url, "https://media.128ducks.com/a/src/123456.png");
    }
}
