use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, range_cap, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://500px.com";
const API_GRAPHQL: &str = "https://api-neo.500px.com/graphql";
const PAGE_SIZE: usize = 20;

const PHOTO_QUERY: &str = r###"query getPhotoById($id: ID!) {
  getPhotoById(id: $id) {
    id
    uploader {
      id
      avatar
      displayName
      isBlockedByMe
      username
      isFollowedByMe
      isFollowingMe
      membership {
        membership
        __typename
      }
      location
      city
      country
      state
      address
      __typename
    }
    title
    downloadable
    description
    uploadedAt
    uploadedLocation
    urls {
      size_600
      size_1024
      size_2048
      size_4k
      __typename
    }
    width
    height
    dominantColorLight
    dominantColorDark
    location
    locationText
    takenAt
    camera
    lens
    aperture
    focalLength
    shutterSpeed
    iso
    category
    techniques
    isNsfw
    isLikedByMe
    viewerHasReposted
    pulseScore
    viewCount
    likeCount
    favorCount
    commentCount
    hasComment
    shareCount
    repostCount
    geminiDetail {
      category
      style
      technique
      title
      keyword
      __typename
    }
    honors {
      __typename
      ... on PhotoHonorSelected {
        type
        __typename
      }
      ... on PhotoHonorAmbassadorsPick {
        ambassador {
          id
          avatar
          __typename
        }
        __typename
      }
      ... on PhotoHonorPxGallery {
        gallery {
          id
          name
          __typename
        }
        __typename
      }
    }
    needLoginToView
    aiArtAnalysis
    taggedAigc
    userDeclaredAigc
    isPrivate
    isInReview
    publicAiCritiqueReport {
      taskId
      status
      __typename
    }
    __typename
  }
}"###;

const VIDEO_QUERY: &str = r###"query getVideoById($id: ID!) {
  getVideoById(id: $id) {
    id
    title
    description
    coverUrl
    videoUrl
    durationMs
    height
    uploadedAt
    commentCount
    favorCount
    isLikedByMe
    likeCount
    shareCount
    viewCount
    width
    locationText
    taggedAigc
    userDeclaredAigc
    isNsfw
    isInReview
    isPrivate
    isDeleted
    aiTrainingOptIn
    city
    country
    downloadable
    latitude
    location
    longitude
    poi
    privacy
    state
    honors {
      ...PhotoHonorFields
      __typename
    }
    uploader {
      id
      avatar
      displayName
      username
      isBlockedByMe
      isFollowedByMe
      isFollowingMe
      membership {
        membership
        __typename
      }
      location
      city
      country
      state
      address
      __typename
    }
    __typename
  }
}

fragment PhotoHonorFields on PhotoHonor {
  __typename
  ... on PhotoHonorSelected {
    type
    __typename
  }
  ... on PhotoHonorAmbassadorsPick {
    ambassador {
      id
      avatar
      __typename
    }
    __typename
  }
  ... on PhotoHonorPxGallery {
    gallery {
      id
      name
      __typename
    }
    __typename
  }
}"###;

const USER_QUERY: &str = r###"query getUserProfile($username: String!) {
  getUser(username: $username) {
    ...ProfileUserFields
    __typename
  }
}

fragment ProfileUserFields on User {
  id
  username
  displayName
  avatar
  cover
  about
  location
  level
  sex
  followeesCount
  followersCount
  likeCount
  publicResourceCount
  publicGalleryCount
  userStats {
    numQuestEntered
    __typename
  }
  isFollowedByMe
  isFollowingMe
  isBlockedByMe
  userType
  membership {
    membership
    __typename
  }
  contacts {
    id
    type
    contact
    visible
    __typename
  }
  coverPhotos(first: 4) {
    id
    urls {
      size_600
      size_1024
      size_2048
      size_4k
      __typename
    }
    __typename
  }
  profileTabs(isMobile: false) {
    id
    tab
    visible
    __typename
  }
  __typename
}"###;

