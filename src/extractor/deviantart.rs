use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::form_urlencoded::{parse as parse_query, Serializer};
use url::Url;

use crate::extractor::oauth::{DEVIANTART_DEFAULT_CLIENT_ID, DEVIANTART_DEFAULT_CLIENT_SECRET};
use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};
use crate::oauth::{basic_auth_header, oauth2_refresh_bearer, resolve_token_value};

const ROOT: &str = "https://www.deviantart.com";
const DEFAULT_AVATAR: &str = "https://a.deviantart.net/avatars/default.gif";

fn stem_from_url(url: &str, fallback: &str) -> String {
    let candidate = url
        .split('?')
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem)
        .unwrap_or("");
    if candidate.is_empty() || candidate.len() > 120 || candidate.starts_with("eyJ") {
        if !fallback.is_empty() {
            fallback.chars().take(120).collect()
        } else {
            "deviation".to_string()
        }
    } else {
        candidate.to_string()
    }
}

enum Mode {
    Gallery {
        user: String,
    },
    Folder {
        user: String,
        folder_id: String,
        folder_name: String,
    },
    Favorite {
        user: String,
    },
    Collection {
        user: String,
        collection_id: String,
        collection_name: String,
    },
    Journal {
        user: String,
    },
    Status {
        user: String,
    },
    Scraps {
        user: String,
    },
    GallerySearch {
        user: String,
        query: String,
    },
    Tag {
        tag: String,
    },
    Search {
        query: String,
    },
    Watch,
    WatchPosts,
    Avatar {
        user: String,
    },
    Background {
        user: String,
    },
    Following {
        user: String,
    },
    Deviation {
        user: String,
        slug: String,
    },
    Stash {
        id: String,
        legacy: bool,
    },
}

pub struct DeviantartExtractor;

fn is_host(url: &Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    host == "deviantart.com"
        || host.ends_with(".deviantart.com")
        || host == "fxdeviantart.com"
        || host.ends_with(".fxdeviantart.com")
        || host == "sta.sh"
        || host == "fav.me"
}

fn has_query_key(query_raw: &str, key: &str) -> bool {
    parse_query(query_raw.as_bytes()).any(|(k, v)| k == key && !v.is_empty())
}

fn query_value(query_raw: &str, key: &str) -> Option<String> {
    parse_query(query_raw.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn parse_user_subpath(
    user: String,
    sub: &[&str],
    query_raw: &str,
    fragment: &str,
    allow_bare_slug: bool,
) -> Option<Mode> {
    match sub {
        [] => Some(Mode::Gallery { user }),
        ["avatar"] => Some(Mode::Avatar { user }),
        ["banner"] | ["background"] => Some(Mode::Background { user }),
        ["watching"] => Some(Mode::Following { user }),
        ["about"] if fragment == "watching" => Some(Mode::Following { user }),
        ["gallery"] => {
            if has_query_key(query_raw, "q") {
                Some(Mode::GallerySearch {
                    user,
                    query: query_raw.to_string(),
                })
            } else if query_value(query_raw, "catpath").as_deref() == Some("scraps") {
                Some(Mode::Scraps { user })
            } else {
                Some(Mode::Gallery { user })
            }
        }
        ["gallery", "scraps", ..] => Some(Mode::Scraps { user }),
        ["gallery", "all"] | ["gallery", "recommended-for-you"] => Some(Mode::Gallery { user }),
        ["gallery", folder_id, folder_name, ..] => Some(Mode::Folder {
            user,
            folder_id: (*folder_id).to_string(),
            folder_name: (*folder_name).to_string(),
        }),
        ["gallery", ..] => Some(Mode::Gallery { user }),
        ["favourites"] | ["favourites", "all"] => Some(Mode::Favorite { user }),
        ["favourites", col_id, col_name, ..] => Some(Mode::Collection {
            user,
            collection_id: (*col_id).to_string(),
            collection_name: (*col_name).to_string(),
        }),
        ["posts"] | ["posts", "journals"] | ["journal"] => Some(Mode::Journal { user }),
        ["posts", "statuses"] => Some(Mode::Status { user }),
        ["art", slug] | ["journal", slug] => Some(Mode::Deviation {
            user,
            slug: (*slug).to_string(),
        }),
        [slug]
            if allow_bare_slug
                && !matches!(*slug, "about" | "gallery" | "favourites" | "posts" | "art") =>
        {
            Some(Mode::Deviation {
                user,
                slug: (*slug).to_string(),
            })
        }
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<String> = url
        .path_segments()?
        .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if host == "sta.sh" {
        return match segments.as_slice() {
            [id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
                Some(Mode::Stash {
                    id: id.clone(),
                    legacy: true,
                })
            }
            _ => None,
        };
    }
    let host_user = host
        .strip_suffix(".deviantart.com")
        .or_else(|| host.strip_suffix(".fxdeviantart.com"))
        .filter(|h| !matches!(*h, "www" | "backend"))
        .map(str::to_string);
    let query_raw = url.query().unwrap_or("");
    let fragment = url.fragment().unwrap_or("");
    let refs: Vec<&str> = segments.iter().map(String::as_str).collect();

    if host == "fav.me" {
        return match refs.as_slice() {
            [code, ..] => code
                .strip_prefix('d')
                .or_else(|| code.strip_prefix('D'))
                .and_then(|rest| u64::from_str_radix(rest, 36).ok())
                .map(|id| Mode::Deviation {
                    user: String::new(),
                    slug: id.to_string(),
                }),
            _ => None,
        };
    }

    if let Some(user) = host_user {
        return parse_user_subpath(user, &refs, query_raw, fragment, true);
    }

    match refs.as_slice() {
        ["stash", id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Some(Mode::Stash {
                id: (*id).to_string(),
                legacy: false,
            })
        }
        ["view", id, ..] | ["deviation", id, ..]
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Deviation {
                user: String::new(),
                slug: (*id).to_string(),
            })
        }
        ["view.php"] | ["view-full.php"] => query_value(query_raw, "id")
            .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
            .map(|id| Mode::Deviation {
                user: String::new(),
                slug: id,
            }),
        ["tag", tag, ..] => Some(Mode::Tag {
            tag: (*tag).to_string(),
        }),
        ["watch", "deviations", ..] | ["notifications", "watch", ..] => Some(Mode::Watch),
        ["watch", "posts", ..] => Some(Mode::WatchPosts),
        ["search"] | ["search", "deviations"] if !query_raw.is_empty() => Some(Mode::Search {
            query: query_raw.to_string(),
        }),
        [user, rest @ ..]
            if !matches!(
                *user,
                "tag" | "search" | "watch" | "notifications" | "stash" | "view" | "deviation"
            ) =>
        {
            parse_user_subpath((*user).to_string(), rest, query_raw, fragment, rest.len() == 1)
        }
        _ => None,
    }
}

fn between<'a>(text: &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = text.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &text[start..];
    match rest.find(end) {
        Some(stop) => &rest[..stop],
        None => "",
    }
}

