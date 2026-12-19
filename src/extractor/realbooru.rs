use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://realbooru.com";

enum Mode {
    List { tags: String },
    View { id: String },
    Favorites { id: String },
    Pool { id: String },
}

pub struct RealbooruExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("realbooru.com") | Some("www.realbooru.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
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
        ("pool", "show") => params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(|id| Mode::Pool { id: id.clone() }),
        _ => None,
    }
}

fn thumb_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"\sid="p(\d+)""#).unwrap())
}

fn post_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"page=post(?:&amp;|&)s=view(?:&amp;|&)id=(\d+)"#).unwrap())
}

fn tag_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<a class="(?:tag-type-)?([^"]+).*?[;&]tags=([^"&]+)"#).unwrap()
    })
}

fn extract_between<'a>(text: &'a str, begin: &str, end: &str) -> Option<&'a str> {
    let start = text.find(begin)? + begin.len();
    let rest = &text[start..];
    let stop = rest.find(end)?;
    Some(&rest[..stop])
}

fn unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
}

fn parse_post_page(
    page: &str,
    id: &str,
    extra: &BTreeMap<String, String>,
) -> Option<MediaItem> {
    let container_pos = page.find("class=\"container\"")?;
    let after_container = &page[container_pos..];
    let src_pos = after_container.find("src=\"")? + 5;
    let rest = &after_container[src_pos..];
    let file_end = rest.find('"')?;
    let file_url = join_url(ROOT, &rest[..file_end]);

    let rating_raw = extract_between(page, "name=\"rating\" content=\"", "\"").unwrap_or("");
    let rating = if rating_raw == "adult" {
        "e".to_string()
    } else {
        rating_raw
            .trim()
            .chars()
            .next()
            .map(|c| c.to_ascii_lowercase().to_string())
            .unwrap_or_else(|| "?".into())
    };
    let created = extract_between(page, ">Posted at ", " by ")
        .unwrap_or("")
        .trim()
        .to_string();
    let uploader = extract_between(page, " by ", "<")
        .map(|s| {
            s.rsplit('>')
                .next()
                .unwrap_or(s)
                .trim()
                .to_string()
        })
        .unwrap_or_default();

    let tag_container = extract_between(page, "<br />", "</div>").unwrap_or("");
    let mut tags: Vec<String> = Vec::new();
    let mut by_type: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for cap in tag_link_re().captures_iter(tag_container) {
        let tag_type = cap[1].to_string();
        let tag_name = percent_decode_str(&cap[2])
            .decode_utf8_lossy()
            .replace('+', " ");
        let tag_name = unescape(tag_name.trim());
        tags.push(tag_name.clone());
        by_type.entry(tag_type).or_default().push(tag_name);
    }
    tags.sort();

    let stem = file_url
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| id.to_string());

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "realbooru".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("md5".into(), stem.clone());
    fields.insert("filename".into(), stem);
    fields.insert(
        "extension".into(),
        extension_from_url(&file_url).unwrap_or_else(|| "jpg".into()),
    );
    fields.insert("tags".into(), tags.join(", "));
    for (tag_type, list) in by_type {
        fields.insert(format!("tags_{tag_type}"), list.join(", "));
    }
    fields.insert("rating".into(), rating);
    fields.insert("created_at".into(), created.clone());
    fields.insert("date".into(), created);
    fields.insert("uploader".into(), uploader);
    fields.insert(
        "title".into(),
        unescape(extract_between(page, "id=\"title\" style=\"width: 100%;\" value=\"", "\"").unwrap_or("")),
    );
    fields.insert(
        "source".into(),
        unescape(extract_between(page, "d=\"source\" style=\"width: 100%;\" value=\"", "\"").unwrap_or("")),
    );
    for (key, value) in extra {
        fields.insert(key.clone(), value.clone());
    }

    Some(MediaItem {
        url: file_url,
        fields,
        referer: Some(format!("{ROOT}/index.php?page=post&s=view&id={id}")),
    })
}

async fn fetch_post(
    ctx: &Ctx<'_>,
    id: &str,
    extra: &BTreeMap<String, String>,
) -> Option<MediaItem> {
    let url = format!("{ROOT}/index.php?page=post&s=view&id={id}");
    let page = ctx.client.get_text(&url, &[]).await.ok()?;
    parse_post_page(&page, id, extra)
}

#[async_trait]
impl Extractor for RealbooruExtractor {
    fn name(&self) -> &'static str {
        "Realbooru"
    }

    fn category(&self) -> &'static str {
        "realbooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_realbooru_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_realbooru_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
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

