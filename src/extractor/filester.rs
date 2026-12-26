use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://filester.me";
const MAX_PAGES: u32 = 1000;

pub struct FilesterExtractor;

enum Mode {
    File { slug: String },
    Folder { slug: String },
}

struct FilePageMeta {
    name: String,
    uuid: String,
    mime: String,
    date: String,
    size: String,
    hash: String,
}

struct FolderMeta {
    name: String,
    uuid: String,
    date: String,
    count: usize,
    size: String,
}

struct FolderFileEntry {
    id: String,
    name: String,
    size: String,
    date: String,
    uuid: String,
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("filester.me") | Some("www.filester.me")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !matches!(url.scheme(), "http" | "https") || !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["d", slug, ..] if !slug.is_empty() => Some(Mode::File {
            slug: (*slug).to_string(),
        }),
        ["f", slug, ..] if !slug.is_empty() => Some(Mode::Folder {
            slug: (*slug).to_string(),
        }),
        _ => None,
    }
}

fn split_nameext_from_name(name: &str) -> (String, String) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (name.to_string(), String::new()),
    }
}

fn extract_next<'a>(cursor: &mut &'a str, full: &'a str, begin: &str, end: &str) -> &'a str {
    if let Some(pos) = cursor.find(begin) {
        let after = &cursor[pos + begin.len()..];
        if let Some(stop) = after.find(end) {
            *cursor = &after[stop + end.len()..];
            return &after[..stop];
        }
    }
    between(full, begin, end)
}

fn tail_after_gt(raw: &str) -> String {
    raw.rsplit_once('>')
        .map(|(_, v)| v)
        .unwrap_or(raw)
        .trim()
        .to_string()
}

fn parse_file_page(html: &str) -> FilePageMeta {
    let mut cursor = html;
    let raw_title = unescape_html(extract_next(
        &mut cursor,
        html,
        "property=\"og:title\" content=\"",
        "\"",
    ));
    let name = percent_decode_str(&raw_title).decode_utf8_lossy().into_owned();
    let uuid = tail_after_gt(extract_next(&mut cursor, html, ">UUID</span", "</span"));
    let mime = tail_after_gt(extract_next(&mut cursor, html, ">Type</span", "</span"));
    let date = tail_after_gt(extract_next(&mut cursor, html, ">Uploaded</span", "</span"));
    let size = tail_after_gt(extract_next(&mut cursor, html, ">Size</span", "</span"));
    let hash = tail_after_gt(extract_next(&mut cursor, html, ">SHA-256</span", "</span"));

    FilePageMeta {
        name,
        uuid,
        mime,
        date,
        size,
        hash,
    }
}

fn parse_folder_meta(html: &str) -> FolderMeta {
    let mut cursor = html;
    let name = unescape_html(extract_next(
        &mut cursor,
        html,
        "property=\"og:title\" content=\"",
        "\"",
    ))
    .trim()
    .to_string();
    let uuid = extract_next(&mut cursor, html, "/t/", "\"").to_string();
    let date = extract_next(&mut cursor, html, "<span>Created ", "<")
        .trim()
        .to_string();
    let count = extract_next(&mut cursor, html, "<span>", " ")
        .trim()
        .parse::<usize>()
        .unwrap_or(0);
    let size = extract_next(&mut cursor, html, "<span>", "B<")
        .trim()
        .to_string();

    FolderMeta {
        name,
        uuid,
        date,
        count,
        size,
    }
}

fn parse_folder_entries(html: &str) -> Vec<FolderFileEntry> {
    let mut entries = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("class=\"file-item\"") {
        let after = &rest[pos + "class=\"file-item\"".len()..];
        let Some(end) = after.find("</button>") else {
            break;
        };
        let block = &after[..end];
        let name = unescape_html(between(block, "data-name=\"", "\""));
        let size = between(block, "data-size=\"", "\"").to_string();
        let date = between(block, "data-date=\"", "\"").to_string();
        let id = {
            let s = between(block, "href='/d/", "'");
            if s.is_empty() {
                between(block, "href=\"/d/", "\"").to_string()
            } else {
                s.to_string()
            }
        };
        let uuid = between(block, "src=\"/t/", "\"").to_string();
        if !id.is_empty() {
            entries.push(FolderFileEntry {
                id,
                name,
                size,
                date,
                uuid,
            });
        }
        rest = &after[end + "</button>".len()..];
    }
    entries
}

