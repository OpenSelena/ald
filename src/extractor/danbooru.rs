use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const PER_PAGE: &str = "200";
const THRESHOLD: usize = 180;

#[derive(Clone, Debug)]
enum Mode {
    TagSearch { tags: String },
    Post(String),
    MediaAsset(String),
    Pool(String),
    Favgroup(String),
    Random(String),
    Popular { params: Vec<(String, String)> },
    Artist(String),
    ArtistSearch { params: Vec<(String, String)> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageMode {
    Desc,
    Asc,
    Page,
}

pub struct DanbooruExtractor;

fn resolve_instance(url: &Url) -> Option<(&'static str, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    Some(match host.as_str() {
        "danbooru.donmai.us" | "hijiribe.donmai.us" | "sonohara.donmai.us"
        | "safebooru.donmai.us" | "donmai.moe" => ("danbooru", format!("https://{host}")),
        "booru.allthefallen.moe" => ("atfbooru", "https://booru.allthefallen.moe".into()),
        "aibooru.online" | "aibooru.download" | "safe.aibooru.online"
        | "safe.aibooru.download" | "general.aibooru.online" | "general.aibooru.download" => {
            ("aibooru", format!("https://{host}"))
        }
        "booru.borvar.art" => ("booruvar", "https://booru.borvar.art".into()),
        _ => return None,
    })
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let segments: Vec<&str> = url.path_segments()?.collect();
    match segments.as_slice() {
        ["posts"] => query_param(url, "tags").map(|tags| Mode::TagSearch { tags }),
        ["posts", "random"] => Some(Mode::Random(
            query_param(url, "tags").unwrap_or_default(),
        )),
        ["posts", id] if is_digits(id) => Some(Mode::Post((*id).to_string())),
        ["post", "show", id] | ["posts", "show", id] if is_digits(id) => {
            Some(Mode::Post((*id).to_string()))
        }
        ["pools", id] | ["pool", "show", id] if is_digits(id) => {
            Some(Mode::Pool((*id).to_string()))
        }
        ["favorite_groups", id]
        | ["favorite_group", "show", id]
        | ["favorite_groups", "show", id]
            if is_digits(id) =>
        {
            Some(Mode::Favgroup((*id).to_string()))
        }
        ["media_assets", id] if is_digits(id) => Some(Mode::MediaAsset((*id).to_string())),
        ["popular"] | ["explore", "posts", "popular"] => Some(Mode::Popular {
            params: url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        }),
        ["artists", id] if is_digits(id) => Some(Mode::Artist((*id).to_string())),
        ["artists"] if url.query().is_some_and(|q| !q.is_empty()) => Some(Mode::ArtistSearch {
            params: url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        }),
        _ => None,
    }
}

fn page_mode(tags: &str) -> PageMode {
    let mut mode = PageMode::Desc;
    for tag in tags.split_whitespace() {
        if let Some(rest) = tag.strip_prefix("order:") {
            mode = match rest {
                "id" | "id_asc" => PageMode::Asc,
                "id_desc" => PageMode::Desc,
                _ => PageMode::Page,
            };
        } else if tag.starts_with("id:")
            || tag.starts_with("md5:")
            || tag.starts_with("ordfav:")
            || tag.starts_with("ordfavgroup:")
            || tag.starts_with("ordpool:")
        {
            return PageMode::Page;
        }
    }
    mode
}

fn url_with_params(base: &str, pairs: &[(&str, &str)]) -> String {
    let mut serializer = Serializer::new(String::new());
    for (key, value) in pairs {
        serializer.append_pair(key, value);
    }
    format!("{base}?{}", serializer.finish())
}

struct ParseResult {
    item: Option<MediaItem>,
    queue: Option<String>,
}

