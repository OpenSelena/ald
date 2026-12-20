use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://500px.com";
const API_V1_PHOTOS: &str = "https://api.500px.com/v1/photos";
const API_GRAPHQL: &str = "https://api.500px.com/graphql";
const PAGE_SIZE: usize = 20;

const OTHER_PHOTOS_QUERY: &str = r###"query OtherPhotosQuery($username: String!, $pageSize: Int) {
  user: userByUsername(username: $username) {
    ...OtherPhotosPaginationContainer_user_RlXb8
    id
  }
}

fragment OtherPhotosPaginationContainer_user_RlXb8 on User {
  photos(first: $pageSize, privacy: PROFILE, sort: ID_DESC) {
    edges {
      node {
        id
        legacyId
        canonicalPath
        width
        height
        name
        isLikedByMe
        notSafeForWork
        photographer: uploader {
          id
          legacyId
          username
          displayName
          canonicalPath
          followedByUsers {
            isFollowedByMe
          }
        }
        images(sizes: [33, 35]) {
          size
          url
          jpegUrl
          webpUrl
          id
        }
        __typename
      }
      cursor
    }
    totalCount
    pageInfo {
      endCursor
      hasNextPage
    }
  }
}
"###;

const OTHER_PHOTOS_PAGE_QUERY: &str = r###"query OtherPhotosPaginationContainerQuery($username: String!, $pageSize: Int, $cursor: String) {
  userByUsername(username: $username) {
    ...OtherPhotosPaginationContainer_user_3e6UuE
    id
  }
}

fragment OtherPhotosPaginationContainer_user_3e6UuE on User {
  photos(first: $pageSize, after: $cursor, privacy: PROFILE, sort: ID_DESC) {
    edges {
      node {
        id
        legacyId
        canonicalPath
        width
        height
        name
        isLikedByMe
        notSafeForWork
        photographer: uploader {
          id
          legacyId
          username
          displayName
          canonicalPath
          followedByUsers {
            isFollowedByMe
          }
        }
        images(sizes: [33, 35]) {
          size
          url
          jpegUrl
          webpUrl
          id
        }
        __typename
      }
      cursor
    }
    totalCount
    pageInfo {
      endCursor
      hasNextPage
    }
  }
}
"###;

const PROFILE_RENDERER_QUERY: &str = r###"query ProfileRendererQuery($username: String!) {
  profile: userByUsername(username: $username) {
    id
    legacyId
    userType: type
    username
    firstName
    displayName
    registeredAt
    canonicalPath
    avatar {
      ...ProfileAvatar_avatar
      id
    }
    userProfile {
      firstname
      lastname
      state
      country
      city
      about
      id
    }
    socialMedia {
      website
      twitter
      instagram
      facebook
      id
    }
    coverPhotoUrl
    followedByUsers {
      totalCount
      isFollowedByMe
    }
    followingUsers {
      totalCount
    }
    membership {
      expiryDate
      membershipTier: tier
      photoUploadQuota
      refreshPhotoUploadQuotaAt
      paymentStatus
      id
    }
    profileTabs {
      tabs {
        name
        visible
      }
    }
    ...EditCover_cover
    photoStats {
      likeCount
      viewCount
    }
    photos(privacy: PROFILE) {
      totalCount
    }
    licensingPhotos(status: ACCEPTED) {
      totalCount
    }
    portfolio {
      id
      status
      userDisabled
    }
  }
}

fragment EditCover_cover on User {
  coverPhotoUrl
}

fragment ProfileAvatar_avatar on UserAvatar {
  images(sizes: [MEDIUM, LARGE]) {
    size
    url
    id
  }
}
"###;

const GALLERY_QUERY: &str = r###"query GalleriesDetailQueryRendererQuery($galleryOwnerLegacyId: ID!, $ownerLegacyId: String, $slug: String, $token: String, $pageSize: Int, $gallerySize: Int) {
  galleries(galleryOwnerLegacyId: $galleryOwnerLegacyId, first: $gallerySize) {
    edges {
      node {
        legacyId
        description
        name
        privacy
        canonicalPath
        notSafeForWork
        buttonName
        externalUrl
        cover {
          images(sizes: [35, 33]) {
            size
            webpUrl
            jpegUrl
            id
          }
          id
        }
        photos {
          totalCount
        }
        id
      }
    }
  }
  gallery: galleryByOwnerIdAndSlugOrToken(ownerLegacyId: $ownerLegacyId, slug: $slug, token: $token) {
    ...GalleriesDetailPaginationContainer_gallery_RlXb8
    id
  }
}

