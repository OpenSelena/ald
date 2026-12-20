use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tokio::sync::mpsc;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://scrolller.com";
const API_PUBLIC: &str = "https://api.scrolller.com/api/v2/graphql";
const API_ADMIN: &str = "https://api.scrolller.com/admin";

const QUERY_POST: &str = r###"query SubredditPostQuery(
    $url: String!
) {
    getPost(
        data: { url: $url }
    ) {
        __typename id url title subredditId subredditTitle subredditUrl
        redditPath isNsfw hasAudio fullLengthSource gfycatSource redgifsSource
        ownerAvatar username displayName favoriteCount isPaid tags
        commentsCount commentsRepliesCount isFavorite
        albumContent { mediaSources { url width height isOptimized } }
        mediaSources { url width height isOptimized }
        blurredMediaSources { url width height isOptimized }
    }
}
"###;

const QUERY_SUBREDDIT: &str = r###"query SubredditQuery(
    $url: String!
    $iterator: String
    $sortBy: GallerySortBy
    $filter: GalleryFilter
    $limit: Int!
) {
    getSubreddit(
        data: {
            url: $url,
            iterator: $iterator,
            filter: $filter,
            limit: $limit,
            sortBy: $sortBy
        }
    ) {
        __typename id url title secondaryTitle description createdAt isNsfw
        subscribers isComplete itemCount videoCount pictureCount albumCount
        isPaid username tags isFollowing
        banner { url width height isOptimized }
        children {
            iterator items {
                __typename id url title subredditId subredditTitle subredditUrl
                redditPath isNsfw hasAudio fullLengthSource gfycatSource
                redgifsSource ownerAvatar username displayName favoriteCount
                isPaid tags commentsCount commentsRepliesCount isFavorite
                albumContent { mediaSources { url width height isOptimized } }
                mediaSources { url width height isOptimized }
                blurredMediaSources { url width height isOptimized }
            }
        }
    }
}
"###;

const QUERY_SUBREDDIT_CHILDREN: &str = r###"query SubredditChildrenQuery(
    $subredditId: Int!
    $iterator: String
    $filter: GalleryFilter
    $sortBy: GallerySortBy
    $limit: Int!
    $isNsfw: Boolean
) {
    getSubredditChildren(
        data: {
            subredditId: $subredditId,
            iterator: $iterator,
            filter: $filter,
            sortBy: $sortBy,
            limit: $limit,
            isNsfw: $isNsfw
        },
    ) {
        iterator items {
            __typename id url title subredditId subredditTitle subredditUrl
            redditPath isNsfw hasAudio fullLengthSource gfycatSource
            redgifsSource ownerAvatar username displayName favoriteCount isPaid
            tags commentsCount commentsRepliesCount isFavorite
            albumContent { mediaSources { url width height isOptimized } }
            mediaSources { url width height isOptimized }
            blurredMediaSources { url width height isOptimized }
        }
    }
}
"###;

const QUERY_USER_POSTS: &str = r###"query UserPostsQuery(
    $username: String!
    $iterator: String
    $limit: Int!
    $filter: GalleryFilter
    $sortBy: GallerySortBy
    $isNsfw: Boolean
) {
    getUserPosts(
        data: {
            username: $username
            iterator: $iterator
            limit: $limit
            filter: $filter
            sortBy: $sortBy
            isNsfw: $isNsfw
        }
    ) {
        iterator items {
            __typename id url title posted_by reddit_posted_by subredditId
            subredditTitle subredditUrl subredditIsFollowing redditPath isNsfw
            hasAudio fullLengthSource gfycatSource redgifsSource ownerAvatar
            username displayName favoriteCount isPaid tags commentsCount
            commentsRepliesCount duration createdAt isFavorite
            albumContent { mediaSources { url width height isOptimized } }
            mediaSources { url width height isOptimized }
            blurredMediaSources { url width height isOptimized type }
        }
    }
}
"###;

const QUERY_LOGIN: &str = r###"query LoginQuery(
    $username: String!,
    $password: String!
) {
    login(
        username: $username,
        password: $password
    ) {
        username token expiresAt isAdmin status isPremium
    }
}
"###;

const QUERY_FOLLOWING: &str = r###"query GetFollowingSubreddits(
    $iterator: String,
    $limit: Int!,
    $filter: GalleryFilter,
    $isNsfw: Boolean,
    $sortBy: GallerySortBy
) {
    getFollowingSubreddits(
        data: {
            isNsfw: $isNsfw
            limit: $limit
            filter: $filter
            iterator: $iterator
            sortBy: $sortBy
        }
    ) {
        iterator items {
            __typename id url title secondaryTitle description createdAt isNsfw
            subscribers isComplete itemCount videoCount pictureCount albumCount
            isFollowing
        }
    }
}
"###;