fn parse_post(
    post: &Value,
    root: &str,
    category: &str,
    extra: &BTreeMap<String, String>,
) -> ParseResult {
    let id = match post.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => return ParseResult { item: None, queue: None },
    };
    let file_url = post.get("file_url").and_then(Value::as_str).unwrap_or("");
    let source = post.get("source").and_then(Value::as_str).unwrap_or("");
    if file_url.is_empty() {
        return ParseResult {
            item: None,
            queue: if source.is_empty() { None } else { Some(source.to_string()) },
        };
    }
    let md5 = post.get("md5").and_then(Value::as_str).unwrap_or("").to_string();
    let extension = extension_from_url(file_url)
        .or_else(|| post.get("extension").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "bin".into());
    let filename = file_url
        .split(['?', '#'])
        .next()
        .unwrap_or(file_url)
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| if md5.is_empty() { id.clone() } else { md5.clone() });

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), category.to_string());
    fields.insert("id".into(), id.clone());
    fields.insert("md5".into(), md5);
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), extension);
    fields.insert(
        "created_at".into(),
        post.get("created_at").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert(
        "date".into(),
        post.get("created_at").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert(
        "rating".into(),
        post.get("rating").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert("source".into(), source.to_string());
    fields.insert(
        "width".into(),
        post.get("image_width").map(|v| v.to_string()).unwrap_or_default(),
    );
    fields.insert(
        "height".into(),
        post.get("image_height").map(|v| v.to_string()).unwrap_or_default(),
    );

    let mut all_tags: Vec<String> = Vec::new();
    for (field, key) in [
        ("tags", "tag_string"),
        ("tags_artist", "tag_string_artist"),
        ("tags_character", "tag_string_character"),
        ("tags_copyright", "tag_string_copyright"),
        ("tags_general", "tag_string_general"),
        ("tags_meta", "tag_string_meta"),
    ] {
        let raw = post.get(key).and_then(Value::as_str).unwrap_or("");
        let list: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
        if field == "tags" {
            all_tags = list.clone();
        }
        fields.insert(field.into(), list.join(" "));
    }
    fields.insert("tags_string".into(), all_tags.join(" "));

    for (key, value) in extra {
        fields.insert(key.clone(), value.clone());
    }

    ParseResult {
        item: Some(MediaItem {
            url: file_url.to_string(),
            fields,
            referer: Some(format!("{root}/posts/{id}")),
        }),
        queue: None,
    }
}

fn posts_array(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(list) => list.clone(),
        Value::Object(map) => map
            .get("posts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn apply_collection_order(items: &mut [MediaItem], post_ids: &[String]) {
    if !post_ids.is_empty() {
        let index: BTreeMap<String, usize> = post_ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.clone(), i + 1))
            .collect();
        for item in items.iter_mut() {
            if let Some(num) = item.fields.get("id").and_then(|id| index.get(id)) {
                item.fields.insert("num".into(), num.to_string());
            }
        }
    } else {
        for (offset, item) in items.iter_mut().enumerate() {
            item.fields.insert("num".into(), (offset + 1).to_string());
        }
    }
}

#[async_trait]
impl Extractor for DanbooruExtractor {
    fn name(&self) -> &'static str {
        "Danbooru and compatible sites"
    }

    fn category(&self) -> &'static str {
        "danbooru"
    }

    fn matches(&self, url: &Url) -> bool {
        resolve_instance(url).is_some() && parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_danbooru_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_danbooru_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{search_tags}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

async fn extract_danbooru_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
        let (category, root) =
            resolve_instance(&url).ok_or_else(|| anyhow::anyhow!("unsupported danbooru host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported danbooru URL"))?;
        let mode_key = mode.clone();
        let mut items = Vec::new();
        let mut queue = Vec::new();
        let headers = [
            ("Accept", "application/json"),
            ("User-Agent", concat!("ald/", env!("CARGO_PKG_VERSION"))),
        ];

        let mut push = |result: ParseResult, items: &mut Vec<MediaItem>| {
            if let Some(item) = result.item {
                items.push(item);
            }
            if let Some(source) = result.queue {
                queue.push(source);
            }
        };

        match mode {
            Mode::Post(id) => {
                let data = ctx
                    .client
                    .get_json(&format!("{root}/posts/{id}.json"), &headers)
                    .await?;
                let post = data.get("post").unwrap_or(&data);
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), String::new());
                push(parse_post(post, &root, category, &extra), &mut items);
            }
            Mode::Random(tags) => {
                let endpoint = if tags.is_empty() {
                    format!("{root}/posts/random.json")
                } else {
                    url_with_params(&format!("{root}/posts/random.json"), &[("tags", &tags)])
                };
                let data = ctx.client.get_json(&endpoint, &headers).await?;
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), tags.replace('+', " "));
                let posts = if data.is_object() && data.get("id").is_some() {
                    vec![data.clone()]
                } else {
                    posts_array(&data)
                };
                for post in &posts {
                    let post = post.get("post").unwrap_or(post);
                    push(parse_post(post, &root, category, &extra), &mut items);
                }
            }
            Mode::TagSearch { tags } => {
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), tags.replace('+', " "));
                collect_tag_posts(
                    ctx,
                    &root,
                    category,
                    &tags,
                    &extra,
                    Some(&mode_key),
                    None,
                    tx,
                    &mut items,
                    &mut queue,
                )
                    .await?;
            }
            Mode::Pool(pool_id) => {
                let data = ctx
                    .client
                    .get_json(&format!("{root}/pools/{pool_id}.json"), &headers)
                    .await?;
                let pool = data.get("pool").unwrap_or(&data);
                let pool_name = pool
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace('_', " ");
                let post_ids: Vec<String> = pool
                    .get("post_ids")
                    .and_then(Value::as_array)
                    .map(|list| list.iter().map(|v| v.to_string()).collect())
                    .unwrap_or_default();
                let mut extra = BTreeMap::new();
                extra.insert("pool_id".into(), pool_id.clone());
                extra.insert("pool_name".into(), pool_name.clone());
                extra.insert(
                    "search_tags".into(),
                    format!("pool/{pool_id} {pool_name}"),
                );
                let tags = format!("ordpool:{pool_id}");
                let before = items.len();
                let stream_tx = if post_ids.is_empty() { None } else { tx };
                let order_ids = if post_ids.is_empty() {
                    None
                } else {
                    Some(post_ids.as_slice())
                };
                collect_tag_posts(
                    ctx,
                    &root,
                    category,
                    &tags,
                    &extra,
                    Some(&mode_key),
                    order_ids,
                    stream_tx,
                    &mut items,
                    &mut queue,
                )
                    .await?;
                apply_collection_order(&mut items[before..], &post_ids);
            }
            Mode::Favgroup(fav_id) => {
                let data = ctx
                    .client
                    .get_json(&format!("{root}/favorite_groups/{fav_id}.json"), &headers)
                    .await?;
                let fav = data.get("favorite_group").unwrap_or(&data);
                let fav_name = fav
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace('_', " ");
                let post_ids: Vec<String> = fav
                    .get("post_ids")
                    .and_then(Value::as_array)
                    .map(|list| list.iter().map(|v| v.to_string()).collect())
                    .unwrap_or_default();
                let mut extra = BTreeMap::new();
                extra.insert("favgroup_id".into(), fav_id.clone());
                extra.insert("favgroup_name".into(), fav_name.clone());
                extra.insert(
                    "search_tags".into(),
                    format!("favgroup/{fav_id} {fav_name}"),
                );
                let tags = format!("ordfavgroup:{fav_id}");
                let before = items.len();
                let stream_tx = if post_ids.is_empty() { None } else { tx };
                let order_ids = if post_ids.is_empty() {
                    None
                } else {
                    Some(post_ids.as_slice())
                };
                collect_tag_posts(
                    ctx,
                    &root,
                    category,
                    &tags,
                    &extra,
                    Some(&mode_key),
                    order_ids,
                    stream_tx,
                    &mut items,
                    &mut queue,
                )
                    .await?;
                apply_collection_order(&mut items[before..], &post_ids);
            }
            Mode::MediaAsset(id) => {
                let data = ctx
                    .client
                    .get_json(&format!("{root}/media_assets/{id}.json"), &headers)
                    .await?;
                let mut asset = data.clone();
                if asset.get("file_url").and_then(Value::as_str).unwrap_or("").is_empty() {
                    if let Some(last_url) = asset
                        .get("variants")
                        .and_then(Value::as_array)
                        .and_then(|v| v.last())
                        .and_then(|v| v.get("url"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                    {
                        if let Some(obj) = asset.as_object_mut() {
                            obj.insert("file_url".into(), Value::String(last_url));
                        }
                    }
                }
                let mut extra = BTreeMap::new();
                extra.insert("search_tags".into(), String::new());
                push(parse_post(&asset, &root, category, &extra), &mut items);
            }
            Mode::Popular { params } => {
                let mut extra = BTreeMap::new();
                let scale = params
                    .iter()
                    .find(|(k, _)| k == "scale")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| "day".into());
                let date = params
                    .iter()
                    .find(|(k, _)| k == "date")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                extra.insert(
                    "search_tags".into(),
                    if date.is_empty() {
                        format!("popular/{scale}")
                    } else {
                        format!("popular/{scale}/{date}")
                    },
                );
                let mut page_num: u64 = 1;
                let mut produced = 0usize;
                loop {
                    let q = {
                        let mut query = Serializer::new(String::new());
                        for (k, v) in &params {
                            if k != "page" && k != "limit" {
                                query.append_pair(k, v);
                            }
                        }
                        query.append_pair("limit", PER_PAGE);
                        query.append_pair("page", &page_num.to_string());
                        query.finish()
                    };
                    let endpoint = format!("{root}/explore/posts/popular.json?{q}");
                    let data = match ctx.client.get_json(&endpoint, &headers).await {
                        Ok(d) => d,
                        Err(err) if tx.is_some() && produced > 0 => {
                            eprintln!(
                                "[{category}] popular page {page_num} failed ({err:#}), keeping {produced} emitted items"
                            );
                            break;
                        }
                        Err(err) => return Err(err),
                    };
                    let posts = posts_array(&data);
                    if posts.is_empty() {
                        break;
                    }
                    let count = posts.len();
                    let mut batch = Vec::new();
                    for post in &posts {
                        let post = post.get("post").unwrap_or(post);
                        match parse_post(post, &root, category, &extra) {
                            ParseResult { item: Some(item), .. } => batch.push(item),
                            ParseResult { queue: Some(source), .. } => queue.push(source),
                            _ => {}
                        }
                    }
                    if tx.is_some() {
                        apply_danbooru_mode_formats(&mode_key, &mut batch);
                        let sent = batch.len();
                        produced += sent;
                        eprintln!("[{category}] popular page {page_num} (+{sent} items, {produced} total)");
                        if let Some(sender) = tx {
                            for item in batch {
                                if sender.send(item).is_err() {
                                    return Ok(Extraction { items: Vec::new(), queue });
                                }
                            }
                        }
                    } else {
                        items.extend(batch);
                    }
                    if count < 180 || page_num >= 100 {
                        break;
                    }
                    page_num += 1;
                }
            }
            Mode::Artist(id) => {
                let data = ctx
                    .client
                    .get_json(&format!("{root}/artists/{id}.json"), &headers)
                    .await?;
                if let Some(name) = data.get("name").and_then(Value::as_str) {
                    queue.push(url_with_params(&format!("{root}/posts"), &[("tags", name)]));
                }
            }
            Mode::ArtistSearch { params } => {
                let mut page_num: u64 = params
                    .iter()
                    .find(|(k, _)| k == "page")
                    .and_then(|(_, v)| v.parse::<u64>().ok())
                    .unwrap_or(1);
                loop {
                    let q = {
                        let mut query = Serializer::new(String::new());
                        for (k, v) in &params {
                            if k != "page" {
                                query.append_pair(k, v);
                            }
                        }
                        query.append_pair("page", &page_num.to_string());
                        query.finish()
                    };
                    let endpoint = format!("{root}/artists.json?{q}");
                    let data = ctx.client.get_json(&endpoint, &headers).await?;
                    let Some(artists) = data.as_array() else {
                        break;
                    };
                    if artists.is_empty() {
                        break;
                    }
                    for artist in artists {
                        if let Some(name) = artist.get("name").and_then(Value::as_str) {
                            queue.push(url_with_params(&format!("{root}/posts"), &[("tags", name)]));
                        }
                    }
                    if artists.len() < 20 || page_num >= 100 {
                        break;
                    }
                    page_num += 1;
                }
            }
        }

        apply_danbooru_mode_formats(&mode_key, &mut items);
        Ok(Extraction { items, queue })
}

