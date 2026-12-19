use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://aryion.com";

#[derive(Debug, Clone)]
enum Mode {
    Gallery { user: String, latest: bool },
    Favorite { user: String, folder: Option<String> },
    Watch,
    Tag { params: Vec<(String, String)> },
    Search { query: String },
    Post { id: String },
}

pub struct AryionExtractor;

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "aryion.com" && host != "www.aryion.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["g4", "gallery", user] | ["g4", "user", user] => Some(Mode::Gallery {
            user: (*user).to_string(),
            latest: false,
        }),
        ["g4", "latest.php"] => {
            let user = url
                .query_pairs()
                .find(|(k, _)| k == "name")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            if user.is_empty() {
                None
            } else {
                Some(Mode::Gallery { user, latest: true })
            }
        }
        ["g4", "favorites", user] => Some(Mode::Favorite {
            user: (*user).to_string(),
            folder: None,
        }),
        ["g4", "favorites", user, rest @ ..] => Some(Mode::Favorite {
            user: (*user).to_string(),
            folder: Some(rest.join("/")),
        }),
        ["g4", "messagepage.php"] => Some(Mode::Watch),
        ["g4", "tags.php"] => Some(Mode::Tag {
            params: url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect(),
        }),
        ["g4", "search.php"] => Some(Mode::Search {
            query: url.query().unwrap_or("").to_string(),
        }),
        ["g4", "view", id] if is_digits(id) => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        _ => None,
    }
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new("<[^>]*>").unwrap())
}

fn anchor_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<a[^>]*>([^<]+)</a>").unwrap())
}

fn split_html(text: &str) -> Vec<String> {
    tag_re()
        .split(text)
        .map(|piece| unescape_html(piece).trim().to_string())
        .filter(|piece| !piece.is_empty())
        .collect()
}

fn after<'a>(text: &'a str, marker: &str) -> &'a str {
    match text.find(marker) {
        Some(pos) => &text[pos + marker.len()..],
        None => "",
    }
}

fn leading_number(text: &str) -> String {
    let cleaned: String = text.trim().chars().filter(|c| *c != ',').collect();
    let digits: String = cleaned.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        "0".to_string()
    } else {
        digits
    }
}

fn number_after(text: &str, marker: &str) -> String {
    leading_number(after(text, marker).split('<').next().unwrap_or(""))
}

#[derive(Debug, Default)]
struct ViewMeta {
    title: String,
    artist: String,
    description: String,
    path: String,
    views: String,
    width: String,
    height: String,
    comments: String,
    favorites: String,
    tags: Vec<String>,
}

fn parse_view_html(html: &str) -> ViewMeta {
    let title_line = unescape_html(between(html, "<title>g4 :: ", "<").trim());
    let (title, artist) = match title_line.rsplit_once(" by ") {
        Some((title, artist)) => (title.trim().to_string(), artist.trim().to_string()),
        None => (title_line.clone(), String::new()),
    };

    let path_segment = between(html, "cookiecrumb'>", "</span>");
    let pieces = split_html(path_segment);
    let path = if pieces.len() > 5 {
        pieces[4..pieces.len() - 1]
            .iter()
            .step_by(2)
            .cloned()
            .collect::<Vec<String>>()
            .join(" / ")
    } else {
        String::new()
    };

    let resolution_segment = after(html, "Resolution</b>:");
    let (width, height) = match resolution_segment.split_once('x') {
        Some((width, rest)) => (
            leading_number(width),
            leading_number(rest.split('<').next().unwrap_or("")),
        ),
        None => (leading_number(resolution_segment), "0".to_string()),
    };

    let tags_segment = between(html, "class='taglist'>", "</span>");
    let mut tags: Vec<String> = anchor_re()
        .captures_iter(tags_segment)
        .map(|cap| unescape_html(cap[1].trim()))
        .filter(|tag| !tag.is_empty())
        .collect();
    if tags.is_empty() {
        tags = split_html(tags_segment)
            .into_iter()
            .filter(|tag| tag != "," && tag != "•")
            .collect();
    }

    ViewMeta {
        title,
        artist,
        description: unescape_html(between(html, "property=\"og:description\" content=\"", "\"")),
        path,
        views: number_after(html, "Views</b>:"),
        width,
        height,
        comments: number_after(html, "Comments</b>:"),
        favorites: number_after(html, "Favorites</b>:"),
        tags,
    }
}

