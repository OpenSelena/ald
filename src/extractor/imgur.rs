use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const DEFAULT_CLIENT_ID: &str = "546c25a59c58ad7";
const API_ROOT: &str = "https://api.imgur.com";
const SITE_ROOT: &str = "https://imgur.com";

enum Mode {
    Image { key: String },
    Album { key: String },
    Gallery { key: String },
    User { user: String, favorites: bool },
    FavoriteFolder { user: String, folder_id: String },
    UserMe { hidden: bool },
    Subreddit { sub: String },
    Tag { tag: String },
    Search { query: String },
}

pub struct ImgurExtractor;

fn is_host(url: &Url) -> bool {
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    matches!(
        host.as_str(),
        "imgur.com"
            | "www.imgur.com"
            | "m.imgur.com"
            | "i.imgur.com"
            | "imgur.io"
            | "www.imgur.io"
            | "m.imgur.io"
            | "i.imgur.io"
    )
}

fn extract_id_suffix(segment: &str) -> Option<String> {
    let base = segment.split('.').next().unwrap_or(segment);
    let candidate = base.rsplit('-').next().unwrap_or(base);
    let trimmed = if candidate.len() == 8 || candidate.len() == 6 {
        let last = candidate.as_bytes().last().copied()?;
        if matches!(last, b's' | b'b' | b't' | b'm' | b'l' | b'h') {
            &candidate[..candidate.len() - 1]
        } else {
            candidate
        }
    } else {
        candidate
    };
    if (trimmed.len() == 7 || trimmed.len() == 5)
        && trimmed.chars().all(|c| c.is_ascii_alphanumeric())
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if host.starts_with("i.") {
        if let [seg] = segments.as_slice() {
            return extract_id_suffix(seg).map(|key| Mode::Image { key });
        }
        return None;
    }
    match segments.as_slice() {
        ["a", slug, ..] => extract_id_suffix(slug).map(|key| Mode::Album { key }),
        ["gallery", slug] | ["t", _, slug] => {
            extract_id_suffix(slug).map(|key| Mode::Gallery { key })
        }
        ["t", tag] => Some(Mode::Tag {
            tag: (*tag).to_string(),
        }),
        ["r", sub] => Some(Mode::Subreddit {
            sub: (*sub).to_string(),
        }),
        ["r", sub, slug] => {
            let _ = sub;
            extract_id_suffix(slug).map(|key| Mode::Image { key })
        }
        ["user", "me"] | ["user", "me", "posts"] => Some(Mode::UserMe { hidden: false }),
        ["user", "me", "hidden"] | ["user", "me", "posts", "hidden"] => {
            Some(Mode::UserMe { hidden: true })
        }
        ["user", user] | ["user", user, "posts" | "submitted"] if *user != "me" => {
            Some(Mode::User {
                user: (*user).to_string(),
                favorites: false,
            })
        }
        ["user", user, "favorites"] => Some(Mode::User {
            user: (*user).to_string(),
            favorites: true,
        }),
        ["user", user, "favorites", "folder", folder_id, ..]
            if folder_id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::FavoriteFolder {
                user: (*user).to_string(),
                folder_id: (*folder_id).to_string(),
            })
        }
        ["search"] => url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, q)| Mode::Search {
                query: q.into_owned(),
            }),
        [slug] if !matches!(*slug, "gallery" | "search" | "upload" | "signin" | "register") => {
            extract_id_suffix(slug).map(|key| Mode::Image { key })
        }
        _ => None,
    }
}