#[allow(clippy::too_many_arguments)]
async fn collect_tag_posts(
    ctx: &Ctx<'_>,
    root: &str,
    category: &str,
    tags: &str,
    extra: &BTreeMap<String, String>,
    mode_key: Option<&Mode>,
    collection_ids: Option<&[String]>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
    items: &mut Vec<MediaItem>,
    queue: &mut Vec<String>,
) -> Result<()> {
    let headers = [
            ("Accept", "application/json"),
            ("User-Agent", concat!("ald/", env!("CARGO_PKG_VERSION"))),
        ];
    let mode = page_mode(tags);
    let mut first = true;
    let mut page_cursor: Option<String> = None;
    let mut page_num: u64 = 1;
    let mut iterations: u64 = 0;
    let mut produced = 0usize;

    loop {
        let page_number = iterations + 1;
        let page_value;
        let mut pairs: Vec<(&str, &str)> = vec![("tags", tags), ("limit", PER_PAGE)];
        let page_string;
        match mode {
            PageMode::Page => {
                page_string = page_num.to_string();
                pairs.push(("page", &page_string));
                page_value = page_string.clone();
            }
            PageMode::Desc | PageMode::Asc => {
                if let Some(cursor) = &page_cursor {
                    page_string = cursor.clone();
                    pairs.push(("page", &page_string));
                    page_value = page_string.clone();
                } else {
                    page_value = String::new();
                }
            }
        }
        let _ = &page_value;
        let endpoint = url_with_params(&format!("{root}/posts.json"), &pairs);
        let data = match ctx.client.get_json(&endpoint, &headers).await {
            Ok(d) => d,
            Err(err) if tx.is_some() && produced > 0 => {
                eprintln!(
                    "[{category}] {tags}: page {page_number} failed ({err:#}), keeping {produced} emitted items"
                );
                break;
            }
            Err(err) => return Err(err),
        };
        let posts = posts_array(&data);
        if posts.is_empty() {
            break;
        }
        let count = posts.len();
        let last_id = posts
            .last()
            .and_then(|p| p.get("id"))
            .map(|v| v.to_string())
            .unwrap_or_default();

        let mut batch: Vec<MediaItem> = Vec::new();
        for post in &posts {
            let result = parse_post(post, root, category, extra);
            if let Some(source) = &result.queue {
                queue.push(source.clone());
            }
            if let Some(item) = result.item {
                batch.push(item);
            }
        }
        if mode == PageMode::Asc && !first {
            batch.reverse();
        }
        if tx.is_some() {
            if let Some(m) = mode_key {
                apply_danbooru_mode_formats(m, &mut batch);
            }
            if let Some(ids) = collection_ids {
                apply_collection_order(&mut batch, ids);
            }
            let sent = batch.len();
            produced += sent;
            eprintln!(
                "[{category}] {tags}: fetched page {page_number} (+{sent} items, {produced} total)"
            );
            if let Some(sender) = tx {
                for item in batch {
                    if sender.send(item).is_err() {
                        return Ok(());
                    }
                }
            }
        } else {
            items.extend(batch);
        }

        if count < THRESHOLD {
            break;
        }
        match mode {
            PageMode::Desc => {
                let next_cursor = format!("b{last_id}");
                if page_cursor.as_deref() == Some(next_cursor.as_str()) {
                    break;
                }
                page_cursor = Some(next_cursor);
            }
            PageMode::Asc => {
                let next_cursor = format!("a{last_id}");
                if page_cursor.as_deref() == Some(next_cursor.as_str()) {
                    break;
                }
                page_cursor = Some(next_cursor);
            }
            PageMode::Page => page_num += 1,
        }
        first = false;
        iterations += 1;
        if page_num > 100_000 || iterations > 10_000 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(())
}

fn apply_danbooru_mode_formats(mode: &Mode, items: &mut [MediaItem]) {
    for item in items.iter_mut() {
        match mode {
            Mode::TagSearch { .. } | Mode::Random(_) => {
                item.fields.insert(
                    "_directory_format".into(),
                    "{category}/{search_tags}".into(),
                );
                item.fields.insert(
                    "_archive_format".into(),
                    "t_{search_tags}_{id}".into(),
                );
            }
            Mode::Post(_) => {
                item.fields.insert("_directory_format".into(), "{category}".into());
                item.fields.insert("_archive_format".into(), "{id}".into());
            }
            Mode::Pool(pool_id) => {
                let name = item.fields.get("pool_name").cloned().unwrap_or_default();
                item.fields.insert(
                    "pool".into(),
                    serde_json::json!({"id": pool_id, "name": name}).to_string(),
                );
                item.fields.insert(
                    "_directory_format".into(),
                    "{category}/pool/{pool[id]} {pool[name]}".into(),
                );
                item.fields.insert(
                    "_filename_format".into(),
                    "{num:>04}_{id}_{filename}.{extension}".into(),
                );
                item.fields.insert("_archive_format".into(), "p_{pool[id]}_{id}".into());
            }
            Mode::Favgroup(fav_id) => {
                let name = item.fields.get("favgroup_name").cloned().unwrap_or_default();
                item.fields.insert(
                    "favgroup".into(),
                    serde_json::json!({"id": fav_id, "name": name}).to_string(),
                );
                item.fields.insert(
                    "_directory_format".into(),
                    "{category}/Favorite Groups/{favgroup[id]} {favgroup[name]}".into(),
                );
                item.fields.insert(
                    "_filename_format".into(),
                    "{num:>04}_{id}_{filename}.{extension}".into(),
                );
                item.fields.insert(
                    "_archive_format".into(),
                    "fg_{favgroup[id]}_{id}".into(),
                );
            }
            Mode::MediaAsset(_) => {
                item.fields.insert(
                    "_filename_format".into(),
                    "{category}_ma{id}_{filename}.{extension}".into(),
                );
                item.fields.insert("_archive_format".into(), "m{id}".into());
            }
            Mode::Popular { params } => {
                let scale = params
                    .iter()
                    .find(|(k, _)| k == "scale")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| "day".into());
                let date = params
                    .iter()
                    .find(|(k, _)| k == "date")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                item.fields.insert("scale".into(), scale.clone());
                item.fields.insert("date".into(), date.clone());
                item.fields.insert(
                    "_directory_format".into(),
                    "{category}/popular/{scale}/{date}".into(),
                );
                item.fields.insert(
                    "_archive_format".into(),
                    "P_{scale[0]}_{date}_{id}".into(),
                );
            }
            Mode::Artist(_) | Mode::ArtistSearch { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://danbooru.donmai.us/posts?tags=wolf").unwrap()),
            Some(Mode::TagSearch { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://e621.net/posts/1").unwrap()),
            Some(Mode::Post(_))
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://booru.allthefallen.moe/pools/42").unwrap()),
            Some(Mode::Pool(_))
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://danbooru.donmai.us/favorite_groups/77").unwrap()),
            Some(Mode::Favgroup(id)) if id == "77"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://danbooru.donmai.us/favorite_group/show/88").unwrap()),
            Some(Mode::Favgroup(id)) if id == "88"
        ));
        assert!(parse_mode(&Url::parse("https://danbooru.donmai.us/users").unwrap()).is_none());
        assert!(matches!(
            parse_mode(&Url::parse("https://danbooru.donmai.us/media_assets/12345").unwrap()),
            Some(Mode::MediaAsset(id)) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://danbooru.donmai.us/explore/posts/popular?scale=week").unwrap()),
            Some(Mode::Popular { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://danbooru.donmai.us/artists/99").unwrap()),
            Some(Mode::Artist(id)) if id == "99"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://danbooru.donmai.us/artists?search[name]=foo").unwrap()),
            Some(Mode::ArtistSearch { .. })
        ));
    }

    #[test]
    fn page_modes_from_tags() {
        assert_eq!(page_mode("wolf"), PageMode::Desc);
        assert_eq!(page_mode("wolf order:id"), PageMode::Asc);
        assert_eq!(page_mode("wolf order:id_desc"), PageMode::Desc);
        assert_eq!(page_mode("id:123"), PageMode::Page);
        assert_eq!(page_mode("wolf order:score"), PageMode::Page);
    }

    #[test]
    fn parses_post_and_external_source() {
        let post = json!({
            "id": 7,
            "file_url": "https://cdn.donmai.us/original/aa/bb.jpg",
            "md5": "aabb",
            "created_at": "2026-12-16T00:00:00Z",
            "rating": "g",
            "source": "https://example.org/src.jpg",
            "image_width": 800,
            "image_height": 600,
            "tag_string": "wolf canine",
            "tag_string_artist": "someone",
            "tag_string_general": "tag1"
        });
        let extra = BTreeMap::new();
        let result = parse_post(&post, "https://danbooru.donmai.us", "danbooru", &extra);
        let item = result.item.unwrap();
        assert_eq!(item.url, "https://cdn.donmai.us/original/aa/bb.jpg");
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("jpg"));
        assert_eq!(item.fields.get("tags").map(String::as_str), Some("wolf canine"));
        assert_eq!(item.fields.get("tags_artist").map(String::as_str), Some("someone"));

        let external = json!({"id": 8, "file_url": "", "source": "https://example.org/ext.jpg"});
        let result = parse_post(&external, "https://danbooru.donmai.us", "danbooru", &extra);
        assert!(result.item.is_none());
        assert_eq!(result.queue.as_deref(), Some("https://example.org/ext.jpg"));
    }
}
