use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Entry {
        domain: String,
        target_url: String,
    },
    Listing {
        domain: String,
        target_url: String,
        custom_domain: bool,
    },
}

pub struct HatenablogExtractor;

fn is_hatena_host(host: &str) -> bool {
    host.ends_with(".hatenablog.com")
        || host.ends_with(".hatenablog.jp")
        || host.ends_with(".hatenadiary.com")
        || host.ends_with(".hateblo.jp")
}

fn filter_query(url: &Url, allow_q: bool) -> String {
    let mut ser = Serializer::new(String::new());
    let mut count = 0usize;
    for (k, v) in url.query_pairs() {
        if k == "page" || (allow_q && k == "q") {
            ser.append_pair(&k, &v);
            count += 1;
        }
    }
    if count == 0 {
        String::new()
    } else {
        ser.finish()
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (inner_url, custom_domain) = if url.scheme() == "hatenablog" {
        let stripped = url.as_str().strip_prefix("hatenablog:")?;
        (Url::parse(stripped).ok()?, true)
    } else {
        let host = url.host_str()?.to_ascii_lowercase();
        if !is_hatena_host(&host) {
            return None;
        }
        (url.clone(), false)
    };

    let host = inner_url.host_str()?.to_ascii_lowercase();
    let path = inner_url.path();
    let allow_q = path == "/search";
    let qs = filter_query(&inner_url, allow_q);
    let base = if qs.is_empty() {
        format!("https://{host}{path}")
    } else {
        format!("https://{host}{path}?{qs}")
    };

    if let Some(rest) = path.strip_prefix("/entry/") {
        if !rest.is_empty() {
            return Some(Mode::Entry {
                target_url: format!("https://{host}{path}"),
                domain: host,
            });
        }
    }

    if path.is_empty()
        || path == "/"
        || path == "/archive"
        || path.starts_with("/archive/")
        || path == "/search"
    {
        Some(Mode::Listing {
            domain: host,
            target_url: base,
            custom_domain,
        })
    } else {
        None
    }
}

fn entry_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<a[^>]+href="([^"]+/entry/[^"]+)""#).unwrap())
}

fn img_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<img +([^>]+)>").unwrap())
}

fn pager_next_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="pager-next">\s*<a href="([^"]+)""#).unwrap())
}

