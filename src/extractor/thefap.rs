use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://thefap.net";

pub struct ThefapExtractor;

enum Mode {
    Post {
        path: String,
        model: String,
        model_id: String,
        kind: String,
        post_id: String,
    },
    Model {
        model: String,
        model_id: String,
    },
}

fn post_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(/([^/?#]+)-(\d+)/([^/?#]+)/i(\d+))").unwrap())
}

fn model_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/([^/?#]+)-(\d+)/?$").unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("thefap.net") | Some("www.thefap.net")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if let Some(caps) = post_path_re().captures(path) {
        return Some(Mode::Post {
            path: caps[1].to_string(),
            model: caps[2].to_string(),
            model_id: caps[3].to_string(),
            kind: caps[4].to_string(),
            post_id: caps[5].to_string(),
        });
    }
    if let Some(caps) = model_path_re().captures(path) {
        return Some(Mode::Model {
            model: caps[1].to_string(),
            model_id: caps[2].to_string(),
        });
    }
    None
}

fn normalize_url(raw: &str) -> String {
    let mut url = raw.trim().to_string();
    if url.is_empty() {
        return String::new();
    }
    if let Some(q) = url.rfind('?').filter(|_| url.contains("?w=")) {
        url.truncate(q);
    } else if let Some(stripped) = url.strip_suffix(":small") {
        url = format!("{stripped}:orig");
    }
    if let Some(rest) = url.strip_prefix("//") {
        format!("https://{rest}")
    } else if url.starts_with('/') {
        format!("{ROOT}{url}")
    } else {
        url
    }
}

fn extract_all_between<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    if begin.is_empty() || end.is_empty() {
        return Vec::new();
    }
    let mut results = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after_begin = &text[pos + begin.len()..];
        let Some(stop) = after_begin.find(end) else {
            break;
        };
        results.push(&after_begin[..stop]);
        text = &after_begin[stop + end.len()..];
    }
    results
}

fn nameext_from_url(raw_url: &str, default_ext: &str) -> (String, String) {
    let without_frag = raw_url.split('#').next().unwrap_or(raw_url);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let last_seg = without_query.rsplit('/').next().unwrap_or("");
    let cleaned_seg = last_seg.split(':').next().unwrap_or(last_seg);
    let decoded = percent_decode_str(cleaned_seg).decode_utf8_lossy();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    (decoded.into_owned(), default_ext.to_string())
}

fn fallback_model_name(model: &str) -> String {
    percent_decode_str(model)
        .decode_utf8_lossy()
        .replace('.', " ")
}

fn build_items(
    urls: Vec<String>,
    model: &str,
    model_id: &str,
    model_name: &str,
    kind: Option<&str>,
    post_id: Option<&str>,
) -> Vec<MediaItem> {
    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let (stem, ext) = nameext_from_url(&media_url, "jpg");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "thefap".into());
        fields.insert("model".into(), model.to_string());
        fields.insert("model_id".into(), model_id.to_string());
        fields.insert("model_name".into(), model_name.to_string());
        if let Some(k) = kind {
            fields.insert("kind".into(), k.to_string());
        }
        if let Some(pid) = post_id {
            fields.insert("post_id".into(), pid.to_string());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: None,
        });
    }
    items
}

fn parse_post_html(
    model: &str,
    model_id: &str,
    kind: &str,
    post_id: &str,
    html: &str,
) -> Result<Vec<MediaItem>> {
    if html.contains("Not Found") {
        return Err(anyhow!("thefap post {post_id}: not found"));
    }
    let raw_name = between(html, "<title>", " / ");
    let model_name = if raw_name.is_empty() {
        fallback_model_name(model)
    } else {
        unescape_html(raw_name.trim())
    };

    let body = html
        .find("</header>")
        .map_or(html, |pos| &html[pos + "</header>".len()..]);
    let section = between(body, "\n</div>", "\n<!---->");
    let urls: Vec<String> = extract_all_between(section, "<img src=\"", "\"")
        .into_iter()
        .map(normalize_url)
        .filter(|u| !u.is_empty())
        .collect();

    Ok(build_items(
        urls,
        model,
        model_id,
        &model_name,
        Some(kind),
        Some(post_id),
    ))
}

fn parse_model_initial(model: &str, html: &str) -> Result<(String, Vec<String>)> {
    if !html.contains("id=\"content\"") {
        return Err(anyhow!("thefap model {model}: not found"));
    }
    let h2 = between(html, "<h2", "</h2>");
    let model_name = if h2.is_empty() {
        fallback_model_name(model)
    } else {
        let text_part = h2.split_once('>').map_or(h2, |(_, tail)| tail);
        unescape_html(text_part.trim())
    };
    let section = between(html, "<div id=\"content\"", "<div id=\"showmore\"");
    let urls = extract_all_between(section, "data-src=\"", "\"")
        .into_iter()
        .map(normalize_url)
        .filter(|u| !u.is_empty())
        .collect();
    Ok((model_name, urls))
}

