use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://warosu.org";

pub struct WarosuExtractor;

fn parse_route(url: &Url) -> Option<(String, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "warosu.org" && host != "www.warosu.org" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [board, "thread", thread]
            if !board.is_empty()
                && !thread.is_empty()
                && thread.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(((*board).to_string(), (*thread).to_string()))
        }
        _ => None,
    }
}

fn parse_thread_html(html: &str, board: &str, thread: &str) -> Vec<MediaItem> {
    let thread_title = unescape_html(between(html, "class=filetitle>", "<"))
        .trim()
        .to_string();
    let content = between(html, "<div class=content", "</form>");
    let scope = if content.is_empty() { html } else { content };

    let mut items = Vec::new();
    for block in scope.split("<table>") {
        if !block.contains(r#"<span class="fileinfo"#) {
            continue;
        }
        let no = between(block, "id=p", ">");
        let fileinfo = between(block, r#"<span class="fileinfo">"#, "<br>");
        let raw_filename = between(fileinfo, ", ", "<")
            .rsplit_once(", ")
            .map(|(_, f)| f)
            .unwrap_or("")
            .trim();
        let decoded_name = percent_decode_str(raw_filename).decode_utf8_lossy().into_owned();
        let orig_stem = decoded_name
            .rsplit_once('.')
            .map(|(s, _)| s)
            .unwrap_or(&decoded_name)
            .to_string();

        let after_fileinfo = block
            .split_once(r#"<span class="fileinfo">"#)
            .and_then(|(_, rest)| rest.split_once("<br>"))
            .map(|(_, rest)| rest)
            .unwrap_or(block);
        let raw_href = between(after_fileinfo, "<a href=", ">")
            .trim_matches(['"', '\''])
            .trim();
        if raw_href.is_empty() {
            continue;
        }
        let media_url = if raw_href.starts_with('/') {
            format!("{ROOT}{raw_href}")
        } else if raw_href.contains("warosu.") {
            raw_href.to_string()
        } else {
            continue;
        };

        let tail = media_url.rsplit('/').next().unwrap_or("");
        let (tim, ext) = tail.split_once('.').unwrap_or((tail, ""));

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "warosu".into());
        fields.insert("board".into(), board.to_string());
        fields.insert("thread".into(), thread.to_string());
        if !no.is_empty() {
            fields.insert("no".into(), no.to_string());
        }
        if !tim.is_empty() {
            fields.insert("tim".into(), tim.to_string());
        }
        if !thread_title.is_empty() {
            fields.insert("title".into(), thread_title.clone());
        }
        fields.insert(
            "filename".into(),
            if !orig_stem.is_empty() {
                orig_stem.to_string()
            } else if !tim.is_empty() {
                tim.to_string()
            } else {
                format!("warosu_{board}_{thread}")
            },
        );
        if !ext.is_empty() {
            fields.insert("extension".into(), ext.to_string());
        }

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/{board}/thread/{thread}")),
        });
    }
    items
}

#[async_trait]
impl Extractor for WarosuExtractor {
    fn name(&self) -> &'static str {
        "Warosu"
    }

    fn category(&self) -> &'static str {
        "warosu"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_route(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{board}/{thread} - {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{tim} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{board}_{thread}_{tim}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (board, thread) = parse_route(&url).ok_or_else(|| anyhow!("unsupported Warosu URL"))?;
        let page_url = format!("{ROOT}/{board}/thread/{thread}");
        let html = ctx.client.get_text(&page_url, &[]).await?;
        Ok(Extraction {
            items: parse_thread_html(&html, &board, &thread),
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(WarosuExtractor.matches(&Url::parse("https://warosu.org/jp/thread/12345").unwrap()));
        assert!(!WarosuExtractor.matches(&Url::parse("https://warosu.org/jp/").unwrap()));
    }

    #[test]
    fn parses_thread_media() {
        let html = r#"
            <div class=content>
            <table><td id=p123><span class="fileinfo">File: 120 KB, 800x600, sample%20art.png</span><br><a href=/jp/full_image/1700000000000.png>img</a></table>
            </form>
        "#;
        let items = parse_thread_html(html, "jp", "123");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://warosu.org/jp/full_image/1700000000000.png");
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("1700000000000 sample art"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("png"));
    }
}
