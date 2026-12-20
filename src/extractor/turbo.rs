use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://turbo.cr";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Album { id: String },
    Media { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AlbumMetadata {
    album_name: String,
    description: String,
    album_size: u64,
    files: Vec<(String, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MediaMetadata {
    size: i64,
    date: String,
}

pub struct TurboExtractor;

fn is_turbo_host(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "turbo.cr" | "www.turbo.cr" | "turbovid.cr" | "www.turbovid.cr"
    ) {
        return true;
    }
    let Some((label, tld)) = lower.split_once('.') else {
        return false;
    };
    matches!(tld, "su" | "pk" | "cr" | "to")
        && label
            .strip_prefix("saint")
            .is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_turbo_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["a", id, ..] if !id.is_empty() => Some(Mode::Album {
            id: (*id).to_string(),
        }),
        [prefix, id, ..]
            if matches!(*prefix, "d" | "v" | "embed" | "embev") && !id.is_empty() =>
        {
            Some(Mode::Media {
                id: (*id).to_string(),
            })
        }
        _ => None,
    }
}

fn extract_tag_inner_after<'a>(text: &'a str, marker: &str) -> (String, &'a str) {
    let Some(pos) = text.find(marker) else {
        return (String::new(), text);
    };
    let after_marker = &text[pos + marker.len()..];
    let Some(gt) = after_marker.find('>') else {
        return (String::new(), after_marker);
    };
    let inner_start = &after_marker[gt + 1..];
    match inner_start.find('<') {
        Some(end) => (
            unescape_html(inner_start[..end].trim()),
            &inner_start[end..],
        ),
        None => (String::new(), inner_start),
    }
}

