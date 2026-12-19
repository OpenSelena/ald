use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

enum Mode {
    Photo { blog: String, id: String },
    Set { blog: String, id: String },
    Folder { blog: String, id: String },
    User { blog: String },
}

pub struct PixnetExtractor;

fn blog_name(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let sub = host.strip_suffix(".pixnet.net")?;
    if sub.is_empty() || matches!(sub, "www" | "api") || sub.contains('.') {
        return None;
    }
    Some(sub.to_string())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let blog = blog_name(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["album", "photo", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Photo {
                blog,
                id: (*id).to_string(),
            })
        }
        ["album", "set", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Set {
            blog,
            id: (*id).to_string(),
        }),
        ["album", "folder", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Folder {
                blog,
                id: (*id).to_string(),
            })
        }
        [] | ["blog"] | ["album"] | ["album", "list"] => Some(Mode::User { blog }),
        _ => None,
    }
}

fn check_password_or_next(root: &str, html: &str, item_id: &str) -> Result<Option<String>> {
    let next_tag = between(html, "class=\"nextBtn\"", ">");
    if next_tag.is_empty() && html.contains("name=\"albumpass\">") {
        return Err(anyhow!("pixnet album {item_id} is password-protected"));
    }
    let href = between(next_tag, "href=\"", "\"");
    if href.is_empty() {
        return Ok(None);
    }
    Ok(Some(join_url(root, href)))
}

fn parse_int_str(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return String::new();
    }
    let stripped = trimmed.trim_start_matches('0');
    if stripped.is_empty() {
        "0".to_string()
    } else {
        stripped.to_string()
    }
}

fn take_between<'a>(text: &'a str, begin: &str, end: &str) -> Option<(&'a str, &'a str)> {
    let start = text.find(begin)? + begin.len();
    let rest = &text[start..];
    let stop = rest.find(end)?;
    Some((&rest[..stop], &rest[stop + end.len()..]))
}

fn parse_set_items(
    blog: &str,
    set_id: &str,
    set_title: &str,
    folder_id: &str,
    folder_title: &str,
    user: &str,
    pages: &[String],
) -> Vec<MediaItem> {
    let mut entries = Vec::new();
    for page in pages {
        for chunk in page.split("<li id=\"").skip(1) {
            let block = chunk.split("</li>").next().unwrap_or("");
            let href = between(block, " href=\"", "\"");
            let src = between(block, " src=\"", "\"");
            let alt = unescape_html(between(block, " alt=\"", "\""));
            if !src.is_empty() {
                entries.push((href.to_string(), src.replace("_s.", "."), alt));
            }
        }
    }

    let root = format!("https://{blog}.pixnet.net");
    let count = entries.len();
    let mut items = Vec::with_capacity(count);
    for (idx, (href, media_url, alt)) in entries.into_iter().enumerate() {
        let num = idx + 1;
        let id = href
            .rsplit('/')
            .next()
            .unwrap_or("")
            .split('#')
            .next()
            .unwrap_or("")
            .to_string();
        let full_url = join_url(&root, &media_url);
        let ext = extension_from_url(&full_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "pixnet".into());
        fields.insert("id".into(), if id.is_empty() { format!("{set_id}_{num}") } else { id.clone() });
        fields.insert("blog".into(), blog.to_string());
        fields.insert("user".into(), user.to_string());
        fields.insert("folder_id".into(), folder_id.to_string());
        fields.insert("folder_title".into(), folder_title.to_string());
        fields.insert("set_id".into(), set_id.to_string());
        fields.insert("set_title".into(), set_title.to_string());
        fields.insert(
            "_directory_format".into(),
            "{category}/{blog}/{folder_id} {folder_title}/{set_id} {set_title}".into(),
        );
        fields.insert("title".into(), if alt.is_empty() { set_title.to_string() } else { alt });
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("pixnet_{blog}_{set_id}_{num:03}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: full_url,
            fields,
            referer: Some(format!("{root}/album/set/{set_id}")),
        });
    }
    items
}

fn collect_listing_links(root: &str, html: &str) -> Vec<String> {
    let mut links = Vec::new();
    for chunk in html.split("<li id=\"").skip(1) {
        let block = chunk.split("</li>").next().unwrap_or("");
        let href = between(block, " href=\"", "\"");
        if href.contains("/album/folder/") || href.contains("/album/set/") {
            links.push(join_url(root, href));
        }
    }
    links
}

