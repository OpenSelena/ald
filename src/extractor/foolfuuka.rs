use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Thread {
        site: &'static str,
        root: &'static str,
        board: String,
        thread: String,
    },
    Board {
        root: &'static str,
        board: String,
        page: Option<u32>,
    },
    Search {
        site: &'static str,
        root: &'static str,
        params: Vec<(String, String)>,
    },
    Gallery {
        site: &'static str,
        root: &'static str,
        board: String,
        page: Option<u32>,
    },
}

pub struct FoolfuukaExtractor;

fn match_site(url: &Url) -> Option<(&'static str, &'static str)> {
    let host = url.host_str()?.to_ascii_lowercase();
    match host.as_str() {
        "archive.4plebs.org" | "4plebs.org" => Some(("4plebs", "https://archive.4plebs.org")),
        "archived.moe" => Some(("archivedmoe", "https://archived.moe")),
        "archiveofsins.com" | "www.archiveofsins.com" => {
            Some(("archiveofsins", "https://archiveofsins.com"))
        }
        "arch.b4k.dev" | "arch.b4k.co" => Some(("b4k", "https://arch.b4k.dev")),
        "desuarchive.org" => Some(("desuarchive", "https://desuarchive.org")),
        "boards.fireden.net" => Some(("fireden", "https://boards.fireden.net")),
        "archive.palanq.win" => Some(("palanq", "https://archive.palanq.win")),
        "rbt.asia" | "archive.rebeccablacktech.com" | "rebeccablacktech.com" => {
            Some(("rbt", "https://rbt.asia"))
        }
        "thebarchive.com" => Some(("thebarchive", "https://thebarchive.com")),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (site, root) = match_site(url)?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [board, "thread", thread]
            if !board.is_empty()
                && !thread.is_empty()
                && thread.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Thread {
                site,
                root,
                board: (*board).to_string(),
                thread: (*thread).to_string(),
            })
        }
        [board, "gallery"] if !board.is_empty() => Some(Mode::Gallery {
            site,
            root,
            board: (*board).to_string(),
            page: None,
        }),
        [board, "gallery", page]
            if !board.is_empty() && page.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Gallery {
                site,
                root,
                board: (*board).to_string(),
                page: page.parse().ok(),
            })
        }
        [board, "search", rest @ ..]
            if !board.is_empty() && rest.len() >= 2 && rest.len().is_multiple_of(2) =>
        {
            let mut params = Vec::new();
            let (pairs, _) = rest.as_chunks::<2>();
            for pair in pairs {
                let key = pair[0].to_string();
                let val = percent_decode_str(pair[1]).decode_utf8_lossy().into_owned();
                params.push((key, val));
            }
            if *board != "_" {
                params.push(("boards".into(), (*board).to_string()));
            }
            Some(Mode::Search { site, root, params })
        }
        [board] if !board.is_empty() && *board != "_" => Some(Mode::Board {
            root,
            board: (*board).to_string(),
            page: None,
        }),
        [board, page] if !board.is_empty() && page.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Board {
                root,
                board: (*board).to_string(),
                page: page.parse().ok(),
            })
        }
        [board, "page", page] if !board.is_empty() && page.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Board {
                root,
                board: (*board).to_string(),
                page: page.parse().ok(),
            })
        }
        _ => None,
    }
}

fn rewrite_redirect_url(url: &str, board: &str, site: &str) -> String {
    if url.starts_with("https://thebarchive.com/") {
        if let Some(stripped) = url.strip_suffix(".webm") {
            return format!("{stripped}.web");
        }
        return url.to_string();
    }
    if site != "archivedmoe" {
        return url.to_string();
    }
    let Some((path, filename)) = url.rsplit_once('/') else {
        return url.to_string();
    };
    let domain = match board {
        "3" | "biz" | "ck" | "diy" | "fa" | "ic" | "jp" | "lit" | "sci" => Some("warosu.org"),
        "tg" => Some("archive.4plebs.org"),
        _ => None,
    };
    if let Some(d) = domain {
        return format!("https://{d}/{board}/full_image/{filename}");
    }
    if path.contains("b4k.") || path.contains("desuarchive.") || path.contains("palanq.") {
        if let Some((stem, ext)) = filename.rsplit_once('.') {
            if stem.len() > 13 {
                let prefix: String = stem.chars().take(13).collect();
                return format!("{path}/{prefix}.{ext}");
            }
        }
    }
    url.to_string()
}

