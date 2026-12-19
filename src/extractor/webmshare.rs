use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://webmshare.com";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    video_id: String,
}

pub struct WebmshareExtractor;

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    fn next(&mut self, begin: &str, end: &str) -> &'a str {
        let Some(start) = self.rest.find(begin).map(|p| p + begin.len()) else {
            return "";
        };
        let after = &self.rest[start..];
        let Some(stop) = after.find(end) else {
            return "";
        };
        self.rest = &after[stop + end.len()..];
        &after[..stop]
    }
}

fn host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:s\d+\.)?webmshare\.com$").unwrap())
}

fn path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/(?:play/|download-webm/)?([A-Za-z0-9_]{3,})").unwrap())
}

fn parse_target(url: &Url) -> Option<Target> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !host_re().is_match(&host) {
        return None;
    }
    let caps = path_re().captures(url.path())?;
    Some(Target {
        video_id: caps[1].to_string(),
    })
}

fn ensure_https(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https:{trimmed}")
    }
}

fn parse_int_or_zero(s: &str) -> String {
    s.trim()
        .replace(',', "")
        .parse::<i64>()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "0".to_string())
}

fn parse_webmshare_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Format: "%B %d, %Y" e.g. "January 5, 2024"
    let cleaned = trimmed.replace(',', "");
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    if parts.len() == 3 {
        let month = match parts[0].to_ascii_lowercase().as_str() {
            "january" | "jan" => Some(1),
            "february" | "feb" => Some(2),
            "march" | "mar" => Some(3),
            "april" | "apr" => Some(4),
            "may" => Some(5),
            "june" | "jun" => Some(6),
            "july" | "jul" => Some(7),
            "august" | "aug" => Some(8),
            "september" | "sep" => Some(9),
            "october" | "oct" => Some(10),
            "november" | "nov" => Some(11),
            "december" | "dec" => Some(12),
            _ => None,
        };
        if let (Some(m), Ok(d), Ok(y)) = (month, parts[1].parse::<u32>(), parts[2].parse::<i32>()) {
            return format!("{y:04}-{m:02}-{d:02}T00:00:00Z");
        }
    }
    trimmed.to_string()
}

fn parse_video_page(html: &str, video_id: &str, page_url: &str) -> Result<MediaItem> {
    let mut extr = Cursor::new(html);
    let raw_title = unescape_html(extr.next("property=\"og:title\" content=\"", "\""));
    let mut title = raw_title
        .rsplit_once(" — ")
        .map(|(left, _)| left)
        .unwrap_or("")
        .to_string();
    if title == "webmshare" {
        title.clear();
    }

    let thumb = ensure_https(extr.next("property=\"og:image\" content=\"", "\""));
    let raw_video = extr.next("property=\"og:video\" content=\"", "\"");
    if raw_video.trim().is_empty() {
        bail!("missing og:video URL on {page_url}");
    }
    let video_url = ensure_https(raw_video);
    let width = parse_int_or_zero(extr.next("property=\"og:video:width\" content=\"", "\""));
    let height = parse_int_or_zero(extr.next("property=\"og:video:height\" content=\"", "\""));
    let date = parse_webmshare_date(extr.next("<small>Added ", "<"));
    let views = parse_int_or_zero(extr.next("glyphicon-eye-open\"></span>", "<"));

    let filename = if title.is_empty() {
        video_id.to_string()
    } else {
        format!("{video_id} {title}")
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "webmshare".into());
    fields.insert("title".into(), title);
    fields.insert("thumb".into(), thumb);
    fields.insert("url".into(), video_url.clone());
    fields.insert("width".into(), width);
    fields.insert("height".into(), height);
    fields.insert("date".into(), date);
    fields.insert("views".into(), views);
    fields.insert("id".into(), video_id.to_string());
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), "webm".to_string());

    Ok(MediaItem {
        url: video_url,
        fields,
        referer: Some(page_url.to_string()),
    })
}

#[async_trait]
impl Extractor for WebmshareExtractor {
    fn name(&self) -> &'static str {
        "Webmshare"
    }

    fn category(&self) -> &'static str {
        "webmshare"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    fn filename_format(&self) -> &'static str {
        "{id}{title:? //}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported Webmshare URL"))?;
        let page_url = format!("{ROOT}/{}", target.video_id);
        let html = ctx.client.get_text(&page_url, &[]).await?;
        let item = parse_video_page(&html, &target.video_id, &page_url)?;
        Ok(Extraction {
            items: vec![item],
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
            parse_target(&Url::parse("https://webmshare.com/abc123").unwrap()),
            Some(Target {
                video_id: "abc123".into(),
            })
        );
        assert_eq!(
            parse_target(&Url::parse("https://s1.webmshare.com/play/xyz_99").unwrap()),
            Some(Target {
                video_id: "xyz_99".into(),
            })
        );
        assert_eq!(
            parse_target(&Url::parse("https://webmshare.com/download-webm/vid123").unwrap()),
            Some(Target {
                video_id: "vid123".into(),
            })
        );
        assert!(parse_target(&Url::parse("https://webmshare.com/ab").unwrap()).is_none());
    }

    #[test]
    fn parses_video_html() {
        let html = r#"
            <meta property="og:title" content="Funny Clip — webmshare" />
            <meta property="og:image" content="//s1.webmshare.com/t/abc123.jpg" />
            <meta property="og:video" content="//s1.webmshare.com/abc123.webm" />
            <meta property="og:video:width" content="1280" />
            <meta property="og:video:height" content="720" />
            <small>Added March 5, 2024</small>
            <span class="glyphicon glyphicon-eye-open"></span> 42</p>
        "#;
        let item = parse_video_page(html, "abc123", "https://webmshare.com/abc123").unwrap();
        assert_eq!(item.url, "https://s1.webmshare.com/abc123.webm");
        assert_eq!(item.fields["thumb"], "https://s1.webmshare.com/t/abc123.jpg");
        assert_eq!(item.fields["title"], "Funny Clip");
        assert_eq!(item.fields["width"], "1280");
        assert_eq!(item.fields["height"], "720");
        assert_eq!(item.fields["date"], "2024-03-05T00:00:00Z");
        assert_eq!(item.fields["views"], "42");
        assert_eq!(item.fields["filename"], "abc123 Funny Clip");
        assert_eq!(item.fields["extension"], "webm");
    }
}
