use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
    host: &'static str,
    base: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "thecollection", root: "https://the-collection.booru.org", host: "the-collection.booru.org", base: "/index.php" },
    Instance { category: "illusioncardsbooru", root: "https://illusioncards.booru.org", host: "illusioncards.booru.org", base: "/index.php" },
    Instance { category: "allgirlbooru", root: "https://allgirl.booru.org", host: "allgirl.booru.org", base: "/index.php" },
    Instance { category: "drawfriends", root: "https://drawfriends.booru.org", host: "drawfriends.booru.org", base: "/index.php" },
    Instance { category: "vidyart2", root: "https://vidyart2.booru.org", host: "vidyart2.booru.org", base: "/index.php" },
];

enum Mode {
    List { tags: String },
    View { id: String },
    Favorites { id: String },
}

pub struct GelbooruV01Extractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.to_ascii_lowercase();
    INSTANCES.iter().find(|inst| inst.host == host).copied()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    resolve(url)?;
    let params: std::collections::HashMap<String, String> =
        url.query_pairs().into_owned().collect();
    let page = params.get("page").map(String::as_str).unwrap_or("");
    let s = params.get("s").map(String::as_str).unwrap_or("");
    match (page, s) {
        ("post", "list") => Some(Mode::List {
            tags: params.get("tags").cloned().unwrap_or_default(),
        }),
        ("post", "view") => params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| Mode::View { id: id.clone() }),
        ("favorites", "view") => params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| Mode::Favorites { id: id.clone() }),
        _ => None,
    }
}

fn fav_post_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"posts\[(\d+)\]"#).unwrap())
}

fn thumb_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"id="p(\d+)""#).unwrap())
}

fn extract_between<'a>(text: &'a str, begin: &str, end: &str) -> Option<&'a str> {
    let start = text.find(begin)? + begin.len();
    let rest = &text[start..];
    let stop = rest.find(end)?;
    Some(&rest[..stop])
}

fn unescape_html(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&apos;", "'")
}

async fn parse_post_page(
    ctx: &Ctx<'_>,
    inst: &Instance,
    id: &str,
    extra: &BTreeMap<String, String>,
) -> Option<MediaItem> {
    let url = format!("{}{}?page=post&s=view&id={id}", inst.root, inst.base);
    let page = ctx.client.get_text(&url, &[]).await.ok()?;
    let raw_file = extract_between(&page, "<img alt=\"img\" src=\"", "\"")?;
    let file_url = join_url(inst.root, raw_file);
    let extension = extension_from_url(&file_url).unwrap_or_else(|| "jpg".into());
    let stem = file_url
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| id.to_string());

    let tags_raw = extract_between(&page, "id=\"tags\" name=\"tags\" cols=\"40\" rows=\"5\">", "<")
        .unwrap_or("")
        .to_string();
    let created = extract_between(&page, "Posted: ", " <")
        .unwrap_or("")
        .trim()
        .to_string();
    let (width, height) = extract_between(&page, "Size: ", " <")
        .map(|size| {
            let mut parts = size.splitn(2, 'x');
            (
                parts.next().unwrap_or("").trim().to_string(),
                parts.next().unwrap_or("").trim().to_string(),
            )
        })
        .unwrap_or_default();
    let rating = extract_between(&page, "Rating: ", "<")
        .and_then(|r| r.trim().chars().next())
        .map(|c| c.to_ascii_lowercase().to_string())
        .unwrap_or_default();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), inst.category.to_string());
    fields.insert("id".into(), id.to_string());
    fields.insert("md5".into(), stem.clone());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), extension);
    fields.insert("tags".into(), unescape_html(tags_raw.trim()));
    fields.insert("created_at".into(), created.clone());
    fields.insert("date".into(), created);
    fields.insert("width".into(), width);
    fields.insert("height".into(), height);
    fields.insert("rating".into(), rating);
    fields.insert(
        "source".into(),
        extract_between(&page, "Source: ", " <").unwrap_or("").trim().to_string(),
    );
    fields.insert(
        "uploader".into(),
        extract_between(&page, "By: ", " <").unwrap_or("").trim().to_string(),
    );
    for (key, value) in extra {
        fields.insert(key.clone(), value.clone());
    }

    Some(MediaItem {
        url: file_url,
        fields,
        referer: Some(url),
    })
}

