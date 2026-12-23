use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use tokio::sync::mpsc;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://itaku.ee";
const API_ROOT: &str = "https://itaku.ee/api";

enum Mode {
    Image { id: String },
    Post { id: String },
    User { user: String },
    UserGallery { user: String, section: Option<String> },
    UserPosts { user: String, folder: Option<String> },
    UserStars { user: String, section: Option<String> },
    UserFollowing { user: String },
    UserFollowers { user: String },
    BookmarksImage { folder_id: String },
    Search { raw_query: String },
}

pub struct ItakuExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("itaku.ee") | Some("www.itaku.ee")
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
        ["images", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Image {
            id: (*id).to_string(),
        }),
        ["posts", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        ["home", "images"] => url
            .query()
            .filter(|q| !q.is_empty())
            .map(|q| Mode::Search {
                raw_query: q.to_string(),
            }),
        ["profile", user] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
        }),
        ["profile", user, "gallery"] => Some(Mode::UserGallery {
            user: (*user).to_string(),
            section: None,
        }),
        ["profile", user, "gallery", sec] if sec.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::UserGallery {
                user: (*user).to_string(),
                section: Some((*sec).to_string()),
            })
        }
        ["profile", user, "posts"] => Some(Mode::UserPosts {
            user: (*user).to_string(),
            folder: None,
        }),
        ["profile", user, "posts", folder] if folder.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::UserPosts {
                user: (*user).to_string(),
                folder: Some((*folder).to_string()),
            })
        }
        ["profile", user, "stars"] => Some(Mode::UserStars {
            user: (*user).to_string(),
            section: None,
        }),
        ["profile", user, "stars", sec] if sec.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::UserStars {
                user: (*user).to_string(),
                section: Some((*sec).to_string()),
            })
        }
        ["profile", user, "following"] => Some(Mode::UserFollowing {
            user: (*user).to_string(),
        }),
        ["profile", user, "followers"] => Some(Mode::UserFollowers {
            user: (*user).to_string(),
        }),
        ["profile", _user, "bookmarks", "image" | "user", fid]
            if fid.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::BookmarksImage {
                folder_id: (*fid).to_string(),
            })
        }
        _ => None,
    }
}

fn image_json_to_item(image: &Value, allow_videos: bool) -> Option<MediaItem> {
    let id = image
        .get("id")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })?;
    let video_url = image
        .pointer("/video/video")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let img_url = image
        .get("image")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let media_url = if allow_videos {
        video_url.or(img_url)?
    } else {
        img_url.or(video_url)?
    }
    .to_string();

    let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
    let title = image
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = image
        .get("owner_username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date = image
        .get("date_added")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tags = image
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "itaku".into());
    fields.insert("id".into(), id.clone());
    fields.insert("title".into(), title);
    fields.insert("owner_username".into(), user.clone());
    fields.insert("user".into(), user);
    fields.insert("tags".into(), tags);
    fields.insert("date".into(), date);
    fields.insert("filename".into(), format!("itaku_{id}"));
    fields.insert("extension".into(), ext);
    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}/images/{id}")),
    })
}

fn post_json_to_items(post: &Value) -> Vec<MediaItem> {
    let post_id = post
        .get("id")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default();
    let user = post
        .get("owner_username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let post_title = post
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let Some(images) = post.get("gallery_images").and_then(Value::as_array) else {
        return Vec::new();
    };
    let count = images.len();
    let mut items = Vec::with_capacity(count);
    for (idx, image) in images.iter().enumerate() {
        let Some(media_url) = image.get("image").and_then(Value::as_str) else {
            continue;
        };
        let fid = image
            .get("id")
            .and_then(|v| {
                v.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(str::to_string))
            })
            .unwrap_or_else(|| (idx + 1).to_string());
        let ext = extension_from_url(media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "itaku".into());
        fields.insert("id".into(), format!("{post_id}_{fid}"));
        fields.insert("post_id".into(), post_id.clone());
        fields.insert("title".into(), post_title.clone());
        fields.insert("owner_username".into(), user.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("num".into(), (idx + 1).to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("itaku_post_{post_id}_{fid}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url.to_string(),
            fields,
            referer: Some(format!("{ROOT}/posts/{post_id}")),
        });
    }
    items
}

async fn resolve_user_id(ctx: &Ctx<'_>, user: &str) -> Result<String> {
    if let Some(uid) = user.strip_prefix("id:") {
        return Ok(uid.to_string());
    }
    let enc = utf8_percent_encode(user, NON_ALPHANUMERIC).to_string();
    let prof = ctx
        .client
        .get_json(
            &format!("{API_ROOT}/user_profiles/{enc}/"),
            &[("Accept", "application/json")],
        )
        .await?;
    prof.get("owner")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .ok_or_else(|| anyhow!("itaku user {user}: missing owner id"))
}

async fn paginate_results(ctx: &Ctx<'_>, initial_url: String) -> Result<Vec<Value>> {
    let mut url = initial_url;
    let mut out = Vec::new();
    for _ in 0..100 {
        let resp = ctx
            .client
            .get_json(&url, &[("Accept", "application/json")])
            .await?;
        if let Some(arr) = resp.get("results").and_then(Value::as_array) {
            out.extend(arr.iter().cloned());
        }
        let Some(next) = resp
            .pointer("/links/next")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            break;
        };
        url = if next.starts_with("http") {
            next.to_string()
        } else {
            format!("{ROOT}{next}")
        };
    }
    Ok(out)
}

