use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://scatbooru.co.uk";

#[derive(Debug, Clone)]
enum Mode {
    Tag { tags: String },
    Favorite { id: String },
    Post { id: String },
}

pub struct ScatbooruExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "scatbooru.co.uk" && host != "www.scatbooru.co.uk" {
        return None;
    }
    let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
    match (
        params.get("page").map(String::as_str),
        params.get("s").map(String::as_str),
    ) {
        (Some("post"), Some("list")) => Some(Mode::Tag {
            tags: params.get("tags").cloned().unwrap_or_default(),
        }),
        (Some("post"), Some("view")) => params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| Mode::Post { id: id.clone() }),
        (Some("favorites"), Some("view")) => params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| Mode::Favorite { id: id.clone() }),
        _ => None,
    }
}

fn thumb_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"id="p(\d+)""#).unwrap())
}

fn favorite_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"posts\[(\d+)\]").unwrap())
}

fn extract_tag_ids(page: &str) -> Vec<String> {
    thumb_id_re()
        .captures_iter(page)
        .map(|cap| cap[1].to_string())
        .collect()
}

fn extract_favorite_ids(page: &str) -> Vec<String> {
    favorite_id_re()
        .captures_iter(page)
        .map(|cap| cap[1].to_string())
        .collect()
}

fn after<'a>(text: &'a str, marker: &str) -> &'a str {
    match text.find(marker) {
        Some(pos) => &text[pos + marker.len()..],
        None => "",
    }
}

fn parse_post_html(html: &str, id: &str, extra: &BTreeMap<String, String>) -> Option<MediaItem> {
    let raw_file = between(html, "<img alt=\"img\" src=\"", "\"");
    if raw_file.is_empty() {
        return None;
    }
    let file_url = join_url(ROOT, raw_file);
    let extension = extension_from_url(&file_url).unwrap_or_else(|| "jpg".to_string());
    let stem = file_url
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| id.to_string());

    let md5_marker = between(html, "&tags=md5%3a", "\"");
    let md5 = if md5_marker.is_empty() {
        stem.clone()
    } else {
        md5_marker.trim().to_string()
    };

    let size_segment = after(html, ">Size:&nbsp;");
    let (width, height, size) = match size_segment.split_once('x') {
        Some((width, rest)) => {
            let height = rest.split(" (").next().unwrap_or("").trim().to_string();
            let size = rest
                .split_once(" (")
                .and_then(|(_, tail)| tail.split(')').next())
                .unwrap_or("")
                .trim()
                .to_string();
            (width.trim().to_string(), height, size)
        }
        None => (String::new(), String::new(), String::new()),
    };

    let rating_raw = between(html, ">Rating:&nbsp;", "<");
    let rating = rating_raw
        .trim()
        .chars()
        .next()
        .map(|c| c.to_ascii_lowercase().to_string())
        .unwrap_or_else(|| "?".to_string());

    let source_raw = between(html, ">Source:&nbsp;<a href=\"", "\"");
    let source = if source_raw.trim().is_empty() {
        between(html, ">Source:&nbsp;", "<").trim().to_string()
    } else {
        source_raw.trim().to_string()
    };

    let score_segment = after(html, "<a id=\"psc");
    let score = between(score_segment, ">", "<").trim().to_string();

    let date = between(html, ">Posted on ", " by ").trim().to_string();
    let after_date = after(html, ">Posted on ");
    let uploader_segment = after(after_date, " by ");
    let uploader = between(uploader_segment, "\">", "<").trim().to_string();

    let tags_raw = between(html, "id=\"tags\" name=\"tags\" cols=\"40\" rows=\"5\">", "<");

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "scatbooru".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("md5".into(), md5);
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), extension);
    fields.insert("width".into(), width);
    fields.insert("height".into(), height);
    fields.insert("size".into(), size);
    fields.insert("rating".into(), rating);
    fields.insert("source".into(), source);
    fields.insert("score".into(), score);
    fields.insert("date".into(), date.clone());
    fields.insert("created_at".into(), date);
    fields.insert("uploader".into(), uploader);
    fields.insert("tags".into(), unescape_html(tags_raw.trim()));
    for (key, value) in extra {
        fields.insert(key.clone(), value.clone());
    }

    Some(MediaItem {
        url: file_url,
        fields,
        referer: Some(format!("{ROOT}/?page=post&s=view&id={id}")),
    })
}

async fn fetch_post(
    ctx: &Ctx<'_>,
    id: &str,
    extra: &BTreeMap<String, String>,
) -> Option<MediaItem> {
    let url = format!("{ROOT}/?page=post&s=view&id={id}");
    let page = ctx.client.get_text(&url, &[]).await.ok()?;
    parse_post_html(&page, id, extra)
}