fn unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    let pos = html.find(&marker)?;
    let rest = &html[pos..];
    let content_pos = rest.find("content=")?;
    let after = &rest[content_pos + 8..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(unescape(&after[..end]))
}

fn rss_items(xml: &str, user: &str) -> Vec<MediaItem> {
    let mut items = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<item>") {
        let after = &rest[pos..];
        let Some(end_pos) = after.find("</item>") else {
            break;
        };
        let item_xml = &after[..end_pos];
        let link = unescape(between(item_xml, "<link>", "</link>").trim());
        let media = between(item_xml, "<media:content url=\"", "\"");
        let thumbnail = between(item_xml, "<media:thumbnail url=\"", "\"");
        let url = if !media.is_empty() { media } else { thumbnail };
        if !url.is_empty() {
            let title = unescape(between(item_xml, "<title>", "</title>").trim());
            let fallback = if title.is_empty() {
                link.rsplit('/').next().unwrap_or("")
            } else {
                &title
            };
            let stem = stem_from_url(url, fallback);
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "deviantart".into());
            fields.insert("user".into(), user.to_string());
            fields.insert("username".into(), user.to_string());
            fields.insert("title".into(), title);
            fields.insert("id".into(), stem.clone());
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(url).unwrap_or_else(|| "jpg".into()),
            );
            fields.insert("url".into(), link.clone());
            items.push(MediaItem {
                url: url.to_string(),
                fields,
                referer: if link.is_empty() { None } else { Some(link) },
            });
        }
        rest = &after[end_pos..];
    }
    items
}

fn deviation_json_to_media(
    res: &Value,
    fallback_user: &str,
    extra_fields: &[(&str, &str)],
) -> Option<MediaItem> {
    let url = res
        .pointer("/content/src")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            res.pointer("/preview/src")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            res.pointer("/thumbs/0/src")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })?;
    let link = res.get("url").and_then(Value::as_str).unwrap_or("");
    let title = res.get("title").and_then(Value::as_str).unwrap_or("");
    let author = res
        .pointer("/author/username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_user);
    let raw_id = res
        .get("deviationid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let stem = stem_from_url(url, if raw_id.is_empty() { title } else { raw_id });
    let id = if raw_id.is_empty() { &stem } else { raw_id };
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "deviantart".into());
    fields.insert("user".into(), author.to_string());
    fields.insert("username".into(), author.to_string());
    fields.insert("title".into(), title.to_string());
    fields.insert("id".into(), id.to_string());
    fields.insert("filename".into(), stem);
    fields.insert(
        "extension".into(),
        extension_from_url(url).unwrap_or_else(|| "jpg".into()),
    );
    fields.insert("url".into(), link.to_string());
    for (k, v) in extra_fields {
        fields.insert((*k).to_string(), (*v).to_string());
    }
    Some(MediaItem {
        url: url.to_string(),
        fields,
        referer: if link.is_empty() {
            None
        } else {
            Some(link.to_string())
        },
    })
}

fn oauth_gallery_items_with_fields(
    data: &Value,
    fallback_user: &str,
    extra_fields: &[(&str, &str)],
) -> Vec<MediaItem> {
    let Some(results) = data.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    results
        .iter()
        .filter_map(|res| deviation_json_to_media(res, fallback_user, extra_fields))
        .collect()
}

fn oauth_gallery_items(data: &Value, fallback_user: &str) -> Vec<MediaItem> {
    oauth_gallery_items_with_fields(data, fallback_user, &[])
}

fn client_credentials(ctx: &Ctx<'_>) -> (String, String) {
    let client_id = ctx
        .config
        .extractor_value("deviantart", "client-id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEVIANTART_DEFAULT_CLIENT_ID)
        .to_string();
    let client_secret = ctx
        .config
        .extractor_value("deviantart", "client-secret")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(if client_id == DEVIANTART_DEFAULT_CLIENT_ID {
            DEVIANTART_DEFAULT_CLIENT_SECRET
        } else {
            ""
        })
        .to_string();
    (client_id, client_secret)
}

async fn api_bearer_header(ctx: &Ctx<'_>, allow_public: bool) -> Result<Option<String>> {
    let (client_id, client_secret) = client_credentials(ctx);
    if let Some(rt) = resolve_token_value(
        ctx.config,
        "deviantart",
        "refresh-token",
        &format!("deviantart:refresh-token:#{client_id}"),
    ) {
        let cache_key = format!("deviantart:bearer:{client_id}");
        if let Some(cached) = ctx.cache_get(&cache_key) {
            return Ok(Some(cached));
        }
        let bearer = oauth2_refresh_bearer(
            ctx.client,
            "https://www.deviantart.com/oauth2/token",
            &client_id,
            &client_secret,
            &rt,
            None,
        )
        .await?;
        ctx.cache_set(&cache_key, &bearer, Some(3500));
        return Ok(Some(bearer));
    }
    if !allow_public {
        return Ok(None);
    }
    let cache_key = format!("deviantart:public_bearer:{client_id}");
    if let Some(cached) = ctx.cache_get(&cache_key) {
        return Ok(Some(cached));
    }
    let auth = basic_auth_header(&client_id, &client_secret);
    let (status, bytes) = ctx
        .client
        .post_form_status(
            "https://www.deviantart.com/oauth2/token",
            &[("grant_type", "client_credentials")],
            &[("Authorization", auth.as_str())],
        )
        .await?;
    if !(200..300).contains(&status) {
        return Ok(None);
    }
    let json: Value = serde_json::from_slice(&bytes)?;
    let Some(token) = json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let bearer = format!("Bearer {token}");
    ctx.cache_set(&cache_key, &bearer, Some(3500));
    Ok(Some(bearer))
}

async fn oauth_paginated_results(
    ctx: &Ctx<'_>,
    bearer: &str,
    endpoint: &str,
    extra_params: &[(&str, &str)],
    unpack_journal: bool,
) -> Result<Vec<Value>> {
    let mut results = Vec::new();
    let mut offset = Some(0u64);
    let mut cursor: Option<String> = None;
    let headers = [("Authorization", bearer), ("Accept", "application/json")];
    for _ in 0..100 {
        let query = {
            let mut ser = Serializer::new(String::new());
            ser.append_pair("mature_content", "true");
            for (k, v) in extra_params {
                ser.append_pair(k, v);
            }
            if let Some(ref c) = cursor {
                ser.append_pair("cursor", c);
            } else if let Some(off) = offset {
                ser.append_pair("offset", &off.to_string());
            }
            ser.finish()
        };
        let url = format!("https://www.deviantart.com/api/v1/oauth2{endpoint}?{query}");
        let data = ctx.client.get_json(&url, &headers).await?;
        let Some(page) = data.get("results").and_then(Value::as_array) else {
            break;
        };
        if page.is_empty() {
            break;
        }
        if unpack_journal {
            for entry in page {
                if let Some(journal) = entry.get("journal") {
                    results.push(journal.clone());
                }
            }
        } else {
            results.extend(page.iter().cloned());
        }
        let has_more = data
            .get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !has_more {
            break;
        }
        if let Some(next_c) = data
            .get("next_cursor")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if cursor.as_deref() == Some(next_c) {
                break;
            }
            cursor = Some(next_c.to_string());
            offset = None;
        } else if let Some(next_off) = data.get("next_offset").and_then(Value::as_u64) {
            if offset == Some(next_off) {
                break;
            }
            offset = Some(next_off);
            cursor = None;
        } else if let Some(off) = offset {
            offset = Some(off.saturating_add(page.len() as u64));
        } else {
            break;
        }
    }
    Ok(results)
}