fragment GalleriesDetailPaginationContainer_gallery_RlXb8 on Gallery {
  id
  legacyId
  name
  privacy
  notSafeForWork
  ownPhotosOnly
  canonicalPath
  publicSlug
  lastPublishedAt
  photosAddedSinceLastPublished
  reportStatus
  creator {
    legacyId
    id
  }
  cover {
    images(sizes: [33, 32, 36, 2048]) {
      url
      size
      webpUrl
      id
    }
    id
  }
  description
  externalUrl
  buttonName
  photos(first: $pageSize) {
    totalCount
    edges {
      cursor
      node {
        id
        legacyId
        canonicalPath
        name
        description
        category
        uploadedAt
        location
        width
        height
        isLikedByMe
        photographer: uploader {
          id
          legacyId
          username
          displayName
          canonicalPath
          avatar {
            images(sizes: SMALL) {
              url
              id
            }
            id
          }
          followedByUsers {
            totalCount
            isFollowedByMe
          }
        }
        images(sizes: [33, 32]) {
          size
          url
          webpUrl
          id
        }
        __typename
      }
    }
    pageInfo {
      endCursor
      hasNextPage
    }
  }
}
"###;

const GALLERY_PAGE_QUERY: &str = r###"query GalleriesDetailPaginationContainerQuery($ownerLegacyId: String, $slug: String, $token: String, $pageSize: Int, $cursor: String) {
  galleryByOwnerIdAndSlugOrToken(ownerLegacyId: $ownerLegacyId, slug: $slug, token: $token) {
    ...GalleriesDetailPaginationContainer_gallery_3e6UuE
    id
  }
}

fragment GalleriesDetailPaginationContainer_gallery_3e6UuE on Gallery {
  id
  legacyId
  name
  privacy
  notSafeForWork
  ownPhotosOnly
  canonicalPath
  publicSlug
  lastPublishedAt
  photosAddedSinceLastPublished
  reportStatus
  creator {
    legacyId
    id
  }
  cover {
    images(sizes: [33, 32, 36, 2048]) {
      url
      size
      webpUrl
      id
    }
    id
  }
  description
  externalUrl
  buttonName
  photos(first: $pageSize, after: $cursor) {
    totalCount
    edges {
      cursor
      node {
        id
        legacyId
        canonicalPath
        name
        description
        category
        uploadedAt
        location
        width
        height
        isLikedByMe
        photographer: uploader {
          id
          legacyId
          username
          displayName
          canonicalPath
          avatar {
            images(sizes: SMALL) {
              url
              id
            }
            id
          }
          followedByUsers {
            totalCount
            isFollowedByMe
          }
        }
        images(sizes: [33, 32]) {
          size
          url
          webpUrl
          id
        }
        __typename
      }
    }
    pageInfo {
      endCursor
      hasNextPage
    }
  }
}
"###;

const LIKED_QUERY: &str = r###"query LikedPhotosQueryRendererQuery($pageSize: Int) {
  ...LikedPhotosPaginationContainer_query_RlXb8
}

fragment LikedPhotosPaginationContainer_query_RlXb8 on Query {
  likedPhotos(first: $pageSize) {
    edges {
      node {
        id
        legacyId
        canonicalPath
        name
        description
        category
        uploadedAt
        location
        width
        height
        isLikedByMe
        notSafeForWork
        tags
        photographer: uploader {
          id
          legacyId
          username
          displayName
          canonicalPath
          avatar {
            images {
              url
              id
            }
            id
          }
          followedByUsers {
            totalCount
            isFollowedByMe
          }
        }
        images(sizes: [33, 35]) {
          size
          url
          jpegUrl
          webpUrl
          id
        }
        __typename
      }
      cursor
    }
    pageInfo {
      endCursor
      hasNextPage
    }
  }
}
"###;

const LIKED_PAGE_QUERY: &str = r###"query LikedPhotosPaginationContainerQuery($cursor: String, $pageSize: Int) {
  ...LikedPhotosPaginationContainer_query_3e6UuE
}