fn filename_from_content_disposition(value: &str) -> (String, String) {
    let raw = if let Some(pos) = value.find("filename*=") {
        let rest = value[pos + "filename*=".len()..]
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"');
        match rest.splitn(3, '\'').collect::<Vec<_>>().as_slice() {
            [_, _, encoded] => percent_decode_str(encoded).decode_utf8_lossy().into_owned(),
            _ => rest.to_string(),
        }
    } else if let Some(pos) = value.find("filename=") {
        value[pos + "filename=".len()..]
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .to_string()
    } else {
        String::new()
    };
    let name = raw.rsplit(['/', '\\']).next().unwrap_or("");
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (name.to_string(), String::new()),
    }
}

fn normalize_http_date(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 24 && trimmed.as_bytes().get(22) != Some(&b':') {
        if let (Some(head), Some(tail)) = (trimmed.get(..22), trimmed.get(22..24)) {
            return format!("{head}:{tail} GMT");
        }
    }
    trimmed.to_string()
}

fn extract_all(text: &str, begin: &str, end: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find(begin) {
        rest = &rest[pos + begin.len()..];
        match rest.find(end) {
            Some(stop) => {
                results.push(rest[..stop].to_string());
                rest = &rest[stop..];
            }
            None => break,
        }
    }
    results
}

async fn ensure_login(ctx: &Ctx<'_>) -> Result<()> {
    if ctx
        .client
        .cookie_value(ROOT, "phpbb3_rl7a3_sid")
        .is_some()
    {
        return Ok(());
    }
    let username = ctx
        .config
        .extractor_value("aryion", "username")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let password = ctx
        .config
        .extractor_value("aryion", "password")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if username.is_empty() || password.is_empty() {
        return Ok(());
    }
    let body = ctx
        .client
        .post_form(
            &format!("{ROOT}/forum/ucp.php?mode=login"),
            &[("username", username), ("password", password), ("login", "Login")],
            &[],
        )
        .await?;
    let text = String::from_utf8_lossy(&body);
    if !text.contains("You have been successfully logged in.") {
        bail!("aryion authentication failed");
    }
    Ok(())
}

fn paginated_url(base: &str, params: &[(String, String)], page_num: u64) -> String {
    let mut serializer = Serializer::new(String::new());
    for (key, value) in params {
        serializer.append_pair(key, value);
    }
    serializer.append_pair("p", &page_num.to_string());
    format!("{base}?{}", serializer.finish())
}

struct AryionPageQuery<'a> {
    base: &'a str,
    params: &'a [(String, String)],
    needle: &'a str,
    quote: &'a str,
    headers: &'a [(&'a str, &'a str)],
}

struct AryionSink<'a> {
    user_hint: Option<&'a str>,
    extra: &'a BTreeMap<String, String>,
    items_out: &'a mut Vec<MediaItem>,
    tx: Option<&'a tokio::sync::mpsc::UnboundedSender<MediaItem>>,
}

async fn fetch_and_emit_paginated(
    ctx: &Ctx<'_>,
    query: &AryionPageQuery<'_>,
    sink: &mut AryionSink<'_>,
) -> Result<()> {
    let mut page_num = 1u64;
    loop {
        let url = paginated_url(query.base, query.params, page_num);
        let page = ctx.client.get_text(&url, query.headers).await?;
        let found = extract_all(&page, query.needle, query.quote);
        let count = found.len();
        let batch: Vec<(String, String)> = found.into_iter().map(|id| (id, String::new())).collect();
        if emit_aryion_posts(ctx, &batch, sink.user_hint, sink.extra, sink.items_out, sink.tx).await? {
            break;
        }
        if count == 0 || (count < 40 && !page.contains(">Next &gt;&gt;<")) {
            break;
        }
        page_num += 1;
        if page_num > 10_000 {
            break;
        }
    }
    Ok(())
}