const PAGE_RESOURCES_QUERY: &str = r###"query pageResources($userId: ID!, $first: Int!, $after: String, $resourceTypes: [ResourceType!], $sort: ResourceSortOption = CREATED_AT_DESC, $excludeNsfw: Boolean) {
  pageResources(
    userId: $userId
    first: $first
    after: $after
    resourceTypes: $resourceTypes
    sort: $sort
    excludeNsfw: $excludeNsfw
  ) {
    totalCount
    edges {
      cursor
      node {
        __typename
        ...PageProfileResourcesPhotoFragment
        ...PageProfileResourcesPhotoGroupFragment
        ...PageProfileResourcesVideoFragment
      }
      __typename
    }
    pageInfo {
      hasNextPage
      endCursor
      __typename
    }
    __typename
  }
}

fragment PhotoHonorFields on PhotoHonor {
  __typename
  ... on PhotoHonorSelected {
    type
    __typename
  }
  ... on PhotoHonorAmbassadorsPick {
    ambassador {
      id
      avatar
      __typename
    }
    __typename
  }
  ... on PhotoHonorPxGallery {
    gallery {
      id
      name
      __typename
    }
    __typename
  }
}

fragment PageProfileResourcesPhotoFragment on Photo {
  id
  isDeleted
  isInReview
  isPrivate
  taggedAigc
  userDeclaredAigc
  questInfo {
    rewardQuestName
    __typename
  }
  honors {
    ...PhotoHonorFields
    __typename
  }
  title
  description
  downloadable
  takenAt
  uploadedAt
  licensing {
    status
    __typename
  }
  urls {
    size_600
    size_1024
    size_2048
    size_4k
    __typename
  }
  uploader {
    id
    username
    avatar
    displayName
    isBlockedByMe
    isFollowedByMe
    isFollowingMe
    __typename
  }
  isNsfw
  isLikedByMe
  viewerHasReposted
  width
  height
  dominantColorLight
  dominantColorDark
  hasComment
  __typename
}

fragment PageProfileResourcesPhotoGroupFragment on PhotoGroup {
  id
  isDeleted
  isInReview
  isPrivate
  honors {
    ...PhotoHonorFields
    __typename
  }
  title
  description
  numCount
  publicItemCount
  isLikedByMe
  isNsfw
  viewerHasReposted
  uploader {
    id
    username
    displayName
    avatar
    isFollowedByMe
    isFollowingMe
    isBlockedByMe
    __typename
  }
  coverPhotos(first: 5) {
    id
    urls {
      size_600
      size_1024
      size_2048
      size_4k
      __typename
    }
    __typename
  }
  __typename
}

fragment PageProfileResourcesVideoFragment on Video {
  id
  isDeleted
  isInReview
  isPrivate
  isProcessing
  taggedAigc
  userDeclaredAigc
  questInfo {
    rewardQuestName
    __typename
  }
  honors {
    ...PhotoHonorFields
    __typename
  }
  title
  coverUrl
  videoUrl
  width
  height
  isNsfw
  isLikedByMe
  uploader {
    id
    username
    avatar
    displayName
    isBlockedByMe
    isFollowedByMe
    isFollowingMe
    __typename
  }
  __typename
}"###;

const GALLERY_BY_ID_QUERY: &str = r###"query GetGalleryById($id: ID!) {
  getGalleryById(id: $id) {
    buttonName
    id
    name
    description
    externalUrl
    isPrivate
    isNsfw
    isDeleted
    isLikedByMe
    viewerHasReposted
    itemCount
    updatedAt
    likeCount
    viewCount
    commentCount
    hasComment
    shareCount
    repostCount
    pulseScore
    photographers(first: 4) {
      totalCount
      edges {
        node {
          id
          avatar
          username
          __typename
        }
        __typename
      }
      __typename
    }
    kind
    creator {
      id
      avatar
      displayName
      username
      location
      isBlockedByMe
      isFollowedByMe
      isFollowingMe
      membership {
        membership
        __typename
      }
      __typename
    }
    background {
      id
      width
      height
      urls {
        size_600
        size_1024
        size_2048
        size_4k
        __typename
      }
      __typename
    }
    coverPhotos(first: 1) {
      id
      urls {
        size_600
        size_1024
        size_2048
        size_4k
        __typename
      }
      __typename
    }
    honors {
      __typename
      ... on PhotoHonorSelected {
        type
        __typename
      }
      ... on PhotoHonorAmbassadorsPick {
        ambassador {
          id
          avatar
          __typename
        }
        __typename
      }
      ... on PhotoHonorPxGallery {
        gallery {
          id
          name
          __typename
        }
        __typename
      }
    }
    __typename
  }
}"###;