fn build_folder_page_url(slug: &str, page: u32) -> Result<String> {
    let mut url = Url::parse(&format!("{ROOT}/f/{slug}"))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("page", &page.to_string());
    }
    Ok(url.into())
}

async fn resolve_download_url(ctx: &Ctx<'_>, slug: &str) -> Result<(String, Option<String>)> {
    let api_url = format!("{ROOT}/api/public/download");
    let referer = format!("{ROOT}/d/{slug}");
    let resp = ctx
        .client
        .post_json(
            &api_url,
            &json!({ "file_slug": slug }),
            &[("Origin", ROOT), ("Referer", &referer)],
        )
        .await?;
    let path = resp
        .get("download_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("filester {slug}: missing download_url"))?;
    if path.starts_with("http://") || path.starts_with("https://") {
        return Ok((path.to_string(), None));
    }
    // gallery-dl picks cache1 or cache6 at random. Carry the other host as a
    // downloader fallback so one unreachable cache does not stall the file
    // behind connect retries.
    let (primary, fallback) = if SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() & 1 == 0)
        .unwrap_or(true)
    {
        (1, 6)
    } else {
        (6, 1)
    };
    Ok((
        format!("https://cache{primary}.filester.me{path}?download=true"),
        Some(format!(
            "https://cache{fallback}.filester.me{path}?download=true"
        )),
    ))
}