fn parse_album_html(html: &str) -> AlbumMetadata {
    let (album_name, rest) = extract_tag_inner_after(html, "<h1 ");
    let (description, rest) = extract_tag_inner_after(rest, "<p ");
    let tbody = {
        let slice = between(rest, "id=\"fileTbody\"", "</tbody>");
        if slice.is_empty() {
            rest.split_once("id=\"fileTbody\"")
                .map(|(_, tail)| tail)
                .unwrap_or("")
        } else {
            slice
        }
    };

    let mut files = Vec::new();
    let mut album_size = 0u64;
    for row in tbody.split("<tr").skip(1) {
        let row_body = row.split("</tr>").next().unwrap_or(row);
        let data_id = between(row_body, "data-id=\"", "\"");
        if data_id.is_empty() {
            continue;
        }
        let size = between(row_body, "data-size=\"", "\"")
            .trim()
            .parse::<u64>()
            .unwrap_or(0);
        album_size = album_size.saturating_add(size);
        files.push((data_id.to_string(), size));
    }

    if files.is_empty() {
        let js_arr = {
            let spaced = between(html, "FILES = [", "];");
            if spaced.is_empty() {
                between(html, "FILES=[", "];")
            } else {
                spaced
            }
        };
        for entry in js_arr.split('{').skip(1) {
            let obj = entry.split('}').next().unwrap_or(entry);
            let id = {
                let unquoted = between(obj, "id:\"", "\"");
                if !unquoted.is_empty() {
                    unquoted
                } else {
                    between(obj, "\"id\":\"", "\"")
                }
            };
            if id.is_empty() {
                continue;
            }
            let size = obj
                .split("size:")
                .nth(1)
                .or_else(|| obj.split("\"size\":").nth(1))
                .and_then(|s| s.trim_start().split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            album_size = album_size.saturating_add(size);
            files.push((id.to_string(), size));
        }
    }

    AlbumMetadata {
        album_name,
        description,
        album_size,
        files,
    }
}

fn parse_media_html(html: &str) -> MediaMetadata {
    let size_raw = between(html, "id=\"fileSizeBytes\">", "<").replace("&#43;", "+");
    let size = size_raw
        .trim()
        .parse::<f64>()
        .map(|n| n as i64)
        .unwrap_or(0);
    let date = html
        .find("File ID:")
        .map(|pos| unescape_html(between(&html[pos..], "<span>", "<").trim()))
        .unwrap_or_default();
    MediaMetadata { size, date }
}

fn nameext_from_name(name: &str, file_url: &str, fallback_id: &str) -> (String, String) {
    let trimmed = name.trim();
    if let Some((stem, ext)) = trimmed.rsplit_once('.') {
        if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    if !trimmed.is_empty() {
        return (
            trimmed.to_string(),
            extension_from_url(file_url).unwrap_or_else(|| "mp4".into()),
        );
    }
    let path_part = file_url.split(['?', '#']).next().unwrap_or(file_url);
    if let Some(last) = path_part.rsplit('/').next().filter(|s| !s.is_empty()) {
        if let Some((stem, ext)) = last.rsplit_once('.') {
            if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 {
                return (stem.to_string(), ext.to_ascii_lowercase());
            }
        }
    }
    (
        fallback_id.to_string(),
        extension_from_url(file_url).unwrap_or_else(|| "mp4".into()),
    )
}

struct TurboItemContext<'a> {
    album_id: &'a str,
    album_name: &'a str,
    description: &'a str,
    album_size: i64,
    count: usize,
    num: usize,
    date: &'a str,
    referer: &'a str,
}

fn build_media_item(
    sign_json: &Value,
    data_id: &str,
    size: i64,
    item_ctx: &TurboItemContext<'_>,
) -> Option<MediaItem> {
    let file_url = sign_json
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())?
        .to_string();
    let raw_name = sign_json
        .get("original_filename")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            sign_json
                .get("filename")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or("");
    let (filename, extension) = nameext_from_name(raw_name, &file_url, data_id);

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "turbo".into());
    fields.insert("id".into(), data_id.to_string());
    fields.insert("album_id".into(), item_ctx.album_id.to_string());
    fields.insert("album_name".into(), item_ctx.album_name.to_string());
    fields.insert("description".into(), item_ctx.description.to_string());
    fields.insert("album_size".into(), item_ctx.album_size.to_string());
    fields.insert("count".into(), item_ctx.count.to_string());
    fields.insert("num".into(), item_ctx.num.to_string());
    fields.insert("size".into(), size.to_string());
    if !item_ctx.date.is_empty() {
        fields.insert("date".into(), item_ctx.date.to_string());
    }
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), extension);

    Some(MediaItem {
        url: file_url,
        fields,
        referer: Some(item_ctx.referer.to_string()),
    })
}

