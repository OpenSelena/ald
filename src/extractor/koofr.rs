use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://app.koofr.net";

const KOOFR_QUERY_PATH_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'&')
    .add(b'+')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

const KOOFR_SEG_SET: &AsciiSet = &KOOFR_QUERY_PATH_SET.add(b'/');

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Link { uuid: String },
    Short { code: String },
}

pub struct KoofrExtractor;

fn parse_target(url: &Url) -> Option<Target> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match host.as_str() {
        "koofr.net" | "app.koofr.net" | "koofr.eu" | "app.koofr.eu" => match segments.as_slice() {
            ["links", uuid]
                if !uuid.is_empty()
                    && uuid
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == '-') =>
            {
                Some(Target::Link {
                    uuid: (*uuid).to_string(),
                })
            }
            _ => None,
        },
        "k00.fr" => match segments.as_slice() {
            [code]
                if !code.is_empty()
                    && code.chars().all(|c| c.is_alphanumeric() || c == '_') =>
            {
                Some(Target::Short {
                    code: (*code).to_string(),
                })
            }
            _ => None,
        },
        _ => None,
    }
}

fn build_api_url(base: &str, password: &str, path: Option<&str>) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("password", password);
    if let Some(p) = path {
        ser.append_pair("path", p);
    }
    format!("{base}?{}", ser.finish())
}

fn build_download_url(
    public_base: &str,
    uuid: &str,
    name: &str,
    path_str: &str,
    password: &str,
    recursive: bool,
) -> String {
    let enc_name = utf8_percent_encode(name, KOOFR_SEG_SET);
    let enc_path = utf8_percent_encode(path_str, KOOFR_QUERY_PATH_SET);
    let mut url = format!(
        "{}/content/links/{uuid}/files/get/{enc_name}?path=/{enc_path}",
        public_base.trim_end_matches('/')
    );
    if !password.is_empty() {
        url.push_str("&password=");
        url.push_str(&utf8_percent_encode(password, KOOFR_SEG_SET).to_string());
    }
    if !recursive {
        url.push_str("&force");
    }
    url
}

fn nameext_from_name(name: &str, url: &str) -> (String, String) {
    let decoded = percent_decode_str(name).decode_utf8_lossy().into_owned();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    let ext = extension_from_url(url).unwrap_or_else(|| "bin".to_string());
    (decoded, ext)
}

fn epoch_ms_to_iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}+00:00")
}

fn json_str(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

struct KoofrContext<'a> {
    post_id: &'a str,
    post_title: &'a str,
    public_base: &'a str,
    uuid: &'a str,
    password: &'a str,
    recursive: bool,
    referer: &'a str,
}

fn extract_dir_items(
    kctx: &KoofrContext<'_>,
    files: &[Value],
    dir_path: &[String],
) -> Vec<MediaItem> {
    let count = files.len();
    let joined_dir = dir_path.join("/");
    files
        .iter()
        .enumerate()
        .map(|(idx, file)| {
            let num = idx + 1;
            let name = file.get("name").and_then(Value::as_str).unwrap_or("file");
            let id = json_str(file.get("id"));
            let hash = json_str(file.get("hash"));
            let hash_or_id = if hash.is_empty() {
                id.clone()
            } else {
                hash.clone()
            };
            let date = file
                .get("modified")
                .and_then(Value::as_i64)
                .map(epoch_ms_to_iso)
                .unwrap_or_default();

            let path_str = if kctx.recursive {
                if joined_dir.is_empty() {
                    name.to_string()
                } else {
                    format!("{joined_dir}/{name}")
                }
            } else {
                String::new()
            };
            let dl_url = build_download_url(
                kctx.public_base,
                kctx.uuid,
                name,
                &path_str,
                kctx.password,
                kctx.recursive,
            );
            let (mut stem, ext) = nameext_from_name(name, &dl_url);
            if stem.is_empty() {
                stem = format!("{num:03}");
            }

            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "koofr".into());
            fields.insert(
                "post".into(),
                serde_json::json!({"id": kctx.post_id, "title": kctx.post_title}).to_string(),
            );
            fields.insert("post_id".into(), kctx.post_id.to_string());
            fields.insert("post_title".into(), kctx.post_title.to_string());
            fields.insert("path".into(), joined_dir.clone());
            fields.insert("id".into(), id);
            fields.insert("hash".into(), hash);
            fields.insert("hash_or_id".into(), hash_or_id);
            fields.insert("date".into(), date);
            fields.insert("num".into(), num.to_string());
            fields.insert("count".into(), count.to_string());
            fields.insert("filename".into(), stem);
            fields.insert("extension".into(), ext);

            MediaItem {
                url: dl_url,
                fields,
                referer: Some(kctx.referer.to_string()),
            }
        })
        .collect()
}

