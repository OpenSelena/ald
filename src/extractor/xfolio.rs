use anyhow::{anyhow, bail, Result};
use serde_json::json;
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://xfolio.jp";

#[derive(Debug, Clone)]
enum Mode {
    Work { creator: String, work_id: String },
    Series { creator: String, series_id: String },
    Creator { creator: String },
}

pub struct XfolioExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "xfolio.jp" && host != "www.xfolio.jp" {
        return None;
    }
    let raw_segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let segments = match raw_segments.first() {
        Some(lang)
            if (lang.len() == 2 && lang.chars().all(|c| c.is_ascii_alphabetic()))
                || (lang.len() == 5
                    && (lang.as_bytes()[2] == b'-' || lang.as_bytes()[2] == b'_')
                    && lang[0..2].chars().all(|c| c.is_ascii_lowercase())
                    && lang[3..5].chars().all(|c| c.is_ascii_uppercase())) =>
        {
            &raw_segments[1..]
        }
        _ => raw_segments.as_slice(),
    };
    match segments {
        ["portfolio", creator, "works", work_id]
            if !creator.is_empty() && !work_id.is_empty() =>
        {
            Some(Mode::Work {
                creator: (*creator).to_string(),
                work_id: (*work_id).to_string(),
            })
        }
        ["portfolio", creator, "series", series_id]
            if !creator.is_empty() && !series_id.is_empty() =>
        {
            Some(Mode::Series {
                creator: (*creator).to_string(),
                series_id: (*series_id).to_string(),
            })
        }
        ["portfolio", creator] | ["portfolio", creator, "works"] if !creator.is_empty() => {
            Some(Mode::Creator {
                creator: (*creator).to_string(),
            })
        }
        _ => None,
    }
}

fn next_page_segment_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?s)class="pager__list_next[^"]*"(.{0,500}?)</li>"#).unwrap())
}

fn post_item_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="postItem[\s\S]{0,600}?href="([^"]+)""#).unwrap())
}

fn series_item_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="listWrap--title">[\s\S]{0,400}?href="([^"]+)""#).unwrap())
}

fn fullscale_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"/fullscale_image\?image_id=([^&"'\s]+)"#).unwrap())
}

fn href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="([^"]+)""#).unwrap())
}

fn extract_next_page(html: &str) -> Option<String> {
    let segment = next_page_segment_re().captures(html)?.get(1)?.as_str();
    href_re()
        .captures(segment)
        .and_then(|caps| caps.get(1))
        .map(|m| join_url(ROOT, &unescape_html(m.as_str())))
}

fn html_attr(html: &str, marker: &str) -> String {
    between(html, marker, "\"")
        .to_string()
}

fn xfolio_image_id(raw_url: &str) -> String {
    let parts: Vec<&str> = raw_url.splitn(6, '/').collect();
    if parts.len() >= 2 {
        parts[parts.len() - 2].to_string()
    } else {
        String::new()
    }
}

fn img_src_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<img[^>]+src="([^"]+)""#).unwrap())
}

async fn get_checked_html(ctx: &Ctx<'_>, url: &str) -> Result<String> {
    let (html, final_url) = ctx.client.get_text_final(url, &[]).await?;
    if final_url.path().contains("/system/recaptcha") {
        bail!("xfolio blocked by reCAPTCHA — provide xfolio_session cookies (--cookies-from-browser or --cookies)");
    }
    Ok(html)
}