fn parse_model_ajax(html: &str) -> Vec<String> {
    extract_all_between(html, "<img src=\"", "\"")
        .into_iter()
        .map(normalize_url)
        .filter(|u| !u.is_empty())
        .collect()
}

#[async_trait]
impl Extractor for ThefapExtractor {
    fn name(&self) -> &'static str {
        "TheFap"
    }

    fn category(&self) -> &'static str {
        "thefap"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{model_name} ({model_id})"
    }

    fn filename_format(&self) -> &'static str {
        "{model}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{model_id}_{filename}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported thefap URL: {url}"))?;
        match mode {
            Mode::Post {
                path,
                model,
                model_id,
                kind,
                post_id,
            } => {
                let html = ctx.client.get_text(&format!("{ROOT}{path}"), &[]).await?;
                Ok(Extraction {
                    items: parse_post_html(&model, &model_id, &kind, &post_id, &html)?,
                    queue: Vec::new(),
                })
            }
            Mode::Model { model, model_id } => {
                let page_url = format!("{ROOT}/{model}-{model_id}/");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let (model_name, initial_urls) = parse_model_initial(&model, &html)?;

                let mut seen = HashSet::new();
                let mut urls = Vec::new();
                for u in initial_urls {
                    if seen.insert(u.clone()) {
                        urls.push(u);
                    }
                }

                let headers = [
                    ("X-Requested-With", "XMLHttpRequest"),
                    ("Sec-Fetch-Dest", "empty"),
                    ("Sec-Fetch-Mode", "cors"),
                    ("Sec-Fetch-Site", "same-origin"),
                ];
                for pnum in 2..=1000 {
                    let ajax_url = format!("{ROOT}/ajax/model/{model_id}/page-{pnum}");
                    let (status, ajax_html) = ctx.client.get_text_status(&ajax_url, &headers).await?;
                    if status >= 500 {
                        return Err(anyhow!("thefap ajax {ajax_url} returned HTTP {status}"));
                    }
                    if status >= 400 || ajax_html.trim().is_empty() {
                        break;
                    }
                    let batch = parse_model_ajax(&ajax_html);
                    let mut any_new = false;
                    for u in batch {
                        if seen.insert(u.clone()) {
                            urls.push(u);
                            any_new = true;
                        }
                    }
                    if !any_new {
                        break;
                    }
                }

                Ok(Extraction {
                    items: build_items(urls, &model, &model_id, &model_name, None, None),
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
            parse_mode(&Url::parse("https://thefap.net/MODEL-12345/KIND/i67890").unwrap()),
            Some(Mode::Post { model, model_id, kind, post_id, .. })
                if model == "MODEL" && model_id == "12345" && kind == "KIND" && post_id == "67890"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.thefap.net/alice.smith-99/").unwrap()),
            Some(Mode::Model { model, model_id }) if model == "alice.smith" && model_id == "99"
        ));
        assert!(parse_mode(&Url::parse("https://thefap.net/ajax/model/1/page-2").unwrap()).is_none());
    }

    #[test]
    fn parses_post_model_and_url_normalization() {
        assert_eq!(
            normalize_url(" //cdn.example.com/a.jpg?w=600 "),
            "https://cdn.example.com/a.jpg"
        );
        assert_eq!(
            normalize_url("https://pbs.twimg.com/media/abc.jpg:small"),
            "https://pbs.twimg.com/media/abc.jpg:orig"
        );
        assert_eq!(
            normalize_url("/media/local.png"),
            "https://thefap.net/media/local.png"
        );

        let post_html = "<title>Alice Smith / Set</title></header>\n\
            </div>\n\
            <img src=\"//cdn.thefap.net/img1.jpg?w=800\">\n\
            <img src=\"https://pbs.twimg.com/media/xyz.jpg:small\">\n\
            \n<!---->";
        let items = parse_post_html("alice.smith", "123", "photos", "456", post_html).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.thefap.net/img1.jpg");
        assert_eq!(items[0].fields["model_name"], "Alice Smith");
        assert_eq!(items[1].url, "https://pbs.twimg.com/media/xyz.jpg:orig");
        assert_eq!(items[1].fields["extension"], "jpg");

        let model_html = "<h2 class=\"name\">Alice &amp; Co</h2>\
            <div id=\"content\">\
            <img data-src=\"/uploads/a.jpg\">\
            <div id=\"showmore\"></div>";
        let (name, init) = parse_model_initial("alice", model_html).unwrap();
        assert_eq!(name, "Alice & Co");
        assert_eq!(init, vec!["https://thefap.net/uploads/a.jpg"]);
        assert_eq!(
            parse_model_ajax("<img src=\"//cdn.thefap.net/b.png\">"),
            vec!["https://cdn.thefap.net/b.png"]
        );
    }
}
