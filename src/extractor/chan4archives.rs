use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use tokio::sync::mpsc;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://4chanarchives.com";

#[derive(Debug, Clone)]
enum Mode {
    Thread { board: String, thread: String },
    Board { board: String, page: u32 },
}

pub struct Chan4archivesExtractor;

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(s: &'a str) -> Self {
        Self { rest: s }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let start = if begin.is_empty() {
            0
        } else if let Some(pos) = self.rest.find(begin) {
            pos + begin.len()
        } else {
            return "";
        };
        let after = &self.rest[start..];
        if end.is_empty() {
            self.rest = after;
            return "";
        }
        if let Some(stop) = after.find(end) {
            self.rest = &after[stop + end.len()..];
            &after[..stop]
        } else {
            ""
        }
    }
}

fn extract_iter<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after = &text[pos + begin.len()..];
        let Some(stop) = after.find(end) else {
            break;
        };
        out.push(&after[..stop]);
        text = &after[stop + end.len()..];
    }
    out
}

fn board_thread_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<span class="postNum desktop">\s*<span><a href="([^"]+)""#).unwrap()
    })
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "4chanarchives.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["board", board, "thread", raw_thread, ..] if !board.is_empty() => {
            let thread: String = raw_thread
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if thread.is_empty() {
                None
            } else {
                Some(Mode::Thread {
                    board: (*board).to_string(),
                    thread,
                })
            }
        }
        ["board", board] if !board.is_empty() => Some(Mode::Board {
            board: (*board).to_string(),
            page: 1,
        }),
        ["board", board, page]
            if !board.is_empty() && !page.is_empty() && page.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Board {
                board: (*board).to_string(),
                page: page.parse().unwrap_or(1),
            })
        }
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
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct ParsedPost {
    no: String,
    name: String,
    time: String,
    com: String,
    url: Option<String>,
    filename: String,
    fsize: String,
    w: String,
    h: String,
    extension: String,
}