async fn fetch_and_emit_next(
    ctx: &Ctx<'_>,
    start_url: &str,
    user_hint: Option<&str>,
    extra: &BTreeMap<String, String>,
    items_out: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<()> {
    let mut url = start_url.to_string();
    for _ in 0..10_000 {
        let page = ctx.client.get_text(&url, &[]).await?;
        let batch: Vec<(String, String)> = extract_all(&page, "thumb' href='/g4/view/", "'")
            .into_iter()
            .map(|id| (id, String::new()))
            .collect();
        if emit_aryion_posts(ctx, &batch, user_hint, extra, items_out, tx).await? {
            break;
        }
        let Some(pos) = page.find("Next &gt;&gt;") else {
            break;
        };
        let before = &page[..pos];
        let Some(href_pos) = before.rfind("href='") else {
            break;
        };
        let href = between(&before[href_pos..], "href='", "'");
        if href.is_empty() {
            break;
        }
        let next_url = crate::extractor::join_url(ROOT, href);
        if next_url == url {
            break;
        }
        url = next_url;
    }
    Ok(())
}

async fn fetch_folder_ids(
    ctx: &Ctx<'_>,
    base: &str,
    root_folder: Option<String>,
    recursive: bool,
) -> Result<Vec<(String, String)>> {
    let mut results: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let root_url = match &root_folder {
        Some(folder) => format!("{base}/{folder}"),
        None => base.to_string(),
    };
    let mut stack: Vec<(String, String)> = vec![(root_url, root_folder.unwrap_or_default())];
    while let Some((folder_url, folder_name)) = stack.pop() {
        let mut page_num = 1u64;
        loop {
            let page = ctx
                .client
                .get_text(&format!("{folder_url}?p={page_num}"), &[])
                .await?;
            let mut count = 0usize;
            for item in page.split("<li class='gallery-item").skip(1) {
                let item = item.split("</li>").next().unwrap_or(item);
                count += 1;
                if between(item, "data-item-type=\"", "\"") == "Folders" {
                    if recursive {
                        let href = between(item, "href='", "'");
                        let folder = href.rsplit('/').next().unwrap_or("");
                        if !folder.is_empty() && seen.insert(folder.to_string()) {
                            stack.push((format!("{folder_url}/{folder}"), folder.to_string()));
                        }
                    }
                } else {
                    let id = between(item, "data-item-id='", "'");
                    if !id.is_empty() {
                        results.push((id.to_string(), folder_name.clone()));
                    }
                }
            }
            if count == 0 || (count < 40 && !page.contains(">Next &gt;&gt;<")) {
                break;
            }
            page_num += 1;
            if page_num > 10_000 {
                break;
            }
        }
    }
    Ok(results)
}

enum PostOutcome {
    Skip,
    Folder,
    Item(MediaItem),
}

fn is_valid_post_id(post_id: &str) -> bool {
    !post_id.is_empty() && post_id.chars().all(|c| c.is_ascii_digit())
}

async fn parse_post(
    ctx: &Ctx<'_>,
    post_id: &str,
    user_hint: Option<&str>,
    extra: &BTreeMap<String, String>,
) -> Result<PostOutcome> {
    if !is_valid_post_id(post_id) {
        return Ok(PostOutcome::Skip);
    }
    let data_url = format!("{ROOT}/g4/data.php?id={post_id}");
    let head = ctx.client.head(&data_url, &[]).await?;
    if head.status >= 400 {
        return Ok(PostOutcome::Skip);
    }
    if matches!(
        head.get("content-type").unwrap_or(""),
        "application/x-folder" | "application/x-comic-folder" | "application/x-comic-folder-nomerge"
    ) {
        return Ok(PostOutcome::Folder);
    }

    let (mut filename, mut extension) =
        filename_from_content_disposition(head.get("content-disposition").unwrap_or(""));
    if filename.is_empty() {
        filename = post_id.to_string();
    }
    if extension.is_empty() {
        extension = extension_from_url(&data_url).unwrap_or_else(|| "bin".to_string());
    }

    let view_url = format!("{ROOT}/g4/view/{post_id}");
    let html = ctx.client.get_text(&view_url, &[]).await?;
    let meta = parse_view_html(&html);
    let user = user_hint
        .filter(|user| !user.is_empty())
        .unwrap_or(&meta.artist)
        .to_string();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "aryion".into());
    fields.insert("id".into(), post_id.to_string());
    fields.insert("url".into(), data_url.clone());
    fields.insert("user".into(), user);
    fields.insert("title".into(), meta.title);
    fields.insert("artist".into(), meta.artist);
    fields.insert("description".into(), meta.description);
    fields.insert("path".into(), meta.path);
    let last_modified = normalize_http_date(head.get("last-modified").unwrap_or(""));
    fields.insert("date".into(), last_modified.clone());
    fields.insert("last_modified".into(), last_modified);
    fields.insert(
        "size".into(),
        leading_number(head.get("content-length").unwrap_or("")),
    );
    fields.insert("views".into(), meta.views);
    fields.insert("width".into(), meta.width);
    fields.insert("height".into(), meta.height);
    fields.insert("comments".into(), meta.comments);
    fields.insert("favorites".into(), meta.favorites);
    fields.insert("tags".into(), meta.tags.join(" "));
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), extension);
    for (key, value) in extra {
        fields.insert(key.clone(), value.clone());
    }

    Ok(PostOutcome::Item(MediaItem {
        url: data_url,
        fields,
        referer: Some(view_url),
    }))
}

