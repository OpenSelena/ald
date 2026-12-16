use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

pub struct Chan2Extractor;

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

fn parse_route(url: &Url) -> Option<(String, String, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    let server = host.strip_suffix(".2chan.net")?;
    if server.is_empty()
        || !server
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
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
                Some((server.to_string(), (*board).to_string(), thread))
            }
        }
        _ => None,
    }
}

fn strip_trailing_chars(s: &str, count: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > count {
        chars[..chars.len() - count].iter().collect()
    } else {
        String::new()
    }
}

fn parse_thread_html(html: &str, server: &str, board: &str, thread: &str) -> Vec<MediaItem> {
    let raw_title = unescape_html(between(html, "<title>", "</title>"));
    let (title, boardname_raw) = raw_title.rsplit_once(" - ").unwrap_or(("", &raw_title));
    let board_name = strip_trailing_chars(boardname_raw, 4);
    let referer = format!("https://{server}.2chan.net/{board}/res/{thread}.htm");

    let scope = between(
        html,
        r#"<div class="thre""#,
        r#"<div style="clear:left"></div>"#,
    );
    if scope.is_empty() {
        return Vec::new();
    }

    let mut items = Vec::new();
    for post_html in scope.split("<table border=0>") {
        let mut p = Cursor::new(post_html);
        let post_subject = unescape_html(p.extr(r#"class="csb">"#, "<"));
        let name = unescape_html(p.extr(r#"class="cnm">"#, "<"))
            .trim()
            .to_string();
        let now = p.extr(r#"class="cnw">"#, "<").to_string();
        let no = p.extr(r#"class="cno">No."#, "<").to_string();
        p.extr("<blockquote", "");
        let com = p.extr(">", "</blockquote>").to_string();

        let path = between(post_html, r#"<a href="/"#, "\"");
        if path.is_empty() || path.starts_with("bin/jump") {
            continue;
        }

        let mut img_cur = Cursor::new(post_html);
        img_cur.extr("_blank", "");
        let orig_filename = img_cur.extr(">", "<").trim();
        let fsize = img_cur.extr("(", " ");
        if orig_filename.is_empty() {
            continue;
        }

        let (tim, ext) = orig_filename.split_once('.').unwrap_or((orig_filename, ""));
        let time = strip_trailing_chars(tim, 3);
        let media_url = format!("https://{server}.2chan.net/{board}/src/{orig_filename}");

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "2chan".into());
        fields.insert("server".into(), server.to_string());
        fields.insert("board".into(), board.to_string());
        fields.insert("board_name".into(), board_name.clone());
        fields.insert("thread".into(), thread.to_string());
        fields.insert("title".into(), title.to_string());
        fields.insert("post".into(), post_subject);
        fields.insert("name".into(), name);
        fields.insert("now".into(), now);
        fields.insert("no".into(), no);
        fields.insert("com".into(), com);
        fields.insert("id".into(), tim.to_string());
        fields.insert("tim".into(), tim.to_string());
        fields.insert("time".into(), time);
        fields.insert("filename".into(), tim.to_string());
        if !fsize.is_empty() {
            fields.insert("fsize".into(), fsize.to_string());
        }
        if !ext.is_empty() {
            fields.insert("ext".into(), format!(".{ext}"));
            fields.insert("extension".into(), ext.to_ascii_lowercase());
        }

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.clone()),
        });
    }

    items
}

#[async_trait]
impl Extractor for Chan2Extractor {
    fn name(&self) -> &'static str {
        "2chan"
    }

    fn category(&self) -> &'static str {
        "2chan"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_route(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{board_name}/{thread}"
    }

    fn filename_format(&self) -> &'static str {
        "{tim}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{board}_{thread}_{tim}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (server, board, thread) =
            parse_route(&url).ok_or_else(|| anyhow!("unsupported 2chan URL: {url}"))?;
        let page_url = format!("https://{server}.2chan.net/{board}/res/{thread}.htm");
        let html = ctx.client.get_text(&page_url, &[]).await?;
        Ok(Extraction {
            items: parse_thread_html(&html, &server, &board, &thread),
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert_eq!(
            parse_route(&Url::parse("https://dec.2chan.net/12/res/12345.htm").unwrap()),
            Some(("dec".into(), "12".into(), "12345".into()))
        );
        assert_eq!(
            parse_route(&Url::parse("https://img.2chan.net/b/res/999").unwrap()),
            Some(("img".into(), "b".into(), "999".into()))
        );
        assert!(parse_route(&Url::parse("https://dec.2chan.net/12/futaba.htm").unwrap()).is_none());
        assert!(parse_route(&Url::parse("https://2chan.net/12/res/12345.htm").unwrap()).is_none());
    }

    #[test]
    fn parses_thread_html() {
        let html = r#"
            <html><head><title>スレタイ - 二次元裏 ふたば</title></head><body>
            <div class="thre" data-res="100">
                <a href="/12/src/1700000000123.jpg" target="_blank">1700000000123.jpg</a>-(12345 B)
                <span class="csb">Subject</span>
                <span class="cnm"> Name </span>
                <span class="cnw">23/11/14(Tue)12:00:00</span>
                <span class="cno">No.100</span>
                <blockquote>OP text</blockquote>
            <table border=0><tr><td>
                <span class="csb"></span>
                <span class="cnm">Anon</span>
                <span class="cnw">23/11/14(Tue)12:01:00</span>
                <span class="cno">No.101</span>
                <blockquote>no image</blockquote>
            </td></tr></table>
            <table border=0><tr><td>
                <a href="/bin/jump.php?https://example.com" target="_blank">jump</a>
                <span class="cno">No.102</span>
                <blockquote>jump link</blockquote>
            </td></tr></table>
            <table border=0><tr><td>
                <span class="csb"></span>
                <span class="cnm">Anon2</span>
                <span class="cnw">23/11/14(Tue)12:02:00</span>
                <span class="cno">No.103</span>
                <a href="/12/src/1700000000456.png" target=_blank>1700000000456.png</a>-(6789 B)
                <blockquote>reply</blockquote>
            </td></tr></table>
            <div style="clear:left"></div>
            </body></html>
        "#;
        let items = parse_thread_html(html, "dec", "12", "100");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://dec.2chan.net/12/src/1700000000123.jpg");
        assert_eq!(items[0].fields.get("board_name").map(String::as_str), Some("二次元裏"));
        assert_eq!(items[0].fields.get("tim").map(String::as_str), Some("1700000000123"));
        assert_eq!(items[0].fields.get("time").map(String::as_str), Some("1700000000"));
        assert_eq!(items[0].fields.get("fsize").map(String::as_str), Some("12345"));
        assert_eq!(items[1].url, "https://dec.2chan.net/12/src/1700000000456.png");
    }
}