fn normalize_folder_slug(value: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

fn find_folder(folders: &[Value], name: &str, id: &str) -> Option<Value> {
    let is_numeric = !id.is_empty() && id.chars().all(|c| c.is_ascii_digit());
    let target_slug = normalize_folder_slug(name);
    for folder in folders {
        let matched = if is_numeric {
            folder
                .get("name")
                .and_then(Value::as_str)
                .map(|n| normalize_folder_slug(n) == target_slug)
                .unwrap_or(false)
        } else {
            folder.get("folderid").and_then(Value::as_str) == Some(id)
        };
        if matched {
            return Some(folder.clone());
        }
        if let Some(subfolders) = folder.get("subfolders").and_then(Value::as_array) {
            if let Some(sub) = find_folder(subfolders, name, id) {
                return Some(sub);
            }
        }
    }
    None
}

fn eclipse_media_url(media: &Value) -> Option<String> {
    let base_uri = media.get("baseUri").and_then(Value::as_str)?;
    let types = media.get("types").and_then(Value::as_array)?;
    let fmt = types
        .iter()
        .find(|t| t.get("t").and_then(Value::as_str) == Some("fullview"))
        .or_else(|| {
            types
                .iter()
                .find(|t| t.get("t").and_then(Value::as_str) == Some("preview"))
        })?;
    let mut out = String::from(base_uri);
    if let Some(tokens) = media.get("token").and_then(Value::as_array) {
        if !tokens.is_empty() {
            if tokens.len() <= 1 {
                if let Some(c) = fmt.get("c").and_then(Value::as_str) {
                    let pretty = media
                        .get("prettyName")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    out.push_str(&c.replace("<prettyName>", pretty));
                }
            }
            if let Some(tok) = tokens.last().and_then(Value::as_str) {
                out.push_str("?token=");
                out.push_str(tok);
            }
        }
    }
    Some(out)
}

async fn fetch_csrf_token(ctx: &Ctx<'_>) -> Result<String> {
    let html = ctx.client.get_text(&format!("{ROOT}/"), &[]).await?;
    let tok = between(&html, "window.__CSRF_TOKEN__ = '", "'");
    if tok.is_empty() {
        anyhow::bail!("DeviantArt CSRF token not found");
    }
    Ok(tok.to_string())
}

async fn eclipse_paginate(
    ctx: &Ctx<'_>,
    endpoint: &str,
    extra_params: &[(&str, &str)],
    list_key: &str,
) -> Result<Vec<Value>> {
    let csrf = fetch_csrf_token(ctx).await?;
    let mut results = Vec::new();
    let mut offset = Some(0u64);
    let mut cursor: Option<String> = None;
    for _ in 0..100 {
        let query = {
            let mut ser = Serializer::new(String::new());
            ser.append_pair("csrf_token", &csrf);
            for (k, v) in extra_params {
                ser.append_pair(k, v);
            }
            if let Some(ref c) = cursor {
                ser.append_pair("cursor", c);
            } else if let Some(off) = offset {
                ser.append_pair("offset", &off.to_string());
            }
            ser.finish()
        };
        let url = format!("{ROOT}{endpoint}?{query}");
        let data = ctx
            .client
            .get_json(&url, &[("Accept", "application/json")])
            .await?;
        let Some(page) = data.get(list_key).and_then(Value::as_array) else {
            break;
        };
        if page.is_empty() {
            break;
        }
        results.extend(page.iter().cloned());
        if !data.get("hasMore").and_then(Value::as_bool).unwrap_or(false) {
            break;
        }
        if let Some(next_c) = data
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if cursor.as_deref() == Some(next_c) {
                break;
            }
            cursor = Some(next_c.to_string());
            offset = None;
        } else if let Some(next_off) = data.get("nextOffset").and_then(Value::as_u64) {
            if offset == Some(next_off) {
                break;
            }
            offset = Some(next_off);
            cursor = None;
        } else if let Some(off) = offset {
            offset = Some(off.saturating_add(page.len() as u64));
        } else {
            break;
        }
    }
    Ok(results)
}