#[async_trait]
impl Extractor for PixnetExtractor {
    fn name(&self) -> &'static str {
        "Pixnet"
    }

    fn category(&self) -> &'static str {
        "pixnet"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported pixnet URL"))?;
        match mode {
            Mode::Photo { blog, id } => {
                let target = format!("https://{blog}.pixnet.net/album/photo/{id}");
                let enc = utf8_percent_encode(&target, NON_ALPHANUMERIC).to_string();
                let oembed = ctx
                    .client
                    .get_json(
                        &format!("https://api.pixnet.cc/oembed?url={enc}&format=json"),
                        &[],
                    )
                    .await?;
                let media_url = oembed
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("pixnet photo {id}: missing oembed url"))?
                    .to_string();
                let title = oembed
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let user = oembed
                    .get("author_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "pixnet".into());
                fields.insert("id".into(), id.clone());
                fields.insert("blog".into(), blog);
                fields.insert("user".into(), user);
                fields.insert("title".into(), title);
                fields.insert(
                    "_directory_format".into(),
                    "{category}/{blog}".into(),
                );
                fields.insert(
                    "_filename_format".into(),
                    "{id}.{extension}".into(),
                );
                fields.insert("filename".into(), format!("pixnet_{id}"));
                fields.insert("extension".into(), ext);
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(target),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::Set { blog, id } => {
                let root = format!("https://{blog}.pixnet.net");
                let mut cur = format!("{root}/album/set/{id}");
                let mut seen = HashSet::new();
                let mut pages = Vec::new();
                for _ in 0..100 {
                    if !seen.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[]).await?;
                    let next = check_password_or_next(&root, &html, &id)?;
                    pages.push(html);
                    let Some(next_url) = next else {
                        break;
                    };
                    cur = next_url;
                }
                let first = pages.first().map(String::as_str).unwrap_or("");
                let author_raw = between(first, "<meta name=\"author\" content=\"", "\";");
                let user = author_raw
                    .rsplit_once(" (")
                    .map(|(u, _)| u)
                    .unwrap_or(author_raw)
                    .trim();
                let fallback_title = unescape_html(between(first, "<title>", " @").trim());
                let mut folder_id = String::new();
                let mut folder_title = String::new();
                let mut set_id = id.clone();
                let mut set_title = fallback_title;
                if let Some(bc_pos) = first.find("id=\"breadcrumb\"") {
                    let mut rest = &first[bc_pos..];
                    if let Some((v, r)) = take_between(rest, "/folder/", "\"") {
                        folder_id = parse_int_str(v);
                        rest = r;
                    }
                    if let Some((v, r)) = take_between(rest, ">", "<") {
                        folder_title = unescape_html(v).trim().to_string();
                        rest = r;
                    }
                    if let Some((v, r)) = take_between(rest, "/set/", "\"") {
                        let parsed = parse_int_str(v);
                        if !parsed.is_empty() {
                            set_id = parsed;
                        }
                        rest = r;
                    }
                    if let Some((v, _)) = take_between(rest, ">", "<") {
                        let parsed = unescape_html(v).trim().to_string();
                        if !parsed.is_empty() {
                            set_title = parsed;
                        }
                    }
                }
                Ok(Extraction {
                    items: parse_set_items(
                        &blog,
                        &set_id,
                        &set_title,
                        &folder_id,
                        &folder_title,
                        user,
                        &pages,
                    ),
                    queue: Vec::new(),
                })
            }
            Mode::Folder { blog, id } => {
                let root = format!("https://{blog}.pixnet.net");
                let mut cur = format!("{root}/album/folder/{id}");
                let mut seen = HashSet::new();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    if !seen.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[]).await?;
                    let next = check_password_or_next(&root, &html, &id)?;
                    queue.extend(collect_listing_links(&root, &html));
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
            Mode::User { blog } => {
                let root = format!("https://{blog}.pixnet.net");
                let mut cur = format!("{root}/album/list");
                let mut seen = HashSet::new();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    if !seen.insert(cur.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&cur, &[]).await?;
                    let next = check_password_or_next(&root, &html, &blog)?;
                    queue.extend(collect_listing_links(&root, &html));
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
    fn route_and_set_parsing() {
        for raw in [
            "https://alice.pixnet.net/album/photo/123456",
            "https://alice.pixnet.net/album/set/654321",
            "https://alice.pixnet.net/album/folder/111",
            "https://alice.pixnet.net/",
            "https://alice.pixnet.net/album/list",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }
        assert!(parse_mode(&Url::parse("https://www.pixnet.net/").unwrap()).is_none());

        let html = r#"<li id="photo-1"><a href="/album/photo/101"><img src="https://pic.pimg.tw/alice/abc_s.jpg" alt="Sunset"></a></li>"#.to_string();
        let items = parse_set_items("alice", "654321", "Trips", "", "", "Alice", &[html]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://pic.pimg.tw/alice/abc.jpg");
        assert_eq!(items[0].fields["id"], "101");
    }
}
