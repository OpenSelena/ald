use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://4archive.org";

#[derive(Debug, Clone)]
enum Mode {
    Thread { board: String, thread: String },
    Board { board: String, page: u32 },
}

pub struct Archive4Extractor;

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

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "4archive.org" {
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
    date: String,
    com: String,
    file_url: Option<String>,
    filename: String,
    size: String,
    width: String,
    height: String,
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = (y_adj - era * 400) as u64;
    let mp = ((m + 9) % 12) as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

fn parse_iso_timestamp(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let year: i32 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    Some(days_from_civil(year, month, day) * 86400 + hour * 3600 + min * 60 + sec)
}

fn parse_thread_html(html: &str, board: &str, thread: &str) -> Vec<MediaItem> {
    let mut title = unescape_html(between(html, r#"class="subject">"#, "</span>"));
    let mut posts = Vec::new();

    for block in html.split(r#"class="postContainer"#).skip(1) {
        let mut cur = Cursor::new(block);
        let name = unescape_html(cur.extr(r#"class="name">"#, "</span>"));
        let dt_raw = {
            let first = cur.extr(r#"class="dateTime">"#, "<");
            if !first.is_empty() {
                first
            } else {
                cur.extr(r#"class="dateTime postNum" >"#, "<")
            }
        }
        .trim()
        .to_string();
        let no: String = cur
            .extr(">Post No.", "<")
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();

        let (file_url, filename, size, width, height) = if block.contains(r#"class="file""#) {
            cur.extr(r#"class="fileText""#, ">File: <a");
            let href = unescape_html(cur.extr(r#"href=""#, "\""));
            let img_name = unescape_html(cur.extr(r#"alt="Image: "#, "\""));
            let sz_raw = cur.extr(" (", ", ");
            let sz = sz_raw
                .chars()
                .take(sz_raw.chars().count().saturating_sub(1))
                .collect::<String>();
            let w = cur.extr("", "x").trim().to_string();
            let h = cur.extr("", "px").trim().to_string();
            (
                (!href.is_empty()).then(|| join_url(ROOT, &href)),
                img_name,
                sz,
                w,
                h,
            )
        } else {
            (None, String::new(), String::new(), String::new(), String::new())
        };

        cur.extr("<blockquote ", "");
        let com = unescape_html(&strip_html_tags(cur.extr(">", "</blockquote>")));

        posts.push(ParsedPost {
            no,
            name,
            date: dt_raw,
            com,
            file_url,
            filename,
            size,
            width,
            height,
        });
    }

    if let Some(op) = posts.first().filter(|_| title.is_empty()) {
        title = op.com.chars().take(50).collect();
    }

    let mut items = Vec::new();
    for post in posts {
        let Some(file_url) = post.file_url else {
            continue;
        };
        let (stem, raw_ext) = post
            .filename
            .rsplit_once('.')
            .unwrap_or((post.filename.as_str(), ""));
        let ext = if raw_ext.is_empty() {
            extension_from_url(&file_url).unwrap_or_default()
        } else {
            raw_ext.to_ascii_lowercase()
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "4archive".into());
        fields.insert("board".into(), board.to_string());
        fields.insert("thread".into(), thread.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("no".into(), post.no.clone());
        fields.insert("id".into(), post.no.clone());
        fields.insert("name".into(), post.name);
        if !post.date.is_empty() {
            if let Some(ts) = parse_iso_timestamp(&post.date) {
                fields.insert("time".into(), ts.to_string());
            }
            fields.insert("date".into(), post.date);
        }
        fields.insert("com".into(), post.com);
        if !post.size.is_empty() {
            fields.insert("size".into(), post.size);
        }
        if !post.width.is_empty() {
            fields.insert("width".into(), post.width);
        }
        if !post.height.is_empty() {
            fields.insert("height".into(), post.height);
        }
        fields.insert(
            "filename".into(),
            if stem.is_empty() {
                post.no
            } else {
                stem.to_string()
            },
        );
        if !ext.is_empty() {
            fields.insert("extension".into(), ext);
        }

        items.push(MediaItem {
            url: file_url,
            fields,
            referer: None,
        });
    }

    items
}

#[async_trait]
impl Extractor for Archive4Extractor {
    fn name(&self) -> &'static str {
        "4archive"
    }

    fn category(&self) -> &'static str {
        "4archive"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{board}/{thread} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{no} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{board}_{thread}_{no}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported 4archive URL: {url}"))?;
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
                    if !html.contains(r#"class="thread""#) {
                        break;
                    }
                    let mut fresh = 0usize;
                    for tid in extract_iter(&html, r#"class="thread" id="t"#, "\"") {
                        if tid.is_empty() {
                            continue;
                        }
                        let thread_url = format!("{ROOT}/board/{board}/thread/{tid}");
                        if seen.insert(thread_url.clone()) {
                            queue.push(thread_url);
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
            parse_mode(&Url::parse("https://4archive.org/board/a/thread/12345/").unwrap()),
            Some(Mode::Thread { board, thread }) if board == "a" && thread == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://4archive.org/board/g/").unwrap()),
            Some(Mode::Board { board, page: 1 }) if board == "g"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://4archive.org/board/g/3").unwrap()),
            Some(Mode::Board { board, page: 3 }) if board == "g"
        ));
        assert!(parse_mode(&Url::parse("https://4archive.org/").unwrap()).is_none());
    }

    #[test]
    fn parses_thread_html() {
        let html = r#"
            <span class="subject"></span>
            <div class="postContainer opContainer">
                <span class="name">Anon</span>
                <span class="dateTime">2023-11-14T12:00:00Z</span>
                <span>Post No.100</span>
                <div class="file">
                    <div class="fileText">File: <a href="https://i.4archive.org/a/1700000000.png" alt="Image: sample.png">sample.png</a> (120 KB, 800x600px)</div>
                </div>
                <blockquote class="postMessage">OP comment &amp; title</blockquote>
            </div>
            <div class="postContainer replyContainer">
                <span class="name">Anon2</span>
                <span class="dateTime postNum" >2023-11-14T12:05:00Z</span>
                <span>Post No.101</span>
                <blockquote class="postMessage">No file here</blockquote>
            </div>
        "#;
        let items = parse_thread_html(html, "a", "100");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://i.4archive.org/a/1700000000.png");
        assert_eq!(items[0].referer, None);
        assert_eq!(items[0].fields.get("no").map(String::as_str), Some("100"));
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("sample"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("png"));
        assert_eq!(items[0].fields.get("width").map(String::as_str), Some("800"));
        assert_eq!(items[0].fields.get("height").map(String::as_str), Some("600"));
        assert_eq!(
            items[0].fields.get("title").map(String::as_str),
            Some("OP comment & title")
        );
    }
}
