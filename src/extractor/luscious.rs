use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{
    extension_from_url, timestamp_to_iso, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://members.luscious.net";

const QUERY_ALBUM_GET: &str = r###"
query AlbumGet($id: ID!) {
    album {
        get(id: $id) {
            ... on Album {
                ...AlbumStandard
            }
            ... on MutationError {
                errors {
                    code
                    message
                }
            }
        }
    }
}

fragment AlbumStandard on Album {
    __typename
    id
    title
    labels
    description
    created
    modified
    like_status
    number_of_favorites
    rating
    status
    marked_for_deletion
    marked_for_processing
    number_of_pictures
    number_of_animated_pictures
    slug
    is_manga
    url
    download_url
    permissions
    cover {
        width
        height
        size
        url
    }
    created_by {
        id
        name
        display_name
        user_title
        avatar {
            url
            size
        }
        url
    }
    content {
        id
        title
        url
    }
    language {
        id
        title
        url
    }
    tags {
        id
        category
        text
        url
        count
    }
    genres {
        id
        title
        slug
        url
    }
    audiences {
        id
        title
        url
        url
    }
    last_viewed_picture {
        id
        position
        url
    }
}
"###;

const QUERY_ALBUM_PICTURES: &str = r###"
query AlbumListOwnPictures($input: PictureListInput!) {
    picture {
        list(input: $input) {
            info {
                ...FacetCollectionInfo
            }
            items {
                ...PictureStandardWithoutAlbum
            }
        }
    }
}

fragment FacetCollectionInfo on FacetCollectionInfo {
    page
    has_next_page
    has_previous_page
    total_items
    total_pages
    items_per_page
    url_complete
    url_filters_only
}

fragment PictureStandardWithoutAlbum on Picture {
    __typename
    id
    title
    created
    like_status
    number_of_comments
    number_of_favorites
    status
    width
    height
    resolution
    aspect_ratio
    url_to_original
    url_to_video
    is_animated
    position
    tags {
        id
        category
        text
        url
    }
    permissions
    url
    thumbnails {
        width
        height
        size
        url
    }
}
"###;

const QUERY_ALBUM_LIST: &str = r###"
query AlbumListWithPeek($input: AlbumListInput!) {
    album {
        list(input: $input) {
            info {
                ...FacetCollectionInfo
            }
            items {
                ...AlbumMinimal
                peek_thumbnails {
                    width
                    height
                    size
                    url
                }
            }
        }
    }
}

fragment FacetCollectionInfo on FacetCollectionInfo {
    page
    has_next_page
    has_previous_page
    total_items
    total_pages
    items_per_page
    url_complete
    url_filters_only
}

fragment AlbumMinimal on Album {
    __typename
    id
    title
    labels
    description
    created
    modified
    number_of_favorites
    number_of_pictures
    slug
    is_manga
    url
    download_url
    cover {
        width
        height
        size
        url
    }
    content {
        id
        title
        url
    }
    language {
        id
        title
        url
    }
    tags {
        id
        category
        text
        url
        count
    }
    genres {
        id
        title
        slug
        url
    }
    audiences {
        id
        title
        url
    }
}
"###;

enum Mode {
    Album { id: String },
    Search { display: String, filters: Vec<Value>, start_page: u64 },
}

pub struct LusciousExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("luscious.net") | Some("www.luscious.net") | Some("members.luscious.net")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["albums", "list"] => {
            let mut display = "date_newest".to_string();
            let mut start_page = 1u64;
            let mut filters = Vec::new();
            for (k, v) in url.query_pairs() {
                if k == "display" {
                    display = v.into_owned();
                } else if k == "page" {
                    start_page = v.parse().unwrap_or(1).max(1);
                } else if !v.is_empty() {
                    filters.push(json!({ "name": k.into_owned(), "value": v.into_owned() }));
                }
            }
            Some(Mode::Search {
                display,
                filters,
                start_page,
            })
        }
        ["albums", slug, ..] | ["pictures", "c", _, "album", slug, ..] => {
            let (_, id) = slug.rsplit_once('_')?;
            (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then(|| Mode::Album {
                id: id.to_string(),
            })
        }
        _ => None,
    }
}

async fn graphql(ctx: &Ctx<'_>, opname: &str, query: &str, variables: Value) -> Result<Value> {
    let url = format!("{ROOT}/graphql/nobatch/?operationName={opname}");
    let body = json!({
        "id": 1,
        "operationName": opname,
        "query": query,
        "variables": variables,
    });
    let resp = ctx.client.post_json(&url, &body, &[]).await?;
    Ok(resp.get("data").cloned().unwrap_or(Value::Null))
}

fn json_id_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