enum Mode {
    Subreddit { path: String, filter: Option<String> },
    User { user: String },
    Following,
    Post { slug: String },
}

pub struct ScrolllerExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("scrolller.com") | Some("www.scrolller.com")
    )
}

fn parse_filter(url: &Url) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == "filter")
        .map(|(_, v)| v.to_ascii_uppercase().trim_end_matches('S').to_string())
        .filter(|s| !s.is_empty())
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
        ["r", sub, ..] if !sub.is_empty() => Some(Mode::Subreddit {
            path: format!("/r/{sub}"),
            filter: parse_filter(url),
        }),
        ["reddit-user", user, ..] if !user.is_empty() => Some(Mode::User {
            user: percent_decode_str(user).decode_utf8_lossy().into_owned(),
        }),
        ["following"] => Some(Mode::Following),
        [slug] if !slug.is_empty() => Some(Mode::Post {
            slug: (*slug).to_string(),
        }),
        _ => None,
    }
}

async fn graphql(
    ctx: &Ctx<'_>,
    _opname: &str,
    query: &str,
    variables: Value,
    token: Option<&str>,
    admin: bool,
) -> Result<Value> {
    let endpoint = if admin { API_ADMIN } else { API_PUBLIC };
    let content_type = if admin {
        "application/json"
    } else {
        "text/plain;charset=UTF-8"
    };
    let body = json!({
        "query": query,
        "variables": variables,
        "authorization": token,
    });
    let headers = [
        ("Content-Type", content_type),
        ("Origin", ROOT),
        ("Sec-Fetch-Dest", "empty"),
        ("Sec-Fetch-Mode", "cors"),
        ("Sec-Fetch-Site", "same-site"),
    ];
    let resp = ctx.client.post_json(endpoint, &body, &headers).await?;
    Ok(resp.get("data").cloned().unwrap_or(Value::Null))
}

async fn maybe_login(ctx: &Ctx<'_>) -> Result<Option<String>> {
    let Some(user) = ctx
        .config
        .extractor_value("scrolller", "username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let Some(pass) = ctx
        .config
        .extractor_value("scrolller", "password")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let data = graphql(
        ctx,
        "LoginQuery",
        QUERY_LOGIN,
        json!({ "username": user, "password": pass }),
        None,
        false,
    )
    .await?;
    Ok(data
        .pointer("/login/token")
        .and_then(Value::as_str)
        .map(str::to_string))
}

fn best_source(sources: &[Value]) -> Option<&Value> {
    sources.iter().max_by_key(|src| {
        let w = src.get("width").and_then(Value::as_u64).unwrap_or(0);
        let opt = src.get("isOptimized").and_then(Value::as_bool).unwrap_or(false);
        (w, !opt)
    })
}

fn scalar_field_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Array(items) => {
            let values: Vec<String> = items
                .iter()
                .filter_map(|item| match item {
                    Value::String(text) => Some(text.clone()),
                    Value::Number(number) => Some(number.to_string()),
                    Value::Bool(flag) => Some(flag.to_string()),
                    _ => None,
                })
                .collect();
            (!values.is_empty()).then(|| values.join(", "))
        }
        _ => None,
    }
}