fn eclipse_item_to_media(
    obj: &Value,
    fallback_user: &str,
    extra_fields: &[(&str, &str)],
) -> Option<MediaItem> {
    let dev = obj.get("deviation").unwrap_or(obj);
    let media_url = dev.get("media").and_then(eclipse_media_url)?;
    let link = dev.get("url").and_then(Value::as_str).unwrap_or("");
    let title = dev.get("title").and_then(Value::as_str).unwrap_or("");
    let author = dev
        .pointer("/author/username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_user);
    let id = dev
        .get("deviationId")
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .unwrap_or_default();
    let stem = stem_from_url(&media_url, &id);
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "deviantart".into());
    fields.insert("user".into(), author.to_string());
    fields.insert("username".into(), author.to_string());
    fields.insert("title".into(), title.to_string());
    fields.insert("id".into(), if id.is_empty() { stem.clone() } else { id });
    fields.insert("filename".into(), stem);
    fields.insert(
        "extension".into(),
        extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
    );
    if !link.is_empty() {
        fields.insert("url".into(), link.to_string());
    }
    for (k, v) in extra_fields {
        fields.insert((*k).to_string(), (*v).to_string());
    }
    Some(MediaItem {
        url: media_url,
        fields,
        referer: if link.is_empty() {
            None
        } else {
            Some(link.to_string())
        },
    })
}

fn eclipse_results_to_extraction(
    raw_items: &[Value],
    fallback_user: &str,
    extra_fields: &[(&str, &str)],
) -> Extraction {
    let mut items = Vec::new();
    let mut queue = Vec::new();
    let mut seen_urls = HashSet::new();
    for obj in raw_items {
        if let Some(media) = eclipse_item_to_media(obj, fallback_user, extra_fields) {
            items.push(media);
            continue;
        }
        let dev = obj.get("deviation").unwrap_or(obj);
        if let Some(link) = dev
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if seen_urls.insert(link.to_string()) {
                queue.push(link.to_string());
            }
            continue;
        }
        let author = dev
            .pointer("/author/username")
            .and_then(Value::as_str)
            .unwrap_or("");
        let did = dev
            .get("deviationId")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        let kind = if dev
            .get("isJournal")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "journal"
        } else {
            "art"
        };
        if !author.is_empty() && !did.is_empty() {
            let link = format!("{ROOT}/{author}/{kind}/{did}");
            if seen_urls.insert(link.clone()) {
                queue.push(link);
            }
        }
    }
    Extraction { items, queue }
}

fn parse_search_html_queue(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    let marker = "href=\"https://www.deviantart.com/";
    while let Some(pos) = rest.find(marker) {
        let after = &rest[pos + marker.len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        let path = &after[..end];
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() >= 3
            && !parts[0].is_empty()
            && matches!(parts[1], "art" | "journal")
            && parts[2]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_digit())
        {
            let full = format!("{ROOT}/{}", path.split('#').next().unwrap_or(path));
            if seen.insert(full.clone()) {
                out.push(full);
            }
        }
        rest = &after[end..];
    }
    out
}

fn collect_status_items(
    status: &Value,
    fallback_user: &str,
    depth: usize,
    out: &mut Vec<MediaItem>,
    seen: &mut HashSet<String>,
) {
    if depth > 8 {
        return;
    }
    if let Some(sub_items) = status.get("items").and_then(Value::as_array) {
        for sub in sub_items {
            if let Some(dev) = sub.get("deviation") {
                if let Some(m) = deviation_json_to_media(dev, fallback_user, &[]) {
                    if seen.insert(format!("{}:{}", m.url, m.fields.get("id").map(String::as_str).unwrap_or(""))) {
                        out.push(m);
                    }
                }
            }
            if let Some(nested) = sub.get("status") {
                collect_status_items(nested, fallback_user, depth + 1, out, seen);
            }
        }
    }
    if status
        .get("is_deleted")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return;
    }
    if let Some(m) = deviation_json_to_media(status, fallback_user, &[("da_category", "Status")]) {
        if seen.insert(format!("{}:{}", m.url, m.fields.get("id").map(String::as_str).unwrap_or(""))) {
            out.push(m);
        }
        return;
    }
    let body = status
        .pointer("/text_content/html")
        .and_then(Value::as_str)
        .or_else(|| status.pointer("/text_content/body").and_then(Value::as_str))
        .or_else(|| status.get("excerpt").and_then(Value::as_str))
        .unwrap_or("");
    let status_id = status
        .get("statusid")
        .and_then(Value::as_str)
        .or_else(|| status.get("deviationid").and_then(Value::as_str))
        .unwrap_or("");
    if !body.is_empty() && !status_id.is_empty() && seen.insert(format!("status:{status_id}")) {
        let author = status
            .pointer("/author/username")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_user);
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "deviantart".into());
        fields.insert("da_category".into(), "Status".into());
        fields.insert("user".into(), author.to_string());
        fields.insert("username".into(), author.to_string());
        fields.insert("id".into(), status_id.to_string());
        fields.insert("title".into(), "Status Update".into());
        fields.insert("filename".into(), status_id.to_string());
        fields.insert("extension".into(), "htm".into());
        if let Some(link) = status.get("url").and_then(Value::as_str) {
            fields.insert("url".into(), link.to_string());
        }
        out.push(MediaItem {
            url: format!("text:{body}"),
            fields,
            referer: status
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
    }
}