fn titles_list(value: &Value, key: &str) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get(key).and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}


fn album_metadata(album: &Value, fallback_id: &str) -> BTreeMap<String, String> {
    let id = {
        let id = json_id_string(album.get("id").unwrap_or(&Value::Null));
        if id.is_empty() {
            fallback_id.to_string()
        } else {
            id
        }
    };
    let title = album
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = album
        .pointer("/created_by/display_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let language = album
        .pointer("/language/title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    let cover = album
        .pointer("/cover/url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let content = album
        .pointer("/content/title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let audiences = titles_list(album.get("audiences").unwrap_or(&Value::Null), "title");
    let genres = titles_list(album.get("genres").unwrap_or(&Value::Null), "title");
    let tags = titles_list(album.get("tags").unwrap_or(&Value::Null), "text");
    let created = album.get("created").unwrap_or(&Value::Null);
    let date = timestamp_to_iso(created);

    let mut album_obj = album.as_object().cloned().unwrap_or_default();
    album_obj.insert("id".into(), Value::String(id.clone()));
    album_obj.insert("title".into(), Value::String(title.clone()));
    album_obj.insert("cover".into(), Value::String(cover.clone()));
    album_obj.insert("content".into(), Value::String(content.clone()));
    album_obj.insert("language".into(), Value::String(language.clone()));
    album_obj.insert("created_by".into(), Value::String(user.clone()));
    album_obj.insert(
        "audiences".into(),
        Value::Array(audiences.iter().cloned().map(Value::String).collect()),
    );
    album_obj.insert(
        "genres".into(),
        Value::Array(genres.iter().cloned().map(Value::String).collect()),
    );
    album_obj.insert(
        "tags".into(),
        Value::Array(tags.iter().cloned().map(Value::String).collect()),
    );
    if !date.is_empty() {
        album_obj.insert("date".into(), Value::String(date.clone()));
    }

    let mut fields = BTreeMap::new();
    fields.insert("album_id".into(), id);
    fields.insert(
        "album".into(),
        Value::Object(album_obj).to_string(),
    );
    fields.insert("album_title".into(), title);
    fields.insert("user".into(), user.clone());
    fields.insert("created_by".into(), user);
    fields.insert(
        "album_url".into(),
        album
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    fields.insert(
        "album_description".into(),
        album
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    fields.insert(
        "album_labels".into(),
        album
            .get("labels")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    fields.insert(
        "album_slug".into(),
        album
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    fields.insert("album_cover".into(), cover);
    fields.insert("album_content".into(), content);
    fields.insert("album_language".into(), language);
    fields.insert("album_audiences".into(), audiences.join(", "));
    fields.insert("album_genres".into(), genres.join(", "));
    fields.insert("album_tags".into(), tags.join(", "));
    for (field, source) in [
        ("album_created", "created"),
        ("album_modified", "modified"),
        ("album_status", "status"),
        ("album_rating", "rating"),
        ("album_number_of_pictures", "number_of_pictures"),
        ("album_number_of_animated_pictures", "number_of_animated_pictures"),
        ("album_number_of_favorites", "number_of_favorites"),
        ("album_is_manga", "is_manga"),
        ("album_download_url", "download_url"),
    ] {
        if let Some(value) = album.get(source) {
            let rendered = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => flag.to_string(),
                _ => continue,
            };
            if !rendered.is_empty() {
                fields.insert(field.into(), rendered);
            }
        }
    }
    if !date.is_empty() {
        fields.insert("album_date".into(), date);
    }
    fields
}

fn picture_to_item(
    pic: &Value,
    album_fields: &BTreeMap<String, String>,
    num: usize,
    prefer_gif: bool,
) -> Option<MediaItem> {
    let id = {
        let id = json_id_string(pic.get("id").unwrap_or(&Value::Null));
        if id.is_empty() {
            num.to_string()
        } else {
            id
        }
    };
    let orig = pic
        .get("url_to_original")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let video = pic
        .get("url_to_video")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let thumb = pic
        .pointer("/thumbnails/0/url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());

    let media_url = if prefer_gif {
        orig.or(video).or(thumb)?
    } else {
        video.or(orig).or(thumb)?
    }
    .to_string();

    let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
    let title = pic
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut fields = album_fields.clone();
    fields.insert("category".into(), "luscious".into());
    fields.insert("id".into(), id);
    fields.insert("title".into(), title);
    fields.insert("num".into(), num.to_string());
    let file_stem = media_url
        .rsplit('/')
        .next()
        .unwrap_or("")
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or("");
    fields.insert("filename".into(), file_stem.to_string());
    fields.insert("extension".into(), ext);
    if let Some(value) = thumb {
        fields.insert("thumbnail".into(), value.to_string());
    }
    if let Some(value) = orig {
        fields.insert("url_to_original".into(), value.to_string());
    }
    if let Some(value) = video {
        fields.insert("url_to_video".into(), value.to_string());
    }
    fields.insert(
        "tags".into(),
        serde_json::json!(titles_list(pic.get("tags").unwrap_or(&Value::Null), "text"))
            .to_string(),
    );
    for (field, source) in [
        ("created", "created"),
        ("width", "width"),
        ("height", "height"),
        ("resolution", "resolution"),
        ("aspect_ratio", "aspect_ratio"),
        ("position", "position"),
        ("status", "status"),
        ("like_status", "like_status"),
        ("number_of_comments", "number_of_comments"),
        ("number_of_favorites", "number_of_favorites"),
        ("is_animated", "is_animated"),
        ("url", "url"),
    ] {
        if let Some(value) = pic.get(source) {
            let rendered = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => flag.to_string(),
                _ => continue,
            };
            if !rendered.is_empty() {
                fields.insert(field.into(), rendered);
            }
        }
    }
    let date = timestamp_to_iso(pic.get("created").unwrap_or(&Value::Null));
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(ROOT.to_string()),
    })
}

#[async_trait]
impl Extractor for LusciousExtractor {
    fn name(&self) -> &'static str {
        "Luscious"
    }

    fn category(&self) -> &'static str {
        "luscious"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported luscious URL"))?;
        let prefer_gif = ctx
            .config
            .extractor_value("luscious", "gif")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        match mode {
            Mode::Album { id } => {
                let meta_data =
                    graphql(ctx, "AlbumGet", QUERY_ALBUM_GET, json!({ "id": id })).await?;
                let album = meta_data
                    .pointer("/album/get")
                    .ok_or_else(|| anyhow!("luscious album {id}: missing response"))?;
                if album.get("errors").is_some() {
                    return Err(anyhow!("luscious album {id}: not found"));
                }
                let album_fields = album_metadata(album, &id);

                let mut items = Vec::new();
                let mut num = 1usize;
                for page in 1..=200 {
                    let vars = json!({
                        "input": {
                            "filters": [{ "name": "album_id", "value": id }],
                            "display": "position",
                            "page": page,
                        }
                    });
                    let res = graphql(ctx, "AlbumListOwnPictures", QUERY_ALBUM_PICTURES, vars).await?;
                    let Some(list) = res.pointer("/picture/list") else {
                        break;
                    };
                    let arr = list
                        .get("items")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for pic in &arr {
                        if let Some(item) =
                            picture_to_item(pic, &album_fields, num, prefer_gif)
                        {
                            items.push(item);
                            num += 1;
                        }
                    }
                    let has_next = list
                        .pointer("/info/has_next_page")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !has_next || arr.is_empty() {
                        break;
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Search {
                display,
                filters,
                start_page,
            } => {
                let mut queue = Vec::new();
                for page in start_page..(start_page + 100) {
                    let vars = json!({
                        "input": {
                            "display": display,
                            "filters": filters,
                            "page": page,
                        }
                    });
                    let res = graphql(ctx, "AlbumListWithPeek", QUERY_ALBUM_LIST, vars).await?;
                    let Some(list) = res.pointer("/album/list") else {
                        break;
                    };
                    let arr = list
                        .get("items")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for alb in &arr {
                        if let Some(rel) = alb.get("url").and_then(Value::as_str) {
                            queue.push(format!("{ROOT}{rel}"));
                        }
                    }
                    let has_next = list
                        .pointer("/info/has_next_page")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !has_next || arr.is_empty() {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{album[id]} {album[title]}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{album[id]}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{album[id]}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_picture_parsing() {
        for raw in [
            "https://luscious.net/albums/sample_12345/",
            "https://members.luscious.net/pictures/c/hentai_manga/album/sample_12345/",
            "https://luscious.net/albums/list/?tagged=elf",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let pic = json!({
            "id": "88",
            "title": "Page 1",
            "url_to_original": "https://cdn.luscious.net/88.gif",
            "url_to_video": "https://cdn.luscious.net/88.mp4",
        });
        let album = album_metadata(&json!({ "id": "12345", "title": "Sample" }), "12345");
        let vid = picture_to_item(&pic, &album, 1, false).unwrap();
        assert_eq!(vid.url, "https://cdn.luscious.net/88.mp4");
        assert_eq!(vid.fields.get("album_id").map(String::as_str), Some("12345"));
        let gif = picture_to_item(&pic, &album, 1, true).unwrap();
        assert_eq!(gif.url, "https://cdn.luscious.net/88.gif");
    }
}
