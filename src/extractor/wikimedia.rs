use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

enum Kind {
    WikiRoot,
    Category { title: String },
    File { title: String },
    Article { title: String },
}

struct Target {
    category: String,
    api_url: String,
    site_root: String,
    format_original: bool,
    kind: Kind,
}

pub struct WikimediaExtractor;

fn resolve_api_path(host: &str) -> Option<(&'static str, &'static str, bool)> {
    if host == "commons.wikimedia.org" {
        return Some(("wikimediacommons", "/w/api.php", false));
    }
    if host == "species.wikimedia.org" {
        return Some(("wikispecies", "/w/api.php", false));
    }
    if matches!(host, "mediawiki.org" | "www.mediawiki.org") {
        return Some(("mediawiki", "/w/api.php", false));
    }
    if matches!(host, "mariowiki.com" | "www.mariowiki.com") {
        return Some(("mariowiki", "/api.php", false));
    }
    if matches!(host, "bulbapedia.bulbagarden.net" | "archives.bulbagarden.net") {
        return Some(("bulbapedia", "/w/api.php", false));
    }
    if matches!(host, "pidgi.net" | "www.pidgi.net") {
        return Some(("pidgiwiki", "/wiki/api.php", false));
    }
    if host == "azurlane.koumakan.jp" {
        return Some(("azurlanewiki", "/w/api.php", false));
    }
    if matches!(host, "mgewiki.moe" | "www.mgewiki.moe") {
        return Some(("mgewiki", "/api.php", false));
    }
    if host.ends_with(".fandom.com") {
        return Some(("fandom", "/api.php", true));
    }
    if host.ends_with(".wiki.gg") {
        return Some(("wikigg", "/api.php", true));
    }
    if host.ends_with(".org")
        && (host.contains(".wikipedia.")
            || host.contains(".wikiquote.")
            || host.contains(".wikibooks.")
            || host.contains(".wikisource.")
            || host.contains(".wikinews.")
            || host.contains(".wikiversity.")
            || host.contains(".wikidata.")
            || host.contains(".wikivoyage.")
            || host.contains(".wiktionary."))
    {
        return Some(("wikimedia", "/w/api.php", false));
    }
    None
}

fn parse_target(url: &Url) -> Option<Target> {
    let host = url.host_str()?.to_ascii_lowercase();
    let (base_cat, api_path, format_original) = resolve_api_path(&host)?;
    let raw_path = url.path();
    if raw_path.starts_with("/static/") || raw_path.ends_with("/api.php") {
        return None;
    }

    let mut path = raw_path.trim_start_matches('/').to_string();
    let mut lang_prefix = String::new();
    if path.len() >= 3 && path.as_bytes()[2] == b'/' && path[..2].chars().all(|c| c.is_ascii_alphabetic()) {
        lang_prefix = format!("/{}", &path[..2]);
        path = path[3..].to_string();
    }
    if let Some(rest) = path.strip_prefix("wiki/") {
        path = rest.to_string();
    } else if let Some(rest) = path.strip_prefix("index.php/") {
        path = rest.to_string();
    }

    let category = match base_cat {
        "wikimedia" => host
            .split('.')
            .rev()
            .nth(1)
            .unwrap_or("wikipedia")
            .to_string(),
        "fandom" | "wikigg" => {
            let sub = host.split('.').next().unwrap_or("wiki");
            format!("{base_cat}-{sub}")
        }
        other => other.to_string(),
    };

    let site_root = format!("{}://{host}{lang_prefix}", url.scheme());
    let api_url = format!("{site_root}{api_path}");

    let decoded = percent_decode_str(path.trim_end_matches('/'))
        .decode_utf8_lossy()
        .into_owned();
    let kind = if decoded.is_empty() {
        Kind::WikiRoot
    } else if decoded.to_ascii_lowercase().starts_with("category:") {
        Kind::Category { title: decoded }
    } else if decoded.to_ascii_lowercase().starts_with("file:") {
        Kind::File { title: decoded }
    } else {
        Kind::Article { title: decoded }
    };

    Some(Target {
        category,
        api_url,
        site_root,
        format_original,
        kind,
    })
}

