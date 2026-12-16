use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://uploadir.com";

pub struct UploadirExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("uploadir.com")
    )
}

fn parse_file_id(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") || !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["u" | "uploads", id, ..] | ["user", "u" | "uploads", id, ..] if !id.is_empty() => {
            Some((*id).to_string())
        }
        _ => None,
    }
}

fn split_nameext_from_name(raw_name: &str) -> (String, String) {
    let tail = raw_name.rsplit('/').next().unwrap_or(raw_name);
    let decoded = percent_decode_str(tail).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, ext)) if !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (decoded.into_owned(), String::new()),
    }
}

fn parse_content_disposition(hcd: &str) -> String {
    let lower = hcd.to_ascii_lowercase();
    if let Some(pos) = lower.find("filename*=utf-8''") {
        let rest = &hcd[pos + "filename*=utf-8''".len()..];
        let val = rest.split(';').next().unwrap_or(rest).trim().trim_matches('"');
        if !val.is_empty() {
            return percent_decode_str(val).decode_utf8_lossy().into_owned();
        }
    }
    let quoted = between(hcd, "filename=\"", "\"");
    if !quoted.is_empty() {
        return percent_decode_str(quoted).decode_utf8_lossy().into_owned();
    }
    if let Some(pos) = lower.find("filename=") {
        let rest = &hcd[pos + "filename=".len()..];
        let val = rest.split(';').next().unwrap_or(rest).trim().trim_matches('"');
        if !val.is_empty() {
            return percent_decode_str(val).decode_utf8_lossy().into_owned();
        }
    }
    String::new()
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

fn build_post_item(html: &str, file_id: &str, page_url: &str) -> Result<MediaItem> {
    let mut cursor = html;
    let name = unescape_html(extract_next(&mut cursor, html, "<h2>", "</h2>").trim());
    let action = unescape_html(extract_next(
        &mut cursor,
        html,
        "class=\"form\" action=\"",
        "\"",
    ));
    if action.is_empty() {
        return Err(anyhow!("uploadir {file_id}: missing form action URL"));
    }
    let dl_url = join_url(ROOT, &action);
    let token = extract_next(
        &mut cursor,
        html,
        "name=\"authenticity_token\" value=\"",
        "\"",
    )
    .to_string();
    let form_pairs = vec![
        ("authenticity_token".to_string(), token),
        ("upload_id".to_string(), file_id.to_string()),
    ];
    let form_json = serde_json::to_string(&form_pairs)?;

    let (mut stem, mut ext) = split_nameext_from_name(&name);
    if stem.is_empty() {
        stem = file_id.to_string();
    }
    if ext.is_empty() {
        ext = "bin".to_string();
    }

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "uploadir".into());
    fields.insert("id".into(), file_id.to_string());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    fields.insert("_http_post_form".into(), form_json);

    Ok(MediaItem {
        url: dl_url,
        fields,
        referer: Some(page_url.to_string()),
    })
}

fn build_direct_item(hcd: &str, file_id: &str, dl_url: &str) -> MediaItem {
    let name = parse_content_disposition(hcd);
    let (mut stem, mut ext) = split_nameext_from_name(&name);
    if stem.is_empty() {
        stem = file_id.to_string();
    }
    if ext.is_empty() {
        ext = "bin".to_string();
    }

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "uploadir".into());
    fields.insert("id".into(), file_id.to_string());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);

    MediaItem {
        url: dl_url.to_string(),
        fields,
        referer: Some(dl_url.to_string()),
    }
}

#[async_trait]
impl Extractor for UploadirExtractor {
    fn name(&self) -> &'static str {
        "Uploadir"
    }

    fn category(&self) -> &'static str {
        "uploadir"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_file_id(url).is_some()
    }

    fn filename_format(&self) -> &'static str {
        "{filename} ({id}).{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let file_id =
            parse_file_id(&url).ok_or_else(|| anyhow!("unsupported uploadir URL: {url}"))?;
        let head_url = format!("{ROOT}/u/{file_id}");
        let resp = ctx.client.head_no_redirect(&head_url, &[]).await?;

        let item = if (300..400).contains(&resp.status) {
            let location = resp
                .get("location")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("uploadir {file_id}: missing Location header"))?;
            let page_url = join_url(ROOT, location);
            let html = ctx.client.get_text(&page_url, &[]).await?;
            build_post_item(&html, &file_id, &page_url)?
        } else {
            let hcd = resp.get("content-disposition").unwrap_or("");
            build_direct_item(hcd, &file_id, &head_url)
        };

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
        for raw in [
            "https://uploadir.com/u/AbC123",
            "https://uploadir.com/uploads/AbC123",
            "https://uploadir.com/user/u/AbC123",
            "https://uploadir.com/user/uploads/AbC123",
        ] {
            assert_eq!(
                parse_file_id(&Url::parse(raw).unwrap()).as_deref(),
                Some("AbC123"),
                "failed {raw}"
            );
        }
        assert!(parse_file_id(&Url::parse("https://uploadir.com/login").unwrap()).is_none());
    }

    #[test]
    fn parses_post_form_and_content_disposition() {
        let html = r#"
<h2>Sample &amp; Report.pdf</h2>
<form class="form" action="/download/AbC123" method="post">
  <input type="hidden" name="authenticity_token" value="tok_xyz" />
</form>
"#;
        let item = build_post_item(html, "AbC123", "https://uploadir.com/user/uploads/AbC123")
            .unwrap();
        assert_eq!(item.url, "https://uploadir.com/download/AbC123");
        assert_eq!(item.fields["filename"], "Sample & Report");
        assert_eq!(item.fields["extension"], "pdf");
        let pairs: Vec<(String, String)> =
            serde_json::from_str(&item.fields["_http_post_form"]).unwrap();
        assert_eq!(
            pairs,
            vec![
                ("authenticity_token".to_string(), "tok_xyz".to_string()),
                ("upload_id".to_string(), "AbC123".to_string()),
            ]
        );

        let direct1 = build_direct_item(
            "attachment; filename*=UTF-8''my%20photo.png",
            "ID1",
            "https://uploadir.com/u/ID1",
        );
        assert_eq!(direct1.fields["filename"], "my photo");
        assert_eq!(direct1.fields["extension"], "png");

        let direct2 = build_direct_item(
            "attachment; filename=\"clip.mp4\"",
            "ID2",
            "https://uploadir.com/u/ID2",
        );
        assert_eq!(direct2.fields["filename"], "clip");
        assert_eq!(direct2.fields["extension"], "mp4");
    }
}