async fn extract_deviantart_mode(ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported deviantart URL"))?;
        match mode {
            Mode::Gallery { user } => {
                if let Some(bearer) = api_bearer_header(ctx, false).await? {
                    let results = oauth_paginated_results(
                        ctx,
                        &bearer,
                        "/gallery/all",
                        &[("username", &user), ("limit", "24")],
                        false,
                    )
                    .await?;
                    let items = oauth_gallery_items(&serde_json::json!({ "results": results }), &user);
                    return Ok(Extraction {
                        items,
                        queue: Vec::new(),
                    });
                }
                let query = Serializer::new(String::new())
                    .append_pair("q", &format!("gallery:{user}"))
                    .append_pair("type", "rss")
                    .finish();
                let xml = ctx
                    .client
                    .get_text(&format!("https://backend.deviantart.com/rss.xml?{query}"), &[])
                    .await?;
                Ok(Extraction {
                    items: rss_items(&xml, &user),
                    queue: Vec::new(),
                })
            }
            Mode::Folder {
                user,
                folder_id,
                folder_name,
            } => {
                let bearer = api_bearer_header(ctx, true)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("DeviantArt OAuth token unavailable"))?;
                let folders = oauth_paginated_results(
                    ctx,
                    &bearer,
                    "/gallery/folders",
                    &[("username", &user), ("limit", "50")],
                    false,
                )
                .await?;
                let folder = find_folder(&folders, &folder_name, &folder_id)
                    .ok_or_else(|| anyhow::anyhow!("DeviantArt folder '{folder_name}' not found"))?;
                let uuid = folder
                    .get("folderid")
                    .and_then(Value::as_str)
                    .unwrap_or(&folder_id);
                let title = folder
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&folder_name);
                let results = oauth_paginated_results(
                    ctx,
                    &bearer,
                    &format!("/gallery/{uuid}"),
                    &[("username", &user), ("limit", "24"), ("mode", "newest")],
                    false,
                )
                .await?;
                let items = oauth_gallery_items_with_fields(
                    &serde_json::json!({ "results": results }),
                    &user,
                    &[("folder", title)],
                );
                let mut queue = Vec::new();
                if let Some(subs) = folder.get("subfolders").and_then(Value::as_array) {
                    for sub in subs {
                        if let (Some(sfid), Some(sname)) = (
                            sub.get("folderid").and_then(Value::as_str),
                            sub.get("name").and_then(Value::as_str),
                        ) {
                            queue.push(format!("{ROOT}/{user}/gallery/{sfid}/{sname}"));
                        }
                    }
                }
                Ok(Extraction { items, queue })
            }
            Mode::Favorite { user } => {
                if let Some(bearer) = api_bearer_header(ctx, true).await? {
                    let results = oauth_paginated_results(
                        ctx,
                        &bearer,
                        "/collections/all",
                        &[("username", &user), ("limit", "24")],
                        false,
                    )
                    .await?;
                    let items = oauth_gallery_items_with_fields(
                        &serde_json::json!({ "results": results }),
                        &user,
                        &[("da_category", "Favourites")],
                    );
                    return Ok(Extraction {
                        items,
                        queue: Vec::new(),
                    });
                }
                let query = Serializer::new(String::new())
                    .append_pair("q", &format!("favby:{user}"))
                    .append_pair("type", "rss")
                    .finish();
                let xml = ctx
                    .client
                    .get_text(&format!("https://backend.deviantart.com/rss.xml?{query}"), &[])
                    .await?;
                Ok(Extraction {
                    items: rss_items(&xml, &user),
                    queue: Vec::new(),
                })
            }
            Mode::Collection {
                user,
                collection_id,
                collection_name,
            } => {
                let bearer = api_bearer_header(ctx, true)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("DeviantArt OAuth token unavailable"))?;
                let folders = oauth_paginated_results(
                    ctx,
                    &bearer,
                    "/collections/folders",
                    &[("username", &user), ("limit", "50")],
                    false,
                )
                .await?;
                let folder = find_folder(&folders, &collection_name, &collection_id);
                let uuid = folder
                    .as_ref()
                    .and_then(|f| f.get("folderid").and_then(Value::as_str))
                    .unwrap_or(&collection_id);
                let title = folder
                    .as_ref()
                    .and_then(|f| f.get("name").and_then(Value::as_str))
                    .unwrap_or(&collection_name);
                let results = oauth_paginated_results(
                    ctx,
                    &bearer,
                    &format!("/collections/{uuid}"),
                    &[("username", &user), ("limit", "24")],
                    false,
                )
                .await?;
                let items = oauth_gallery_items_with_fields(
                    &serde_json::json!({ "results": results }),
                    &user,
                    &[("collection", title)],
                );
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Journal { user } => {
                let bearer = api_bearer_header(ctx, true)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("DeviantArt OAuth token unavailable"))?;
                let posts = oauth_paginated_results(
                    ctx,
                    &bearer,
                    "/user/profile/posts",
                    &[("username", &user), ("limit", "50")],
                    false,
                )
                .await?;
                let mut items = Vec::new();
                let mut queue = Vec::new();
                for post in posts {
                    let link = post.get("url").and_then(Value::as_str).unwrap_or("");
                    if !link.contains("/journal/") {
                        continue;
                    }
                    if let Some(m) =
                        deviation_json_to_media(&post, &user, &[("da_category", "Journal")])
                    {
                        items.push(m);
                    } else if let Some(excerpt) = post
                        .get("excerpt")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        let title = post.get("title").and_then(Value::as_str).unwrap_or("Journal");
                        let did = post
                            .get("deviationid")
                            .and_then(Value::as_str)
                            .unwrap_or(title);
                        let mut fields = BTreeMap::new();
                        fields.insert("category".into(), "deviantart".into());
                        fields.insert("da_category".into(), "Journal".into());
                        fields.insert("user".into(), user.clone());
                        fields.insert("username".into(), user.clone());
                        fields.insert("id".into(), did.to_string());
                        fields.insert("title".into(), title.to_string());
                        fields.insert("filename".into(), did.to_string());
                        fields.insert("extension".into(), "htm".into());
                        fields.insert("url".into(), link.to_string());
                        items.push(MediaItem {
                            url: format!("text:{excerpt}"),
                            fields,
                            referer: Some(link.to_string()),
                        });
                    } else {
                        queue.push(link.to_string());
                    }
                }
                Ok(Extraction { items, queue })
            }
            Mode::Status { user } => {
                let bearer = api_bearer_header(ctx, true)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("DeviantArt OAuth token unavailable"))?;
                let posts = oauth_paginated_results(
                    ctx,
                    &bearer,
                    "/user/profile/posts",
                    &[("username", &user), ("limit", "50")],
                    false,
                )
                .await?;
                let mut items = Vec::new();
                let mut seen = HashSet::new();
                for post in posts {
                    let link = post.get("url").and_then(Value::as_str).unwrap_or("");
                    if !link.contains("/status-update/") {
                        continue;
                    }
                    collect_status_items(&post, &user, 0, &mut items, &mut seen);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Tag { tag } => {
                let bearer = api_bearer_header(ctx, true)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("DeviantArt OAuth token unavailable"))?;
                let results = oauth_paginated_results(
                    ctx,
                    &bearer,
                    "/browse/tags",
                    &[("tag", &tag), ("limit", "50")],
                    false,
                )
                .await?;
                let items = oauth_gallery_items_with_fields(
                    &serde_json::json!({ "results": results }),
                    "",
                    &[("search_tags", &tag)],
                );
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Watch => {
                let bearer = api_bearer_header(ctx, false).await?.ok_or_else(|| {
                    anyhow::anyhow!(
                        "DeviantArt /watch/deviations requires OAuth authentication ('ald oauth:deviantart')"
                    )
                })?;
                let results = oauth_paginated_results(
                    ctx,
                    &bearer,
                    "/browse/deviantsyouwatch",
                    &[("limit", "50")],
                    false,
                )
                .await?;
                let items = oauth_gallery_items(&serde_json::json!({ "results": results }), "");
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::WatchPosts => {
                let bearer = api_bearer_header(ctx, false).await?.ok_or_else(|| {
                    anyhow::anyhow!(
                        "DeviantArt /watch/posts requires OAuth authentication ('ald oauth:deviantart')"
                    )
                })?;
                let results = oauth_paginated_results(
                    ctx,
                    &bearer,
                    "/browse/posts/deviantsyouwatch",
                    &[("limit", "50")],
                    true,
                )
                .await?;
                let mut items = Vec::new();
                let mut seen = HashSet::new();
                for entry in results {
                    collect_status_items(&entry, "", 0, &mut items, &mut seen);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Scraps { user } => {
                let raw = eclipse_paginate(
                    ctx,
                    "/_puppy/dashared/gallection/contents",
                    &[
                        ("username", &user),
                        ("type", "gallery"),
                        ("limit", "24"),
                        ("scraps_folder", "true"),
                    ],
                    "results",
                )
                .await?;
                Ok(eclipse_results_to_extraction(
                    &raw,
                    &user,
                    &[("da_category", "Scraps")],
                ))
            }
            Mode::Search { query } => {
                let search_term = query_value(&query, "q").unwrap_or_default();
                let mut pairs: Vec<(String, String)> = parse_query(query.as_bytes())
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                if !pairs.iter().any(|(k, _)| k == "limit") {
                    pairs.push(("limit".into(), "24".into()));
                }
                let pair_refs: Vec<(&str, &str)> =
                    pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                if let Ok(raw) = eclipse_paginate(
                    ctx,
                    "/_puppy/dabrowse/search/deviations",
                    &pair_refs,
                    "deviations",
                )
                .await
                {
                    if !raw.is_empty() {
                        return Ok(eclipse_results_to_extraction(
                            &raw,
                            "",
                            &[("search_tags", &search_term)],
                        ));
                    }
                }
                let html = ctx.client.get_text(&format!("{ROOT}/search?{query}"), &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_search_html_queue(&html),
                })
            }
            Mode::GallerySearch { user, query } => {
                let search_term = query_value(&query, "q").unwrap_or_default();
                let sort = query_value(&query, "sort").unwrap_or_else(|| "most-recent".into());
                let raw = eclipse_paginate(
                    ctx,
                    "/_puppy/dashared/gallection/search",
                    &[
                        ("username", &user),
                        ("type", "gallery"),
                        ("order", &sort),
                        ("q", &search_term),
                        ("limit", "24"),
                    ],
                    "results",
                )
                .await?;
                Ok(eclipse_results_to_extraction(
                    &raw,
                    &user,
                    &[("search_tags", &search_term)],
                ))
            }
            Mode::Avatar { user } => {
                let bearer = api_bearer_header(ctx, true)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("DeviantArt OAuth token unavailable"))?;
                let headers = [
                    ("Authorization", bearer.as_str()),
                    ("Accept", "application/json"),
                ];
                let profile = ctx
                    .client
                    .get_json(
                        &format!("https://www.deviantart.com/api/v1/oauth2/user/profile/{user}"),
                        &headers,
                    )
                    .await?;
                let Some(icon) = profile
                    .pointer("/user/usericon")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && *s != DEFAULT_AVATAR)
                else {
                    return Ok(Extraction::default());
                };
                let avatar_url = icon.replacen("/avatars/", "/avatars-big/", 1);
                let username = profile
                    .pointer("/user/username")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&user);
                let index = avatar_url.rsplit_once('?').map(|(_, q)| q).unwrap_or("0");
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "deviantart".into());
                fields.insert("da_category".into(), "avatar".into());
                fields.insert("type".into(), "avatar".into());
                fields.insert("user".into(), username.to_string());
                fields.insert("username".into(), username.to_string());
                fields.insert("title".into(), "avatar".into());
                fields.insert("id".into(), format!("{username}_avatar_{index}"));
                fields.insert("num".into(), "0".into());
                fields.insert("filename".into(), format!("{username}_avatar"));
                fields.insert(
                    "extension".into(),
                    extension_from_url(&avatar_url).unwrap_or_else(|| "jpg".into()),
                );
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: avatar_url,
                        fields,
                        referer: Some(format!("{ROOT}/{username}")),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::Background { user } => {
                let bearer = api_bearer_header(ctx, true)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("DeviantArt OAuth token unavailable"))?;
                let headers = [
                    ("Authorization", bearer.as_str()),
                    ("Accept", "application/json"),
                ];
                let profile = ctx
                    .client
                    .get_json(
                        &format!("https://www.deviantart.com/api/v1/oauth2/user/profile/{user}"),
                        &headers,
                    )
                    .await?;
                let Some(cover) = profile.pointer("/cover_deviation/cover_deviation") else {
                    return Ok(Extraction::default());
                };
                let items = deviation_json_to_media(cover, &user, &[("da_category", "background")])
                    .into_iter()
                    .collect();
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Following { user } => {
                let bearer = api_bearer_header(ctx, true)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("DeviantArt OAuth token unavailable"))?;
                let friends = oauth_paginated_results(
                    ctx,
                    &bearer,
                    &format!("/user/friends/{user}"),
                    &[("limit", "50")],
                    false,
                )
                .await?;
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for entry in friends {
                    if let Some(uname) = entry
                        .pointer("/user/username")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        let u = format!("{ROOT}/{uname}");
                        if seen.insert(u.clone()) {
                            queue.push(u);
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Deviation { user, slug } => {
                let (html, page_url, resolved_user) = if user.is_empty() {
                    let bare_url = format!("{ROOT}/view/{slug}/");
                    let (body, fin) = ctx.client.get_text_final(&bare_url, &[]).await?;
                    let found_user = fin
                        .path_segments()
                        .and_then(|mut s| s.next().map(str::to_string))
                        .filter(|u| !u.is_empty() && u != "view")
                        .unwrap_or_default();
                    (body, fin.to_string(), found_user)
                } else {
                    let page_url = format!("{ROOT}/{user}/{slug}");
                    let body = ctx.client.get_text(&page_url, &[]).await?;
                    (body, page_url, user.clone())
                };
                let Some(media_url) = og_value(&html, "og:image") else {
                    return Ok(Extraction::default());
                };
                let media_url = join_url(ROOT, &media_url);
                let stem = stem_from_url(&media_url, &slug);
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "deviantart".into());
                fields.insert("user".into(), resolved_user.clone());
                fields.insert("username".into(), resolved_user);
                fields.insert("title".into(), og_value(&html, "og:title").unwrap_or_default());
                fields.insert("id".into(), slug.clone());
                fields.insert("filename".into(), stem);
                fields.insert(
                    "extension".into(),
                    extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
                );
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(page_url),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::Stash { id, legacy } => {
                let (stash_id, html, page_url) = if legacy && id.starts_with('2') {
                    let (body, final_url) = ctx
                        .client
                        .get_text_final(&format!("https://sta.sh/{id}"), &[])
                        .await?;
                    let resolved = final_url
                        .path_segments()
                        .and_then(|mut s| s.next_back().map(str::to_string))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| id.clone());
                    (resolved, body, final_url.to_string())
                } else {
                    let u = format!("{ROOT}/stash/{id}");
                    let body = ctx.client.get_text(&u, &[]).await?;
                    (id.clone(), body, u)
                };

                let mut items = Vec::new();
                let mut queue = Vec::new();
                if stash_id.starts_with('0') {
                    let uuid = between(&html, "//deviation/", "\"");
                    if !uuid.is_empty() {
                        if let Ok(Some(bearer)) = api_bearer_header(ctx, true).await {
                            let headers = [("Authorization", bearer.as_str()), ("Accept", "application/json")];
                            if let Ok(dev) = ctx
                                .client
                                .get_json(
                                    &format!("https://www.deviantart.com/api/v1/oauth2/deviation/{uuid}"),
                                    &headers,
                                )
                                .await
                            {
                                let wrapped = serde_json::json!({ "results": [dev] });
                                items.extend(oauth_gallery_items(&wrapped, ""));
                            }
                        }
                    }
                    if items.is_empty() {
                        if let Some(media_url) = og_value(&html, "og:image") {
                            let media_url = join_url(ROOT, &media_url);
                            let stem = stem_from_url(&media_url, &stash_id);
                            let mut fields = BTreeMap::new();
                            fields.insert("category".into(), "deviantart".into());
                            fields.insert("stash_id".into(), stash_id.clone());
                            fields.insert("id".into(), stash_id);
                            fields.insert("title".into(), og_value(&html, "og:title").unwrap_or_default());
                            fields.insert("filename".into(), stem);
                            fields.insert(
                                "extension".into(),
                                extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
                            );
                            items.push(MediaItem {
                                url: media_url,
                                fields,
                                referer: Some(page_url),
                            });
                        }
                    } else {
                        for it in &mut items {
                            it.fields.insert("stash_id".into(), stash_id.clone());
                        }
                    }
                } else {
                    let marker = "href=\"https://www.deviantart.com/stash/";
                    let mut rest = html.as_str();
                    let mut seen = std::collections::HashSet::new();
                    while let Some(pos) = rest.find(marker) {
                        let after = &rest[pos + marker.len()..];
                        let Some(end) = after.find('"') else { break };
                        let sid = &after[..end];
                        if sid != stash_id && !sid.ends_with("#comments") && !sid.is_empty() && seen.insert(sid.to_string()) {
                            queue.push(format!("{ROOT}/stash/{sid}"));
                        }
                        rest = &after[end..];
                    }
                }
                Ok(Extraction { items, queue })
            }
        }
}