async fn query_pages(
    ctx: &Ctx<'_>,
    api_url: &str,
    base_params: &[(&str, &str)],
    user_agent: Option<&str>,
) -> Result<Vec<Value>> {
    let mut pages_out = Vec::new();
    let mut cont_params: Vec<(String, String)> = Vec::new();
    let headers: Vec<(&str, &str)> = match user_agent {
        Some(ua) => vec![("User-Agent", ua)],
        None => Vec::new(),
    };

    for _ in 0..100 {
        let mut url = Url::parse(api_url)?;
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("action", "query");
            qp.append_pair("format", "json");
            qp.append_pair("prop", "imageinfo");
            qp.append_pair("iiprop", "timestamp|user|url|size|sha1|mime|canonicaltitle");
            qp.append_pair("iilimit", "1");
            for (k, v) in base_params {
                qp.append_pair(k, v);
            }
            for (k, v) in &cont_params {
                qp.append_pair(k, v);
            }
        }
        let resp = ctx.client.get_json(url.as_str(), &headers).await?;
        if let Some(pages) = resp.pointer("/query/pages").and_then(Value::as_object) {
            pages_out.extend(pages.values().cloned());
        }
        let Some(cont) = resp.get("continue").and_then(Value::as_object) else {
            break;
        };
        cont_params.clear();
        for (k, v) in cont {
            let s = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            cont_params.push((k.clone(), s));
        }
        if cont_params.is_empty() {
            break;
        }
    }
    Ok(pages_out)
}

fn push_page_images(
    page: &Value,
    category: &str,
    page_name: &str,
    format_original: bool,
    page_directory: bool,
    out: &mut Vec<MediaItem>,
) {
    let Some(infos) = page.get("imageinfo").and_then(Value::as_array) else {
        return;
    };
    for info in infos {
        if info.get("filemissing").is_some() {
            continue;
        }
        let Some(raw_url) = info.get("url").and_then(Value::as_str) else {
            continue;
        };
        let url = if format_original {
            let sep = if raw_url.contains('?') { '&' } else { '?' };
            format!("{raw_url}{sep}format=original")
        } else {
            raw_url.to_string()
        };
        let canonical = info
            .get("canonicaltitle")
            .and_then(Value::as_str)
            .unwrap_or("");
        let file_title = canonical
            .split_once(':')
            .map(|(_, r)| r)
            .unwrap_or(canonical);
        let sha1 = info.get("sha1").and_then(Value::as_str).unwrap_or("");
        let (stem, ext) = match file_title.rsplit_once('.') {
            Some((s, e)) => (s.to_string(), e.to_ascii_lowercase()),
            None => (
                file_title.to_string(),
                extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
            ),
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), category.to_string());
        fields.insert("page".into(), page_name.to_string());
        fields.insert("sha1".into(), sha1.to_string());
        fields.insert("id".into(), if sha1.is_empty() { stem.clone() } else { sha1.to_string() });
        fields.insert("filename".into(), stem);
        if page_directory {
            fields.insert(
                "_directory_format".into(),
                "{category}/{page}".into(),
            );
        }
        fields.insert("extension".into(), ext);
        out.push(MediaItem {
            url,
            fields,
            referer: None,
        });
    }
}

fn apply_download_user_agent(items: &mut [MediaItem], ua: Option<&str>) {
    let Some(ua) = ua else { return };
    let hdr = serde_json::json!({ "User-Agent": ua }).to_string();
    for item in items {
        item.fields.insert("_http_headers".into(), hdr.clone());
    }
}

