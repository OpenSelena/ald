use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://members.luscious.net";

const QUERY_ALBUM_GET: &str = r#"query AlbumGet($id: ID!) {
    album {
        get(id: $id) {
            ... on Album {
                id
                title
                created
                url
                language { title }
                created_by { display_name }
            }
            ... on MutationError {
                errors { code message }
            }
        }
    }
}"#;

const QUERY_ALBUM_PICTURES: &str = r#"query AlbumListOwnPictures($input: PictureListInput!) {
    picture {
        list(input: $input) {
            info {
                page
                has_next_page
                total_pages
            }
            items {
                id
                title
                created
                url_to_original
                url_to_video
                is_animated
                thumbnails { url }
            }
        }
    }
}"#;

const QUERY_ALBUM_LIST: &str = r#"query AlbumListWithPeek($input: AlbumListInput!) {
    album {
        list(input: $input) {
            info {
                page
                has_next_page
                total_pages
            }
            items {
                id
                title
                url
            }
        }
    }
}"#;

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

fn picture_to_item(
    pic: &Value,
    album_id: &str,
    album_title: &str,
    user: &str,
    num: usize,
    prefer_gif: bool,
) -> Option<MediaItem> {
    let id = pic
        .get("id")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| num.to_string());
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

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "luscious".into());
    fields.insert("id".into(), id);
    fields.insert("album_id".into(), album_id.to_string());
    fields.insert("album".into(), album_title.to_string());
    fields.insert("user".into(), user.to_string());
    fields.insert("title".into(), title);
    fields.insert("num".into(), num.to_string());
    fields.insert("filename".into(), format!("luscious_{album_id}_{num:03}"));
    fields.insert("extension".into(), ext);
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
                let album_title = album
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let user = album
                    .pointer("/created_by/display_name")
                    .and_then(Value::as_str)
                    .unwrap_or("");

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
                            picture_to_item(pic, &id, album_title, user, num, prefer_gif)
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
        let vid = picture_to_item(&pic, "12345", "Sample", "alice", 1, false).unwrap();
        assert_eq!(vid.url, "https://cdn.luscious.net/88.mp4");
        let gif = picture_to_item(&pic, "12345", "Sample", "alice", 1, true).unwrap();
        assert_eq!(gif.url, "https://cdn.luscious.net/88.gif");
    }
}