fn deviantart_index_from_fields(fields: &BTreeMap<String, String>) -> String {
    if let Some(url) = fields.get("url") {
        let clean = url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/');
        let candidate = clean.rsplit('-').next().unwrap_or("");
        if !candidate.is_empty() && candidate.chars().all(|c| c.is_ascii_digit()) {
            return candidate.to_string();
        }
    }
    if let Some(id) = fields.get("id") {
        let digits: String = id.chars().filter(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return digits;
        }
    }
    "0".to_string()
}

fn apply_deviantart_mode_formats(mode: &Mode, extraction: &mut Extraction) {
    let (dir, file, archive) = match mode {
        Mode::Folder { .. } => (
            Some("{category}/{username}/{folder[title]}"),
            None,
            Some("F_{folder[uuid]}_{index}.{extension}"),
        ),
        Mode::Favorite { .. } => (
            Some("{category}/{username}/Favourites"),
            None,
            Some("f_{_username}_{index}.{extension}"),
        ),
        Mode::Collection { .. } => (
            Some("{category}/{username}/Favourites/{collection[title]}"),
            None,
            Some("C_{collection[uuid]}_{index}.{extension}"),
        ),
        Mode::Journal { .. } => (
            Some("{category}/{username}/Journal"),
            None,
            Some("j_{_username}_{index}.{extension}"),
        ),
        Mode::Status { .. } => (
            Some("{category}/{username}/Status"),
            Some("{category}_{index}_{title}_{date}.{extension}"),
            Some("S_{_username}_{index}.{extension}"),
        ),
        Mode::Scraps { .. } => (
            Some("{category}/{username}/Scraps"),
            None,
            Some("s_{_username}_{index}.{extension}"),
        ),
        Mode::Tag { .. } => (
            Some("{category}/Tags/{search_tags}"),
            None,
            Some("T_{search_tags}_{index}.{extension}"),
        ),
        Mode::Search { .. } => (
            Some("{category}/Search/{search_tags}"),
            None,
            Some("Q_{search_tags}_{index}.{extension}"),
        ),
        Mode::Avatar { .. } => (None, None, Some("a_{_username}_{index}")),
        Mode::Background { .. } => (None, None, Some("b_{index}")),
        Mode::Stash { .. } => (None, None, Some("{index}.{extension}")),
        Mode::Gallery { .. }
        | Mode::GallerySearch { .. }
        | Mode::Deviation { .. }
        | Mode::Watch
        | Mode::WatchPosts => (
            None,
            None,
            Some("g_{_username}_{index}.{extension}"),
        ),
        _ => (None, None, None),
    };
    for item in &mut extraction.items {
        let username = item
            .fields
            .get("username")
            .or_else(|| item.fields.get("user"))
            .cloned()
            .unwrap_or_default();
        if !username.is_empty() {
            item.fields.entry("username".into()).or_insert_with(|| username.clone());
            item.fields.entry("user".into()).or_insert_with(|| username.clone());
        }
        item.fields
            .entry("_username".into())
            .or_insert_with(|| username.to_ascii_lowercase());
        if !item.fields.contains_key("index") {
            let index = deviantart_index_from_fields(&item.fields);
            item.fields.insert("index".into(), index);
        }
        if let Some(dir) = dir {
            item.fields.insert("_directory_format".into(), dir.to_string());
        }
        if let Some(file) = file {
            item.fields.insert("_filename_format".into(), file.to_string());
        }
        if let Some(archive) = archive {
            item.fields.insert("_archive_format".into(), archive.to_string());
        }
    }
}