#[async_trait]
impl Extractor for ScatbooruExtractor {
    fn name(&self) -> &'static str {
        "Scatbooru"
    }

    fn category(&self) -> &'static str {
        "scatbooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported scatbooru URL"))?;
        let mut items = Vec::new();

        match mode {
            Mode::Post { id } => {
                let mut extra = BTreeMap::new();
                extra.insert("_archive_format".into(), "{id}".into());
                if let Some(item) = fetch_post(ctx, &id, &extra).await {
                    items.push(item);
                }
            }
            Mode::Tag { tags } => {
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
                    let page = ctx.client.get_text(&format!("{ROOT}/?{query}"), &[]).await?;
                    let ids = extract_tag_ids(&page);
                    if ids.is_empty() {
                        break;
                    }
                    let count = ids.len();
                    for id in &ids {
                        if let Some(item) = fetch_post(ctx, id, &extra).await {
                            items.push(item);
                        }
                    }
                    if count < 20 || pid > 1_000_000 {
                        break;
                    }
                    pid += 20;
                }
            }
            Mode::Favorite { id } => {
                let mut extra = BTreeMap::new();
                extra.insert("favorite_id".into(), id.clone());
                extra.insert("_directory_format".into(), "{category}/favorites/{favorite_id}".into());
                extra.insert("_archive_format".into(), "f_{favorite_id}_{id}".into());
                let mut pid = 0usize;
                loop {
                    let query = Serializer::new(String::new())
                        .append_pair("page", "favorites")
                        .append_pair("s", "view")
                        .append_pair("id", &id)
                        .append_pair("pid", &pid.to_string())
                        .finish();
                    let page = ctx.client.get_text(&format!("{ROOT}/?{query}"), &[]).await?;
                    let ids = extract_favorite_ids(&page);
                    if ids.is_empty() {
                        break;
                    }
                    let count = ids.len();
                    for post_id in &ids {
                        if let Some(item) = fetch_post(ctx, post_id, &extra).await {
                            items.push(item);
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
        assert!(parse_mode(&Url::parse("https://scatbooru.co.uk/?page=post&s=list&tags=wolf").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://scatbooru.co.uk/?page=post&s=view&id=12").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://scatbooru.co.uk/?page=favorites&s=view&id=3").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://example.org/?page=post&s=list&tags=x").unwrap()).is_none());
    }

    #[test]
    fn extracts_listing_ids() {
        let page = r#"<a id="p101"><a id="p102">"#;
        assert_eq!(extract_tag_ids(page), vec!["101".to_string(), "102".to_string()]);
        let favorites = "posts[7],posts[8]";
        assert_eq!(extract_favorite_ids(favorites), vec!["7".to_string(), "8".to_string()]);
    }

    #[test]
    fn parses_post_html() {
        let html = concat!(
            "<img alt=\"img\" src=\"https://scatbooru.co.uk/images/abc123.jpg\">",
            "<td>>Size:&nbsp;800x600 (123.4 KiB)</td>",
            "<td>>Rating:&nbsp;Explicit</td>",
            "<td>>Source:&nbsp;<a href=\"https://source.example/pic\">src</a></td>",
            "<a id=\"psc99\">42</a>",
            "<td>>Posted on 2024-01-02 03:04:05 by <a href=\"/user/bob\">bob</a></td>",
            "<a href=\"https://scatbooru.co.uk/?page=post&s=list&tags=md5%3adeadbeef\">x</a>",
            "<textarea id=\"tags\" name=\"tags\" cols=\"40\" rows=\"5\">wolf &amp; canine</textarea>"
        );
        let extra = BTreeMap::new();
        let item = parse_post_html(html, "99", &extra).unwrap();
        assert_eq!(item.url, "https://scatbooru.co.uk/images/abc123.jpg");
        assert_eq!(item.fields["category"], "scatbooru");
        assert_eq!(item.fields["md5"], "deadbeef");
        assert_eq!(item.fields["width"], "800");
        assert_eq!(item.fields["height"], "600");
        assert_eq!(item.fields["rating"], "e");
        assert_eq!(item.fields["source"], "https://source.example/pic");
        assert_eq!(item.fields["score"], "42");
        assert_eq!(item.fields["date"], "2024-01-02 03:04:05");
        assert_eq!(item.fields["uploader"], "bob");
        assert_eq!(item.fields["tags"], "wolf & canine");
    }
}