fragment LikedPhotosPaginationContainer_query_3e6UuE on Query {
  likedPhotos(first: $pageSize, after: $cursor) {
    edges {
      node {
        id
        legacyId
        canonicalPath
        name
        description
        category
        uploadedAt
        location
        width
        height
        isLikedByMe
        notSafeForWork
        tags
        photographer: uploader {
          id
          legacyId
          username
          displayName
          canonicalPath
          avatar {
            images {
              url
              id
            }
            id
          }
          followedByUsers {
            totalCount
            isFollowedByMe
          }
        }
        images(sizes: [33, 35]) {
          size
          url
          jpegUrl
          webpUrl
          id
        }
        __typename
      }
      cursor
    }
    pageInfo {
      endCursor
      hasNextPage
    }
  }
}
"###;

enum Mode {
    Photo { id: String },
    Gallery { user: String, slug: String },
    Liked,
    User { user: String },
}

pub struct Px500Extractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("500px.com") | Some("www.500px.com") | Some("web.500px.com")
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
        ["photo", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Photo {
            id: (*id).to_string(),
        }),
        ["liked"] => Some(Mode::Liked),
        ["p", user, "galleries", slug, ..] => Some(Mode::Gallery {
            user: (*user).to_string(),
            slug: (*slug).to_string(),
        }),
        [user, "galleries", slug, ..]
            if !matches!(*user, "photo" | "p" | "liked" | "search" | "discover") =>
        {
            Some(Mode::Gallery {
                user: (*user).to_string(),
                slug: (*slug).to_string(),
            })
        }
        ["p", user] | ["p", user, "photos"] => Some(Mode::User {
            user: (*user).to_string(),
        }),
        [user]
            if !matches!(
                *user,
                "photo"
                    | "p"
                    | "search"
                    | "discover"
                    | "galleries"
                    | "liked"
                    | "login"
                    | "signup"
                    | "licensing"
                    | "quests"
                    | "groups"
                    | "following"
            ) =>
        {
            Some(Mode::User {
                user: (*user).to_string(),
            })
        }
        _ => None,
    }
}

fn api_headers(ctx: &Ctx<'_>) -> Vec<(&'static str, String)> {
    let mut headers = vec![("Origin", ROOT.to_string())];
    if let Some(csrf) = ctx
        .client
        .cookie_value(ROOT, "x-csrf-token")
        .or_else(|| ctx.client.cookie_value(ROOT, "csrf_token"))
    {
        headers.push(("x-csrf-token", csrf));
    }
    headers
}

fn json_id(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        (!s.is_empty()).then(|| s.to_string())
    } else {
        val.as_u64().map(|n| n.to_string())
    }
}

