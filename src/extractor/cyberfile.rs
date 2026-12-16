use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://cyberfile.me";
const PER_PAGE: usize = 600;
const MAX_PAGES: usize = 500;

pub struct CyberfileExtractor;

enum Mode {
    Folder { hash: String },
    Shared { code: String },
    File { id: String },
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("cyberfile.me") | Some("www.cyberfile.me")
    )
}

fn is_alnum(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !matches!(url.scheme(), "http" | "https") || !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["folder", hash, ..] if !hash.is_empty() && hash.chars().all(|c| c.is_ascii_hexdigit()) => {
            Some(Mode::Folder {
                hash: (*hash).to_string(),
            })
        }
        ["shared", code, ..] if is_alnum(code) => Some(Mode::Shared {
            code: (*code).to_string(),
        }),
        [id, ..]
            if is_alnum(id)
                && !matches!(*id, "folder" | "shared" | "account" | "ajax" | "login" | "register") =>
        {
            Some(Mode::File {
                id: (*id).to_string(),
            })
        }
        _ => None,
    }
}

fn sharing_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"sharing-url="([^"]+)""#).unwrap())
}

fn dtfullurl_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"dtfullurl="([^"]+)""#).unwrap())
}

fn extract_matches(re: &Regex, html: &str) -> Vec<String> {
    re.captures_iter(html)
        .map(|cap| join_url(ROOT, &unescape_html(&cap[1])))
        .collect()
}

fn split_html_text(fragment: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_tag = false;
    for ch in fragment.chars() {
        match ch {
            '<' => {
                if !in_tag {
                    let trimmed = unescape_html(current.trim());
                    if !trimmed.is_empty() {
                        out.push(trimmed);
                    }
                    current.clear();
                    in_tag = true;
                }
            }
            '>' => {
                in_tag = false;
            }
            _ if !in_tag => current.push(ch),
            _ => {}
        }
    }
    let trimmed = unescape_html(current.trim());
    if !trimmed.is_empty() {
        out.push(trimmed);
    }
    out
}

fn strip_html_text(fragment: &str) -> String {
    split_html_text(fragment).join(" ")
}

fn format_cyberfile_date(raw: &str) -> String {
    let s = raw.trim();
    // Convert "DD/MM/YYYY HH:MM:SS" to ISO-8601 when possible.
    let bytes = s.as_bytes();
    if bytes.len() == 19
        && bytes[2] == b'/'
        && bytes[5] == b'/'
        && bytes[10] == b' '
        && bytes[13] == b':'
        && bytes[16] == b':'
    {
        return format!(
            "{}-{}-{}T{}",
            &s[6..10],
            &s[3..5],
            &s[0..2],
            &s[11..19]
        );
    }
    s.to_string()
}

fn split_nameext_from_str(name_or_url: &str) -> (String, String) {
    let tail = if let Ok(parsed) = Url::parse(name_or_url) {
        parsed
            .path_segments()
            .and_then(|mut s| s.next_back())
            .unwrap_or(name_or_url)
            .to_string()
    } else {
        name_or_url
            .rsplit('/')
            .next()
            .unwrap_or(name_or_url)
            .to_string()
    };
    let decoded = percent_decode_str(&tail).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, ext)) if !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (decoded.into_owned(), String::new()),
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

async fn request_api(
    ctx: &Ctx<'_>,
    endpoint: &str,
    form: &[(&str, &str)],
) -> Result<Value> {
    let url = format!("{ROOT}{endpoint}");
    let headers = [("X-Requested-With", "XMLHttpRequest"), ("Origin", ROOT)];
    let resp = ctx.client.post_form_json(&url, form, &headers).await?;

    let js = resp
        .get("javascript")
        .and_then(Value::as_str)
        .unwrap_or("");
    if js.contains("albumPasswordModel") {
        let password = ctx
            .config
            .extractor_value("cyberfile", "password")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!("cyberfile folder requires a password (set extractor.cyberfile.password)")
            })?;
        let html = resp.get("html").and_then(Value::as_str).unwrap_or("");
        let folder_id = between(html, "<input type=\"hidden\" value=\"", "\"");
        let pw_url = format!("{ROOT}/ajax/folder_password_process");
        let pw_form = [
            ("folderPassword", password),
            ("folderId", folder_id),
            ("submitme", "1"),
        ];
        let pw_resp = ctx.client.post_form_json(&pw_url, &pw_form, &headers).await?;
        let ok = pw_resp
            .get("success")
            .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0)))
            .unwrap_or(false);
        if !ok {
            let msg = pw_resp.get("msg").and_then(Value::as_str).unwrap_or("");
            bail!("cyberfile authorization error: '{msg}'");
        }
        return ctx.client.post_form_json(&url, form, &headers).await;
    }

    Ok(resp)
}

