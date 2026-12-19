use anyhow::{anyhow, Result};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://pixeldrain.com";

enum Mode {
    File { id: String },
    Album { id: String, item_idx: Option<usize> },
    Folder { path: String },
}

pub struct PixeldrainExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("pixeldrain.com") | Some("www.pixeldrain.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["u", id] | ["api", "file", id] => Some(Mode::File {
            id: (*id).to_string(),
        }),
        ["l", id] | ["api", "list", id] => {
            let item_idx = url
                .fragment()
                .and_then(|f| f.strip_prefix("item="))
                .and_then(|s| s.parse::<usize>().ok());
            Some(Mode::Album {
                id: (*id).to_string(),
                item_idx,
            })
        }
        ["d", rest @ ..] | ["api", "filesystem", rest @ ..] if !rest.is_empty() => {
            Some(Mode::Folder {
                path: rest.join("/"),
            })
        }
        _ => None,
    }
}

fn auth_header(ctx: &Ctx<'_>) -> Option<String> {
    ctx.config
        .extractor_value("pixeldrain", "api-key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|k| format!("Basic {}", STANDARD.encode(format!(":{k}"))))
}

async fn api_get(ctx: &Ctx<'_>, url: &str, auth: Option<&str>) -> Result<Value> {
    match auth {
        Some(a) => ctx.client.get_json(url, &[("Authorization", a)]).await,
        None => ctx.client.get_json(url, &[]).await,
    }
}

fn split_name_ext(name: &str, fallback_url: &str) -> (String, String) {
    match name.rsplit_once('.') {
        Some((stem, ext)) => (stem.to_string(), ext.to_ascii_lowercase()),
        None => (
            name.to_string(),
            extension_from_url(fallback_url).unwrap_or_else(|| "bin".into()),
        ),
    }
}

#[async_trait]
impl Extractor for PixeldrainExtractor {
    fn name(&self) -> &'static str {
        "Pixeldrain"
    }

    fn category(&self) -> &'static str {
        "pixeldrain"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported pixeldrain URL"))?;
        let auth = auth_header(ctx);

        match mode {
            Mode::File { id } => {
                let base = format!("{ROOT}/api/file/{id}");
                let info = api_get(ctx, &format!("{base}/info"), auth.as_deref()).await?;
                if let Some(msg) = info.get("availability_message").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    return Err(anyhow!("pixeldrain file {id} unavailable: {msg}"));
                }
                let name = info.get("name").and_then(Value::as_str).unwrap_or(&id);
                let dl_url = format!("{base}?download");
                let (stem, ext) = split_name_ext(name, &dl_url);
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "pixeldrain".into());
                fields.insert("id".into(), id.clone());
                fields.insert("num".into(), "1".into());
                fields.insert("count".into(), "1".into());
                fields.insert("filename".into(), stem);
                fields.insert("extension".into(), ext);
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: dl_url,
                        fields,
                        referer: Some(format!("{ROOT}/u/{id}")),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::Album { id, item_idx } => {
                let base = format!("{ROOT}/api/list/{id}");
                let album = api_get(ctx, &base, auth.as_deref()).await?;
                let title = album
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_string();
                let album_date = album
                    .get("creation_date")
                    .or_else(|| album.get("date"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let album_json = serde_json::json!({"id": id.clone(), "title": title.clone(), "date": album_date}).to_string();

                if ctx
                    .config
                    .extractor_value("pixeldrain", "zip")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "pixeldrain".into());
                    fields.insert("id".into(), id.clone());
                    fields.insert("album_id".into(), id.clone());
                    fields.insert("album_title".into(), title.clone());
                    fields.insert("filename".into(), title.clone());
                    fields.insert("extension".into(), "zip".into());
                    return Ok(Extraction {
                        items: vec![MediaItem {
                            url: format!("{base}/zip"),
                            fields,
                            referer: Some(format!("{ROOT}/l/{id}")),
                        }],
                        queue: Vec::new(),
                    });
                }

                let files = album
                    .get("files")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let selected: Vec<(usize, Value)> = match item_idx {
                    Some(i) => files.into_iter().enumerate().skip(i).take(1).collect(),
                    None => files.into_iter().enumerate().collect(),
                };
                let count = selected.len();
                let mut items = Vec::with_capacity(count);
                for (orig_idx, file) in selected {
                    if file
                        .get("availability")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                    {
                        continue;
                    }
                    let fid = file.get("id").and_then(Value::as_str).unwrap_or("");
                    if fid.is_empty() {
                        continue;
                    }
                    let name = file.get("name").and_then(Value::as_str).unwrap_or(fid);
                    let dl_url = format!("{ROOT}/api/file/{fid}?download");
                    let (stem, ext) = split_name_ext(name, &dl_url);
                    let num = orig_idx + 1;
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "pixeldrain".into());
                    fields.insert("id".into(), fid.to_string());
                    fields.insert("album_id".into(), id.clone());
                    fields.insert("album_title".into(), title.clone());
                    fields.insert("album".into(), album_json.clone());
                    fields.insert("_directory_format".into(), "{category}/{album[date]:%Y-%m-%d} {album[title]} ({album[id]})".into());
                    fields.insert("_filename_format".into(), "{num:>03} {filename[:230]} ({id}).{extension}".into());
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("filename".into(), stem);
                    fields.insert("extension".into(), ext);
                    items.push(MediaItem {
                        url: dl_url,
                        fields,
                        referer: Some(format!("{ROOT}/l/{id}")),
                    });
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Folder { path } => {
                let recursive = ctx
                    .config
                    .extractor_value("pixeldrain", "recursive")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let stat = api_get(ctx, &format!("{ROOT}/api/filesystem/{path}?stat"), auth.as_deref()).await?;
                let paths = stat.get("path").and_then(Value::as_array).cloned().unwrap_or_default();
                let base_idx = stat.get("base_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let base_node = paths.get(base_idx).cloned().unwrap_or(Value::Null);
                let root_id = paths
                    .first()
                    .and_then(|p| p.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();

                let children: Vec<Value> = if base_node.get("type").and_then(Value::as_str) == Some("dir") {
                    stat.get("children")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|c| c.get("name").and_then(Value::as_str) != Some(".search_index.gz"))
                        .collect()
                } else {
                    vec![base_node]
                };

                let mut items = Vec::new();
                let mut queue = Vec::new();
                let mut num = 0usize;
                for child in children {
                    let kind = child.get("type").and_then(Value::as_str).unwrap_or("");
                    let cpath = child.get("path").and_then(Value::as_str).unwrap_or("");
                    if kind == "file" {
                        if child
                            .get("availability")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty())
                        {
                            continue;
                        }
                        num += 1;
                        let cname = child.get("name").and_then(Value::as_str).unwrap_or("file");
                        let dl_url = format!("{ROOT}/api/filesystem{cpath}?attach");
                        let (stem, ext) = split_name_ext(cname, &dl_url);
                        let mut fields = BTreeMap::new();
                        fields.insert("category".into(), "pixeldrain".into());
                        fields.insert("id".into(), format!("{root_id}_{num}"));
                        fields.insert("path".into(), cpath.to_string());
                        fields.insert("_filename_format".into(), "{filename[:230]}.{extension}".into());
                        fields.insert("_archive_format".into(), "{path}_{num}".into());
                        fields.insert("num".into(), num.to_string());
                        fields.insert("filename".into(), stem);
                        fields.insert("extension".into(), ext);
                        items.push(MediaItem {
                            url: dl_url,
                            fields,
                            referer: Some(format!("{ROOT}/d{cpath}")),
                        });
                    } else if kind == "dir" && recursive {
                        queue.push(format!("{ROOT}/d{cpath}"));
                    }
                }
                Ok(Extraction { items, queue })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename[:230]} ({id}).{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_pixeldrain_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://pixeldrain.com/u/abcdefgh").unwrap()),
            Some(Mode::File { id }) if id == "abcdefgh"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://pixeldrain.com/l/list123#item=2").unwrap()),
            Some(Mode::Album { id, item_idx: Some(2) }) if id == "list123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://pixeldrain.com/d/folder/sub").unwrap()),
            Some(Mode::Folder { path }) if path == "folder/sub"
        ));
    }
}