fn parse_work_items(
    html: &str,
    creator: &str,
    work_id: &str,
    work_url: &str,
    allow_fullsize: bool,
) -> Vec<MediaItem> {
    let raw_title = unescape_html(&html_attr(
        html,
        r#"property="og:title" content=""#,
    ));
    let title = raw_title
        .rsplit_once(" - ")
        .map(|(title, _)| title)
        .unwrap_or(raw_title.as_str())
        .trim()
        .to_string();
    let description = unescape_html(&html_attr(
        html,
        r#"property="og:description" content=""#,
    ));
    let creator_id = html_attr(html, r#" data-creator-id=""#);
    let creator_userid = html_attr(html, r#" data-creator-user-id=""#);
    let creator_name = html_attr(html, r#" data-creator-name=""#);
    let creator_profile = unescape_html(&html_attr(
        html,
        r#" data-creator-profile=""#,
    ));
    let series_id = html
        .find("/series/")
        .map(|pos| html[pos + "/series/".len()..].split('"').next().unwrap_or("").to_string())
        .unwrap_or_default();

    let mut base_fields = BTreeMap::new();
    base_fields.insert("category".into(), "xfolio".into());
    base_fields.insert("creator".into(), creator.to_string());
    base_fields.insert("creator_slug".into(), creator.to_string());
    base_fields.insert("work_id".into(), work_id.to_string());
    if !title.is_empty() {
        base_fields.insert("title".into(), title);
    }
    if !description.is_empty() {
        base_fields.insert("description".into(), description);
    }
    for (key, value) in [
        ("creator_id", creator_id),
        ("creator_userid", creator_userid),
        ("creator_name", creator_name),
        ("creator_profile", creator_profile),
        ("series_id", series_id),
    ] {
        if !value.is_empty() {
            base_fields.insert(key.into(), value);
        }
    }

    if allow_fullsize && html.contains("-fullscale_download_") {
        let pos = html.find("-fullscale_download_").unwrap_or(0);
        let mut end = html.len().min(pos + 600);
        while end > pos && !html.is_char_boundary(end) {
            end -= 1;
        }
        let slice = &html[pos..end];
        if slice.contains(r#"data-is-purchased="1""#) {
            let mut fields = base_fields.clone();
            fields.insert("image_id".into(), "0".into());
            fields.insert("count".into(), "1".into());
            fields.insert("num".into(), "1".into());
            fields.insert("filename".into(), work_id.to_string());
            fields.insert("extension".into(), "zip".into());
            return vec![MediaItem {
                url: format!("{ROOT}/user_asset.php?id={work_id}&type=work_zip"),
                fields,
                referer: Some(work_url.to_string()),
            }];
        }
    }

    let mut files: Vec<(String, String, String, bool)> = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find(r#"class="article__wrap_img"#) {
        rest = &rest[pos + 1..];
        let block = match rest.find("</div>") {
            Some(end) => &rest[..end],
            None => rest,
        };

        if let Some(image_id) = fullscale_id_re()
            .captures(block)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
        {
            let url = format!(
                "{ROOT}/user_asset.php?id={image_id}&work_id={work_id}&work_image_id={image_id}&type=work_image"
            );
            files.push((url, image_id, "jpg".into(), false));
        } else if let Some(raw_src) = img_src_re()
            .captures(block)
            .and_then(|c| c.get(1))
            .map(|m| unescape_html(m.as_str()))
        {
            let image_id = xfolio_image_id(&raw_src);
            let img_url = join_url(ROOT, &raw_src);
            let extension = extension_from_url(&img_url).unwrap_or_else(|| "jpg".into());
            files.push((img_url, image_id, extension, true));
        }
    }

    let count = files.len();
    let mut items = Vec::with_capacity(count);
    for (idx, (url, image_id, extension, is_fallback)) in files.into_iter().enumerate() {
        let num = idx + 1;
        let mut fields = base_fields.clone();
        fields.insert("image_id".into(), image_id.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("{work_id}_{image_id}"));
        fields.insert("extension".into(), extension);
        let referer = if is_fallback {
            fields.insert(
                "_http_headers".into(),
                json!({
                    "Referer": format!("{ROOT}/"),
                    "Sec-Fetch-Dest": "image",
                    "Sec-Fetch-Mode": "no-cors",
                    "Sec-Fetch-Site": "same-site",
                })
                .to_string(),
            );
            format!("{ROOT}/")
        } else {
            format!("{ROOT}/fullscale_image?image_id={image_id}&work_id={work_id}")
        };
        items.push(MediaItem {
            url,
            fields,
            referer: Some(referer),
        });
    }
    items
}

fn extract_listing_urls(html: &str, re: &Regex) -> (Vec<String>, Option<String>) {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for caps in re.captures_iter(html) {
        if let Some(m) = caps.get(1) {
            let link = join_url(ROOT, &unescape_html(m.as_str()));
            if seen.insert(link.clone()) {
                urls.push(link);
            }
        }
    }
    let next = extract_next_page(html);
    (urls, next)
}

async fn collect_listing_queue(ctx: &Ctx<'_>, start: String, re: &Regex) -> Result<Vec<String>> {
    let mut page_url = Some(start);
    let mut visited_pages = HashSet::new();
    let mut seen_works = HashSet::new();
    let mut queue = Vec::new();
    while let Some(curr) = page_url {
        if !visited_pages.insert(curr.clone()) || visited_pages.len() > 200 {
            break;
        }
        let html = get_checked_html(ctx, &curr).await?;
        let (works, next) = extract_listing_urls(&html, re);
        for w in works {
            if seen_works.insert(w.clone()) {
                queue.push(w);
            }
        }
        page_url = next;
    }
    Ok(queue)
}

#[async_trait]
impl Extractor for XfolioExtractor {
    fn name(&self) -> &'static str {
        "Xfolio"
    }

    fn category(&self) -> &'static str {
        "xfolio"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Xfolio URL"))?;
        match mode {
            Mode::Work { creator, work_id } => {
                let work_url = format!("{ROOT}/portfolio/{creator}/works/{work_id}");
                let html = get_checked_html(ctx, &work_url).await?;
                let logged_in = ctx.client.cookie_value(ROOT, "xfolio_session").is_some();
                let fullsize = ctx
                    .config
                    .extractor_value("xfolio", "fullsize")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                Ok(Extraction {
                    items: parse_work_items(
                        &html,
                        &creator,
                        &work_id,
                        &work_url,
                        logged_in && fullsize,
                    ),
                    queue: Vec::new(),
                })
            }
            Mode::Creator { creator } => {
                let start = format!("{ROOT}/portfolio/{creator}/works");
                let queue = collect_listing_queue(ctx, start, post_item_re()).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Series { creator, series_id } => {
                let start = format!("{ROOT}/portfolio/{creator}/series/{series_id}");
                let queue = collect_listing_queue(ctx, start, series_item_re()).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{creator_slug}/{work_id}"
    }

    fn filename_format(&self) -> &'static str {
        "{work_id}_{image_id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{work_id}_{image_id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://xfolio.jp/portfolio/alice/works/12345",
            "https://xfolio.jp/en/portfolio/alice/works",
            "https://xfolio.jp/portfolio/alice",
            "https://xfolio.jp/portfolio/alice/series/77",
        ] {
            assert!(XfolioExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_work_fullscale_and_img() {
        let html = r#"
            <meta property="og:title" content="Test Work">
            <div class="article__wrap_img"><a href="/fullscale_image?image_id=555&work_id=10">zoom</a></div>
            <div class="article__wrap_img"><img src="/cdn/sample.png"></div>
        "#;
        let items = parse_work_items(
            html,
            "alice",
            "10",
            "https://xfolio.jp/portfolio/alice/works/10",
            true,
        );
        assert_eq!(items.len(), 2);
        assert!(items[0].url.contains("user_asset.php?id=555"));
        assert_eq!(items[1].url, "https://xfolio.jp/cdn/sample.png");
    }
}
