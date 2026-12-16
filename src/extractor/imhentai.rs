use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

enum Mode {
    Gallery { id: String },
    Listing { path_and_query: String },
}

pub struct ImhentaiExtractor;

fn gallery_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href=["']/gallery/(\d+)/?"#).unwrap())
}

fn page_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class=['"]page-link['"]\s+href=['"]([^'"]+)['"]"#).unwrap())
}

fn site_root(url: &Url) -> Option<&'static str> {
    match url.host_str().map(|h| h.to_ascii_lowercase()).as_deref() {
        Some("imhentai.xxx") | Some("www.imhentai.xxx") => Some("https://imhentai.xxx"),
        Some("hentaiera.com") | Some("www.hentaiera.com") => Some("https://hentaiera.com"),
        Some("hentairox.com") | Some("www.hentairox.com") => Some("https://hentairox.com"),
        Some("hentaifox.com") | Some("www.hentaifox.com") => Some("https://hentaifox.com"),
        Some("hentaienvy.com") | Some("www.hentaienvy.com") => Some("https://hentaienvy.com"),
        Some("hentaizap.com") | Some("www.hentaizap.com") => Some("https://hentaizap.com"),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    site_root(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["gallery", id, ..] | ["view", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Gallery {
                id: (*id).to_string(),
            })
        }
        [kind, _slug, ..]
            if matches!(
                *kind,
                "artist" | "category" | "character" | "group" | "language" | "parody" | "tag"
            ) =>
        {
            let mut path = url.path().to_string();
            if let Some(q) = url.query() {
                path.push('?');
                path.push_str(q);
            }
            Some(Mode::Listing {
                path_and_query: path,
            })
        }
        ["search", ..] | ["advanced-search", ..] => {
            let mut path = url.path().to_string();
            if let Some(q) = url.query() {
                path.push('?');
                path.push_str(q);
            }
            Some(Mode::Listing {
                path_and_query: path,
            })
        }
        _ => None,
    }
}

fn map_ext(code: &str) -> &'static str {
    match code {
        "p" => "png",
        "g" => "gif",
        "w" => "webp",
        "a" => "avif",
        _ => "jpg",
    }
}

fn extract_gallery_items(root: &str, id: &str, html: &str) -> Result<Vec<MediaItem>> {
    let title = unescape_html(between(html, "<h1>", "<").trim());
    let data_src = {
        let dq = between(html, "data-src=\"", "\"");
        if dq.is_empty() {
            between(html, "data-src='", "'")
        } else {
            dq
        }
    };
    if data_src.is_empty() {
        return Err(anyhow!("imhentai {id}: missing image base URL"));
    }
    let dir_part = data_src
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or(data_src);
    let base = format!("{}/", join_url(root, dir_part).trim_end_matches('/'));

    let raw_json = between(html, "$.parseJSON('", "'");
    if !raw_json.is_empty() {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw_json) {
            let count = map.len();
            let mut items = Vec::with_capacity(count);
            for i in 1..=count {
                let key = i.to_string();
                let spec = map
                    .get(&key)
                    .and_then(Value::as_str)
                    .unwrap_or("j,0,0");
                let mut parts = spec.split(',');
                let ext_code = parts.next().unwrap_or("j");
                let width = parts.next().unwrap_or("");
                let height = parts.next().unwrap_or("");
                let ext = map_ext(ext_code);
                let url = format!("{base}{i}.{ext}");

                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "imhentai".into());
                fields.insert("id".into(), id.to_string());
                fields.insert("title".into(), title.clone());
                fields.insert("num".into(), i.to_string());
                fields.insert("count".into(), count.to_string());
                fields.insert("width".into(), width.to_string());
                fields.insert("height".into(), height.to_string());
                fields.insert("filename".into(), format!("imhentai_{id}_{i:03}"));
                fields.insert("extension".into(), ext.to_string());
                items.push(MediaItem {
                    url,
                    fields,
                    referer: Some(format!("{root}/gallery/{id}/")),
                });
            }
            return Ok(items);
        }
    }

    let count: usize = between(html, "id=\"load_pages\" value=\"", "\"")
        .trim()
        .parse()
        .unwrap_or(0);
    let mut items = Vec::with_capacity(count);
    for i in 1..=count {
        let url = format!("{base}{i}.jpg");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "imhentai".into());
        fields.insert("id".into(), id.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("num".into(), i.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("imhentai_{id}_{i:03}"));
        fields.insert("extension".into(), "jpg".into());
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{root}/gallery/{id}/")),
        });
    }
    Ok(items)
}