#[async_trait]
impl Extractor for TurboExtractor {
    fn name(&self) -> &'static str {
        "turbo.cr"
    }

    fn category(&self) -> &'static str {
        "turbo"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported turbo URL: {url}"))?;
        match mode {
            Mode::Album { id } => {
                let album_url = format!("{ROOT}/a/{id}");
                let html = ctx.client.get_text(&album_url, &[]).await?;
                let meta = parse_album_html(&html);
                let count = meta.files.len();
                let mut items = Vec::with_capacity(count);
                let referer_headers = [("Referer", album_url.as_str())];

                for (idx, (data_id, size)) in meta.files.iter().enumerate() {
                    let sign_url = format!("{ROOT}/api/sign?v={data_id}");
                    let data = ctx.client.get_json(&sign_url, &referer_headers).await?;
                    if let Some(item) = build_media_item(
                        &data,
                        data_id,
                        *size as i64,
                        &TurboItemContext {
                            album_id: &id,
                            album_name: &meta.album_name,
                            description: &meta.description,
                            album_size: meta.album_size as i64,
                            count,
                            num: idx + 1,
                            date: "",
                            referer: &album_url,
                        },
                    ) {
                        items.push(item);
                    }
                }

                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Media { id } => {
                let page_url = format!("{ROOT}/d/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let meta = parse_media_html(&html);
                let sign_url = format!("{ROOT}/api/sign?v={id}");
                let data = ctx
                    .client
                    .get_json(&sign_url, &[("Referer", page_url.as_str())])
                    .await?;
                let mut items: Vec<MediaItem> = build_media_item(
                    &data,
                    &id,
                    meta.size,
                    &TurboItemContext {
                        album_id: "",
                        album_name: "",
                        description: "",
                        album_size: -1,
                        count: 1,
                        num: 1,
                        date: &meta.date,
                        referer: &page_url,
                    },
                )
                .into_iter()
                .collect();
                for item in &mut items {
                    item.fields.insert("_directory_format".into(), "{category}".into());
                }

                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{album_name} ({album_id})"
    }

    fn archive_format(&self) -> &'static str {
        "{album_id}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_turbo_and_saint_urls() {
        assert_eq!(
            parse_mode(&Url::parse("https://turbo.cr/a/abc123").unwrap()),
            Some(Mode::Album {
                id: "abc123".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://www.turbovid.cr/embed/vid99").unwrap()),
            Some(Mode::Media {
                id: "vid99".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://saint2.su/d/file42").unwrap()),
            Some(Mode::Media {
                id: "file42".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://saint.to/v/clip7").unwrap()),
            Some(Mode::Media {
                id: "clip7".into(),
            })
        );
        assert!(parse_mode(&Url::parse("https://www.turboimagehost.com/p/1/a.jpg.html").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.com/a/abc").unwrap()).is_none());
    }

    #[test]
    fn parses_album_and_media_html() {
        let album_html = r#"
        <html><body>
          <h1 class="title">My &amp; Album</h1>
          <p class="desc">Sample description</p>
          <table><tbody id="fileTbody">
            <tr data-id="id1" data-size="1024"><td>first</td></tr>
            <tr data-id="id2" data-size="2048"><td>second</td></tr>
          </tbody></table>
        </body></html>
        "#;
        let parsed = parse_album_html(album_html);
        assert_eq!(parsed.album_name, "My & Album");
        assert_eq!(parsed.description, "Sample description");
        assert_eq!(parsed.album_size, 3072);
        assert_eq!(
            parsed.files,
            vec![("id1".into(), 1024), ("id2".into(), 2048)]
        );

        let media_html = r#"
        <div>
          <span id="fileSizeBytes">4.5e&#43;03</span>
          <div>File ID: <span>2026-01-02T03:04:05Z</span></div>
        </div>
        "#;
        let media = parse_media_html(media_html);
        assert_eq!(media.size, 4500);
        assert_eq!(media.date, "2026-01-02T03:04:05Z");

        let js_album_html = r#"<script>const FILES = [
            { id:"ze10Ohbpoy5", name:"clip.mp4", size: 36396624 , views: 102 },
            { id:"6lC7mKrJst8", name:"two.mp4", size: 1000 }
        ];</script>"#;
        let js_parsed = parse_album_html(js_album_html);
        assert_eq!(
            js_parsed.files,
            vec![("ze10Ohbpoy5".into(), 36396624), ("6lC7mKrJst8".into(), 1000)]
        );
        assert_eq!(js_parsed.album_size, 36397624);
    }

    #[test]
    fn builds_item_from_sign_json() {
        let sign: Value = serde_json::json!({
            "original_filename": "demo.clip.mp4",
            "filename": "abc.mp4",
            "url": "https://cdn.turbo.cr/files/abc.mp4?token=1"
        });
        let item = build_media_item(
            &sign,
            "id1",
            1024,
            &TurboItemContext {
                album_id: "alb",
                album_name: "My Album",
                description: "Desc",
                album_size: 1024,
                count: 1,
                num: 1,
                date: "",
                referer: "https://turbo.cr/a/alb",
            },
        )
        .unwrap();
        assert_eq!(item.url, "https://cdn.turbo.cr/files/abc.mp4?token=1");
        assert_eq!(item.fields["filename"], "demo.clip");
        assert_eq!(item.fields["extension"], "mp4");
        assert_eq!(item.fields["album_id"], "alb");
        assert_eq!(item.referer.as_deref(), Some("https://turbo.cr/a/alb"));
    }
}