fn post_to_items(post: &Value) -> Vec<MediaItem> {
    let id = post
        .get("id")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default();
    let title = post
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let subreddit = post
        .get("subredditTitle")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = post
        .get("username")
        .or_else(|| post.get("posted_by"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut chosen: Vec<(usize, &Value)> = Vec::new();
    if let Some(album) = post.get("albumContent").and_then(Value::as_array) {
        for (idx, media) in album.iter().enumerate() {
            if let Some(sources) = media.get("mediaSources").and_then(Value::as_array) {
                if let Some(best) = best_source(sources) {
                    chosen.push((idx + 1, best));
                }
            }
        }
    } else if let Some(sources) = post.get("mediaSources").and_then(Value::as_array) {
        if let Some(best) = best_source(sources) {
            chosen.push((0, best));
        }
    }

    let count = chosen.len();
    let mut items = Vec::with_capacity(count);
    for (num, src) in chosen {
        let Some(media_url) = src.get("url").and_then(Value::as_str) else {
            continue;
        };
        let ext = extension_from_url(media_url).unwrap_or_else(|| "jpg".to_string());
        let width = src
            .get("width")
            .and_then(Value::as_u64)
            .map(|w| w.to_string())
            .unwrap_or_default();
        let height = src
            .get("height")
            .and_then(Value::as_u64)
            .map(|h| h.to_string())
            .unwrap_or_default();
        let filename = if num == 0 {
            format!("scrolller_{id}")
        } else {
            format!("scrolller_{id}_{num:03}")
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "scrolller".into());
        fields.insert("id".into(), id.clone());
        fields.insert("title".into(), title.clone());
        if post.get("posted_by").is_some() {
            let posted_by = post
                .get("posted_by")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| post.get("username").and_then(Value::as_str))
                .unwrap_or("");
            fields.insert("posted_by".into(), posted_by.to_string());
            fields.insert(
                "_directory_format".into(),
                "{category}/User/{posted_by}".into(),
            );
        }
        fields.insert("subreddit".into(), subreddit.clone());
        fields.insert("subredditTitle".into(), subreddit.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("width".into(), width);
        fields.insert("height".into(), height);
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), ext);
        fields.insert(
            "isOptimized".into(),
            src.get("isOptimized")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                .to_string(),
        );
        for (key, value) in post.as_object().into_iter().flatten() {
            let field_name = key.as_str();
            if matches!(
                field_name,
                "albumContent" | "mediaSources" | "blurredMediaSources"
            ) {
                continue;
            }
            let Some(rendered) = scalar_field_string(value) else {
                continue;
            };
            if rendered.is_empty() || fields.contains_key(field_name) {
                continue;
            }
            if field_name == "username" {
                fields.entry("user".into()).or_insert_with(|| rendered.clone());
            }
            fields.insert(field_name.to_string(), rendered);
        }
        for (key, value) in src.as_object().into_iter().flatten() {
            if key == "url" || key == "width" || key == "height" || key == "isOptimized" {
                continue;
            }
            if let Some(rendered) = scalar_field_string(value) {
                fields.insert(key.clone(), rendered);
            }
        }
        items.push(MediaItem {
            url: media_url.to_string(),
            fields,
            referer: Some(ROOT.to_string()),
        });
    }
    items
}

fn find_items_container(data: &Value) -> Option<&Value> {
    if data.get("items").is_some() {
        return Some(data);
    }
    if let Some(obj) = data.as_object() {
        for v in obj.values() {
            if let Some(found) = find_items_container(v) {
                return Some(found);
            }
        }
    }
    None
}

async fn paginate_scrolller(
    ctx: &Ctx<'_>,
    opname: &str,
    query: &str,
    mut vars: Value,
    initial: Option<Value>,
    token: Option<&str>,
    tx: Option<&mpsc::UnboundedSender<MediaItem>>,
) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut cur_container = initial.filter(|c| {
        c.get("items")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
    });
    let mut last_iterator: Option<String> = None;

    for _ in 0..50 {
        let data_holder;
        let container = match cur_container.take() {
            Some(c) => {
                data_holder = c;
                &data_holder
            }
            None => {
                let resp = graphql(ctx, opname, query, vars.clone(), token, true).await?;
                data_holder = resp;
                find_items_container(&data_holder).unwrap_or(&data_holder)
            }
        };
        if let Some(arr) = container.get("items").and_then(Value::as_array) {
            if arr.is_empty() {
                break;
            }
            if let Some(sender) = tx {
                let mut closed = false;
                for post in arr {
                    for item in post_to_items(post) {
                        if sender.send(item).is_err() {
                            closed = true;
                            break;
                        }
                    }
                    if closed {
                        break;
                    }
                }
                if closed {
                    break;
                }
            } else {
                out.extend(arr.iter().cloned());
            }
        } else {
            break;
        }
        let iterator = container
            .get("iterator")
            .and_then(Value::as_str)
            .unwrap_or("");
        if iterator.is_empty() || last_iterator.as_deref() == Some(iterator) {
            break;
        }
        last_iterator = Some(iterator.to_string());
        if let Some(obj) = vars.as_object_mut() {
            obj.insert("iterator".into(), json!(iterator));
        }
    }
    Ok(out)
}