#[async_trait]
impl Extractor for KoofrExtractor {
    fn name(&self) -> &'static str {
        "Koofr"
    }

    fn category(&self) -> &'static str {
        "koofr"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported Koofr URL: {url}"))?;
        let uuid = match target {
            Target::Link { uuid } => uuid,
            Target::Short { code } => {
                let short_url = format!("https://k00.fr/{code}");
                let (_, loc) = ctx.client.redirect_location(&short_url, &[]).await?;
                if let Some(loc_str) = loc {
                    loc_str
                        .split('?')
                        .next()
                        .unwrap_or(&loc_str)
                        .trim_end_matches('/')
                        .rsplit_once('/')
                        .map_or(loc_str.as_str(), |(_, id)| id)
                        .to_string()
                } else {
                    let (_, final_url) = ctx.client.get_text_final(&short_url, &[]).await?;
                    final_url
                        .path_segments()
                        .and_then(|mut s| s.rfind(|p| !p.is_empty()))
                        .ok_or_else(|| anyhow!("failed to resolve k00.fr short URL: {short_url}"))?
                        .to_string()
                }
            }
        };

        let api_base = format!("{ROOT}/api/v2/public/links/{uuid}");
        let referer = format!("{ROOT}/links/{uuid}");
        let password = ctx
            .config
            .extractor_value("koofr", "password")
            .and_then(Value::as_str)
            .unwrap_or("");
        let recursive = ctx
            .config
            .extractor_value("koofr", "recursive")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let headers = [
            ("Referer", referer.as_str()),
            ("X-Client", "newfrontend"),
            ("X-Koofr-Version", "2.1"),
            ("Sec-Fetch-Dest", "empty"),
            ("Sec-Fetch-Mode", "cors"),
            ("Sec-Fetch-Site", "same-origin"),
        ];

        let meta_url = build_api_url(&api_base, password, None);
        let data = ctx.client.get_json(&meta_url, &headers).await?;

        let post_id = json_str(data.get("id"));
        let post_title = json_str(data.get("name"));
        let public_base = data
            .get("publicUrlBase")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(ROOT);

        let root_file = data
            .get("file")
            .ok_or_else(|| anyhow!("koofr {uuid}: missing file metadata"))?;
        let is_dir = root_file.get("type").and_then(Value::as_str) == Some("dir");

        let mut items = Vec::new();
        if is_dir && recursive {
            let bundle_base = format!("{api_base}/bundle");
            let mut dir_stack: Vec<Vec<String>> = vec![Vec::new()];
            let mut seen_dirs = HashSet::new();

            while let Some(path_vec) = dir_stack.pop() {
                let api_path = format!("/{}", path_vec.join("/"));
                if !seen_dirs.insert(api_path.clone()) {
                    continue;
                }
                let bundle_url = build_api_url(&bundle_base, password, Some(&api_path));
                let bundle = ctx.client.get_json(&bundle_url, &headers).await?;
                let entries = bundle
                    .get("files")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();

                let mut files = Vec::new();
                let mut subdirs = Vec::new();
                for entry in entries {
                    if entry.get("type").and_then(Value::as_str) == Some("dir") {
                        if let Some(sub_name) = entry.get("name").and_then(Value::as_str) {
                            let mut sub_path = path_vec.clone();
                            sub_path.push(sub_name.to_string());
                            subdirs.push(sub_path);
                        }
                    } else {
                        files.push(entry);
                    }
                }

                let kctx = KoofrContext {
                    post_id: &post_id,
                    post_title: &post_title,
                    public_base,
                    uuid: &uuid,
                    password,
                    recursive: true,
                    referer: &referer,
                };
                items.extend(extract_dir_items(&kctx, &files, &path_vec));

                for sub in subdirs.into_iter().rev() {
                    dir_stack.push(sub);
                }
            }
        } else {
            let kctx = KoofrContext {
                post_id: &post_id,
                post_title: &post_title,
                public_base,
                uuid: &uuid,
                password,
                recursive: false,
                referer: &referer,
            };
            items = extract_dir_items(&kctx, std::slice::from_ref(root_file), &[]);
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{post[title]} ({post[id]})/{path:I}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03} {filename} ({hash|id:[:8]}).{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post[id]}_{path:J/}_{hash|id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_koofr_urls() {
        assert_eq!(
            parse_target(&Url::parse("https://app.koofr.net/links/abc-123").unwrap()),
            Some(Target::Link {
                uuid: "abc-123".into()
            })
        );
        assert_eq!(
            parse_target(&Url::parse("https://koofr.eu/links/xyz_9").unwrap()),
            Some(Target::Link {
                uuid: "xyz_9".into()
            })
        );
        assert_eq!(
            parse_target(&Url::parse("https://k00.fr/short1").unwrap()),
            Some(Target::Short {
                code: "short1".into()
            })
        );
        assert!(parse_target(&Url::parse("https://example.com/links/abc").unwrap()).is_none());
    }

    #[test]
    fn builds_koofr_items_and_urls() {
        let files = vec![json!({
            "id": "file12345678",
            "hash": "deadbeefcafe0000",
            "name": "my photo.jpg",
            "type": "file",
            "modified": 1_700_000_000_000i64
        })];
        let kctx = KoofrContext {
            post_id: "post1",
            post_title: "Album",
            public_base: "https://app.koofr.net",
            uuid: "uuid-1",
            password: "pw 1",
            recursive: true,
            referer: "https://app.koofr.net/links/uuid-1",
        };
        let items = extract_dir_items(&kctx, &files, &["sub folder".into()]);
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].url,
            "https://app.koofr.net/content/links/uuid-1/files/get/my%20photo.jpg?path=/sub%20folder/my%20photo.jpg&password=pw%201"
        );
        assert_eq!(items[0].fields["filename"], "my photo");
        assert_eq!(items[0].fields["extension"], "jpg");
        assert_eq!(items[0].fields["hash_or_id"], "deadbeefcafe0000");
        assert_eq!(items[0].fields["path"], "sub folder");
    }
}