fn client_id(ctx: &Ctx<'_>) -> String {
    ctx.config
        .extractor_value("imgur", "client-id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_CLIENT_ID)
        .to_string()
}

fn prepare_media_item(
    media: &Value,
    mp4: bool,
    album_id: &str,
    album_title: &str,
    num: usize,
    count: usize,
) -> Option<MediaItem> {
    let id = media.get("id").and_then(Value::as_str)?;
    let meta = media.get("metadata").unwrap_or(media);
    let mut ext = media
        .get("ext")
        .or_else(|| meta.get("ext"))
        .and_then(Value::as_str)
        .unwrap_or("jpg")
        .to_ascii_lowercase();
    if ext == "jpeg" {
        ext = "jpg".into();
    } else if mp4
        && ext == "gif"
        && meta.get("is_animated").and_then(Value::as_bool).unwrap_or(false)
    {
        ext = "mp4".into();
    }
    let url = format!("https://i.imgur.com/{id}.{ext}");
    let title = meta
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "imgur".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("title".into(), title);
    fields.insert("album_id".into(), album_id.to_string());
    fields.insert("album_title".into(), album_title.to_string());
    fields.insert(
        "album".into(),
        serde_json::json!({"id": album_id, "title": album_title}).to_string(),
    );
    if !album_id.is_empty() {
        fields.insert("_directory_format".into(), "{category}/{album[id]}{album[title]:? - //}".into());
        fields.insert("_filename_format".into(), "{category}_{album[id]}_{num:>03}_{id}.{extension}".into());
        fields.insert("_archive_format".into(), "{album[id]}_{id}".into());
    }
    fields.insert("num".into(), num.to_string());
    fields.insert("count".into(), count.to_string());
    fields.insert(
        "filename".into(),
        if album_id.is_empty() {
            id.to_string()
        } else {
            format!("{album_id}_{num:03}_{id}")
        },
    );
    fields.insert(
        "extension".into(),
        extension_from_url(&url).unwrap_or(ext),
    );
    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{SITE_ROOT}/")),
    })
}

async fn api_v3_paginate_queue(
    ctx: &Ctx<'_>,
    endpoint_prefix: &str,
    auth: &str,
    items_key: Option<&str>,
    query: Option<&str>,
) -> Result<Vec<String>> {
    let mut queue = Vec::new();
    for page in 0..50 {
        let mut url = Url::parse(&format!("{API_ROOT}{endpoint_prefix}/{page}"))?;
        if let Some(q) = query {
            url.query_pairs_mut().append_pair("q", q);
        }
        let resp = ctx
            .client
            .get_json(url.as_str(), &[("Authorization", auth)])
            .await?;
        let data = match items_key {
            Some(k) => resp.pointer(&format!("/data/{k}")),
            None => resp.get("data"),
        };
        let Some(arr) = data.and_then(Value::as_array) else {
            break;
        };
        if arr.is_empty() {
            break;
        }
        for entry in arr {
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            let is_album = entry
                .get("is_album")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let target = if is_album {
                format!("{SITE_ROOT}/a/{id}")
            } else {
                format!("{SITE_ROOT}/{id}")
            };
            if !queue.contains(&target) {
                queue.push(target);
            }
        }
    }
    Ok(queue)
}

async fn api_v2_paginate_queue(
    ctx: &Ctx<'_>,
    endpoint: &str,
    auth: &str,
    client_id_val: &str,
    start_page: usize,
    extra_pairs: &[(&str, &str)],
) -> Result<Vec<String>> {
    let mut queue = Vec::new();
    for offset in 0..50usize {
        let page = start_page + offset;
        let page_str = page.to_string();
        let mut url = Url::parse(&format!("{API_ROOT}{endpoint}"))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("client_id", client_id_val);
            pairs.append_pair("page", &page_str);
            for (k, v) in extra_pairs {
                pairs.append_pair(k, v);
            }
        }
        let resp = ctx
            .client
            .get_json(
                url.as_str(),
                &[("Authorization", auth), ("Origin", SITE_ROOT)],
            )
            .await?;
        let arr = resp
            .get("data")
            .and_then(Value::as_array)
            .or_else(|| resp.as_array())
            .cloned()
            .unwrap_or_default();
        if arr.is_empty() {
            break;
        }
        for entry in &arr {
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            let is_album = entry
                .get("is_album")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || entry.get("is_album").is_none()
                    && entry
                        .get("cover_id")
                        .or_else(|| entry.get("image_count"))
                        .is_some();
            let target = if is_album {
                format!("{SITE_ROOT}/a/{id}")
            } else {
                format!("{SITE_ROOT}/{id}")
            };
            if !queue.contains(&target) {
                queue.push(target);
            }
        }
    }
    Ok(queue)
}

