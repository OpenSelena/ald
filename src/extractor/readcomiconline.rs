use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const BLOGSPOT_ROOT: &str = "https://2.bp.blogspot.com";

#[derive(Debug, Clone)]
enum Mode {
    Issue {
        root: String,
        comic: String,
        issue: String,
        params: Vec<(String, String)>,
        issue_id: String,
    },
    Comic {
        root: String,
        comic: String,
    },
    Listing {
        root: String,
        path: String,
    },
}

pub struct ReadcomiconlineExtractor;

fn site_root(url: &Url) -> Option<&'static str> {
    match url.host_str()?.to_ascii_lowercase().as_str() {
        "readcomiconline.li" | "www.readcomiconline.li" => Some("https://readcomiconline.li"),
        "readcomiconline.to" | "www.readcomiconline.to" => Some("https://readcomiconline.to"),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let root = site_root(url)?.to_string();
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["Comic", comic, issue] if !comic.is_empty() && !issue.is_empty() && url.query().is_some() => {
            let params: Vec<(String, String)> = url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            let issue_id = params
                .iter()
                .find(|(k, _)| k == "id")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            Some(Mode::Issue {
                root,
                comic: (*comic).to_string(),
                issue: (*issue).to_string(),
                params,
                issue_id,
            })
        }
        ["Comic", comic] if !comic.is_empty() => Some(Mode::Comic {
            root,
            comic: (*comic).to_string(),
        }),
        [kind @ ("Artist" | "Genre" | "Publisher" | "Writer"), name, ..] if !name.is_empty() => {
            Some(Mode::Listing {
                root,
                path: format!("/{kind}/{name}"),
            })
        }
        _ => None,
    }
}

fn replace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"l = l\.replace\(/([^/]+)/g, ["']([^"']*)"#).unwrap())
}

pub fn decode_baeu(raw: &str, root: &str) -> Result<String> {
    let effective_root = if root.is_empty() { BLOGSPOT_ROOT } else { root };
    let url = raw.replace("pw_.g28x", "b").replace("d2pr.x_27", "h");
    if url.starts_with("https") {
        return Ok(url.replacen(BLOGSPOT_ROOT, effective_root, 1));
    }

    let (raw_path, sep_query) = match url.split_once('?') {
        Some((p, q)) => (p, format!("?{q}")),
        None => (url.as_str(), String::new()),
    };
    let contains_s0 = raw_path.contains("=s0");
    let trim_tail = if contains_s0 { 3 } else { 6 };
    if raw_path.len() <= trim_tail + 50 {
        bail!("invalid obfuscated image path: {raw_path}");
    }
    let path = raw_path
        .get(..raw_path.len() - trim_tail)
        .ok_or_else(|| anyhow!("invalid obfuscated image path: {raw_path}"))?;
    let seg1 = path
        .get(15..33)
        .ok_or_else(|| anyhow!("invalid obfuscated image path: {raw_path}"))?;
    let seg2 = path
        .get(50..)
        .ok_or_else(|| anyhow!("invalid obfuscated image path: {raw_path}"))?;
    let step1 = format!("{seg1}{seg2}");
    if step1.len() < 11 {
        bail!("invalid step1 length");
    }
    let step2_head = step1
        .get(..step1.len() - 11)
        .ok_or_else(|| anyhow!("invalid step1 slicing"))?;
    let step2_tail = step1
        .get(step1.len() - 2..)
        .ok_or_else(|| anyhow!("invalid step1 slicing"))?;
    let step2 = format!("{step2_head}{step2_tail}");
    let decoded_bytes = STANDARD
        .decode(step2.as_bytes())
        .map_err(|e| anyhow!("base64 decode failed: {e}"))?;
    let decoded = String::from_utf8(decoded_bytes)
        .map_err(|e| anyhow!("UTF-8 decode failed: {e}"))?;
    if decoded.len() < 19 {
        bail!("invalid decoded baeu path length");
    }
    let decoded_head = decoded
        .get(..13)
        .ok_or_else(|| anyhow!("invalid decoded baeu path slicing"))?;
    let decoded_tail = decoded
        .get(17..)
        .ok_or_else(|| anyhow!("invalid decoded baeu path slicing"))?;
    let stripped = format!("{decoded_head}{decoded_tail}");
    let stem = stripped
        .get(..stripped.len() - 2)
        .ok_or_else(|| anyhow!("invalid decoded baeu path slicing"))?;
    let suffix = if contains_s0 { "=s0" } else { "=s1600" };
    Ok(format!("{effective_root}/{stem}{suffix}{sep_query}"))
}

async fn fetch_checked(ctx: &Ctx<'_>, url: &str, headers: &[(&str, &str)]) -> Result<String> {
    let (html, final_url) = ctx.client.get_text_final(url, headers).await?;
    if final_url.path().contains("/AreYouHuman") {
        bail!("readcomiconline redirected to CAPTCHA ({final_url}) — solve it in browser and supply cookies");
    }
    Ok(html)
}