const GALLERY_ITEMS_QUERY: &str = r###"query PageGalleryItems($galleryId: ID!, $first: Int!, $after: String, $excludeNsfw: Boolean) {
  pageGalleryItems(
    galleryId: $galleryId
    first: $first
    after: $after
    excludeNsfw: $excludeNsfw
  ) {
    edges {
      cursor
      node {
        ... on Photo {
          __typename
          id
          isDeleted
          questInfo {
            rewardQuestName
            __typename
          }
          honors {
            ...PhotoHonorFields
            __typename
          }
          title
          licensing {
            status
            __typename
          }
          isPrivate
          isInReview
          isLikedByMe
          isNsfw
          viewerHasReposted
          likeCount
          viewCount
          width
          height
          takenAt
          uploadedAt
          uploader {
            id
            username
            avatar
            displayName
            isBlockedByMe
            isFollowedByMe
            isFollowingMe
            membership {
              membership
              __typename
            }
            __typename
          }
          urls {
            size_600
            size_1024
            size_2048
            size_4k
            __typename
          }
        }
        ... on PhotoGroup {
          __typename
          id
          isDeleted
          honors {
            ...PhotoHonorFields
            __typename
          }
          title
          description
          numCount
          publicItemCount
          isPrivate
          isInReview
          isLikedByMe
          isNsfw
          viewerHasReposted
          likeCount
          viewCount
          uploader {
            id
            username
            avatar
            displayName
            isBlockedByMe
            isFollowedByMe
            isFollowingMe
            membership {
              membership
              __typename
            }
            __typename
          }
          coverPhotos(first: 4) {
            id
            width
            height
            urls {
              size_600
              size_1024
              size_2048
              size_4k
              __typename
            }
            __typename
          }
        }
        ... on Video {
          __typename
          id
          isDeleted
          isInReview
          isPrivate
          questInfo {
            rewardQuestName
            __typename
          }
          honors {
            ...PhotoHonorFields
            __typename
          }
          title
          coverUrl
          videoUrl
          width
          height
          isNsfw
          isLikedByMe
          uploader {
            id
            username
            avatar
            displayName
            isBlockedByMe
            isFollowedByMe
            isFollowingMe
            membership {
              membership
              __typename
            }
            __typename
          }
        }
        __typename
      }
      __typename
    }
    pageInfo {
      endCursor
      hasNextPage
      hasPreviousPage
      __typename
    }
    __typename
  }
}

fragment PhotoHonorFields on PhotoHonor {
  __typename
  ... on PhotoHonorSelected {
    type
    __typename
  }
  ... on PhotoHonorAmbassadorsPick {
    ambassador {
      id
      avatar
      __typename
    }
    __typename
  }
  ... on PhotoHonorPxGallery {
    gallery {
      id
      name
      __typename
    }
    __typename
  }
}"###;

const GROUP_QUERY: &str = r###"query getPhotoGroupById($id: ID!) {
  getPhotoGroupById(id: $id) {
    id
    uploader {
      id
      avatar
      displayName
      isBlockedByMe
      username
      isFollowedByMe
      isFollowingMe
      membership {
        membership
        __typename
      }
      location
      city
      country
      state
      address
      __typename
    }
    title
    description
    createdAt
    cover {
      urls {
        size_600
        size_1024
        size_2048
        size_4k
        __typename
      }
      __typename
    }
    isLikedByMe
    viewerHasReposted
    viewCount
    likeCount
    favorCount
    commentCount
    shareCount
    isPrivate
    isInReview
    honors {
      ...PhotoHonorFields
      __typename
    }
    __typename
  }
}

fragment PhotoHonorFields on PhotoHonor {
  __typename
  ... on PhotoHonorSelected {
    type
    __typename
  }
  ... on PhotoHonorAmbassadorsPick {
    ambassador {
      id
      avatar
      __typename
    }
    __typename
  }
  ... on PhotoHonorPxGallery {
    gallery {
      id
      name
      __typename
    }
    __typename
  }
}"###;

const GROUP_PHOTOS_QUERY: &str = r###"query getPhotosByGroupId($groupId: ID!, $excludeNsfw: Boolean) {
  getPhotosByGroupId(groupId: $groupId, excludeNsfw: $excludeNsfw) {
    id
    title
    width
    height
    takenAt
    uploadedAt
    taggedAigc
    userDeclaredAigc
    urls {
      size_600
      size_1024
      size_2048
      size_4k
      __typename
    }
    isNsfw
    __typename
  }
}"###;