fn parse_thread_html(html: &str, board: &str, thread: &str) -> Vec<MediaItem> {
    let mut title = unescape_html(between(html, r#"property="og:title" content=""#, "\""));
    let mut posts = Vec::new();

    for post_html in extract_iter(html, r#"id="pc"#, "</blockquote>") {
        let mut cur = Cursor::new(post_html);
        let no: String = cur
            .extr("", "\"")
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        let name = unescape_html(cur.extr(r#"class="name">"#, "<"));
        let time = cur
            .extr(r#"class="dateTime postNum" >"#, "<")
            .trim_end()
            .to_string();
        let com = unescape_html(
            post_html
                .find("<blockquote")
                .and_then(|pos| post_html[pos..].split_once('>').map(|(_, r)| r))
                .unwrap_or(""),
        );

        let (url, filename, fsize, w, h, extension) = if let Some(pos) = post_html.find(">File: <") {
            let mut fcur = Cursor::new(&post_html[pos + ">File: <".len()..]);
            let raw_url = unescape_html(fcur.extr(r#"href=""#, "\""));
            let raw_name_enc = fcur.extr(">", "<");
            let raw_name = percent_decode_str(raw_name_enc)
                .decode_utf8_lossy()
                .into_owned();
            let stem = raw_name
                .rsplit_once('.')
                .map(|(s, _)| s)
                .unwrap_or(&raw_name)
                .to_string();
            let fsize = fcur.extr("(", ", ").to_string();
            let w = fcur.extr("", "x").trim().to_string();
            let h = fcur.extr("", ")").trim().to_string();
            let abs_url = join_url(ROOT, &raw_url);
            let ext = extension_from_url(&abs_url).unwrap_or_else(|| {
                abs_url
                    .rsplit_once('.')
                    .map(|(_, e)| e.to_ascii_lowercase())
                    .unwrap_or_default()
            });
            ((!raw_url.is_empty()).then_some(abs_url), stem, fsize, w, h, ext)
        } else {
            (
                None,
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            )
        };

        posts.push(ParsedPost {
            no,
            name,
            time,
            com,
            url,
            filename,
            fsize,
            w,
            h,
            extension,
        });
    }

    if let Some(op) = posts.first().filter(|_| title.is_empty()) {
        title = unescape_html(&strip_html_tags(&op.com))
            .chars()
            .take(50)
            .collect();
    }

    let mut items = Vec::new();
    for post in posts {
        let Some(media_url) = post.url else {
            continue;
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "4chanarchives".into());
        fields.insert("board".into(), board.to_string());
        fields.insert("thread".into(), thread.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("no".into(), post.no.clone());
        fields.insert("id".into(), post.no.clone());
        fields.insert("name".into(), post.name);
        fields.insert("time".into(), post.time);
        fields.insert("com".into(), post.com);
        if !post.fsize.is_empty() {
            fields.insert("fsize".into(), post.fsize);
        }
        if !post.w.is_empty() {
            fields.insert("w".into(), post.w);
        }
        if !post.h.is_empty() {
            fields.insert("h".into(), post.h);
        }
        fields.insert(
            "filename".into(),
            if post.filename.is_empty() {
                post.no
            } else {
                post.filename
            },
        );
        if !post.extension.is_empty() {
            fields.insert("extension".into(), post.extension);
        }

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: None,
        });
    }

    items
}

fn parse_board_threads(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    for cap in board_thread_re().captures_iter(html) {
        if let Some(m) = cap.get(1) {
            let href = unescape_html(m.as_str());
            if !href.is_empty() {
                out.push(join_url(ROOT, &href));
            }
        }
    }
    out
}

#[async_trait]
impl Extractor for Chan4archivesExtractor {
    fn name(&self) -> &'static str {
        "4chanarchives"
    }

    fn category(&self) -> &'static str {
        "4chanarchives"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported 4chanarchives URL: {url}"))?;
        match mode {
            Mode::Thread { .. } => {
                let out = self.extract(ctx, url).await?;
                for item in out.items {
                    if tx.send(item).is_err() {
                        break;
                    }
                }
                Ok(out.queue)
            }
            Mode::Board { board, page } => {
                let mut seen = HashSet::new();
                for pnum in (page..).take(500) {
                    let page_url = format!("{ROOT}/board/{board}/{pnum}");
                    let html = match ctx.client.get_text(&page_url, &[]).await {
                        Ok(html) => html,
                        Err(_) => break,
                    };
                    let threads = parse_board_threads(&html);
                    if threads.is_empty() {
                        break;
                    }
                    let mut fresh = 0usize;
                    for t in threads {
                        if !seen.insert(t.clone()) {
                            continue;
                        }
                        fresh += 1;
                        let thread_id = t
                            .trim_end_matches('/')
                            .rsplit('/')
                            .next()
                            .unwrap_or("")
                            .to_string();
                        let thtml = ctx.client.get_text(&t, &[]).await?;
                        for item in parse_thread_html(&thtml, &board, &thread_id) {
                            if tx.send(item).is_err() {
                                return Ok(Vec::new());
                            }
                        }
                    }
                    if fresh == 0 {
                        break;
                    }
                }
                Ok(Vec::new())
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{board}/{thread} - {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{no}-{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{board}_{thread}_{no}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported 4chanarchives URL: {url}"))?;
        match mode {
            Mode::Thread { board, thread } => {
                let page_url = format!("{ROOT}/board/{board}/thread/{thread}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_thread_html(&html, &board, &thread),
                    queue: Vec::new(),
                })
            }
            Mode::Board { board, page } => {
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for pnum in (page..).take(500) {
                    let page_url = format!("{ROOT}/board/{board}/{pnum}");
                    let html = match ctx.client.get_text(&page_url, &[]).await {
                        Ok(html) => html,
                        Err(_) => break,
                    };
                    let threads = parse_board_threads(&html);
                    if threads.is_empty() {
                        break;
                    }
                    let mut fresh = 0usize;
                    for t in threads {
                        if seen.insert(t.clone()) {
                            queue.push(t);
                            fresh += 1;
                        }
                    }
                    if fresh == 0 {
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
        assert!(matches!(
            parse_mode(&Url::parse("https://4chanarchives.com/board/a/thread/12345/").unwrap()),
            Some(Mode::Thread { board, thread }) if board == "a" && thread == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://4chanarchives.com/board/a/").unwrap()),
            Some(Mode::Board { board, page: 1 }) if board == "a"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://4chanarchives.com/board/a/2").unwrap()),
            Some(Mode::Board { board, page: 2 }) if board == "a"
        ));
        assert!(parse_mode(&Url::parse("https://4chanarchives.com/").unwrap()).is_none());
    }

    #[test]
    fn parses_thread_and_board_html() {
        let html = r#"
            <meta property="og:title" content="Archive Title &amp; More">
            <div id="pc100" class="postContainer">
                <span class="name">Anon</span>
                <span class="dateTime postNum" >01/01/23(Sun)12:00:00 </span>
                <div>File: <a href="https://4chanarchives.com/img/123.jpg">my%20pic.jpg</a> (100 KB, 640x480)</div>
                <blockquote>Hello</blockquote>
            </div>
        "#;
        let items = parse_thread_html(html, "a", "100");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://4chanarchives.com/img/123.jpg");
        assert_eq!(items[0].referer, None);
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("my pic"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("jpg"));
        assert_eq!(items[0].fields.get("w").map(String::as_str), Some("640"));
        assert_eq!(items[0].fields.get("h").map(String::as_str), Some("480"));
        assert_eq!(
            items[0].fields.get("title").map(String::as_str),
            Some("Archive Title & More")
        );

        let board_html = r#"
            <span class="postNum desktop">
                        <span><a href="https://4chanarchives.com/board/a/thread/555">No.555</a></span>
            </span>
        "#;
        assert_eq!(
            parse_board_threads(board_html),
            vec!["https://4chanarchives.com/board/a/thread/555"]
        );
    }
}