fn parse_file_details(
    resp: &Value,
    file_id: &str,
    file_num: &str,
    referer: &str,
) -> Result<MediaItem> {
    let html = resp
        .get("html")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("cyberfile {file_id}: missing file_details html"))?;
    let page_title = resp
        .get("page_title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let mut cursor = html;
    let info = split_html_text(extract_next(
        &mut cursor,
        html,
        "class=\"text-section\">",
        "</span>",
    ));
    let folder = if info.len() > 1 {
        info[0].clone()
    } else {
        String::new()
    };
    let uploader = info
        .last()
        .map(|s| s.chars().skip(2).collect::<String>().trim().to_string())
        .unwrap_or_default();

    let size = strip_html_text(extract_next(&mut cursor, html, "Filesize:", "</tr>"));
    let tags = split_html_text(extract_next(&mut cursor, html, "Keywords:", "</tr>")).join(", ");
    let date_raw = strip_html_text(extract_next(&mut cursor, html, "Uploaded:", "</tr>"));
    let date = format_cyberfile_date(&date_raw);
    let permissions =
        strip_html_text(extract_next(&mut cursor, html, "Permissions:", "</tr>"));
    let dl_raw = extract_next(&mut cursor, html, "openUrl('", "'");
    if dl_raw.is_empty() {
        bail!("cyberfile {file_id}: missing download URL");
    }
    let dl_url = join_url(ROOT, &unescape_html(dl_raw));

    let name_source = if page_title.is_empty() {
        dl_url.as_str()
    } else {
        page_title.as_str()
    };
    let (mut stem, mut ext) = split_nameext_from_str(name_source);
    if stem.is_empty() {
        stem = file_id.to_string();
    }
    if ext.is_empty() {
        ext = extension_from_url(&dl_url).unwrap_or_else(|| "bin".to_string());
    }

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "cyberfile".into());
    fields.insert("id".into(), file_id.to_string());
    fields.insert("file_id".into(), file_id.to_string());
    if !file_num.is_empty() {
        fields.insert("file_num".into(), file_num.to_string());
    }
    fields.insert("name".into(), page_title);
    fields.insert("folder".into(), folder);
    fields.insert("uploader".into(), uploader);
    if !size.is_empty() {
        fields.insert("size".into(), size);
    }
    if !tags.is_empty() {
        fields.insert("tags".into(), tags);
    }
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    if !permissions.is_empty() {
        fields.insert("permissions".into(), permissions);
    }
    fields.insert("file_url".into(), dl_url.clone());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);

    Ok(MediaItem {
        url: dl_url,
        fields,
        referer: Some(referer.to_string()),
    })
}