#[async_trait]
impl Extractor for DeviantartExtractor {
    fn name(&self) -> &'static str {
        "DeviantArt (galleries via RSS/OAuth, single deviations)"
    }

    fn category(&self) -> &'static str {
        "deviantart"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported deviantart URL"))?;
        let mut extraction = extract_deviantart_mode(ctx, url).await?;
        apply_deviantart_mode_formats(&mode, &mut extraction);
        Ok(extraction)
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{username}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{index}_{title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "g_{_username}_{index}.{extension}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/gallery").unwrap()),
            Some(Mode::Gallery { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.deviantart.com/art/Blue-Wolf-123456").unwrap()),
            Some(Mode::Deviation { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/bob/art/Sunset-999").unwrap()),
            Some(Mode::Deviation { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://sta.sh/0abc123").unwrap()),
            Some(Mode::Stash { legacy: true, .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/stash/0abc123").unwrap()),
            Some(Mode::Stash { legacy: false, .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/alice/gallery").unwrap()).is_none());
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/favourites").unwrap()),
            Some(Mode::Favorite { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/favourites/12345/favs").unwrap()),
            Some(Mode::Collection { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/gallery/12345/featured").unwrap()),
            Some(Mode::Folder { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/posts/journals").unwrap()),
            Some(Mode::Journal { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/posts/statuses").unwrap()),
            Some(Mode::Status { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/watch/deviations").unwrap()),
            Some(Mode::Watch)
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/watch/posts").unwrap()),
            Some(Mode::WatchPosts)
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/gallery/scraps").unwrap()),
            Some(Mode::Scraps { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/gallery?catpath=scraps").unwrap()),
            Some(Mode::Scraps { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/tag/digitalart").unwrap()),
            Some(Mode::Tag { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/search?q=fox").unwrap()),
            Some(Mode::Search { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/gallery?q=wolf").unwrap()),
            Some(Mode::GallerySearch { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/avatar").unwrap()),
            Some(Mode::Avatar { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/banner").unwrap()),
            Some(Mode::Background { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/alice/about#watching").unwrap()),
            Some(Mode::Following { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fav.me/d12345").unwrap()),
            Some(Mode::Deviation { slug, .. }) if slug == "1776965"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/view/987654").unwrap()),
            Some(Mode::Deviation { slug, .. }) if slug == "987654"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/deviation/987654").unwrap()),
            Some(Mode::Deviation { slug, .. }) if slug == "987654"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.deviantart.com/view.php?id=987654").unwrap()),
            Some(Mode::Deviation { slug, .. }) if slug == "987654"
        ));
    }

    #[test]
    fn parses_rss_items() {
        let xml = r#"<rss><channel><item><title>Blue Wolf</title>
        <link>https://www.deviantart.com/alice/art/Blue-Wolf-1</link>
        <media:content url="https://images.example/blue.jpg" type="image/jpeg"/>
        <media:thumbnail url="https://images.example/thumb.jpg"/></item></channel></rss>"#;
        let items = rss_items(xml, "alice");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://images.example/blue.jpg");
        assert_eq!(items[0].fields.get("title").map(String::as_str), Some("Blue Wolf"));
    }

    #[test]
    fn parses_oauth_gallery_json() {
        let data = serde_json::json!({
            "has_more": false,
            "results": [{
                "deviationid": "uuid-123",
                "title": "Night Sky",
                "url": "https://www.deviantart.com/bob/art/Night-Sky-123",
                "author": {"username": "bob"},
                "content": {"src": "https://images-wixmp.example/full.png?token=1"}
            }]
        });
        let items = oauth_gallery_items(&data, "bob");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://images-wixmp.example/full.png?token=1");
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("uuid-123"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("png"));
    }

    #[test]
    fn parses_eclipse_search_and_statuses() {
        let search_html = r#"<a href="https://www.deviantart.com/alice/art/Blue-Fox-12345">x</a>"#;
        let q = parse_search_html_queue(search_html);
        assert_eq!(
            q,
            vec!["https://www.deviantart.com/alice/art/Blue-Fox-12345".to_string()]
        );

        let status = serde_json::json!({
            "statusid": "st-1",
            "is_deleted": false,
            "author": {"username": "alice"},
            "items": [{
                "deviation": {
                    "deviationid": "dev-9",
                    "title": "Shared Art",
                    "url": "https://www.deviantart.com/bob/art/Shared-9",
                    "author": {"username": "bob"},
                    "content": {"src": "https://images-wixmp.example/shared.jpg"}
                }
            }]
        });
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        collect_status_items(&status, "alice", 0, &mut out, &mut seen);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].url, "https://images-wixmp.example/shared.jpg");

        let folders = vec![serde_json::json!({
            "folderid": "UUID-1",
            "name": "My Faves",
            "subfolders": [{"folderid": "UUID-2", "name": "Nested Art"}]
        })];
        assert_eq!(
            find_folder(&folders, "my-faves", "123")
                .and_then(|v| v.get("folderid").and_then(Value::as_str).map(str::to_string))
                .as_deref(),
            Some("UUID-1")
        );
        assert_eq!(
            find_folder(&folders, "nested", "UUID-2")
                .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_string))
                .as_deref(),
            Some("Nested Art")
        );
    }

    #[test]
    fn truncates_long_jwt_url_stems() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.".repeat(10);
        let url = format!("https://images-wixmp.example/v1/fill/{jwt}.jpg");
        assert_eq!(stem_from_url(&url, "blue-fox-123"), "blue-fox-123");
        assert_eq!(
            stem_from_url("https://images.example/art/normal_stem.png?token=1", "fallback"),
            "normal_stem"
        );
    }
}