async fn resolve_post_item(
    ctx: &Ctx<'_>,
    post: &Value,
    site: &str,
    root: &str,
    search_hint: Option<&str>,
) -> Option<MediaItem> {
    let media = post.get("media").filter(|m| !m.is_null())?;
    let board = post
        .pointer("/board/shortname")
        .and_then(Value::as_str)
        .unwrap_or("archive");
    let mut url = media
        .get("media_link")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if url.is_empty() {
        let remote = media
            .get("remote_media_link")
            .and_then(Value::as_str)
            .unwrap_or("");
        if remote.is_empty() {
            return None;
        }
        let media_orig = media.get("media_orig").and_then(Value::as_str).unwrap_or("");
        if site == "b4k" {
            url = remote.to_string();
        } else if matches!(board, "wsg" | "gif") && !media_orig.is_empty() {
            url = format!("https://i.4cdn.org/{board}/{media_orig}");
        } else {
            let page = ctx.client.get_text(remote, &[]).await.ok()?;
            let refreshed = unescape_html(between(&page, r#"http-equiv="Refresh" content="0; url="#, "\""));
            if refreshed.is_empty() {
                return None;
            }
            url = rewrite_redirect_url(&refreshed, board, site);
        }
    }

    if url.starts_with('/') {
        url = format!("{root}{url}");
    }
    if url.is_empty() {
        return None;
    }

    let media_name = media.get("media").and_then(Value::as_str).unwrap_or("");
    let (_, ext_from_media) = media_name.rsplit_once('.').unwrap_or((media_name, ""));
    let display_name = media
        .get("media_filename")
        .and_then(Value::as_str)
        .unwrap_or(media_name);
    let (fname_stem, _) = display_name.rsplit_once('.').unwrap_or((display_name, ""));
    let timestamp_ms = media
        .get("media_orig")
        .and_then(Value::as_str)
        .and_then(|s| s.rsplit_once('.').map(|(ts, _)| ts))
        .unwrap_or("");
    let num = post
        .get("num")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();
    let thread_num = post
        .get("thread_num")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), site.to_string());
    fields.insert(
        "board".into(),
        serde_json::json!({"shortname": board}).to_string(),
    );
    fields.insert("board_short".into(), board.to_string());
    if !num.is_empty() {
        fields.insert("num".into(), num);
    }
    if !thread_num.is_empty() {
        fields.insert("thread_num".into(), thread_num);
    }
    if !timestamp_ms.is_empty() {
        fields.insert("timestamp_ms".into(), timestamp_ms.to_string());
    }
    let timestamp = post
        .get("timestamp")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();
    if !timestamp.is_empty() {
        fields.insert("timestamp".into(), timestamp);
    }
    if let Some(hint) = search_hint.filter(|s| !s.is_empty()) {
        fields.insert("search".into(), hint.to_string());
    }
    fields.insert("filename_media".into(), fname_stem.to_string());
    fields.insert("filename".into(), fname_stem.to_string());
    if let Some(title) = post.get("title").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        fields.insert("title".into(), title.to_string());
    }
    if let Some(comment) = post.get("comment").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        fields.insert("comment".into(), comment.to_string());
    }
    if !ext_from_media.is_empty() {
        fields.insert("extension".into(), ext_from_media.to_string());
    }

    Some(MediaItem {
        url,
        fields,
        referer: if site == "archivedmoe" {
            None
        } else {
            Some(format!("{root}/"))
        },
    })
}

