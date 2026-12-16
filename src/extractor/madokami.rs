use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://manga.madokami.al";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    path: String,
}

struct ChapterRow {
    chapter_id: String,
    path: String,
    chapter_string: String,
    size: String,
    date: String,
}

pub struct MadokamiExtractor;

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    fn next_opt(&mut self, begin: &str, end: &str) -> Option<&'a str> {
        let start = self.rest.find(begin).map(|p| p + begin.len())?;
        let after = &self.rest[start..];
        let stop = after.find(end)?;
        self.rest = &after[stop + end.len()..];
        Some(&after[..stop])
    }

    fn next(&mut self, begin: &str, end: &str) -> &'a str {
        self.next_opt(begin, end).unwrap_or("")
    }
}

fn target_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^/Manga/([A-Za-z0-9_]/[A-Za-z0-9_]{2}/[A-Za-z0-9_]{4}/.+)$").unwrap()
    })
}

fn chstr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)((?:v(?:ol)?\.?\s*(\d+))(?:\s+ch?\.?\s*(\d+)(?:-(\d+))?)?)").unwrap()
    })
}

fn chstr_min_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(ch?\.?\s*(\d+)(?:-(\d+))?)").unwrap())
}

fn parse_target(url: &Url) -> Option<Target> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "manga.madokami.al" {
        return None;
    }
    let caps = target_re().captures(url.path())?;
    Some(Target {
        path: caps[1].to_string(),
    })
}

fn split_html(fragment: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = fragment;
    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            let text = unescape_html(&rest[..lt]);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            let after_lt = &rest[lt + 1..];
            match after_lt.find('>') {
                Some(gt) => rest = &after_lt[gt + 1..],
                None => break,
            }
        } else {
            let text = unescape_html(rest);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            break;
        }
    }
    parts
}

fn parse_int_or_zero(s: &str) -> String {
    s.trim()
        .parse::<i64>()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "0".to_string())
}

fn parse_bytes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "0".to_string();
    }
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let num: f64 = match trimmed[..split_idx].parse() {
        Ok(v) => v,
        Err(_) => return "0".to_string(),
    };
    let unit = trimmed[split_idx..].trim().to_ascii_lowercase();
    let mult: f64 = if unit.starts_with('k') {
        1024.0
    } else if unit.starts_with('m') {
        1024.0 * 1024.0
    } else if unit.starts_with('g') {
        1024.0 * 1024.0 * 1024.0
    } else if unit.starts_with('t') {
        1024.0 * 1024.0 * 1024.0 * 1024.0
    } else {
        1.0
    };
    ((num * mult).round() as u64).to_string()
}

fn stem_from_url(url: &str) -> String {
    let seg = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("");
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    decoded
        .rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| decoded.into_owned())
}