#[async_trait]
impl Extractor for CyberfileExtractor {
    fn name(&self) -> &'static str {
        "Cyberfile"
    }

    fn category(&self) -> &'static str {
        "cyberfile"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{uploader}/{folder}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported cyberfile URL: {url}"))?;
        match mode {
            Mode::Folder { hash } => {
                let page_url = format!("{ROOT}/folder/{hash}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let folder_num = between(&page, "ages('folder', '", "'").trim().to_string();
                if folder_num.is_empty() {
                    bail!("cyberfile folder {hash}: missing folder numeric ID");
                }
                let recursive = ctx
                    .config
                    .extractor_value("cyberfile", "recursive")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let per_page_str = PER_PAGE.to_string();
                let mut queue = Vec::new();
                let mut seen = HashSet::new();

                for page_start in 1..=MAX_PAGES {
                    let page_start_str = page_start.to_string();
                    let form = [
                        ("pageType", "folder"),
                        ("nodeId", folder_num.as_str()),
                        ("pageStart", page_start_str.as_str()),
                        ("perPage", per_page_str.as_str()),
                        ("filterOrderBy", ""),
                    ];
                    let resp = request_api(ctx, "/account/ajax/load_files", &form).await?;
                    let html = resp.get("html").and_then(Value::as_str).unwrap_or("");
                    let folders = extract_matches(sharing_url_re(), html);
                    let files = extract_matches(dtfullurl_re(), html);
                    let total = folders.len() + files.len();

                    let mut added = false;
                    if recursive {
                        for u in folders {
                            if seen.insert(u.clone()) {
                                queue.push(u);
                                added = true;
                            }
                        }
                    }
                    for u in files {
                        if seen.insert(u.clone()) {
                            queue.push(u);
                            added = true;
                        }
                    }

                    if total < PER_PAGE || !added {
                        break;
                    }
                }

                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Shared { code } => {
                let shared_url = format!("{ROOT}/shared/{code}");
                ctx.client.head(&shared_url, &[]).await?;
                let form = [
                    ("pageType", "nonaccountshared"),
                    ("nodeId", ""),
                    ("pageStart", "1"),
                    ("perPage", "500"),
                    ("filterOrderBy", ""),
                ];
                let resp = request_api(ctx, "/account/ajax/load_files", &form).await?;
                let html = resp.get("html").and_then(Value::as_str).unwrap_or("");
                let marker = "<!-- /.navbar-collapse -->";
                let slice = html
                    .find(marker)
                    .map(|p| &html[p + marker.len()..])
                    .unwrap_or(html);
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for u in extract_matches(sharing_url_re(), slice) {
                    if seen.insert(u.clone()) {
                        queue.push(u);
                    }
                }
                for u in extract_matches(dtfullurl_re(), slice) {
                    if seen.insert(u.clone()) {
                        queue.push(u);
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::File { id } => {
                let page_url = format!("{ROOT}/{id}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let file_num = between(&page, "owFileInformation(", ")").trim().to_string();
                if file_num.is_empty() {
                    bail!("cyberfile {id}: missing file numeric ID");
                }
                let resp =
                    request_api(ctx, "/account/ajax/file_details", &[("u", &file_num)]).await?;
                let item = parse_file_details(&resp, &id, &file_num, &page_url)?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://cyberfile.me/folder/0123456789abcdef/NAME").unwrap()),
            Some(Mode::Folder { hash }) if hash == "0123456789abcdef"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://cyberfile.me/shared/AbCdEfGhIjK").unwrap()),
            Some(Mode::Shared { code }) if code == "AbCdEfGhIjK"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://cyberfile.me/AbCdE").unwrap()),
            Some(Mode::File { id }) if id == "AbCdE"
        ));
        assert!(
            parse_mode(&Url::parse("https://cyberfile.me/account/ajax/load_files").unwrap())
                .is_none()
        );
    }

    #[test]
    fn parses_file_details_and_folder_links() {
        let resp = json!({
            "page_title": "archive_01.zip",
            "html": r#"
<span class="text-section"><b>MyFolder</b><br/>by Alice</span>
<table>
<tr><td>Filesize:</td><td>12.5 MB</td></tr>
<tr><td>Keywords:</td><td><a>tag1</a><a>tag2</a></td></tr>
<tr><td>Uploaded:</td><td>25/12/2025 14:30:05</td></tr>
<tr><td>Permissions:</td><td>View &amp; Download</td></tr>
</table>
<button onclick="openUrl('https://cyberfile.me/dl/archive_01.zip')">Download</button>
"#
        });
        let item = parse_file_details(&resp, "AbCdE", "999", "https://cyberfile.me/AbCdE").unwrap();
        assert_eq!(item.url, "https://cyberfile.me/dl/archive_01.zip");
        assert_eq!(item.fields["folder"], "MyFolder");
        assert_eq!(item.fields["uploader"], "Alice");
        assert_eq!(item.fields["filename"], "archive_01");
        assert_eq!(item.fields["extension"], "zip");
        assert_eq!(item.fields["date"], "2025-12-25T14:30:05");
        assert_eq!(item.fields["tags"], "tag1, tag2");

        let list_html = r#"
<div sharing-url="https://cyberfile.me/folder/1234abcd/Sub"></div>
<div dtfullurl="https://cyberfile.me/File99"></div>
"#;
        assert_eq!(
            extract_matches(sharing_url_re(), list_html),
            vec!["https://cyberfile.me/folder/1234abcd/Sub"]
        );
        assert_eq!(
            extract_matches(dtfullurl_re(), list_html),
            vec!["https://cyberfile.me/File99"]
        );
    }
}
