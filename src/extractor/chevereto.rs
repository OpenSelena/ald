use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "jpgfish", root: "https://jpg7.cr" },
    Instance { category: "imglike", root: "https://imglike.com" },
    Instance { category: "putmega", root: "https://putmega.com" },
];

pub struct CheveretoExtractor;

fn is_jpgfish_host(host: &str) -> bool {
    let Some((name, tld)) = host.split_once('.') else {
        return false;
    };
    let name_ok = name
        .strip_prefix("jpeg")
        .or_else(|| name.strip_prefix("jpg"))
        .is_some_and(|rest| rest.is_empty() || (rest.len() == 1 && rest.chars().all(|c| c.is_ascii_digit())));
    let tld_ok = matches!(tld, "cr" | "su" | "pet" | "fish" | "fishing" | "church");
    name_ok && tld_ok
}

fn resolve(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    let category = if is_jpgfish_host(&host) {
        Some("jpgfish")
    } else if host == "imglike.com" {
        Some("imglike")
    } else if matches!(host.as_str(), "putmega.com" | "putme.ga") {
        Some("putmega")
    } else {
        None
    }?;
    INSTANCES.iter().find(|i| i.category == category).copied()
}

fn host_matches(url: &Url) -> bool {
    resolve(url).is_some()
}

#[derive(Clone)]
enum Mode {
    File { path: String },
    Listing { path: String },
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !host_matches(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["img", slug, ..] | ["image", slug, ..] | ["video", slug, ..] | ["i", slug, ..] => {
            Some(Mode::File {
                path: format!("/{}/{slug}", segments[0]),
            })
        }
        ["a", ..] | ["album", ..] | ["category", ..] => Some(Mode::Listing {
            path: url.path().trim_end_matches('/').to_string(),
        }),
        [_user] | [_user, "albums"] => Some(Mode::Listing {
            path: url.path().trim_end_matches('/').to_string(),
        }),
        _ => None,
    }
}

fn unescape(value: &str) -> String {
    value.replace("&amp;", "&").replace("&quot;", "\"")
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    let pos = html.find(&marker)?;
    let rest = &html[pos..];
    let content_pos = rest.find("content=")?;
    let after = &rest[content_pos + 8..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(unescape(&after[..end]))
}

fn listing_links(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<div class=\"list-item-image ") {
        let chunk = &rest[pos..];
        if let Some(href_pos) = chunk.find("<a href=\"") {
            let after = &chunk[href_pos + 9..];
            if let Some(end) = after.find('"') {
                out.push(unescape(&after[..end]));
                rest = &after[end..];
                continue;
            }
        }
        break;
    }
    out
}

fn next_page(html: &str) -> Option<String> {
    let pos = html.find("data-pagination=\"next\" href=\"")? + "data-pagination=\"next\" href=\"".len();
    let rest = &html[pos..];
    let end = rest.find('"')?;
    Some(unescape(&rest[..end]).replace('+', " "))
}

#[async_trait]
impl Extractor for CheveretoExtractor {
    fn name(&self) -> &'static str {
        "Chevereto image hosts"
    }

    fn category(&self) -> &'static str {
        "chevereto"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported chevereto host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported chevereto URL"))?;
        match mode {
            Mode::File { path } => {
                let page_url = format!("{}{path}", inst.root);
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let Some(image_url) = og_value(&html, "og:image") else {
                    return Ok(Extraction::default());
                };
                let image_url = join_url(inst.root, &image_url);
                let decoded = percent_decode_str(&image_url).decode_utf8_lossy().into_owned();
                let stem = decoded
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .unwrap_or_else(|| "file".into());
                let id = path
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .to_string();
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), inst.category.to_string());
                fields.insert("id".into(), id);
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&image_url).unwrap_or_else(|| "jpg".into()),
                );
                fields.insert("title".into(), og_value(&html, "og:title").unwrap_or_default());
                fields.insert("user".into(), String::new());
                fields.insert("album".into(), String::new());
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: image_url,
                        fields,
                        referer: Some(page_url),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::Listing { path } => {
                let mut queue = Vec::new();
                let mut seen = std::collections::HashSet::new();
                let mut visited = std::collections::HashSet::new();
                let mut current = Some(join_url(inst.root, &path));
                while let Some(page_url) = current {
                    if !visited.insert(page_url.clone()) {
                        break;
                    }
                    let html = match ctx.client.get_text(&page_url, &[]).await {
                        Ok(html) => html,
                        Err(_) => break,
                    };
                    // Password-protected listings cannot be browsed without
                    // interactive submission; stop gracefully.
                    if html.contains("assword required") {
                        break;
                    }
                    for link in listing_links(&html) {
                        let absolute = join_url(inst.root, &link);
                        if seen.insert(absolute.clone()) {
                            queue.push(absolute);
                        }
                    }
                    current = next_page(&html).map(|next| join_url(inst.root, &next));
                    if queue.len() > 100_000 {
                        break;
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}/{album}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_file_and_listing_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://jpg7.cr/img/abc123").unwrap()),
            Some(Mode::File { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://imglike.com/a/my-album").unwrap()),
            Some(Mode::Listing { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://putmega.com/category/nature").unwrap()),
            Some(Mode::Listing { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/img/x").unwrap()).is_none());
    }

    #[test]
    fn extracts_listing_links_and_next_page() {
        let html = r#"<div class="list-item-image x"><a href="/img/one">1</a></div>
        <div class="list-item-image y"><a href="/img/two">2</a></div>
        <a data-pagination="next" href="/a/album?page=2">next</a>"#;
        assert_eq!(listing_links(html), vec!["/img/one".to_string(), "/img/two".to_string()]);
        assert_eq!(next_page(html).as_deref(), Some("/a/album?page=2"));
    }
}