fn best_image_url(obj: &Value) -> Option<String> {
    if let Some(images) = obj.get("images").and_then(Value::as_array) {
        let mut candidates: Vec<(u64, String)> = images
            .iter()
            .filter_map(|img| {
                let size = img.get("size").and_then(Value::as_u64).unwrap_or(0);
                let url = img
                    .get("jpegUrl")
                    .or_else(|| img.get("url"))
                    .or_else(|| img.get("https_url"))
                    .or_else(|| img.get("webpUrl"))
                    .and_then(Value::as_str)?;
                (!url.is_empty()).then(|| (size, url.to_string()))
            })
            .collect();
        candidates.sort_by_key(|(size, _)| *size);
        if let Some((_, url)) = candidates.pop() {
            return Some(url);
        }
    }
    if let Some(arr) = obj.get("image_url").and_then(Value::as_array) {
        if let Some(url) = arr.iter().rev().find_map(Value::as_str) {
            if !url.is_empty() {
                return Some(url.to_string());
            }
        }
    }
    obj.get("image_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn build_photo_item(node: &Value, v1_photo: Option<&Value>, gallery_hint: &str) -> Option<MediaItem> {
    let url = v1_photo
        .and_then(best_image_url)
        .or_else(|| best_image_url(node))?;
    let primary = v1_photo.unwrap_or(node);
    let id = v1_photo
        .and_then(|p| p.get("id"))
        .and_then(json_id)
        .or_else(|| node.get("legacyId").and_then(json_id))
        .or_else(|| node.get("id").and_then(json_id))?;
    let title = primary
        .get("name")
        .or_else(|| node.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = v1_photo
        .and_then(|p| p.pointer("/user/username"))
        .or_else(|| node.pointer("/photographer/username"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let width = primary
        .get("width")
        .or_else(|| node.get("width"))
        .and_then(Value::as_u64)
        .map(|v| v.to_string())
        .unwrap_or_default();
    let height = primary
        .get("height")
        .or_else(|| node.get("height"))
        .and_then(Value::as_u64)
        .map(|v| v.to_string())
        .unwrap_or_default();
    let date = primary
        .get("created_at")
        .or_else(|| node.get("uploadedAt"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let ext = extension_from_url(&url).unwrap_or_else(|| "jpg".to_string());

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "500px".into());
    fields.insert("id".into(), id.clone());
    fields.insert("title".into(), title.clone());
    fields.insert("name".into(), title);
    fields.insert(
        "user".into(),
        serde_json::json!({ "username": user }).to_string(),
    );
    fields.insert("width".into(), width);
    fields.insert("height".into(), height);
    fields.insert("date".into(), date.clone());
    fields.insert("created_at".into(), date);
    fields.insert("extension".into(), ext.clone());
    fields.insert("image_format".into(), ext);
    if !gallery_hint.is_empty() {
        fields.insert(
            "gallery".into(),
            serde_json::json!({ "name": gallery_hint }).to_string(),
        );
        fields.insert(
            "_directory_format".into(),
            "{category}/{user[username]}/{gallery[name]}".into(),
        );
    }
    fields.insert("filename".into(), format!("500px_{id}"));
    for (field, value) in [
        ("description", primary.get("description")),
        ("category", primary.get("category")),
        ("camera", primary.pointer("/camera/name")),
        ("lens", primary.pointer("/lens/name")),
        ("aperture", primary.get("aperture")),
        ("shutter_speed", primary.get("shutter_speed")),
        ("iso", primary.get("iso")),
        ("focal_length", primary.get("focal_length")),
        ("rating", primary.get("rating")),
        ("location", primary.get("location")),
        ("latitude", primary.get("latitude")),
        ("longitude", primary.get("longitude")),
        ("username", v1_photo.and_then(|p| p.pointer("/user/username"))),
        ("user_id", v1_photo.and_then(|p| p.pointer("/user/id"))),
        ("legacy_id", node.get("legacyId")),
    ] {
        if let Some(value) = value {
            let rendered = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => flag.to_string(),
                _ => continue,
            };
            if !rendered.is_empty() && field != "category" {
                fields.insert(field.into(), rendered);
            } else if field == "category" && !rendered.is_empty() {
                fields.insert("photo_category".into(), rendered);
            }
        }
    }
    if let Some(tags) = primary.get("tags").and_then(Value::as_array) {
        let tags = tags
            .iter()
            .filter_map(|tag| tag.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        if !tags.is_empty() {
            fields.insert("tags".into(), tags);
        }
    }
    if let Some(likes) = primary
        .get("likes_count")
        .or_else(|| primary.get("likes"))
        .and_then(Value::as_u64)
    {
        fields.insert("likes".into(), likes.to_string());
    }
    if let Some(views) = primary.get("views").and_then(Value::as_u64) {
        fields.insert("views".into(), views.to_string());
    }
    if let Some(comments) = primary
        .get("comments_count")
        .or_else(|| primary.get("comments"))
        .and_then(Value::as_u64)
    {
        fields.insert("comments".into(), comments.to_string());
    }

    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{ROOT}/photo/{id}")),
    })
}

fn parse_v1_photos_map(resp: &Value) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    if let Some(obj) = resp.get("photos").and_then(Value::as_object) {
        for (k, v) in obj {
            map.insert(k.clone(), v.clone());
        }
    } else if let Some(arr) = resp.get("photos").and_then(Value::as_array) {
        for v in arr {
            if let Some(id) = v.get("id").and_then(json_id) {
                map.insert(id, v.clone());
            }
        }
    }
    map
}

async fn fetch_v1_photos(ctx: &Ctx<'_>, ids: &[String]) -> Result<BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    let hdr_owned = api_headers(ctx);
    let hdr_refs: Vec<(&str, &str)> = hdr_owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
    for chunk in ids.chunks(100) {
        if chunk.is_empty() {
            continue;
        }
        let joined = chunk.join(",");
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("expanded_user_info", "true")
            .append_pair("include_tags", "true")
            .append_pair("include_geo", "true")
            .append_pair("include_equipment_info", "true")
            .append_pair("vendor_photos", "true")
            .append_pair("include_licensing", "true")
            .append_pair("include_releases", "true")
            .append_pair("liked_by", "1")
            .append_pair("following_sample", "100")
            .append_pair("image_size", "4096")
            .append_pair("ids", &joined)
            .finish();
        let url = format!("{API_V1_PHOTOS}?{query}");
        let resp = ctx.client.get_json(&url, &hdr_refs).await?;
        out.extend(parse_v1_photos_map(&resp));
    }
    Ok(out)
}

async fn post_graphql(
    ctx: &Ctx<'_>,
    operation: &str,
    query: &str,
    variables: Value,
) -> Result<Value> {
    let hdr_owned = api_headers(ctx);
    let hdr_refs: Vec<(&str, &str)> = hdr_owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let body = json!({
        "operationName": operation,
        "variables": serde_json::to_string(&variables)?,
        "query": query,
    });
    let resp = ctx.client.post_json(API_GRAPHQL, &body, &hdr_refs).await?;
    Ok(resp.get("data").cloned().unwrap_or(Value::Null))
}

async fn collect_edges(
    ctx: &Ctx<'_>,
    edges: &[Value],
    gallery_hint: &str,
) -> Vec<MediaItem> {
    let mut legacy_ids = Vec::new();
    for edge in edges {
        if let Some(id) = edge
            .pointer("/node/legacyId")
            .and_then(json_id)
            .or_else(|| edge.pointer("/node/id").and_then(json_id))
        {
            legacy_ids.push(id);
        }
    }
    let v1_map = fetch_v1_photos(ctx, &legacy_ids).await.unwrap_or_default();
    let mut items = Vec::new();
    for edge in edges {
        let Some(node) = edge.get("node") else {
            continue;
        };
        let lid = node
            .get("legacyId")
            .and_then(json_id)
            .or_else(|| node.get("id").and_then(json_id));
        let v1_photo = lid.as_deref().and_then(|k| v1_map.get(k));
        if let Some(item) = build_photo_item(node, v1_photo, gallery_hint) {
            items.push(item);
        }
    }
    items
}

fn next_page_cursor(connection: &Value) -> Option<String> {
    let has_next = connection
        .pointer("/pageInfo/hasNextPage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cursor = connection
        .pointer("/pageInfo/endCursor")
        .and_then(Value::as_str)
        .unwrap_or("");
    (has_next && !cursor.is_empty()).then(|| cursor.to_string())
}

#[async_trait]
impl Extractor for Px500Extractor {
    fn name(&self) -> &'static str {
        "500px"
    }

    fn category(&self) -> &'static str {
        "500px"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[username]}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{name}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported 500px URL"))?;
        let mut items = Vec::new();

        match mode {
            Mode::Photo { id } => {
                let map = fetch_v1_photos(ctx, std::slice::from_ref(&id)).await?;
                let photo = map
                    .get(&id)
                    .or_else(|| map.values().next())
                    .ok_or_else(|| anyhow!("500px photo {id}: empty response"))?;
                if let Some(item) = build_photo_item(photo, Some(photo), "") {
                    items.push(item);
                }
            }
            Mode::User { user } => {
                let data = post_graphql(
                    ctx,
                    "OtherPhotosQuery",
                    OTHER_PHOTOS_QUERY,
                    json!({ "username": user, "pageSize": PAGE_SIZE }),
                )
                .await?;
                let Some(mut photos_conn) = data.pointer("/user/photos").cloned() else {
                    return Ok(Extraction::default());
                };
                for _ in 0..200 {
                    let edges = photos_conn
                        .get("edges")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if edges.is_empty() {
                        break;
                    }
                    items.extend(collect_edges(ctx, &edges, "").await);
                    let Some(cursor) = next_page_cursor(&photos_conn) else {
                        break;
                    };
                    let next_data = post_graphql(
                        ctx,
                        "OtherPhotosPaginationContainerQuery",
                        OTHER_PHOTOS_PAGE_QUERY,
                        json!({
                            "username": user,
                            "pageSize": PAGE_SIZE,
                            "cursor": cursor,
                        }),
                    )
                    .await?;
                    let Some(next_conn) = next_data.pointer("/userByUsername/photos").cloned()
                    else {
                        break;
                    };
                    photos_conn = next_conn;
                }
            }
            Mode::Gallery { user, slug } => {
                let prof = post_graphql(
                    ctx,
                    "ProfileRendererQuery",
                    PROFILE_RENDERER_QUERY,
                    json!({ "username": user }),
                )
                .await?;
                let owner_id = prof
                    .pointer("/profile/legacyId")
                    .and_then(json_id)
                    .ok_or_else(|| anyhow!("500px user {user}: missing legacyId"))?;
                let data = post_graphql(
                    ctx,
                    "GalleriesDetailQueryRendererQuery",
                    GALLERY_QUERY,
                    json!({
                        "galleryOwnerLegacyId": owner_id,
                        "ownerLegacyId": owner_id,
                        "slug": slug,
                        "token": Value::Null,
                        "pageSize": PAGE_SIZE,
                        "gallerySize": 20,
                    }),
                )
                .await?;
                let Some(mut photos_conn) = data.pointer("/gallery/photos").cloned() else {
                    return Ok(Extraction::default());
                };
                let gallery_name = data
                    .pointer("/gallery/name")
                    .and_then(Value::as_str)
                    .unwrap_or(&slug)
                    .to_string();
                for _ in 0..200 {
                    let edges = photos_conn
                        .get("edges")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if edges.is_empty() {
                        break;
                    }
                    items.extend(collect_edges(ctx, &edges, &gallery_name).await);
                    let Some(cursor) = next_page_cursor(&photos_conn) else {
                        break;
                    };
                    let next_data = post_graphql(
                        ctx,
                        "GalleriesDetailPaginationContainerQuery",
                        GALLERY_PAGE_QUERY,
                        json!({
                            "ownerLegacyId": owner_id,
                            "slug": slug,
                            "token": Value::Null,
                            "pageSize": PAGE_SIZE,
                            "cursor": cursor,
                        }),
                    )
                    .await?;
                    let Some(next_conn) = next_data
                        .pointer("/galleryByOwnerIdAndSlugOrToken/photos")
                        .cloned()
                    else {
                        break;
                    };
                    photos_conn = next_conn;
                }
            }
            Mode::Liked => {
                let data = post_graphql(
                    ctx,
                    "LikedPhotosQueryRendererQuery",
                    LIKED_QUERY,
                    json!({ "pageSize": PAGE_SIZE }),
                )
                .await?;
                let Some(mut photos_conn) = data.get("likedPhotos").cloned() else {
                    return Ok(Extraction::default());
                };
                for _ in 0..200 {
                    let edges = photos_conn
                        .get("edges")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if edges.is_empty() {
                        break;
                    }
                    items.extend(collect_edges(ctx, &edges, "liked").await);
                    let Some(cursor) = next_page_cursor(&photos_conn) else {
                        break;
                    };
                    let next_data = post_graphql(
                        ctx,
                        "LikedPhotosPaginationContainerQuery",
                        LIKED_PAGE_QUERY,
                        json!({
                            "cursor": cursor,
                            "pageSize": PAGE_SIZE,
                        }),
                    )
                    .await?;
                    let Some(next_conn) = next_data.get("likedPhotos").cloned() else {
                        break;
                    };
                    photos_conn = next_conn;
                }
            }
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        let cases = [
            "https://500px.com/photo/1050000001/sunset",
            "https://www.500px.com/p/alice",
            "https://web.500px.com/p/alice/galleries/landscapes",
            "https://500px.com/liked",
            "https://500px.com/alice",
        ];
        for raw in cases {
            let u = Url::parse(raw).unwrap();
            assert!(parse_mode(&u).is_some(), "expected match for {raw}");
        }
        assert!(parse_mode(&Url::parse("https://500px.com/discover").unwrap()).is_none());
    }

    #[test]
    fn parses_v1_and_graphql_fallback() {
        let v1_resp = json!({
            "photos": {
                "12345": {
                    "id": 12345,
                    "name": "Mountain Light",
                    "width": 4096,
                    "height": 2730,
                    "user": { "username": "alice" },
                    "images": [
                        { "size": 600, "url": "https://drscdn.500px.org/photo/12345/q%3D80_m%3D600/v2" },
                        { "size": 4096, "jpegUrl": "https://drscdn.500px.org/photo/12345/q%3D80_m%3D4096/v2.jpg" }
                    ]
                }
            }
        });
        let map = parse_v1_photos_map(&v1_resp);
        let v1 = map.get("12345").unwrap();
        let node = json!({
            "legacyId": "12345",
            "name": "Fallback",
            "images": [{ "size": 35, "url": "https://drscdn.500px.org/small.jpg" }]
        });
        let item = build_photo_item(&node, Some(v1), "landscapes").unwrap();
        assert_eq!(
            item.url,
            "https://drscdn.500px.org/photo/12345/q%3D80_m%3D4096/v2.jpg"
        );
        assert!(item.fields["user"].contains("\"alice\""));
        assert!(item.fields["gallery"].contains("\"landscapes\""));

        let fallback = build_photo_item(&node, None, "").unwrap();
        assert_eq!(fallback.url, "https://drscdn.500px.org/small.jpg");
    }
}