fn parse_manga_page(
    page: &str,
    page_url: &str,
    auth_header: &str,
    chapter_reverse: bool,
) -> Vec<MediaItem> {
    let mut extr = Cursor::new(page);
    let mut rows = Vec::new();
    while let Some(cid) = extr.next_opt("<tr data-record=\"", "\"") {
        let chapter_id = parse_int_or_zero(cid);
        let path = unescape_html(extr.next("href=\"", "\""));
        let chapter_string = unescape_html(extr.next(">", "<"));
        let size = parse_bytes(extr.next("<td>", "</td>"));
        let date = extr.next("<td>", "</td>").trim().to_string();
        rows.push(ChapterRow {
            chapter_id,
            path,
            chapter_string,
            size,
            date,
        });
    }

    if chapter_reverse {
        rows.reverse();
    }

    let manga = unescape_html(extr.next("itemprop=\"name\">", "<"));
    let year = parse_int_or_zero(extr.next("itemprop=\"datePublished\" content=\"", "-"));
    let staff_raw = extr.next("<p class=\"staff", "</p>");
    let staff_inner = staff_raw.split_once('>').map_or(staff_raw, |(_, r)| r);
    let author = split_html(staff_inner)
        .into_iter()
        .skip(1)
        .step_by(2)
        .collect::<Vec<_>>()
        .join(", ");
    let genre = split_html(extr.next("<h3>Genres</h3>", "</div>")).join(", ");
    let tags = split_html(extr.next("<h3>Tags</h3>", "</div>")).join(", ");
    let complete = extr
        .next("span class=\"scanstatus\">", "<")
        .trim()
        .eq_ignore_ascii_case("yes");

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let (chapter_string, volume, chapter, chapter_end) =
            if let Some(caps) = chstr_re().captures(&row.chapter_string) {
                (
                    caps[1].to_string(),
                    parse_int_or_zero(&caps[2]),
                    caps.get(3)
                        .map(|m| parse_int_or_zero(m.as_str()))
                        .unwrap_or_else(|| "0".to_string()),
                    caps.get(4)
                        .map(|m| parse_int_or_zero(m.as_str()))
                        .unwrap_or_else(|| "0".to_string()),
                )
            } else if let Some(caps) = chstr_min_re().captures(&row.chapter_string) {
                (
                    caps[1].to_string(),
                    "0".to_string(),
                    parse_int_or_zero(&caps[2]),
                    caps.get(3)
                        .map(|m| parse_int_or_zero(m.as_str()))
                        .unwrap_or_else(|| "0".to_string()),
                )
            } else {
                (
                    row.chapter_string.clone(),
                    "0".to_string(),
                    "0".to_string(),
                    "0".to_string(),
                )
            };

        let file_url = join_url(ROOT, &row.path);
        let filename = stem_from_url(&file_url);
        let extension = extension_from_url(&file_url).unwrap_or_else(|| "zip".to_string());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "madokami".into());
        fields.insert("manga".into(), manga.clone());
        fields.insert("year".into(), year.clone());
        fields.insert("author".into(), author.clone());
        fields.insert("genre".into(), genre.clone());
        fields.insert("tags".into(), tags.clone());
        fields.insert("complete".into(), complete.to_string());
        fields.insert("chapter_id".into(), row.chapter_id);
        fields.insert("path".into(), row.path);
        fields.insert("chapter_string".into(), chapter_string);
        fields.insert("size".into(), row.size);
        fields.insert("date".into(), row.date);
        fields.insert("volume".into(), volume);
        fields.insert("chapter".into(), chapter);
        fields.insert("chapter_end".into(), chapter_end);
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), extension);
        fields.insert("_http_auth".into(), auth_header.to_string());

        items.push(MediaItem {
            url: file_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

#[async_trait]
impl Extractor for MadokamiExtractor {
    fn name(&self) -> &'static str {
        "Madokami"
    }

    fn category(&self) -> &'static str {
        "madokami"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{manga}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{chapter_id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported Madokami URL"))?;
        let username = ctx
            .config
            .extractor_value("madokami", "username")
            .and_then(Value::as_str)
            .unwrap_or("");
        let password = ctx
            .config
            .extractor_value("madokami", "password")
            .and_then(Value::as_str)
            .unwrap_or("");
        if username.is_empty() || password.is_empty() {
            bail!(
                "madokami requires username and password (set extractor.madokami.username and extractor.madokami.password)"
            );
        }

        let auth_header = format!("Basic {}", STANDARD.encode(format!("{username}:{password}")));
        let page_url = format!("{ROOT}/Manga/{}", target.path);
        let page = ctx
            .client
            .get_text(&page_url, &[("Authorization", auth_header.as_str())])
            .await?;
        let chapter_reverse = ctx
            .config
            .extractor_value("madokami", "chapter-reverse")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        Ok(Extraction {
            items: parse_manga_page(&page, &page_url, &auth_header, chapter_reverse),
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
            parse_target(
                &Url::parse("https://manga.madokami.al/Manga/A/AB/ABCD/ABCDE_TITLE").unwrap()
            ),
            Some(Target {
                path: "A/AB/ABCD/ABCDE_TITLE".into(),
            })
        );
        assert!(parse_target(&Url::parse("https://manga.madokami.al/").unwrap()).is_none());
    }

    #[test]
    fn parses_manga_table_and_auth() {
        let html = r##"
            <table>
            <tr data-record="101"><td><a href="/Manga/A/AB/ABCD/Title%20v01%20c01-03.cbz">Title v01 c01-03.cbz</a></td><td>12.5 MB</td><td>2025-01-02T03:04:05Z</td></tr>
            <tr data-record="102"><td><a href="/Manga/A/AB/ABCD/Title%20c04.zip">Title c04.zip</a></td><td>512 KB</td><td>2025-01-03T03:04:05Z</td></tr>
            </table>
            <span itemprop="name">My &amp; Manga</span>
            <meta itemprop="datePublished" content="2020-05-01">
            <p class="staff"><span>Author:</span> <a href="#">Alice</a></p>
            <h3>Genres</h3><div><a>Action</a><a>Drama</a></div>
            <h3>Tags</h3><div><a>School</a></div>
            <span class="scanstatus">Yes</span>
        "##;
        let auth = format!("Basic {}", STANDARD.encode("user:pass"));
        let items = parse_manga_page(
            html,
            "https://manga.madokami.al/Manga/A/AB/ABCD/Title",
            &auth,
            false,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["manga"], "My & Manga");
        assert_eq!(items[0].fields["year"], "2020");
        assert_eq!(items[0].fields["author"], "Alice");
        assert_eq!(items[0].fields["genre"], "Action, Drama");
        assert_eq!(items[0].fields["complete"], "true");
        assert_eq!(items[0].fields["volume"], "1");
        assert_eq!(items[0].fields["chapter"], "1");
        assert_eq!(items[0].fields["chapter_end"], "3");
        assert_eq!(items[0].fields["filename"], "Title v01 c01-03");
        assert_eq!(items[0].fields["extension"], "cbz");
        assert_eq!(items[0].fields["_http_auth"], "Basic dXNlcjpwYXNz");
        assert_eq!(items[1].fields["volume"], "0");
        assert_eq!(items[1].fields["chapter"], "4");
    }
}