#[async_trait]
impl Extractor for FilesterExtractor {
    fn name(&self) -> &'static str {
        "Filester"
    }

    fn category(&self) -> &'static str {
        "filester"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{id} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported filester URL: {url}"))?;
        match mode {
            Mode::File { slug } => {
                let page_url = format!("{ROOT}/d/{slug}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let meta = parse_file_page(&page);
                let (dl_url, dl_fallback) = resolve_download_url(ctx, &slug).await?;
                let (mut stem, mut ext) = split_nameext_from_name(&meta.name);
                if stem.is_empty() {
                    stem = slug.clone();
                }
                if ext.is_empty() {
                    ext = "bin".to_string();
                }

                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "filester".into());
                fields.insert("id".into(), slug.clone());
                if !meta.uuid.is_empty() {
                    fields.insert("uuid".into(), meta.uuid);
                }
                if !meta.mime.is_empty() {
                    fields.insert("mime".into(), meta.mime);
                }
                if !meta.date.is_empty() {
                    fields.insert("date".into(), meta.date);
                }
                if !meta.size.is_empty() {
                    fields.insert("size".into(), meta.size);
                }
                if !meta.hash.is_empty() {
                    fields.insert("hash".into(), meta.hash);
                }
                fields.insert("original_filename".into(), stem.clone());
                fields.insert("filename".into(), stem);
                fields.insert("extension".into(), ext);
                if let Some(fallback) = &dl_fallback {
                    fields.insert(
                        "_fallback".into(),
                        serde_json::to_string(&vec![fallback.clone()])
                            .unwrap_or_else(|_| "\"\"".into()),
                    );
                }

                Ok(Extraction {
                    items: vec![MediaItem {
                        url: dl_url,
                        fields,
                        referer: Some(page_url),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::Folder { slug } => {
                let mut folder_meta: Option<FolderMeta> = None;
                let mut entries = Vec::new();
                let mut seen_ids = HashSet::new();

                for page_num in 1..=MAX_PAGES {
                    let page_url = build_folder_page_url(&slug, page_num)?;
                    let page = ctx.client.get_text(&page_url, &[]).await?;
                    if folder_meta.is_none() {
                        folder_meta = Some(parse_folder_meta(&page));
                    }
                    let batch = parse_folder_entries(&page);
                    let mut added = false;
                    for entry in batch {
                        if seen_ids.insert(entry.id.clone()) {
                            entries.push(entry);
                            added = true;
                        }
                    }
                    if !added || !page.contains(">→</a>") {
                        break;
                    }
                }

                let meta = folder_meta.unwrap_or(FolderMeta {
                    name: slug.clone(),
                    uuid: String::new(),
                    date: String::new(),
                    count: entries.len(),
                    size: String::new(),
                });
                let total_count = if meta.count > 0 {
                    meta.count
                } else {
                    entries.len()
                };
                let folder_dir = if meta.name.is_empty() {
                    slug.clone()
                } else {
                    format!("{} ({slug})", meta.name)
                };
                let referer = format!("{ROOT}/f/{slug}");

                let mut items = Vec::with_capacity(entries.len());
                for (idx, entry) in entries.into_iter().enumerate() {
                    let num = if total_count > idx {
                        total_count - idx
                    } else {
                        idx + 1
                    };
                    let (dl_url, dl_fallback) = resolve_download_url(ctx, &entry.id).await?;
                    let (mut stem, mut ext) = split_nameext_from_name(&entry.name);
                    if stem.is_empty() {
                        stem = entry.id.clone();
                    }
                    if ext.is_empty() {
                        ext = "bin".to_string();
                    }

                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "filester".into());
                    fields.insert("id".into(), entry.id.clone());
                    fields.insert("folder_id".into(), slug.clone());
                    fields.insert("folder_name".into(), meta.name.clone());
                    fields.insert("folder".into(), folder_dir.clone());
                    if !meta.uuid.is_empty() {
                        fields.insert("folder_uuid".into(), meta.uuid.clone());
                    }
                    if !meta.date.is_empty() {
                        fields.insert("folder_date".into(), meta.date.clone());
                    }
                    if !meta.size.is_empty() {
                        fields.insert("folder_size".into(), meta.size.clone());
                    }
                    fields.insert("count".into(), total_count.to_string());
                    fields.insert("num".into(), num.to_string());
                    if !entry.size.is_empty() {
                        fields.insert("size".into(), entry.size);
                    }
                    if !entry.date.is_empty() {
                        fields.insert("date".into(), entry.date);
                    }
                    if !entry.uuid.is_empty() {
                        fields.insert("uuid".into(), entry.uuid);
                    }
                    fields.insert("original_filename".into(), stem.clone());
                    fields.insert("filename".into(), stem);
                    if let Some(fallback) = &dl_fallback {
                        fields.insert(
                            "_fallback".into(),
                            serde_json::to_string(&vec![fallback.clone()])
                                .unwrap_or_else(|_| "\"\"".into()),
                        );
                    }
                    fields.insert(
                        "_directory_format".into(),
                        "{category}/{folder_name} ({folder_id})".into(),
                    );
                    fields.insert(
                        "_filename_format".into(),
                        "{num:>03} {id} {filename}.{extension}".into(),
                    );
                    fields.insert("extension".into(), ext);

                    items.push(MediaItem {
                        url: dl_url,
                        fields,
                        referer: Some(referer.clone()),
                    });
                }

                Ok(Extraction {
                    items,
                    queue: Vec::new(),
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
            parse_mode(&Url::parse("https://filester.me/d/abc123").unwrap()),
            Some(Mode::File { slug }) if slug == "abc123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.filester.me/f/fld999").unwrap()),
            Some(Mode::Folder { slug }) if slug == "fld999"
        ));
        assert!(parse_mode(&Url::parse("https://filester.me/about").unwrap()).is_none());
    }

    #[test]
    fn parses_file_and_folder_html() {
        let file_html = r#"
<meta property="og:title" content="hello%20world.png">
<span>UUID</span><span>uuid-123</span>
<span>Type</span><span>image/png</span>
<span>Uploaded</span><span>2026-01-02T03:04:05Z</span>
<span>Size</span><span>1.2 MB</span>
<span>SHA-256</span><span>deadbeef</span>
"#;
        let meta = parse_file_page(file_html);
        assert_eq!(meta.name, "hello world.png");
        assert_eq!(meta.uuid, "uuid-123");
        assert_eq!(meta.mime, "image/png");
        assert_eq!(meta.date, "2026-01-02T03:04:05Z");
        assert_eq!(meta.size, "1.2 MB");
        assert_eq!(meta.hash, "deadbeef");

        let folder_html = r#"
<meta property="og:title" content="Pack One">
<img src="/t/fuuid-1">
<span>Created Jan 5, 2026</span>
<span>2 files</span>
<span>45.0 MB</span>
<button class="file-item" data-name="clip.mp4" data-size="10MB" data-date="2026-01-05T00:00:00Z">
  <a href='/d/f1'>dl</a>
  <img src="/t/u1">
</button>
"#;
        let fmeta = parse_folder_meta(folder_html);
        assert_eq!(fmeta.name, "Pack One");
        assert_eq!(fmeta.uuid, "fuuid-1");
        assert_eq!(fmeta.date, "Jan 5, 2026");
        assert_eq!(fmeta.count, 2);
        let entries = parse_folder_entries(folder_html);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "f1");
        assert_eq!(entries[0].name, "clip.mp4");
        assert_eq!(entries[0].uuid, "u1");
    }
}
