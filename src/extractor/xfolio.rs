use anyhow::{anyhow, bail, Result};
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

fn next_page_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="pager__list_next[^"]*"[^>]*href="([^"]+)""#).unwrap())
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
    RE.get_or_init(|| Regex::new(r"/fullscale_image\?image_id=(\d+)").unwrap())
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

fn parse_work_items(html: &str, creator: &str, work_id: &str, work_url: &str) -> Vec<MediaItem> {
    let mut items = Vec::new();
    let title = unescape_html(between(html, r#"property="og:title" content=""#, "\""))
        .trim()
        .to_string();

    if let Some(pos) = html.find("-fullscale_download_") {
        let mut end = html.len().min(pos + 600);
        while end > pos && !html.is_char_boundary(end) {
            end -= 1;
        }
        let slice = &html[pos..end];
        if slice.contains(r#"data-is-purchased="1""#) {
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "xfolio".into());
            fields.insert("creator".into(), creator.to_string());
            fields.insert("work_id".into(), work_id.to_string());
            if !title.is_empty() {
                fields.insert("title".into(), title.clone());
            }
            fields.insert("filename".into(), format!("xfolio_{work_id}_zip"));
            fields.insert("extension".into(), "zip".into());
            items.push(MediaItem {
                url: format!("{ROOT}/user_asset.php?id={work_id}&type=work_zip"),
                fields,
                referer: Some(work_url.to_string()),
            });
        }
    }

    let mut idx = 0usize;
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
            idx += 1;
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "xfolio".into());
            fields.insert("creator".into(), creator.to_string());
            fields.insert("work_id".into(), work_id.to_string());
            fields.insert("image_id".into(), image_id.clone());
            fields.insert("num".into(), idx.to_string());
            if !title.is_empty() {
                fields.insert("title".into(), title.clone());
            }
            fields.insert("filename".into(), format!("xfolio_{work_id}_{idx:02}_{image_id}"));
            fields.insert("extension".into(), "jpg".into());
            items.push(MediaItem {
                url: format!(
                    "{ROOT}/user_asset.php?id={image_id}&work_id={work_id}&work_image_id={image_id}&type=work_image"
                ),
                fields,
                referer: Some(format!(
                    "{ROOT}/fullscale_image?image_id={image_id}&work_id={work_id}"
                )),
            });
        } else if let Some(raw_src) = img_src_re()
            .captures(block)
            .and_then(|c| c.get(1))
            .map(|m| unescape_html(m.as_str()))
        {
            idx += 1;
            let img_url = join_url(ROOT, &raw_src);
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "xfolio".into());
            fields.insert("creator".into(), creator.to_string());
            fields.insert("work_id".into(), work_id.to_string());
            fields.insert("num".into(), idx.to_string());
            if !title.is_empty() {
                fields.insert("title".into(), title.clone());
            }
            fields.insert("filename".into(), format!("xfolio_{work_id}_{idx:02}"));
            if let Some(ext) = extension_from_url(&img_url) {
                fields.insert("extension".into(), ext);
            }
            items.push(MediaItem {
                url: img_url,
                fields,
                referer: Some(format!("{ROOT}/")),
            });
        }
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
    let next = next_page_re()
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| join_url(ROOT, &unescape_html(m.as_str())));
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
                Ok(Extraction {
                    items: parse_work_items(&html, &creator, &work_id, &work_url),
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
        let items = parse_work_items(html, "alice", "10", "https://xfolio.jp/portfolio/alice/works/10");
        assert_eq!(items.len(), 2);
        assert!(items[0].url.contains("user_asset.php?id=555"));
        assert_eq!(items[1].url, "https://xfolio.jp/cdn/sample.png");
    }
}
