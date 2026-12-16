use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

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

pub struct Chen2Extractor;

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

fn resolve_instance(url: &Url) -> Option<(Instance, Url)> {
    if url.scheme() == "chen2" {
        let inner_raw = url.as_str().strip_prefix("chen2:")?;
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
        "sturdychan.help" | "2chen.moe" | "2chen.club" => ("sturdychan", "https://sturdychan.help"),
        "schan.help" => ("schan", "https://schan.help"),
        _ => return None,
    };
    Some((
        Instance {
            category: category.to_string(),
            root: root.to_string(),
            custom_scheme: false,
        },
        url.clone(),
    ))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (inst, inner) = resolve_instance(url)?;
    let segments: Vec<&str> = inner.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [board, thread]
            if !board.is_empty()
                && !thread.is_empty()
                && thread.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Thread {
                inst,
                board: (*board).to_string(),
                thread: (*thread).to_string(),
            })
        }
        [board] | [board, "catalog"] if !board.is_empty() => Some(Mode::Board {
            inst,
            board: (*board).to_string(),
        }),
        _ => None,
    }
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

fn parse_2chen_datetime(raw: &str) -> Option<(i64, String)> {
    // Format: "01 Dec 2023 (Fri) 12:34:56"
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() < 5 {
        return None;
    }
    let day: u32 = parts[0].parse().ok()?;
    let month: u32 = match parts[1] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i32 = parts[2].parse().ok()?;
    let mut hms = parts[4].split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;
    let days = days_from_civil(year, month, day);
    let ts = days * 86400 + hour * 3600 + minute * 60 + second;
    let iso = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z");
    Some((ts, iso))
}

fn parse_thread_html(html: &str, inst: &Instance, url_board: &str, thread: &str) -> Vec<MediaItem> {
    let mut top = Cursor::new(html);
    let page_board = top.extr(r#"class="board">/"#, "/<");
    let title = unescape_html(top.extr("<h3>", "</h3>"));
    let board = if page_board.is_empty() {
        url_board
    } else {
        page_board
    };
    let referer = format!("{}/{url_board}/{thread}", inst.root);

    let mut items = Vec::new();
    for post_html in extract_iter(html, r#"class="glass media"#, "</article>") {
        let mut p = Cursor::new(post_html);
        let name = unescape_html(p.extr("<span>", "</span>"));
        let raw_time = p.extr("<time", "<");
        let date_str = raw_time.split_once('>').map(|(_, r)| r).unwrap_or("");
        let no = p.extr(r##"href="#p"##, "\"");
        let raw_filename = unescape_html(p.extr(r#"download=""#, "\""));
        let figure = p.extr("<figure>", "</");
        let raw_href = between(figure, r#"href=""#, "\"");
        let hash = p.extr(r#"data-hash=""#, "\"");

        if raw_href.is_empty() {
            continue;
        }
        let abs_url = join_url(&inst.root, raw_href);
        let media_url = abs_url.split('?').next().unwrap_or(&abs_url).to_string();

        let (stem, raw_ext) = raw_filename
            .rsplit_once('.')
            .unwrap_or((raw_filename.as_str(), ""));
        let ext = if raw_ext.is_empty() {
            extension_from_url(&media_url).unwrap_or_default()
        } else {
            raw_ext.to_ascii_lowercase()
        };

        let (ts, iso) = parse_2chen_datetime(date_str).unwrap_or((0, String::new()));

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), inst.category.clone());
        fields.insert("board".into(), board.to_string());
        fields.insert("thread".into(), thread.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("name".into(), name);
        fields.insert("no".into(), no.to_string());
        fields.insert("id".into(), no.to_string());
        if !hash.is_empty() {
            fields.insert("hash".into(), hash.to_string());
        }
        if !iso.is_empty() {
            fields.insert("date".into(), iso);
        }
        fields.insert("time".into(), ts.to_string());
        fields.insert(
            "filename".into(),
            if stem.is_empty() {
                no.to_string()
            } else {
                stem.to_string()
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

fn parse_board_html(html: &str, inst: &Instance) -> Vec<String> {
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for path in extract_iter(html, r#"<figure><a href=""#, "\"") {
        if path.is_empty() {
            continue;
        }
        let full = join_url(&inst.root, path);
        let queued = if inst.custom_scheme {
            format!("chen2:{full}")
        } else {
            full
        };
        if seen.insert(queued.clone()) {
            queue.push(queued);
        }
    }
    queue
}

#[async_trait]
impl Extractor for Chen2Extractor {
    fn name(&self) -> &'static str {
        "2chen"
    }

    fn category(&self) -> &'static str {
        "2chen"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{board}/{thread} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{time} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{board}_{thread}_{no}_{time}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported 2chen URL: {url}"))?;
        match mode {
            Mode::Thread {
                inst,
                board,
                thread,
            } => {
                let page_url = format!("{}/{board}/{thread}", inst.root);
                let (status, html) = ctx.client.get_text_status(&page_url, &[]).await?;
                if status == 404 {
                    bail!("2chen thread {board}/{thread} not found (404)");
                }
                if status >= 400 {
                    bail!("GET {page_url} failed with status {status}");
                }
                Ok(Extraction {
                    items: parse_thread_html(&html, &inst, &board, &thread),
                    queue: Vec::new(),
                })
            }
            Mode::Board { inst, board } => {
                let page_url = format!("{}/{board}/catalog", inst.root);
                let (status, html) = ctx.client.get_text_status(&page_url, &[]).await?;
                if status == 404 {
                    bail!("2chen board {board} not found (404)");
                }
                if status >= 400 {
                    bail!("GET {page_url} failed with status {status}");
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_board_html(&html, &inst),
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
            parse_mode(&Url::parse("https://sturdychan.help/a/12345/").unwrap()),
            Some(Mode::Thread { inst, board, thread })
            if inst.category == "sturdychan" && board == "a" && thread == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://2chen.moe/b/catalog").unwrap()),
            Some(Mode::Board { inst, board })
            if inst.category == "sturdychan" && inst.root == "https://sturdychan.help" && board == "b"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://schan.help/g/").unwrap()),
            Some(Mode::Board { inst, board })
            if inst.category == "schan" && board == "g"
        ));
    }

    #[test]
    fn parses_thread_and_board_html() {
        let html = r##"
            <div class="board">/a/</div>
            <h3>Cool &amp; Thread</h3>
            <article class="glass media">
                <span>Anon</span>
                <time datetime="2023-12-01">01 Dec 2023 (Fri) 12:34:56</time>
                <a href="#p42">42</a>
                <a download="my pic.png" href="/assets/pic.png?v=1">dl</a>
                <figure><a href="/assets/pic.png?v=1"></a></figure>
                <span data-hash="abc123"></span>
            </article>
        "##;
        let inst = Instance {
            category: "sturdychan".into(),
            root: "https://sturdychan.help".into(),
            custom_scheme: false,
        };
        let items = parse_thread_html(html, &inst, "a", "42");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://sturdychan.help/assets/pic.png");
        assert_eq!(items[0].fields.get("title").map(String::as_str), Some("Cool & Thread"));
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("my pic"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("png"));
        assert_eq!(items[0].fields.get("hash").map(String::as_str), Some("abc123"));
        assert_eq!(items[0].fields.get("time").map(String::as_str), Some("1701434096"));

        let cat = r#"<figure><a href="/a/100"></a></figure><figure><a href="/a/101"></a></figure>"#;
        let queue = parse_board_html(cat, &inst);
        assert_eq!(
            queue,
            vec!["https://sturdychan.help/a/100", "https://sturdychan.help/a/101"]
        );
    }
}