fn encode_search_query(params: &[(String, String)], page: u32) -> String {
    let mut ser = Serializer::new(String::new());
    let has_filter = params.iter().any(|(k, _)| k == "filter");
    for (k, v) in params {
        if k != "page" {
            ser.append_pair(k, v);
        }
    }
    if !has_filter {
        ser.append_pair("filter", "text");
    }
    ser.append_pair("page", &page.to_string());
    ser.finish()
}

#[async_trait]
impl Extractor for FoolfuukaExtractor {
    fn name(&self) -> &'static str {
        "FoolFuuka"
    }

    fn category(&self) -> &'static str {
        "foolfuuka"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{timestamp_ms} {filename_media}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{board[shortname]}_{num}_{timestamp}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_foolfuuka_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_foolfuuka_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }
}

async fn extract_foolfuuka_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported FoolFuuka URL"))?;
        match mode {
            Mode::Thread {
                site,
                root,
                board,
                thread,
            } => {
                let api_url = format!("{root}/_/api/chan/thread/?board={board}&num={thread}");
                let resp = ctx.client.get_json(&api_url, &[]).await?;
                let thread_obj = resp
                    .get(&thread)
                    .ok_or_else(|| anyhow!("foolfuuka thread {board}/{thread} missing"))?;
                let mut posts = Vec::new();
                if let Some(op) = thread_obj.get("op") {
                    posts.push(op.clone());
                }
                if let Some(map) = thread_obj.get("posts").and_then(Value::as_object) {
                    let mut replies: Vec<Value> = map.values().cloned().collect();
                    replies.sort_by_key(|p| p.get("timestamp").and_then(Value::as_u64).unwrap_or(0));
                    posts.extend(replies);
                }
                let mut items = Vec::new();
                for post in &posts {
                    if let Some(mut item) = resolve_post_item(ctx, post, site, root, None).await {
                        item.fields.insert(
                            "_directory_format".into(),
                            "{category}/{board[shortname]}/{thread_num} {title|comment[:50]}".into(),
                        );
                        items.push(item);
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Board { root, board, page } => {
                let start = page.unwrap_or(1);
                let mut queue = Vec::new();
                for pnum in (start..).take(200) {
                    let api_url = format!("{root}/_/api/chan/index/?board={board}&page={pnum}");
                    let Ok(resp) = ctx.client.get_json(&api_url, &[]).await else {
                        break;
                    };
                    let Some(map) = resp.as_object() else {
                        break;
                    };
                    if map.is_empty() {
                        break;
                    }
                    for num in map.keys() {
                        queue.push(format!("{root}/{board}/thread/{num}"));
                    }
                    if page.is_some() {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { site, root, params } => {
                let start_page = params
                    .iter()
                    .find(|(k, _)| k == "page")
                    .and_then(|(_, v)| v.parse::<u32>().ok())
                    .unwrap_or(1);
                let search_text = params
                    .iter()
                    .find(|(k, _)| k == "text")
                    .map(|(_, v)| v.clone());
                let mut items = Vec::new();
                let mut produced = 0usize;
                for pnum in (start_page..).take(100) {
                    let qs = encode_search_query(&params, pnum);
                    let api_url = format!("{root}/_/api/chan/search/?{qs}");
                    let resp = match ctx.client.get_json(&api_url, &[]).await {
                        Ok(r) => r,
                        Err(err) => {
                            if tx.is_some() && produced > 0 {
                                eprintln!("[{site}] search page {pnum} failed ({err:#}), keeping {produced} emitted items");
                            }
                            break;
                        }
                    };
                    if resp.get("error").is_some() {
                        break;
                    }
                    let posts = resp
                        .pointer("/0/posts")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut batch = Vec::new();
                    for post in &posts {
                        if let Some(mut item) =
                            resolve_post_item(ctx, post, site, root, search_text.as_deref()).await
                        {
                            item.fields.insert(
                                "_directory_format".into(),
                                "{category}/search/{search}".into(),
                            );
                            batch.push(item);
                        }
                    }
                    if tx.is_some() {
                        let sent = batch.len();
                        produced += sent;
                        eprintln!("[{site}] search fetched page {pnum} (+{sent} items, {produced} total)");
                        if let Some(sender) = tx {
                            for item in batch {
                                if sender.send(item).is_err() {
                                    return Ok(Extraction { items: Vec::new(), queue: Vec::new() });
                                }
                            }
                        }
                    } else {
                        items.extend(batch);
                    }
                    if posts.len() <= 3 {
                        break;
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Gallery {
                site,
                root,
                board,
                page,
            } => {
                let start = page.unwrap_or(1);
                let mut items = Vec::new();
                let mut produced = 0usize;
                for pnum in (start..).take(200) {
                    let api_url = format!("{root}/_/api/chan/gallery/?board={board}&page={pnum}");
                    let resp = match ctx.client.get_json(&api_url, &[]).await {
                        Ok(r) => r,
                        Err(err) => {
                            if tx.is_some() && produced > 0 {
                                eprintln!("[{site}] gallery page {pnum} failed ({err:#}), keeping {produced} emitted items");
                            }
                            break;
                        }
                    };
                    let Some(posts) = resp.as_array() else {
                        break;
                    };
                    if posts.is_empty() {
                        break;
                    }
                    let mut batch = Vec::new();
                    for post in posts {
                        if let Some(mut item) = resolve_post_item(ctx, post, site, root, None).await {
                            item.fields.insert(
                                "_directory_format".into(),
                                "{category}/{board}/gallery".into(),
                            );
                            batch.push(item);
                        }
                    }
                    if tx.is_some() {
                        let sent = batch.len();
                        produced += sent;
                        eprintln!("[{site}] gallery fetched page {pnum} (+{sent} items, {produced} total)");
                        if let Some(sender) = tx {
                            for item in batch {
                                if sender.send(item).is_err() {
                                    return Ok(Extraction { items: Vec::new(), queue: Vec::new() });
                                }
                            }
                        }
                    } else {
                        items.extend(batch);
                    }
                    if page.is_some() {
                        break;
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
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
            "https://archived.moe/a/thread/123456/",
            "https://archive.4plebs.org/tg/page/2",
            "https://desuarchive.org/g/gallery/1",
            "https://arch.b4k.dev/_/search/text/rust/",
        ] {
            assert!(FoolfuukaExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[tokio::test]
    async fn resolves_archivedmoe_and_direct_media() {
        assert_eq!(
            rewrite_redirect_url("https://i.4cdn.org/tg/1700000000000.png", "tg", "archivedmoe"),
            "https://archive.4plebs.org/tg/full_image/1700000000000.png"
        );
        assert_eq!(
            rewrite_redirect_url("https://desuarchive.org/g/full_image/1234567890123_extra.jpg", "g", "archivedmoe"),
            "https://desuarchive.org/g/full_image/1234567890123.jpg"
        );
        use clap::Parser;
        let cfg = crate::config::RuntimeConfig::from_cli(&crate::cli::Cli::parse_from(["ald"]))
            .unwrap();
        let client = crate::http::Client::new(None, None, 0, None).unwrap();
        let ctx = Ctx {
            client: &client,
            config: &cfg,
        };
        let post = json!({
            "num": 100,
            "thread_num": 100,
            "board": { "shortname": "a" },
            "media": {
                "media": "1700000000000s.jpg",
                "media_orig": "1700000000000.jpg",
                "media_filename": "art.jpg",
                "media_link": "/a/full_image/1700000000000.jpg"
            }
        });
        let item = resolve_post_item(&ctx, &post, "4plebs", "https://archive.4plebs.org", None)
            .await
            .unwrap();
        assert_eq!(
            item.url,
            "https://archive.4plebs.org/a/full_image/1700000000000.jpg"
        );
    }
}