async fn extract_scrolller_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported scrolller URL"))?;
    let token = maybe_login(ctx).await?;
    let tok_ref = token.as_deref();

    match mode {
        Mode::Post { slug } => {
            let data = graphql(
                ctx,
                "SubredditPostQuery",
                QUERY_POST,
                json!({ "url": format!("/{slug}") }),
                tok_ref,
                true,
            )
            .await?;
            let post = data
                .get("getPost")
                .ok_or_else(|| anyhow!("scrolller post {slug}: not found"))?;
            let items = post_to_items(post);
            if let Some(sender) = tx {
                for item in items {
                    let _ = sender.send(item);
                }
                return Ok(Extraction::default());
            }
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Subreddit { path, filter } => {
            let sub_data = graphql(
                ctx,
                "SubredditQuery",
                QUERY_SUBREDDIT,
                json!({
                    "url": path,
                    "filter": filter,
                    "sortBy": "RANDOM",
                    "limit": 50,
                }),
                tok_ref,
                true,
            )
            .await?;
            let sub = sub_data
                .get("getSubreddit")
                .ok_or_else(|| anyhow!("scrolller subreddit {path}: not found"))?;
            let sid = sub.get("id").and_then(Value::as_u64).unwrap_or(0);
            let is_nsfw = sub.get("isNsfw").and_then(Value::as_bool).unwrap_or(false);
            let children = sub.get("children").cloned();
            let posts = paginate_scrolller(
                ctx,
                "SubredditChildrenQuery",
                QUERY_SUBREDDIT_CHILDREN,
                json!({
                    "subredditId": sid,
                    "iterator": Value::Null,
                    "filter": filter,
                    "sortBy": "RANDOM",
                    "limit": 50,
                    "isNsfw": is_nsfw,
                }),
                children,
                tok_ref,
                tx,
            )
            .await?;
            let items = posts.iter().flat_map(post_to_items).collect();
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::User { user } => {
            let mut vars = json!({
                "username": user,
                "iterator": Value::Null,
                "limit": 40,
                "filter": Value::Null,
                "sortBy": "RANDOM",
                "isNsfw": true,
            });
            let data = graphql(ctx, "UserPostsQuery", QUERY_USER_POSTS, vars.clone(), tok_ref, true).await?;
            let mut initial = data.get("getUserPosts").cloned();
            let empty = initial
                .as_ref()
                .and_then(|value| value.get("items"))
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty);
            if empty {
                initial = None;
                if let Some(obj) = vars.as_object_mut() {
                    obj.insert("isNsfw".into(), json!(false));
                }
            }
            let posts = paginate_scrolller(
                ctx,
                "UserPostsQuery",
                QUERY_USER_POSTS,
                vars,
                initial,
                tok_ref,
                tx,
            )
            .await?;
            let items = posts.iter().flat_map(post_to_items).collect();
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Following => {
            if tok_ref.is_none() {
                return Err(anyhow!("scrolller /following requires username & password"));
            }
            let subs = paginate_scrolller(
                ctx,
                "GetFollowingSubreddits",
                QUERY_FOLLOWING,
                json!({
                    "iterator": Value::Null,
                    "filter": Value::Null,
                    "limit": 10,
                    "isNsfw": false,
                    "sortBy": "RANDOM",
                }),
                None,
                tok_ref,
                None,
            )
            .await?;
            let queue = subs
                .iter()
                .filter_map(|s| s.get("url").and_then(Value::as_str))
                .map(|u| format!("{ROOT}{u}"))
                .collect();
            Ok(Extraction {
                items: Vec::new(),
                queue,
            })
        }
    }
}

#[async_trait]
impl Extractor for ScrolllerExtractor {
    fn name(&self) -> &'static str {
        "Scrolller"
    }

    fn category(&self) -> &'static str {
        "scrolller"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{subredditTitle}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}{num:?_//>03}{title:? //[:230]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_scrolller_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_scrolller_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_source_selection() {
        for raw in [
            "https://scrolller.com/r/ImaginaryLandscapes?filter=pictures",
            "https://scrolller.com/reddit-user/alice",
            "https://scrolller.com/following",
            "https://scrolller.com/mountain-vista-a1b2c3d4e5",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let post = json!({
            "id": 999,
            "title": "Vista",
            "subredditTitle": "Landscapes",
            "username": "alice",
            "mediaSources": [
                { "url": "https://cdn.scrolller.com/opt.jpg", "width": 1920, "height": 1080, "isOptimized": true },
                { "url": "https://cdn.scrolller.com/orig.jpg", "width": 1920, "height": 1080, "isOptimized": false }
            ]
        });
        let items = post_to_items(&post);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://cdn.scrolller.com/orig.jpg");
        assert_eq!(items[0].fields["subreddit"], "Landscapes");
        assert!(QUERY_SUBREDDIT_CHILDREN.contains("$isNsfw: Boolean"));
        assert!(QUERY_USER_POSTS.contains("$isNsfw: Boolean"));
        assert!(QUERY_FOLLOWING.contains("$isNsfw: Boolean"));
    }
}