enum Mode {
    Photo { kind: &'static str, id: String },
    User { user: String },
    Gallery { id: String },
    Group { id: String },
    /// `https://500px.com/liked` served by the retired v1 API. Kept so the
    /// URL still routes to this extractor; the API answers 302 for everyone
    /// now, so the result is empty unless a session cookie is supplied.
    Liked,
    /// `/{user}/galleries/{slug}` and `/p/{user}/galleries/{slug}`, also
    /// retired with the v1 API. Routed here for gallery-dl parity.
    LegacyGallery { user: String, slug: String },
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
        [kind @ ("photo" | "video"), id, ..] if !id.is_empty() => Some(Mode::Photo {
            kind: if *kind == "photo" { "photo" } else { "video" },
            id: (*id).to_string(),
        }),
        ["gallery", id, ..] if !id.is_empty() => Some(Mode::Gallery {
            id: (*id).to_string(),
        }),
        ["photo-group", id, ..] if !id.is_empty() => Some(Mode::Group {
            id: (*id).to_string(),
        }),
        ["liked", ..] => Some(Mode::Liked),
        ["p", user, "galleries", slug, ..] if !slug.is_empty() => Some(Mode::LegacyGallery {
            user: (*user).to_string(),
            slug: (*slug).to_string(),
        }),
        [user, "galleries", slug, ..] if !is_reserved(user) && !slug.is_empty() => {
            Some(Mode::LegacyGallery {
                user: (*user).to_string(),
                slug: (*slug).to_string(),
            })
        }
        ["p", user] => Some(Mode::User {
            user: (*user).to_string(),
        }),
        [user] if !is_reserved(user) => Some(Mode::User {
            user: (*user).to_string(),
        }),
        _ => None,
    }
}

fn is_reserved(segment: &str) -> bool {
    matches!(
        segment,
        "photo"
            | "video"
            | "p"
            | "search"
            | "discover"
            | "galleries"
            | "gallery"
            | "photo-group"
            | "liked"
            | "login"
            | "signup"
            | "licensing"
            | "quests"
            | "groups"
            | "following"
            | "about"
            | "blog"
            | "marketplace"
    )
}

async fn graphql(
    ctx: &Ctx<'_>,
    operation: &str,
    query: &str,
    variables: Value,
) -> Result<Value> {
    let body = json!({
        "operationName": operation,
        "variables": variables,
        "extensions": { "clientLibrary": { "name": "@apollo/client", "version": "4.1.6" } },
        "query": query,
    });
    let headers = [
        ("Accept", "application/graphql-response+json, application/json;q=0.9"),
        ("Origin", ROOT),
        ("Referer", ROOT),
    ];
    let resp = ctx.client.post_json(API_GRAPHQL, &body, &headers).await?;
    if let Some(errors) = resp.get("errors").and_then(Value::as_array) {
        if let Some(message) = errors
            .iter()
            .find_map(|error| error.get("message").and_then(Value::as_str))
        {
            return Err(anyhow!("500px {operation}: {message}"));
        }
    }
    resp.get("data")
        .cloned()
        .ok_or_else(|| anyhow!("500px {operation}: missing data"))
}

fn data_field<'a>(data: &'a Value, key: &str) -> &'a Value {
    data.get(key).unwrap_or(&Value::Null)
}