#[async_trait]
impl Extractor for GelbooruV01Extractor {
    fn name(&self) -> &'static str {
        "Gelbooru 0.1 sites"
    }

    fn category(&self) -> &'static str {
        "gelbooru_v01"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported gelbooru v01 host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported gelbooru v01 URL"))?;
        let mut items = Vec::new();

        match mode {
            Mode::View { id } => {
                let mut extra = BTreeMap::new();
                extra.insert("_archive_format".into(), "{id}".into());
                if let Some(item) = parse_post_page(ctx, &inst, &id, &extra).await {
                    items.push(item);
                }
            }
            Mode::List { tags } => {
                let tags_decoded = percent_decode_str(&tags.replace('+', " "))
                    .decode_utf8_lossy()
                    .into_owned();
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), tags_decoded.clone());
                extra.insert("_directory_format".into(), "{category}/{search_tags}".into());
                extra.insert("_archive_format".into(), "t_{search_tags}_{id}".into());
                let mut pid = 0usize;
                loop {
                    let query = Serializer::new(String::new())
                        .append_pair("page", "post")
                        .append_pair("s", "list")
                        .append_pair("tags", &tags_decoded)
                        .append_pair("pid", &pid.to_string())
                        .finish();
                    let page = ctx
                        .client
                        .get_text(&format!("{}{}?{query}", inst.root, inst.base), &[])
                        .await?;
                    let ids: Vec<String> = thumb_id_re()
                        .captures_iter(&page)
                        .map(|cap| cap[1].to_string())
                        .collect();
                    if ids.is_empty() {
                        break;
                    }
                    let count = ids.len();
                    for id in &ids {
                        if let Some(item) = parse_post_page(ctx, &inst, id, &extra).await {
                            items.push(item);
                        }
                    }
                    if count < 20 || pid > 1_000_000 {
                        break;
                    }
                    pid += 20;
                }
            }
            Mode::Favorites { id } => {
                let mut extra = BTreeMap::new();
                extra.insert("favorite_id".into(), id.clone());
                extra.insert("_directory_format".into(), "{category}/favorites/{favorite_id}".into());
                extra.insert("_archive_format".into(), "f_{favorite_id}_{id}".into());
                let mut seen = std::collections::HashSet::new();
                let mut pid = 0usize;
                loop {
                    let query = Serializer::new(String::new())
                        .append_pair("page", "favorites")
                        .append_pair("s", "view")
                        .append_pair("id", &id)
                        .append_pair("pid", &pid.to_string())
                        .finish();
                    let page = ctx
                        .client
                        .get_text(&format!("{}{}?{query}", inst.root, inst.base), &[])
                        .await?;
                    let mut ids: Vec<String> = fav_post_id_re()
                        .captures_iter(&page)
                        .map(|cap| cap[1].to_string())
                        .collect();
                    if ids.is_empty() {
                        ids = thumb_id_re()
                            .captures_iter(&page)
                            .map(|cap| cap[1].to_string())
                            .collect();
                    }
                    let count = ids.len();
                    if count == 0 {
                        break;
                    }
                    for post_id in &ids {
                        if seen.insert(post_id.clone()) {
                            if let Some(item) = parse_post_page(ctx, &inst, post_id, &extra).await {
                                items.push(item);
                            }
                        }
                    }
                    if count < 50 || pid > 1_000_000 {
                        break;
                    }
                    pid += 50;
                }
            }
        }
        Ok(Extraction { items, queue: Vec::new() })
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{md5}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_urls() {
        assert!(parse_mode(&Url::parse("https://allgirl.booru.org/index.php?page=post&s=list&tags=x").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://drawfriends.booru.org/index.php?page=post&s=view&id=3").unwrap()).is_some());
        assert!(matches!(
            parse_mode(&Url::parse("https://allgirl.booru.org/index.php?page=favorites&s=view&id=77").unwrap()),
            Some(Mode::Favorites { id }) if id == "77"
        ));
        assert!(parse_mode(&Url::parse("https://example.org/index.php?page=post&s=list").unwrap()).is_none());
    }

    #[test]
    fn extracts_between_markers() {
        let page = r#"<img alt="img" src="https://x.org/a.jpg"> Posted: 2026-01-01 < Size: 800x600 <"#;
        assert_eq!(
            extract_between(page, "<img alt=\"img\" src=\"", "\""),
            Some("https://x.org/a.jpg")
        );
        assert_eq!(extract_between(page, "Size: ", " <"), Some("800x600"));
        let fav_html = "posts[10]=1; posts[22]=2;";
        let ids: Vec<String> = fav_post_id_re()
            .captures_iter(fav_html)
            .map(|c| c[1].to_string())
            .collect();
        assert_eq!(ids, vec!["10", "22"]);
    }
}