fn extract_article_items(article_html: &str, domain: &str) -> Vec<MediaItem> {
    let entry_link = entry_link_re()
        .captures(article_html)
        .and_then(|c| c.get(1))
        .map(|m| unescape_html(m.as_str()))
        .unwrap_or_default();
    let entry = entry_link
        .split_once("/entry/")
        .map(|(_, r)| r)
        .unwrap_or("")
        .to_string();
    let date = unescape_html(between(article_html, "<time datetime=\"", "\""));
    let raw_after_link = between(article_html, r#"class="entry-title-link"#, "</a>");
    let title = if !raw_after_link.is_empty() {
        unescape_html(raw_after_link.split_once('>').map(|(_, r)| r).unwrap_or(""))
            .trim()
            .to_string()
    } else {
        String::new()
    };

    let content_start = article_html
        .find(r#"<div class="entry-content hatenablog-entry">"#)
        .map(|p| &article_html[p..])
        .unwrap_or("");
    let content = content_start
        .split("<footer")
        .next()
        .unwrap_or(content_start);

    let mut images = Vec::new();
    for caps in img_tag_re().captures_iter(content) {
        let Some(attrs) = caps.get(1).map(|m| m.as_str()) else {
            continue;
        };
        if !attrs.contains(r#"class="hatena-fotolife""#) {
            continue;
        }
        let src = unescape_html(between(attrs, r#"src=""#, "\""));
        if !src.is_empty() {
            images.push(src);
        }
    }

    let count = images.len();
    let mut items = Vec::new();
    for (idx, img_url) in images.into_iter().enumerate() {
        let num = idx + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "hatenablog".into());
        fields.insert("domain".into(), domain.to_string());
        if !date.is_empty() {
            fields.insert("date".into(), date.clone());
        }
        if !entry.is_empty() {
            fields.insert("entry".into(), entry.clone());
        }
        if !title.is_empty() {
            fields.insert("title".into(), title.clone());
        }
        fields.insert("count".into(), count.to_string());
        fields.insert("num".into(), num.to_string());
        let leaf = img_url
            .split('?')
            .next()
            .unwrap_or(&img_url)
            .rsplit('/')
            .next()
            .unwrap_or("");
        let stem = leaf.rsplit_once('.').map(|(s, _)| s).unwrap_or(leaf).to_string();
        fields.insert("filename".into(), stem);
        if let Some(ext) = extension_from_url(&img_url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(format!("https://{domain}/")),
        });
    }
    items
}

fn parse_articles_page(html: &str, domain: &str, custom_domain: bool) -> (Vec<MediaItem>, Vec<String>) {
    let body_attrs = between(html, "<body ", ">");
    if body_attrs.contains("page-archive") {
        let mut queue = Vec::new();
        let mut seen = HashSet::new();
        let mut rest = html;
        while let Some(pos) = rest.find(r#"<section class="archive-entry"#) {
            rest = &rest[pos + 1..];
            let block = match rest.find("</section>") {
                Some(end) => &rest[..end],
                None => rest,
            };
            let href = unescape_html(between(
                block,
                r#"<a class="entry-title-link" href=""#,
                "\"",
            ));
            if !href.is_empty() {
                let queued = if custom_domain {
                    format!("hatenablog:{href}")
                } else {
                    href
                };
                if seen.insert(queued.clone()) {
                    queue.push(queued);
                }
            }
        }
        return (Vec::new(), queue);
    }

    let mut items = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<article ") {
        rest = &rest[pos + 9..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let attrs = &rest[..tag_end];
        rest = &rest[tag_end + 1..];
        if attrs.contains("no-entry") {
            continue;
        }
        let article = match rest.find("</article>") {
            Some(end) => &rest[..end],
            None => rest,
        };
        items.extend(extract_article_items(article, domain));
    }
    (items, Vec::new())
}

#[async_trait]
impl Extractor for HatenablogExtractor {
    fn name(&self) -> &'static str {
        "HatenaBlog"
    }

    fn category(&self) -> &'static str {
        "hatenablog"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{domain}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{domain}_{entry}_{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{filename}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported HatenaBlog URL"))?;
        match mode {
            Mode::Entry { domain, target_url } => {
                let html = ctx.client.get_text(&target_url, &[]).await?;
                let (items, _) = parse_articles_page(&html, &domain, false);
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Listing {
                domain,
                target_url,
                custom_domain,
            } => {
                let mut items = Vec::new();
                let mut queue = Vec::new();
                let mut curr = Some(target_url);
                let mut visited = HashSet::new();
                while let Some(page_url) = curr {
                    if !visited.insert(page_url.clone()) || visited.len() > 200 {
                        break;
                    }
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    let (page_items, page_queue) = parse_articles_page(&html, &domain, custom_domain);
                    items.extend(page_items);
                    queue.extend(page_queue);
                    curr = pager_next_re()
                        .captures(&html)
                        .and_then(|c| c.get(1))
                        .map(|m| unescape_html(m.as_str()));
                }
                Ok(Extraction { items, queue })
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
            "https://sample.hatenablog.com/entry/2026/01/01/120000",
            "https://sample.hatenablog.jp/",
            "https://sample.hateblo.jp/archive/2025",
            "https://sample.hatenadiary.com/search?q=illust",
        ] {
            assert!(HatenablogExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_article_and_archive() {
        let article_html = r#"
            <body class="page-entry">
            <article class="entry"><header><a class="entry-title-link" href="https://foo.hatenablog.com/entry/abc">Post Title</a></header>
            <div class="entry-content hatenablog-entry">
              <img class="hatena-fotolife" src="https://cdn-ak.f.st-hatena.com/1.jpg">
              <img class="other" src="https://example.com/icon.png">
            </div></article></body>
        "#;
        let (items, queue) = parse_articles_page(article_html, "foo.hatenablog.com", false);
        assert!(queue.is_empty());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://cdn-ak.f.st-hatena.com/1.jpg");

        let archive_html = r#"
            <body class="page-archive">
            <section class="archive-entry"><a class="entry-title-link" href="https://foo.hatenablog.com/entry/1">One</a></section>
        "#;
        let (a_items, a_queue) = parse_articles_page(archive_html, "foo.hatenablog.com", false);
        assert!(a_items.is_empty());
        assert_eq!(a_queue, vec!["https://foo.hatenablog.com/entry/1"]);
    }
}