fn parse_issue_images(html: &str, comic: &str, issue: &str, issue_id: &str, referer: &str) -> Result<Vec<MediaItem>> {
    let root = between(html, "return baeu(l, '", "'");
    let after_pth = html
        .split_once("var pth = '")
        .map(|(_, rest)| rest)
        .unwrap_or(html);
    let var_name = between(after_pth, "var ", "= '").trim();
    if var_name.is_empty() {
        return Ok(Vec::new());
    }

    let replacements: Vec<(String, String)> = replace_re()
        .captures_iter(html)
        .filter_map(|c| {
            Some((
                c.get(1)?.as_str().to_string(),
                c.get(2)?.as_str().to_string(),
            ))
        })
        .collect();

    let mut items = Vec::new();
    for (idx, chunk) in html.split(var_name).skip(2).enumerate() {
        let mut raw_path = between(chunk, "= '", "'").to_string();
        if raw_path.is_empty() {
            continue;
        }
        for (needle, repl) in &replacements {
            raw_path = raw_path.replace(needle, repl);
        }
        let img_url = decode_baeu(&raw_path, root)?;
        let num = idx + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "readcomiconline".into());
        fields.insert("comic".into(), comic.to_string());
        fields.insert("issue".into(), issue.to_string());
        if !issue_id.is_empty() {
            fields.insert("issue_id".into(), issue_id.to_string());
        }
        fields.insert("page".into(), num.to_string());
        fields.insert("filename".into(), format!("{comic}_{issue}_{num:03}"));
        fields.insert(
            "extension".into(),
            extension_from_url(&img_url).unwrap_or_else(|| "jpg".to_string()),
        );
        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }
    Ok(items)
}

fn parse_comic_issues(html: &str, root: &str) -> Vec<String> {
    let listing = between(html, r#" class="listing">"#, "</table>");
    let scope = if listing.is_empty() { html } else { listing };
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for chunk in scope.split(r#" href=""#).skip(1) {
        let href = unescape_html(chunk.split('"').next().unwrap_or(""));
        if href.contains("/Comic/") && href.contains("id=") {
            let full = if href.starts_with("http") {
                href
            } else {
                format!("{root}{href}")
            };
            if seen.insert(full.clone()) {
                urls.push(full);
            }
        }
    }
    urls.reverse();
    urls
}

#[async_trait]
impl Extractor for ReadcomiconlineExtractor {
    fn name(&self) -> &'static str {
        "ReadComicOnline"
    }

    fn category(&self) -> &'static str {
        "readcomiconline"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{comic}/{issue:>03}"
    }

    fn filename_format(&self) -> &'static str {
        "{comic}_{issue:>03}_{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{issue_id}_{page}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported ReadComicOnline URL"))?;
        match mode {
            Mode::Issue {
                root,
                comic,
                issue,
                mut params,
                issue_id,
            } => {
                let cfg_quality = ctx
                    .config
                    .extractor_value("readcomiconline", "quality")
                    .and_then(Value::as_str)
                    .filter(|q| !q.is_empty() && *q != "auto");

                if let Some(q) = cfg_quality {
                    if let Some((_, val)) = params.iter_mut().find(|(k, _)| k == "quality") {
                        *val = q.to_string();
                    } else {
                        params.push(("quality".into(), q.to_string()));
                    }
                } else if !params.iter().any(|(k, _)| k == "quality") {
                    params.push(("quality".into(), "hq".into()));
                }
                if let Some((_, val)) = params.iter_mut().find(|(k, _)| k == "readType") {
                    *val = "0".to_string();
                } else {
                    params.push(("readType".into(), "0".into()));
                }

                let query_str: String = params
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("&");
                let page_url = format!("{root}/Comic/{comic}/{issue}?{query_str}");
                let html = fetch_checked(ctx, &page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_issue_images(&html, &comic, &issue, &issue_id, &page_url)?,
                    queue: Vec::new(),
                })
            }
            Mode::Comic { root, comic } => {
                let page_url = format!("{root}/Comic/{comic}");
                let html = fetch_checked(ctx, &page_url, &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_comic_issues(&html, &root),
                })
            }
            Mode::Listing { root, path } => {
                let domain = root.trim_start_matches("https://");
                ctx.client
                    .set_cookie(&root, &format!("list-view=list; Domain={domain}; Path=/"));
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for page in 1..=200 {
                    let list_url = format!("{root}{path}?page={page}");
                    let html = fetch_checked(ctx, &list_url, &[]).await?;
                    for chunk in html.split(r#"<a href="/Comic/"#).skip(1) {
                        let rest = chunk.split('"').next().unwrap_or("");
                        if !rest.is_empty() && !rest.contains("?id=") {
                            let comic_url = format!("{root}/Comic/{rest}");
                            if seen.insert(comic_url.clone()) {
                                queue.push(comic_url);
                            }
                        }
                    }
                    if !html.contains(">&rsaquo; Next <") {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching_and_baeu_passthrough() {
        for raw in [
            "https://readcomiconline.li/Comic/Sample-Comic/Issue-1?id=12345",
            "https://readcomiconline.to/Comic/Sample-Comic",
            "https://readcomiconline.li/Publisher/DC-Comics",
        ] {
            assert!(ReadcomiconlineExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
        let direct = decode_baeu("https://2.bp.blogspot.com/pw_.g28x/d2pr.x_27/test.jpg=s0", "https://cdn.example").unwrap();
        assert_eq!(direct, "https://cdn.example/b/h/test.jpg=s0");
    }

    #[test]
    fn decodes_obfuscated_baeu_path() {
        // Real payload wrapped in rguard padding:
        // original = "https://a.com/AAAA/test.jpg=s0"
        // baeu strips decoded[13..17] and trims last 2 chars before appending =s0:
        // so encode("1234567890123XXXX/img/page.jpgXX") -> atob strips XXXX and XX -> "1234567890123/img/page.jpg=s0"
        let b64 = STANDARD.encode("1234567890123XXXX/img/page.jpgXX");
        let n = b64.len();
        let s1_prefix = format!(
            "{}{}{}{}",
            "A".repeat(15),
            &b64[..18],
            "B".repeat(17),
            &b64[18..n - 2]
        );
        let obf = format!("{s1_prefix}{}{}=s0", "C".repeat(9), &b64[n - 2..]);
        let decoded = decode_baeu(&obf, "https://img.cdn").unwrap();
        assert_eq!(decoded, "https://img.cdn/1234567890123/img/page.jpg=s0");
    }
}
