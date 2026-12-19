use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::{Captures, Regex};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://mixdrop.ag";

pub struct MixdropExtractor;

fn is_host(url: &Url) -> bool {
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    let clean = host.trim_start_matches("www.");
    let Some((label, tld)) = clean.split_once('.') else {
        return false;
    };
    matches!(label, "mixdrop" | "m1xdrop") && matches!(tld, "com" | "net" | "top" | "ag" | "bz")
}

fn parse_file_id(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") || !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["f" | "e", id, ..] if !id.is_empty() => Some((*id).to_string()),
        _ => None,
    }
}

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b\w+\b").unwrap())
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn ensure_http_scheme(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        format!("https://{trimmed}")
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

fn unpack_dean_edwards(page: &str) -> Result<String> {
    let marker = "}}return p}('";
    let start = page
        .find(marker)
        .ok_or_else(|| anyhow!("mixdrop: missing packed script"))?
        + marker.len();
    let after_start = &page[start..];
    let str_end = after_start
        .find('\'')
        .ok_or_else(|| anyhow!("mixdrop: unterminated packed string"))?;
    let packed = &after_start[..str_end];
    let rest = &after_start[str_end + 1..];

    let dict_marker = ",'";
    let dict_pos = rest
        .find(dict_marker)
        .ok_or_else(|| anyhow!("mixdrop: missing packed dictionary"))?;
    let radix: u32 = rest[..dict_pos]
        .trim_start_matches(',')
        .split(',')
        .next()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&r| (2..=36).contains(&r))
        .unwrap_or(10);

    let after_dict_start = &rest[dict_pos + dict_marker.len()..];
    let dict_end = after_dict_start
        .find("'.split(")
        .ok_or_else(|| anyhow!("mixdrop: missing dictionary split"))?;
    let items: Vec<&str> = after_dict_start[..dict_end].split('|').collect();

    let unpacked = word_re()
        .replace_all(packed, |caps: &Captures<'_>| {
            let token = &caps[0];
            usize::from_str_radix(token, radix)
                .ok()
                .and_then(|idx| items.get(idx))
                .copied()
                .filter(|s| !s.is_empty())
                .unwrap_or(token)
                .to_string()
        })
        .into_owned();
    Ok(unpacked)
}

fn parse_mixdrop_page(page: &str, fid: &str, referer: &str) -> Result<MediaItem> {
    let unpacked = unpack_dean_edwards(page)?;
    let wurl = ensure_http_scheme(between(&unpacked, ".wurl=\"", "\""));
    if wurl.is_empty() {
        return Err(anyhow!("mixdrop {fid}: missing media URL"));
    }
    let poster = ensure_http_scheme(between(&unpacked, ".poster=\"", "\""));
    let vfile = between(&unpacked, ".vfile=\"", "\"");
    let raw_title = between(page, "<div class=\"title\">", "</div>");
    let title = unescape_html(strip_html_tags(raw_title).trim());

    let (stem, mut ext) = split_nameext_from_name(vfile);
    if ext.is_empty() {
        ext = extension_from_url(&wurl).unwrap_or_else(|| "mp4".to_string());
    }

    let effective_title = if title.is_empty() {
        stem.clone()
    } else {
        title
    };
    let filename = if effective_title.is_empty() {
        fid.to_string()
    } else {
        format!("{effective_title} ({fid})")
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "mixdrop".into());
    fields.insert("id".into(), fid.to_string());
    fields.insert("title".into(), effective_title);
    if !poster.is_empty() {
        fields.insert("poster".into(), poster);
    }
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), ext);

    Ok(MediaItem {
        url: wurl,
        fields,
        referer: Some(referer.to_string()),
    })
}

#[async_trait]
impl Extractor for MixdropExtractor {
    fn name(&self) -> &'static str {
        "MixDrop"
    }

    fn category(&self) -> &'static str {
        "mixdrop"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_file_id(url).is_some()
    }

    fn filename_format(&self) -> &'static str {
        "{title} ({id}).{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let fid = parse_file_id(&url).ok_or_else(|| anyhow!("unsupported mixdrop URL: {url}"))?;
        let embed_url = format!("{ROOT}/e/{fid}");
        let page = ctx.client.get_text(&embed_url, &[]).await?;
        let item = parse_mixdrop_page(&page, &fid, &embed_url)?;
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
            parse_file_id(&Url::parse("https://mixdrop.ag/f/0123456789abcdef").unwrap())
                .as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(
            parse_file_id(&Url::parse("https://www.m1xdrop.bz/e/xyz99").unwrap()).as_deref(),
            Some("xyz99")
        );
        assert!(parse_file_id(&Url::parse("https://mixdrop.ag/about").unwrap()).is_none());
    }

    #[test]
    fn unpacks_script_and_parses_metadata() {
        let page = r#"
<div class="title"><span>Sample Video</span></div>
<script>
eval(function(p,a,c,k,e,d){while(c--){if(k[c]){p=p.replace(new RegExp('\\b'+c+'\\b','g'),k[c])}}return p}('0.1="//2.3.4/5.6";0.7="8.6";0.9="//2.3.4/10.11";',10,12,'MDCore|wurl|s|mixdrop|ag|video|mp4|vfile|clip|poster|thumb|jpg'.split('|')))
</script>
"#;
        let item = parse_mixdrop_page(page, "abc123", "https://mixdrop.ag/e/abc123").unwrap();
        assert_eq!(item.url, "https://s.mixdrop.ag/video.mp4");
        assert_eq!(item.fields["title"], "Sample Video");
        assert_eq!(item.fields["filename"], "Sample Video (abc123)");
        assert_eq!(item.fields["extension"], "mp4");
        assert_eq!(item.fields["poster"], "https://s.mixdrop.ag/thumb.jpg");
    }
}