fn default_gallery_query(ordering: &str) -> String {
    format!(
        "maturity_rating=SFW&maturity_rating=Questionable&maturity_rating=NSFW&ordering={ordering}&page=1&page_size=30&visibility=PUBLIC&visibility=PROFILE_ONLY"
    )
}

fn build_search_api_url(raw_query: &str, ordering: &str) -> Result<String> {
    let parsed = Url::parse(&format!("{ROOT}/home/images?{raw_query}"))?;
    let mut api_url = format!(
        "{API_ROOT}/galleries/images/?{}",
        default_gallery_query(ordering)
    );
    for (k, v) in parsed.query_pairs() {
        if k == "tags" {
            if let Some(neg) = v.strip_prefix('-') {
                let enc = utf8_percent_encode(neg, NON_ALPHANUMERIC);
                api_url.push_str(&format!("&negative_tags={enc}"));
            } else if let Some(opt) = v.strip_prefix('~') {
                let enc = utf8_percent_encode(opt, NON_ALPHANUMERIC);
                api_url.push_str(&format!("&optional_tags={enc}"));
            } else if !v.is_empty() {
                let enc = utf8_percent_encode(&v, NON_ALPHANUMERIC);
                api_url.push_str(&format!("&required_tags={enc}"));
            }
        }
    }
    Ok(api_url)
}