#[async_trait]
impl Extractor for ImgurExtractor {
    fn name(&self) -> &'static str {
        "Imgur"
    }

    fn category(&self) -> &'static str {
        "imgur"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imgur URL"))?;
        let cid = client_id(ctx);
        let auth = format!("Client-ID {cid}");
        let mp4 = ctx
            .config
            .extractor_value("imgur", "mp4")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        match mode {
            Mode::Image { key } => {
                let api_url = format!("{API_ROOT}/post/v1/media/{key}?include=media,tags,account");
                let data = ctx
                    .client
                    .get_json(&api_url, &[("Authorization", &auth)])
                    .await?;
                let title = data
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let media = data
                    .get("media")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .unwrap_or(&data);
                let mut item = prepare_media_item(media, mp4, "", "", 1, 1)
                    .ok_or_else(|| anyhow!("imgur media {key}: missing item data"))?;
                if item.fields.get("title").is_some_and(String::is_empty) && !title.is_empty() {
                    item.fields.insert("title".into(), title);
                }
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::Album { key } => {
                let api_url = format!("{API_ROOT}/post/v1/albums/{key}?include=media,tags,account");
                let data = ctx
                    .client
                    .get_json(&api_url, &[("Authorization", &auth)])
                    .await?;
                let album_title = data
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let media_list = data
                    .get("media")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let count = media_list.len();
                let mut items = Vec::with_capacity(count);
                for (idx, media) in media_list.iter().enumerate() {
                    if let Some(item) =
                        prepare_media_item(media, mp4, &key, &album_title, idx + 1, count)
                    {
                        items.push(item);
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Gallery { key } => {
                let api_url = format!("{API_ROOT}/post/v1/posts/{key}");
                let data = ctx
                    .client
                    .get_json(&api_url, &[("Authorization", &auth)])
                    .await?;
                let is_album = data
                    .get("is_album")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let target = if is_album {
                    format!("{SITE_ROOT}/a/{key}")
                } else {
                    format!("{SITE_ROOT}/{key}")
                };
                Ok(Extraction {
                    items: Vec::new(),
                    queue: vec![target],
                })
            }
            Mode::User { user, favorites } => {
                let ep = if favorites {
                    format!("/3/account/{user}/gallery_favorites")
                } else {
                    format!("/3/account/{user}/submissions")
                };
                let queue = api_v3_paginate_queue(ctx, &ep, &auth, None, None).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::FavoriteFolder { user, folder_id } => {
                let queue = api_v2_paginate_queue(
                    ctx,
                    &format!("/3/account/{user}/folders/{folder_id}/favorites"),
                    &auth,
                    &cid,
                    0,
                    &[("sort", "newest")],
                )
                .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::UserMe { hidden } => {
                let ep = if hidden {
                    "/post/v1/accounts/me/hidden_albums"
                } else {
                    "/post/v1/accounts/me/all_posts"
                };
                let queue = api_v2_paginate_queue(
                    ctx,
                    ep,
                    &auth,
                    &cid,
                    1,
                    &[("include", "media,tags,account"), ("sort", "-created_at")],
                )
                .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Subreddit { sub } => {
                let queue =
                    api_v3_paginate_queue(ctx, &format!("/3/gallery/r/{sub}"), &auth, None, None)
                        .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Tag { tag } => {
                let queue = api_v3_paginate_queue(
                    ctx,
                    &format!("/3/gallery/t/{tag}"),
                    &auth,
                    Some("items"),
                    None,
                )
                .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { query } => {
                let queue =
                    api_v3_paginate_queue(ctx, "/3/gallery/search", &auth, None, Some(&query))
                        .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}{title:?_//}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_imgur_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://imgur.com/a/AbC1234").unwrap()),
            Some(Mode::Album { key }) if key == "AbC1234"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://imgur.com/gallery/cool-post-xYz9876").unwrap()),
            Some(Mode::Gallery { key }) if key == "xYz9876"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://i.imgur.com/abc1234.gifv").unwrap()),
            Some(Mode::Image { key }) if key == "abc1234"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://i.imgur.com/abc1234.png").unwrap()),
            Some(Mode::Image { key }) if key == "abc1234"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://imgur.com/user/alice/favorites/folder/9876/cool").unwrap()),
            Some(Mode::FavoriteFolder { user, folder_id }) if user == "alice" && folder_id == "9876"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://imgur.com/user/me/hidden").unwrap()),
            Some(Mode::UserMe { hidden: true })
        ));
    }

    #[test]
    fn prepares_animated_mp4_item() {
        let media = json!({
            "id": "xyz9999",
            "ext": "gif",
            "metadata": { "title": "Loop", "is_animated": true }
        });
        let item = prepare_media_item(&media, true, "alb1", "Demo", 1, 2).unwrap();
        assert_eq!(item.url, "https://i.imgur.com/xyz9999.mp4");
        assert_eq!(item.fields.get("filename").map(String::as_str), Some("alb1_001_xyz9999"));
    }
}