async fn emit_realbooru_item(
    item: MediaItem,
    items_out: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> bool {
    if let Some(sender) = tx {
        sender.send(item).is_err()
    } else {
        items_out.push(item);
        false
    }
}

async fn extract_realbooru_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported realbooru URL"))?;
    let mut items = Vec::new();
    match mode {
        Mode::View { id } => {
            let mut extra = BTreeMap::new();
            extra.insert("_archive_format".into(), "{id}".into());
            if let Some(item) = fetch_post(ctx, &id, &extra).await {
                emit_realbooru_item(item, &mut items, tx).await;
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
            let mut seen: HashSet<String> = HashSet::new();
            'outer_list: loop {
                let query = Serializer::new(String::new())
                    .append_pair("page", "post")
                    .append_pair("s", "list")
                    .append_pair("tags", &tags_decoded)
                    .append_pair("pid", &pid.to_string())
                    .finish();
                let page = ctx
                    .client
                    .get_text(&format!("{ROOT}/index.php?{query}"), &[])
                    .await?;
                let ids: Vec<String> = post_link_re()
                    .captures_iter(&page)
                    .map(|cap| cap[1].to_string())
                    .collect();
                let mut fresh = Vec::new();
                for id in ids {
                    if seen.insert(id.clone()) {
                        fresh.push(id);
                    }
                }
                if fresh.is_empty() {
                    break;
                }
                for id in &fresh {
                    if let Some(item) = fetch_post(ctx, id, &extra).await {
                        if emit_realbooru_item(item, &mut items, tx).await {
                            break 'outer_list;
                        }
                    }
                }
                if fresh.len() < 20 || pid > 1_000_000 {
                    break;
                }
                pid += 1;
            }
        }
        Mode::Favorites { id } => {
            let mut extra = BTreeMap::new();
            extra.insert("favorite_id".into(), id.clone());
            extra.insert("_directory_format".into(), "{category}/favorites/{favorite_id}".into());
            extra.insert("_archive_format".into(), "f_{favorite_id}_{id}".into());
            let mut pid = 0usize;
            let mut seen: HashSet<String> = HashSet::new();
            'outer_fav: loop {
                let query = Serializer::new(String::new())
                    .append_pair("page", "favorites")
                    .append_pair("s", "view")
                    .append_pair("id", &id)
                    .append_pair("pid", &pid.to_string())
                    .finish();
                let page = ctx
                    .client
                    .get_text(&format!("{ROOT}/index.php?{query}"), &[])
                    .await?;
                let ids = extract_thumb_ids(&page);
                let count = ids.len();
                if count == 0 {
                    break;
                }
                for post_id in &ids {
                    if seen.insert(post_id.clone()) {
                        if let Some(item) = fetch_post(ctx, post_id, &extra).await {
                            if emit_realbooru_item(item, &mut items, tx).await {
                                break 'outer_fav;
                            }
                        }
                    }
                }
                if count < 50 || pid > 1_000_000 {
                    break;
                }
                pid += 50;
            }
        }
        Mode::Pool { id } => {
            let mut extra = BTreeMap::new();
            extra.insert("pool".into(), id.clone());
            extra.insert("_directory_format".into(), "{category}/pool/{pool} {pool_name}".into());
            extra.insert("_archive_format".into(), "p_{pool}_{id}".into());
            let page = ctx
                .client
                .get_text(&format!("{ROOT}/index.php?page=pool&s=show&id={id}"), &[])
                .await?;
            if let Some(name) = extract_between(&page, "<h4>Pool: ", "</h4>") {
                let trimmed = unescape(name.trim());
                if !trimmed.is_empty() {
                    extra.insert("pool_name".into(), trimmed);
                }
            }
            let mut seen: HashSet<String> = HashSet::new();
            for post_id in extract_thumb_ids(&page) {
                if seen.insert(post_id.clone()) {
                    if let Some(item) = fetch_post(ctx, &post_id, &extra).await {
                        if emit_realbooru_item(item, &mut items, tx).await {
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok(Extraction { items, queue: Vec::new() })
}

fn extract_thumb_ids(page: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for cap in thumb_id_re().captures_iter(page) {
        let id = cap[1].to_string();
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"<meta name="rating" content="general">
    <div class="container"><img src="https://realbooru.com/images/abc.jpg"></div>
    <div><br /><a class="tag-type-general" href="index.php?page=post&s=list&tags=wolf">wolf</a>
    <a class="tag-type-artist" href="index.php?page=post&s=list&tags=someone">someone</a></div>
    ">Posted at Dec 16, 2026 by <a href="#">uploader1</a><
    <input id="title" style="width: 100%;" value="A Title">"##;

    #[test]
    fn parses_post_page() {
        let extra = BTreeMap::new();
        let item = parse_post_page(SAMPLE, "42", &extra).unwrap();
        assert_eq!(item.url, "https://realbooru.com/images/abc.jpg");
        assert_eq!(item.fields.get("rating").map(String::as_str), Some("g"));
        assert_eq!(item.fields.get("tags_general").map(String::as_str), Some("wolf"));
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("jpg"));
    }

    #[test]
    fn matches_urls() {
        assert!(parse_mode(&Url::parse("https://realbooru.com/index.php?page=post&s=list&tags=x").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://realbooru.com/index.php?page=post&s=view&id=1").unwrap()).is_some());
        assert!(matches!(
            parse_mode(&Url::parse("https://realbooru.com/index.php?page=favorites&s=view&id=55").unwrap()),
            Some(Mode::Favorites { id }) if id == "55"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://realbooru.com/index.php?page=pool&s=show&id=12").unwrap()),
            Some(Mode::Pool { id }) if id == "12"
        ));
        assert!(parse_mode(&Url::parse("https://example.com/index.php?page=post&s=list").unwrap()).is_none());
        assert_eq!(
            extract_thumb_ids(r#"<span class="thumb" id="p11"></span><a id="p22"></a>"#),
            vec!["11", "22"]
        );
    }
}