#[async_trait]
impl Extractor for WikimediaExtractor {
    fn name(&self) -> &'static str {
        "Wikimedia / MediaWiki"
    }

    fn category(&self) -> &'static str {
        "wikimedia"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported wikimedia URL"))?;
        let ua = Some(if target.category == "azurlanewiki" {
            "Googlebot-Image/1.0"
        } else {
            "Mozilla/5.0 (compatible; ald/0.1)"
        });
        let download_ua = if ctx.config.user_agent.is_none() {
            ua
        } else {
            None
        };
        let subcats = ctx
            .config
            .extractor_value("wikimedia", "subcategories")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let page_directory = !matches!(target.kind, Kind::WikiRoot);
        let mut extraction = match target.kind {
            Kind::WikiRoot => {
                let pages = query_pages(
                    ctx,
                    &target.api_url,
                    &[("generator", "allpages"), ("gapnamespace", "6"), ("gaplimit", "50")],
                    ua,
                )
                .await?;
                let mut items = Vec::new();
                for p in &pages {
                    push_page_images(p, &target.category, "all", target.format_original, false, &mut items);
                }
                Extraction {
                    items,
                    queue: Vec::new(),
                }
            }
            Kind::File { title } => {
                let pages = query_pages(ctx, &target.api_url, &[("titles", &title)], ua).await?;
                let mut items = Vec::new();
                for p in &pages {
                    push_page_images(p, &target.category, &title, target.format_original, page_directory, &mut items);
                }
                Extraction {
                    items,
                    queue: Vec::new(),
                }
            }
            Kind::Article { title } => {
                let pages = query_pages(
                    ctx,
                    &target.api_url,
                    &[("generator", "images"), ("gimlimit", "50"), ("titles", &title)],
                    ua,
                )
                .await?;
                let mut items = Vec::new();
                for p in &pages {
                    push_page_images(p, &target.category, &title, target.format_original, page_directory, &mut items);
                }
                Extraction {
                    items,
                    queue: Vec::new(),
                }
            }
            Kind::Category { title } => {
                let pages = query_pages(
                    ctx,
                    &target.api_url,
                    &[
                        ("generator", "categorymembers"),
                        ("gcmtitle", &title),
                        ("gcmtype", "file"),
                        ("gcmlimit", "50"),
                    ],
                    ua,
                )
                .await?;
                let mut items = Vec::new();
                for p in &pages {
                    push_page_images(p, &target.category, &title, target.format_original, page_directory, &mut items);
                }
                let mut queue = Vec::new();
                if subcats {
                    if let Ok(sub_pages) = query_pages(
                        ctx,
                        &target.api_url,
                        &[
                            ("generator", "categorymembers"),
                            ("gcmtitle", &title),
                            ("gcmtype", "subcat"),
                            ("gcmlimit", "50"),
                        ],
                        ua,
                    )
                    .await
                    {
                        for sp in sub_pages {
                            if let Some(stitle) = sp.get("title").and_then(Value::as_str) {
                                queue.push(format!(
                                    "{}/wiki/{}",
                                    target.site_root,
                                    stitle.replace(' ', "_")
                                ));
                            }
                        }
                    }
                }
                Extraction { items, queue }
            }
        };
        apply_download_user_agent(&mut extraction.items, download_ua);
        Ok(extraction)
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename} ({sha1[:8]}).{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{sha1}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_wikimedia_and_fandom_urls() {
        let t1 = parse_target(&Url::parse("https://en.wikipedia.org/wiki/Rust_(programming_language)").unwrap()).unwrap();
        assert_eq!(t1.category, "wikipedia");
        assert!(matches!(t1.kind, Kind::Article { title } if title == "Rust_(programming_language)"));

        let t2 = parse_target(&Url::parse("https://commons.wikimedia.org/wiki/Category:Cats").unwrap()).unwrap();
        assert_eq!(t2.category, "wikimediacommons");
        assert!(matches!(t2.kind, Kind::Category { title } if title == "Category:Cats"));

        let t3 = parse_target(&Url::parse("https://zelda.fandom.com/wiki/File:Link.png").unwrap()).unwrap();
        assert_eq!(t3.category, "fandom-zelda");
        assert!(t3.format_original);
    }

    #[test]
    fn formats_fandom_original_url() {
        let page = json!({
            "imageinfo": [{
                "url": "https://static.wikia.nocookie.net/zelda/images/Link.png",
                "canonicaltitle": "File:Link.png",
                "sha1": "abcdef1234567890"
            }]
        });
        let mut items = Vec::new();
        push_page_images(&page, "fandom-zelda", "Link", true, true, &mut items);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://static.wikia.nocookie.net/zelda/images/Link.png?format=original");
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("Link"));
        assert_eq!(
            items[0].fields.get("_directory_format").map(String::as_str),
            Some("{category}/{page}")
        );

        apply_download_user_agent(&mut items, Some("Mozilla/5.0 (compatible; ald/0.1)"));
        assert!(items[0]
            .fields
            .get("_http_headers")
            .is_some_and(|h| h.contains("ald/0.1")));
    }
}