fn str_at(value: &Value, pointer: &str) -> String {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn page_info(connection: &Value) -> (bool, String) {
    let has_next = connection
        .pointer("/pageInfo/hasNextPage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cursor = str_at(connection, "/pageInfo/endCursor");
    (has_next, cursor)
}

fn edges(connection: &Value) -> Vec<Value> {
    connection
        .get("edges")
        .and_then(Value::as_array)
        .map(|edges| {
            edges
                .iter()
                .filter_map(|edge| edge.get("node").cloned())
                .collect()
        })
        .unwrap_or_default()
}

/// Best available rendition, mirroring gallery-dl's `size_4k` preference.
fn media_url(node: &Value) -> Option<String> {
    if let Some(url) = node
        .get("videoUrl")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
    {
        return Some(url.to_string());
    }
    for size in ["size_4k", "size_2048", "size_1024", "size_600"] {
        if let Some(url) = node
            .pointer(&format!("/urls/{size}"))
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
        {
            return Some(url.to_string());
        }
    }
    node.get("coverUrl")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_string)
}

fn id_num(url: &str) -> String {
    let mut parts = url.split('/').rev();
    parts.next();
    parts.next().unwrap_or("").to_string()
}

fn user_json(node: &Value) -> String {
    let uploader = node.get("uploader").cloned().unwrap_or(Value::Null);
    json!({
        "id": str_at(&uploader, "/id"),
        "username": str_at(&uploader, "/username"),
        "display_name": str_at(&uploader, "/displayName"),
    })
    .to_string()
}

fn base_fields(category_name: &str, node: &Value, url: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let id = str_at(node, "/id");
    fields.insert("category".into(), category_name.to_string());
    fields.insert("id".into(), id.clone());
    fields.insert("id_num".into(), id_num(url));
    fields.insert("url".into(), url.to_string());
    fields.insert("user".into(), user_json(node));
    fields.insert(
        "type".into(),
        node.get("__typename")
            .and_then(Value::as_str)
            .unwrap_or("Photo")
            .to_ascii_lowercase(),
    );
    let title = str_at(node, "/title");
    fields.insert("title".into(), title.clone());
    fields.insert("name".into(), title.clone());
    fields.insert("filename".into(), if id.is_empty() { title } else { id });
    if let Some(ext) = extension_from_url(url) {
        fields.insert("extension".into(), ext);
    }
    for (field, pointer) in [
        ("description", "/description"),
        ("width", "/width"),
        ("height", "/height"),
        ("uploaded_at", "/uploadedAt"),
        ("taken_at", "/takenAt"),
        ("camera", "/camera"),
        ("lens", "/lens"),
        ("aperture", "/aperture"),
        ("focal_length", "/focalLength"),
        ("shutter_speed", "/shutterSpeed"),
        ("iso", "/iso"),
        ("location", "/location"),
        ("category_id", "/category"),
        ("downloadable", "/downloadable"),
    ] {
        let rendered = match node.pointer(pointer) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            Some(Value::Bool(flag)) => flag.to_string(),
            _ => String::new(),
        };
        if !rendered.is_empty() {
            fields.insert(field.into(), rendered);
        }
    }
    let date = str_at(node, "/uploadedAt");
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    if let Some(tags) = node.get("tags").and_then(Value::as_array) {
        let joined = tags
            .iter()
            .filter_map(|tag| tag.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        if !joined.is_empty() {
            fields.insert("tags".into(), joined);
        }
    }
    fields
}

fn photo_item(node: &Value, url: &str, extra: &BTreeMap<String, String>) -> MediaItem {
    let mut fields = base_fields("500px", node, url);
    for (key, value) in extra {
        fields.insert(key.clone(), value.clone());
    }
    let kind = if node.get("__typename").and_then(Value::as_str) == Some("Video") {
        "video"
    } else {
        "photo"
    };
    MediaItem {
        url: url.to_string(),
        referer: Some(format!("{ROOT}/{kind}/{}", str_at(node, "/id"))),
        fields,
    }
}

fn group_extra(group: &Value) -> BTreeMap<String, String> {
    let mut extra = BTreeMap::new();
    extra.insert(
        "group".into(),
        json!({
            "id": str_at(group, "/id"),
            "title": str_at(group, "/title"),
        })
        .to_string(),
    );
    extra.insert(
        "_directory_format".into(),
        "{category}/{user[username]}/{group[title]} ({group[id]})".into(),
    );
    extra
}

async fn group_items(
    ctx: &Ctx<'_>,
    group: &Value,
    cap: Option<usize>,
) -> Result<Vec<MediaItem>> {
    let group_id = str_at(group, "/id");
    if group_id.is_empty() {
        return Ok(Vec::new());
    }
    let data = graphql(
        ctx,
        "getPhotosByGroupId",
        GROUP_PHOTOS_QUERY,
        json!({ "groupId": group_id, "excludeNsfw": false }),
    )
    .await?;
    let photos = data_field(&data, "getPhotosByGroupId")
        .as_array()
        .cloned()
        .unwrap_or_default();
    let total = photos.len();
    let mut extra = group_extra(group);
    extra.insert("count".into(), total.to_string());
    let mut items = Vec::new();
    for (index, photo) in photos.iter().enumerate() {
        if cap.is_some_and(|cap| items.len() >= cap) {
            break;
        }
        let Some(url) = media_url(photo) else {
            continue;
        };
        let mut item = photo_item(photo, &url, &extra);
        item.fields.insert("num".into(), (index + 1).to_string());
        items.push(item);
    }
    Ok(items)
}

/// Append one listing node (photo, video or photo group) to `items`.
async fn append_node(
    ctx: &Ctx<'_>,
    node: &Value,
    cap: Option<usize>,
    items: &mut Vec<MediaItem>,
) -> Result<()> {
    if node.get("__typename").and_then(Value::as_str) == Some("PhotoGroup") {
        let mut group_items = group_items(ctx, node, cap.map(|cap| cap.saturating_sub(items.len()))).await?;
        let uploader = node.get("uploader").cloned().unwrap_or(Value::Null);
        let uploader_user = user_json(&json!({ "uploader": uploader }));
        for item in &mut group_items {
            item.fields.insert("user".into(), uploader_user.clone());
        }
        items.extend(group_items);
        return Ok(());
    }
    let Some(url) = media_url(node) else {
        return Ok(());
    };
    let mut extra = BTreeMap::new();
    extra.insert("count".into(), "1".into());
    extra.insert("num".into(), "0".into());
    items.push(photo_item(node, &url, &extra));
    Ok(())
}

async fn paginate_posts(
    ctx: &Ctx<'_>,
    operation: &str,
    query: &str,
    mut variables: Value,
    connection_key: &str,
    items: &mut Vec<MediaItem>,
) -> Result<()> {
    let cap = range_cap(ctx);
    let mut page = 0usize;
    loop {
        let data = graphql(ctx, operation, query, variables.clone()).await?;
        let connection = data_field(&data, connection_key).clone();
        let nodes = edges(&connection);
        if nodes.is_empty() {
            break;
        }
        for node in nodes {
            append_node(ctx, &node, cap, items).await?;
            if cap.is_some_and(|cap| items.len() >= cap) {
                break;
            }
        }
        if cap.is_some_and(|cap| items.len() >= cap) {
            break;
        }
        let (has_next, cursor) = page_info(&connection);
        if !has_next || cursor.is_empty() {
            break;
        }
        page += 1;
        if page > 500 {
            break;
        }
        if let Some(map) = variables.as_object_mut() {
            map.insert("after".into(), Value::String(cursor));
        }
    }
    Ok(())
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
            Mode::Photo { kind, id } => {
                let (operation, query) = if kind == "video" {
                    ("getVideoById", VIDEO_QUERY)
                } else {
                    ("getPhotoById", PHOTO_QUERY)
                };
                let data = graphql(ctx, operation, query, json!({ "id": id })).await?;
                let node = data_field(&data, operation);
                let Some(media) = media_url(node) else {
                    return Ok(Extraction::default());
                };
                let mut extra = BTreeMap::new();
                extra.insert("count".into(), "1".into());
                extra.insert("num".into(), "0".into());
                extra.insert(
                    "user".into(),
                    json!({
                        "id": str_at(node, "/uploader/id"),
                        "username": str_at(node, "/uploader/username"),
                        "display_name": str_at(node, "/uploader/displayName"),
                    })
                    .to_string(),
                );
                items.push(photo_item(node, &media, &extra));
            }
            Mode::User { user } => {
                let profile = graphql(
                    ctx,
                    "getUserProfile",
                    USER_QUERY,
                    json!({ "username": user }),
                )
                .await?;
                let user_id = str_at(data_field(&profile, "getUser"), "/id");
                if user_id.is_empty() {
                    return Ok(Extraction::default());
                }
                let variables = json!({
                    "userId": user_id,
                    "first": PAGE_SIZE,
                    "after": Value::Null,
                    "resourceTypes": ["PHOTO", "PHOTO_GROUP", "VIDEO"],
                    "sort": "CREATED_AT_DESC",
                    "excludeNsfw": false,
                });
                paginate_posts(
                    ctx,
                    "pageResources",
                    PAGE_RESOURCES_QUERY,
                    variables,
                    "pageResources",
                    &mut items,
                )
                .await?;
            }
            Mode::Gallery { id } => {
                let data = graphql(
                    ctx,
                    "GetGalleryById",
                    GALLERY_BY_ID_QUERY,
                    json!({ "id": id }),
                )
                .await?;
                let gallery = data_field(&data, "getGalleryById").clone();
                let gallery_id = str_at(&gallery, "/id");
                if gallery_id.is_empty() {
                    return Ok(Extraction::default());
                }
                let gallery_meta = json!({
                    "id": gallery_id,
                    "name": str_at(&gallery, "/name"),
                })
                .to_string();
                let creator = gallery.get("creator").cloned().unwrap_or(Value::Null);
                let variables = json!({
                    "galleryId": gallery_id,
                    "first": PAGE_SIZE,
                    "after": Value::Null,
                    "excludeNsfw": false,
                });
                let before = items.len();
                paginate_posts(
                    ctx,
                    "PageGalleryItems",
                    GALLERY_ITEMS_QUERY,
                    variables,
                    "pageGalleryItems",
                    &mut items,
                )
                .await?;
                for item in items.iter_mut().skip(before) {
                    item.fields.insert("gallery".into(), gallery_meta.clone());
                    item.fields.insert(
                        "user".into(),
                        json!({
                            "id": str_at(&creator, "/id"),
                            "username": str_at(&creator, "/username"),
                            "display_name": str_at(&creator, "/displayName"),
                        })
                        .to_string(),
                    );
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/{user[username]}/Galleries/{gallery[name]} ({gallery[id]})"
                            .into(),
                    );
                }
            }
            Mode::Liked | Mode::LegacyGallery { .. } => {
                // The v1 API these routes relied on is gone (302 with no
                // body), so there is nothing to enumerate. gallery-dl
                // 1.32.23 dropped the routes entirely.
            }
            Mode::Group { id } => {
                let data = graphql(
                    ctx,
                    "getPhotoGroupById",
                    GROUP_QUERY,
                    json!({ "id": id }),
                )
                .await?;
                let group = data_field(&data, "getPhotoGroupById").clone();
                if str_at(&group, "/id").is_empty() {
                    return Ok(Extraction::default());
                }
                items = group_items(ctx, &group, range_cap(ctx)).await?;
                let uploader_user = user_json(&group);
                for item in &mut items {
                    item.fields.insert("user".into(), uploader_user.clone());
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
            "https://500px.com/video/abc123/title",
            "https://500px.com/gallery/xyz",
            "https://500px.com/photo-group/abc",
            "https://www.500px.com/p/alice",
            "https://500px.com/alice",
            "https://500px.com/liked",
            "https://500px.com/fashvamp/galleries/lera",
            "https://500px.com/p/fashvamp/galleries/lera",
        ];
        for raw in cases {
            let url = Url::parse(raw).unwrap();
            assert!(parse_mode(&url).is_some(), "expected match for {raw}");
        }
        for raw in [
            "https://500px.com/discover",
            "https://500px.com/photo",
            "https://example.com/alice",
        ] {
            let url = Url::parse(raw).unwrap();
            assert!(parse_mode(&url).is_none(), "expected no match for {raw}");
        }
    }

    #[test]
    fn builds_photo_items_from_api_nodes() {
        let node = json!({
            "__typename": "Photo",
            "id": "SDjsz9u8wrn",
            "title": "Marlena",
            "uploadedAt": "2025-05-14T16:37:24.000+00:00",
            "width": 4000,
            "height": 6000,
            "urls": {"size_600": "https://cdn/600.jpg", "size_4k": "https://cdn/1112871690/0.jpg"},
            "uploader": {"id": "YB9lC9vLfM", "username": "fashvamp", "displayName": "Alice"}
        });
        let url = media_url(&node).unwrap();
        assert_eq!(url, "https://cdn/1112871690/0.jpg");
        assert_eq!(id_num(&url), "1112871690");
        let mut extra = BTreeMap::new();
        extra.insert("num".to_string(), "0".to_string());
        let item = photo_item(&node, &url, &extra);
        assert_eq!(item.fields["id"], "SDjsz9u8wrn");
        assert_eq!(item.fields["width"], "4000");
        assert!(item.fields["user"].contains("\"fashvamp\""));
    }
}