fn parse_listing_page(root: &str, html: &str) -> (Vec<String>, Option<String>) {
    let body = match html.find("class=\"ranking_list\"") {
        Some(pos) => &html[..pos],
        None => html,
    };
    let mut gids = Vec::new();
    let mut prev = String::new();
    for caps in gallery_link_re().captures_iter(body) {
        let gid = &caps[1];
        if gid != prev {
            prev = gid.to_string();
            gids.push(format!("{root}/gallery/{gid}/"));
        }
    }
    let next = page_link_re()
        .captures_iter(html)
        .last()
        .map(|c| c[1].to_string())
        .filter(|href| !href.is_empty() && href != "#")
        .map(|href| join_url(root, &href));
    (gids, next)
}

#[async_trait]
impl Extractor for ImhentaiExtractor {
    fn name(&self) -> &'static str {
        "IMHentai"
    }

    fn category(&self) -> &'static str {
        "imhentai"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let root = site_root(&url).ok_or_else(|| anyhow!("unsupported imhentai host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imhentai URL"))?;

        match mode {
            Mode::Gallery { id } => {
                let page_url = format!("{root}/gallery/{id}/");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let items = extract_gallery_items(root, &id, &html)?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Listing { path_and_query } => {
                let mut cur = join_url(root, &path_and_query);
                let mut visited = HashSet::new();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    if !visited.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[]).await?;
                    let (links, next) = parse_listing_page(root, &html);
                    queue.extend(links);
                    let Some(next_url) = next else {
                        break;
                    };
                    cur = next_url;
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
    fn route_matching() {
        for raw in [
            "https://imhentai.xxx/gallery/123456/",
            "https://hentaifox.com/gallery/98765/",
            "https://hentaiera.com/view/555/",
            "https://hentairox.com/tag/original/",
            "https://imhentai.xxx/search/?key=elf",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }
    }

    #[test]
    fn gallery_and_listing_parsing() {
        let html = r#"
            <h1>Elf &amp; Knight</h1>
            <img data-src="https://m7.imhentai.xxx/021/abc/cover.jpg">
            <script>var g_th = $.parseJSON('{"1":"j,1200,1800","2":"p,1000,1500","3":"w,800,1200"}');</script>
        "#;
        let items = extract_gallery_items("https://imhentai.xxx", "42", html).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].url, "https://m7.imhentai.xxx/021/abc/1.jpg");
        assert_eq!(items[1].url, "https://m7.imhentai.xxx/021/abc/2.png");
        assert_eq!(items[2].url, "https://m7.imhentai.xxx/021/abc/3.webp");
        assert_eq!(items[0].fields["title"], "Elf & Knight");

        let list_html = r#"
            <a href="/gallery/101/">A</a><a href="/gallery/101/">A</a>
            <a href="/gallery/102/">B</a>
            <div class="ranking_list"><a href="/gallery/999/">Ranked</a></div>
            <a class='page-link' href='/tag/foo/?page=1'>1</a>
            <a class='page-link' href='/tag/foo/?page=2'>Next</a>
        "#;
        let (links, next) = parse_listing_page("https://hentaifox.com", list_html);
        assert_eq!(
            links,
            vec![
                "https://hentaifox.com/gallery/101/",
                "https://hentaifox.com/gallery/102/",
            ]
        );
        assert_eq!(
            next.as_deref(),
            Some("https://hentaifox.com/tag/foo/?page=2")
        );
    }
}