#[async_trait]
impl Extractor for ItakuExtractor {
    fn name(&self) -> &'static str {
        "Itaku"
    }

    fn category(&self) -> &'static str {
        "itaku"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported itaku URL"))?;
        let allow_videos = ctx
            .config
            .extractor_value("itaku", "videos")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let ordering = match ctx
            .config
            .extractor_value("itaku", "order")
            .and_then(Value::as_str)
        {
            Some("a" | "asc" | "r" | "reverse") => "date_added",
            Some(o) if !matches!(o, "d" | "desc") && !o.is_empty() => o,
            _ => "-date_added",
        };

        match mode {
            Mode::Image { id } => {
                let img = ctx
                    .client
                    .get_json(
                        &format!("{API_ROOT}/galleries/images/{id}/"),
                        &[("Accept", "application/json")],
                    )
                    .await?;
                Ok(Extraction {
                    items: image_json_to_item(&img, allow_videos).into_iter().collect(),
                    queue: Vec::new(),
                })
            }
            Mode::Post { id } => {
                let post = ctx
                    .client
                    .get_json(
                        &format!("{API_ROOT}/posts/{id}/"),
                        &[("Accept", "application/json")],
                    )
                    .await?;
                Ok(Extraction {
                    items: post_json_to_items(&post),
                    queue: Vec::new(),
                })
            }
            Mode::User { user } => Ok(Extraction {
                items: Vec::new(),
                queue: vec![format!("{ROOT}/profile/{user}/gallery")],
            }),
            Mode::UserGallery { user, section } => {
                let uid = resolve_user_id(ctx, &user).await?;
                let mut api_url = format!(
                    "{API_ROOT}/galleries/images/?{}&owner={uid}",
                    default_gallery_query(ordering)
                );
                if let Some(sec) = section {
                    api_url.push_str("&sections=");
                    api_url.push_str(&sec);
                }
                let results = paginate_results(ctx, api_url).await?;
                let queue = results
                    .iter()
                    .filter_map(|r| r.get("id").and_then(Value::as_u64))
                    .map(|id| format!("{ROOT}/images/{id}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::UserStars { user, section } => {
                let uid = resolve_user_id(ctx, &user).await?;
                let mut api_url = format!(
                    "{API_ROOT}/galleries/images/user_starred_imgs/?{}&stars_of={uid}&ordering=-like_date",
                    default_gallery_query(ordering)
                );
                if let Some(sec) = section {
                    api_url.push_str("&sections=");
                    api_url.push_str(&sec);
                }
                let results = paginate_results(ctx, api_url).await?;
                let queue = results
                    .iter()
                    .filter_map(|r| r.get("id").and_then(Value::as_u64))
                    .map(|id| format!("{ROOT}/images/{id}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::BookmarksImage { folder_id } => {
                let api_url = format!(
                    "{API_ROOT}/galleries/images/?{}&bookmark_folder={folder_id}",
                    default_gallery_query(ordering)
                );
                let results = paginate_results(ctx, api_url).await?;
                let queue = results
                    .iter()
                    .filter_map(|r| r.get("id").and_then(Value::as_u64))
                    .map(|id| format!("{ROOT}/images/{id}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::UserPosts { user, folder } => {
                let uid = resolve_user_id(ctx, &user).await?;
                let mut api_url = format!(
                    "{API_ROOT}/posts/?maturity_rating=SFW&maturity_rating=Questionable&maturity_rating=NSFW&ordering={ordering}&page=1&page_size=30&owner={uid}"
                );
                if let Some(f) = folder {
                    api_url.push_str("&folders=");
                    api_url.push_str(&f);
                }
                let results = paginate_results(ctx, api_url).await?;
                let mut items = Vec::new();
                for post in &results {
                    items.extend(post_json_to_items(post));
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::UserFollowing { ref user } | Mode::UserFollowers { ref user } => {
                let uid = resolve_user_id(ctx, user).await?;
                let param = if matches!(mode, Mode::UserFollowing { .. }) {
                    "followed_by"
                } else {
                    "followers_of"
                };
                let api_url = format!(
                    "{API_ROOT}/user_profiles/?{param}={uid}&ordering={ordering}&page=1&page_size=50&sfw_only=false"
                );
                let results = paginate_results(ctx, api_url).await?;
                let queue = extract_user_profile_urls(&results);
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { raw_query } => {
                let api_url = build_search_api_url(&raw_query, ordering)?;
                let results = paginate_results(ctx, api_url).await?;
                let queue = results
                    .iter()
                    .filter_map(|r| r.get("id").and_then(Value::as_u64))
                    .map(|id| format!("{ROOT}/images/{id}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }


    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported itaku URL"))?;
        let allow_videos = ctx
            .config
            .extractor_value("itaku", "videos")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let ordering = match ctx
            .config
            .extractor_value("itaku", "order")
            .and_then(Value::as_str)
        {
            Some("a" | "asc" | "r" | "reverse") => "date_added",
            Some(o) if !matches!(o, "d" | "desc") && !o.is_empty() => o,
            _ => "-date_added",
        };
        match mode {
            Mode::UserGallery { user, section } => {
                let uid = resolve_user_id(ctx, &user).await?;
                let mut api_url = format!(
                    "{API_ROOT}/galleries/images/?{}&owner={uid}",
                    default_gallery_query(ordering)
                );
                if let Some(sec) = section {
                    api_url.push_str("&sections=");
                    api_url.push_str(&sec);
                }
                stream_images(ctx, api_url, allow_videos, &tx).await?;
                Ok(Vec::new())
            }
            Mode::UserStars { user, section } => {
                let uid = resolve_user_id(ctx, &user).await?;
                let mut api_url = format!(
                    "{API_ROOT}/galleries/images/user_starred_imgs/?{}&stars_of={uid}&ordering=-like_date",
                    default_gallery_query(ordering)
                );
                if let Some(sec) = section {
                    api_url.push_str("&sections=");
                    api_url.push_str(&sec);
                }
                stream_images(ctx, api_url, allow_videos, &tx).await?;
                Ok(Vec::new())
            }
            Mode::BookmarksImage { folder_id } => {
                let api_url = format!(
                    "{API_ROOT}/galleries/images/?{}&bookmark_folder={folder_id}",
                    default_gallery_query(ordering)
                );
                stream_images(ctx, api_url, allow_videos, &tx).await?;
                Ok(Vec::new())
            }
            Mode::UserPosts { user, folder } => {
                let uid = resolve_user_id(ctx, &user).await?;
                let mut api_url = format!(
                    "{API_ROOT}/posts/?maturity_rating=SFW&maturity_rating=Questionable&maturity_rating=NSFW&ordering={ordering}&page=1&page_size=30&owner={uid}"
                );
                if let Some(f) = folder {
                    api_url.push_str("&folders=");
                    api_url.push_str(&f);
                }
                stream_posts(ctx, api_url, &tx).await?;
                Ok(Vec::new())
            }
            Mode::Search { raw_query } => {
                let api_url = build_search_api_url(&raw_query, ordering)?;
                stream_images(ctx, api_url, allow_videos, &tx).await?;
                Ok(Vec::new())
            }
            _ => {
                let out = self.extract(ctx, url).await?;
                for item in out.items {
                    if tx.send(item).is_err() {
                        break;
                    }
                }
                Ok(out.queue)
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{owner_username}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}{title:? //}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

fn extract_user_profile_urls(results: &[Value]) -> Vec<String> {
    let mut queue = Vec::new();
    for user in results {
        let username = user
            .get("owner_username")
            .or_else(|| user.get("username"))
            .and_then(Value::as_str);
        if let Some(u) = username.filter(|s| !s.is_empty()) {
            let abs = format!("{ROOT}/profile/{u}");
            if !queue.contains(&abs) {
                queue.push(abs);
            }
        }
    }
    queue
}

async fn stream_images(
    ctx: &Ctx<'_>,
    initial_url: String,
    allow_videos: bool,
    tx: &mpsc::UnboundedSender<MediaItem>,
) -> Result<()> {
    let mut url = initial_url;
    for _ in 0..100 {
        let resp = ctx
            .client
            .get_json(&url, &[("Accept", "application/json")])
            .await?;
        if let Some(arr) = resp.get("results").and_then(Value::as_array) {
            for r in arr {
                if let Some(id) = r.get("id").and_then(Value::as_u64) {
                    let img = ctx
                        .client
                        .get_json(
                            &format!("{API_ROOT}/galleries/images/{id}/"),
                            &[("Accept", "application/json")],
                        )
                        .await?;
                    if let Some(item) = image_json_to_item(&img, allow_videos) {
                        if tx.send(item).is_err() {
                            return Ok(());
                        }
                    }
                }
            }
        }
        let Some(next) = resp
            .pointer("/links/next")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            break;
        };
        url = if next.starts_with("http") {
            next.to_string()
        } else {
            format!("{ROOT}{next}")
        };
    }
    Ok(())
}

async fn stream_posts(
    ctx: &Ctx<'_>,
    initial_url: String,
    tx: &mpsc::UnboundedSender<MediaItem>,
) -> Result<()> {
    let mut url = initial_url;
    for _ in 0..100 {
        let resp = ctx
            .client
            .get_json(&url, &[("Accept", "application/json")])
            .await?;
        if let Some(arr) = resp.get("results").and_then(Value::as_array) {
            for post in arr {
                for item in post_json_to_items(post) {
                    if tx.send(item).is_err() {
                        return Ok(());
                    }
                }
            }
        }
        let Some(next) = resp
            .pointer("/links/next")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            break;
        };
        url = if next.starts_with("http") {
            next.to_string()
        } else {
            format!("{ROOT}{next}")
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_and_api_parsing() {
        for raw in [
            "https://itaku.ee/images/12345",
            "https://itaku.ee/posts/67890",
            "https://itaku.ee/profile/alice",
            "https://itaku.ee/profile/alice/gallery",
            "https://itaku.ee/profile/alice/posts/99",
            "https://itaku.ee/profile/alice/stars",
            "https://itaku.ee/profile/alice/following",
            "https://itaku.ee/profile/alice/followers",
            "https://itaku.ee/home/images?tags=dragon",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let img = json!({
            "id": 12345,
            "title": "Blue Dragon",
            "owner_username": "alice",
            "date_added": "2024-02-01T00:00:00Z",
            "tags": [{ "name": "dragon" }, { "name": "art" }],
            "image": "https://itaku.ee/api/media/gallery_imgs/drag.png",
            "video": { "video": "https://itaku.ee/api/media/gallery_vids/drag.mp4" }
        });
        let vid_item = image_json_to_item(&img, true).unwrap();
        assert_eq!(vid_item.url, "https://itaku.ee/api/media/gallery_vids/drag.mp4");
        let img_item = image_json_to_item(&img, false).unwrap();
        assert_eq!(img_item.url, "https://itaku.ee/api/media/gallery_imgs/drag.png");
        assert_eq!(img_item.fields["tags"], "dragon art");
        let profs = vec![json!({"owner_username": "bob"}), json!({"username": "carol"})];
        assert_eq!(
            extract_user_profile_urls(&profs),
            vec![
                "https://itaku.ee/profile/bob",
                "https://itaku.ee/profile/carol",
            ]
        );
    }
}