#[async_trait]
impl Extractor for AryionExtractor {
    fn name(&self) -> &'static str {
        "Aryion (Eka's Portal)"
    }

    fn category(&self) -> &'static str {
        "aryion"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_aryion_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_aryion_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user!l}/{path:I}"
    }

    fn filename_format(&self) -> &'static str {
        "{id} {title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

async fn emit_aryion_posts(
    ctx: &Ctx<'_>,
    ids_with_folder: &[(String, String)],
    user_hint: Option<&str>,
    extra: &BTreeMap<String, String>,
    items_out: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<bool> {
    for (post_id, folder) in ids_with_folder {
        let mut item_extra = extra.clone();
        item_extra.insert("folder".into(), folder.clone());
        match parse_post(ctx, post_id, user_hint, &item_extra).await? {
            PostOutcome::Item(item) => {
                if let Some(sender) = tx {
                    if sender.send(item).is_err() {
                        return Ok(true);
                    }
                } else {
                    items_out.push(item);
                }
            }
            PostOutcome::Skip | PostOutcome::Folder => {}
        }
    }
    Ok(false)
}

async fn extract_aryion_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported aryion URL"))?;
    ensure_login(ctx).await?;
    let recursive = ctx
        .config
        .extractor_value("aryion", "recursive")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);

    let mut extra = BTreeMap::new();
    let mut items = Vec::new();
    match &mode {
        Mode::Gallery { user, latest } => {
            extra.insert("user".into(), user.clone());
            if *latest && !recursive {
                let encoded: String = url::form_urlencoded::byte_serialize(user.as_bytes()).collect();
                let start = format!("{ROOT}/g4/latest.php?name={encoded}");
                fetch_and_emit_next(ctx, &start, Some(user.as_str()), &extra, &mut items, tx).await?;
            } else {
                let query = AryionPageQuery {
                    base: &format!("{ROOT}/g4/gallery/{user}"),
                    params: &[],
                    needle: "class='gallery-item' id='",
                    quote: "'",
                    headers: &[],
                };
                let mut sink = AryionSink {
                    user_hint: Some(user.as_str()),
                    extra: &extra,
                    items_out: &mut items,
                    tx,
                };
                fetch_and_emit_paginated(ctx, &query, &mut sink).await?;
            }
        }
        Mode::Favorite { user, folder } => {
            extra.insert("user".into(), user.clone());
            extra.insert("_directory_format".into(), "{category}/{user!l}/favorites/{folder}".into());
            extra.insert("_archive_format".into(), "f_{user}_{id}".into());
            let base = format!("{ROOT}/g4/favorites/{user}");
            let pairs = fetch_folder_ids(ctx, &base, folder.clone(), recursive).await?;
            emit_aryion_posts(ctx, &pairs, Some(user.as_str()), &extra, &mut items, tx).await?;
        }
        Mode::Watch => {
            extra.insert("_directory_format".into(), "{category}/{user!l}".into());
            if ctx.client.cookie_value(ROOT, "phpbb3_rl7a3_sid").is_none() {
                bail!("aryion watched submissions require authentication (cookies or username/password config)");
            }
            let query = AryionPageQuery {
                base: &format!("{ROOT}/g4/messagepage.php"),
                params: &[],
                needle: "data-item-id=\"",
                quote: "\"",
                headers: &[("Cookie", "g4p_msgpage_style=plain")],
            };
            let mut sink = AryionSink {
                user_hint: None,
                extra: &extra,
                items_out: &mut items,
                tx,
            };
            fetch_and_emit_paginated(ctx, &query, &mut sink).await?;
        }
        Mode::Tag { params } => {
            let search_tags = params
                .iter()
                .find(|(key, _)| key == "tag")
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            extra.insert("search_tags".into(), search_tags);
            extra.insert("_directory_format".into(), "{category}/tags/{search_tags}".into());
            extra.insert("_archive_format".into(), "t_{search_tags}_{id}".into());
            let query = AryionPageQuery {
                base: &format!("{ROOT}/g4/tags.php"),
                params,
                needle: "class='gallery-item' id='",
                quote: "'",
                headers: &[],
            };
            let mut sink = AryionSink {
                user_hint: None,
                extra: &extra,
                items_out: &mut items,
                tx,
            };
            fetch_and_emit_paginated(ctx, &query, &mut sink).await?;
        }
        Mode::Search { query } => {
            let pairs: Vec<(String, String)> = Url::parse(&format!("https://x/?{query}"))
                .map(|parsed| {
                    parsed
                        .query_pairs()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect()
                })
                .unwrap_or_default();
            let search_q = pairs
                .iter()
                .find_map(|(key, value)| {
                    if matches!(key.as_str(), "q" | "tags" | "user") {
                        Some(value.clone())
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            extra.insert(
                "search".into(),
                serde_json::json!({"prefix": "", "q": search_q.clone(), "tags": search_q.clone(), "user": search_q.clone()})
                    .to_string(),
            );
            extra.insert("search_q".into(), search_q.clone());
            extra.insert("_directory_format".into(), "{category}/searches/{search[prefix]}{search[q]|search[tags]|search[user]}".into());
            extra.insert("_archive_format".into(), "s_{search[prefix]}{search[q]|search[tags]|search[user]}_{id}".into());
            let start = format!("{ROOT}/g4/search.php?{query}");
            fetch_and_emit_next(ctx, &start, None, &extra, &mut items, tx).await?;
        }
        Mode::Post { id } => {
            let batch = vec![(id.clone(), String::new())];
            emit_aryion_posts(ctx, &batch, None, &extra, &mut items, tx).await?;
        }
    }
    Ok(Extraction { items, queue: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_urls() {
        assert!(parse_mode(&Url::parse("https://aryion.com/g4/gallery/SomeUser").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://aryion.com/g4/user/SomeUser").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://aryion.com/g4/latest.php?name=SomeUser").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://aryion.com/g4/favorites/SomeUser/Folder%20One").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://aryion.com/g4/messagepage.php").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://aryion.com/g4/tags.php?tag=ready").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://aryion.com/g4/search.php?q=test").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://aryion.com/g4/view/12345").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://example.com/g4/view/1").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://aryion.com/g4/view/abc").unwrap()).is_none());
    }

    #[test]
    fn parses_content_disposition() {
        assert_eq!(
            filename_from_content_disposition("attachment; filename=\"My Pic.JPG\""),
            ("My Pic".to_string(), "jpg".to_string())
        );
        assert_eq!(
            filename_from_content_disposition("attachment; filename=plain.png"),
            ("plain".to_string(), "png".to_string())
        );
        assert_eq!(
            filename_from_content_disposition("attachment; filename*=UTF-8''caf%C3%A9.jpg"),
            ("café".to_string(), "jpg".to_string())
        );
        assert_eq!(filename_from_content_disposition(""), (String::new(), String::new()));
    }

    #[test]
    fn parses_view_html() {
        let html = concat!(
            "<title>g4 :: My Pic by SomeArtist</title>",
            "<meta property=\"og:description\" content=\"A &quot;red&quot; dragon\">",
            "<div class='cookiecrumb'><a>Home</a> &gt; <a>SomeArtist</a> &gt; <a>FolderA</a> &gt; </div>",
            "<span class='taglist'><a>ready</a> <a>dragon</a></span>",
            "<b>Views</b>: 1,234</td><b>Resolution</b>: 800x600</td>",
            "<b>Comments</b>: 12</td><b>Favorites</b>: 34</td>"
        );
        // Adjust breadcrumb expectation below via exact slice semantics:
        // pieces are Home,>,SomeArtist,>,FolderA,> -> slice [4..5] step2 = FolderA
        let html = html.replace("</div>", "</span>");
        let meta = parse_view_html(&html);
        assert_eq!(meta.title, "My Pic");
        assert_eq!(meta.artist, "SomeArtist");
        assert_eq!(meta.description, "A \"red\" dragon");
        assert_eq!(meta.path, "FolderA");
        assert_eq!(meta.views, "1234");
        assert_eq!(meta.width, "800");
        assert_eq!(meta.height, "600");
        assert_eq!(meta.comments, "12");
        assert_eq!(meta.favorites, "34");
        assert_eq!(meta.tags, vec!["ready".to_string(), "dragon".to_string()]);
    }

    #[test]
    fn normalizes_http_dates() {
        assert_eq!(
            normalize_http_date("Wed, 21 Oct 2015 07:28:00 GMT"),
            "Wed, 21 Oct 2015 07:28:00 GMT"
        );
        assert_eq!(
            normalize_http_date("  Wed, 21 Oct 2015 07:28:00 GMT  "),
            "Wed, 21 Oct 2015 07:28:00 GMT"
        );
        assert_eq!(
            extract_all("<li class='gallery-item' id='98765'>", "class='gallery-item' id='", "'"),
            vec!["98765".to_string()]
        );
        assert!(is_valid_post_id("98765"));
        assert!(!is_valid_post_id(""));
        assert!(!is_valid_post_id("abc"));
    }
}
