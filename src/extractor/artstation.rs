use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.artstation.com";

enum Mode {
    Project { hash_id: String },
    User { user: String, album_id: Option<String> },
    Likes { user: String },
    Collection { id: String },
    Collections { user: String },
    Following { user: String },
    Challenge { id: String, sorting: String },
    Search { query: String, sorting: String },
    Artwork { query_params: Vec<(String, String)> },
}

pub struct ArtstationExtractor;

fn subdomain_user(host: &str) -> Option<&str> {
    let stripped = host.strip_suffix(".artstation.com")?;
    if stripped.is_empty() || stripped == "www" || stripped.contains('.') {
        None
    } else {
        Some(stripped)
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();

    if host == "artstn.co" {
        if let ["p", hash_id] = segments.as_slice() {
            return Some(Mode::Project {
                hash_id: (*hash_id).to_string(),
            });
        }
        return None;
    }

    let is_main = matches!(host.as_str(), "artstation.com" | "www.artstation.com");
    let sub_user = subdomain_user(&host);
    if !is_main && sub_user.is_none() {
        return None;
    }

    if let ["artwork" | "projects", hash_id] = segments.as_slice() {
        return Some(Mode::Project {
            hash_id: (*hash_id).to_string(),
        });
    }
    if segments.as_slice() == ["artwork"] {
        let query_params: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        if !query_params.is_empty() {
            return Some(Mode::Artwork { query_params });
        }
    }
    if let Some(user) = sub_user {
        return match segments.as_slice() {
            [] | ["projects"] | ["albums", "all"] => Some(Mode::User {
                user: user.to_string(),
                album_id: None,
            }),
            ["albums", aid] => Some(Mode::User {
                user: user.to_string(),
                album_id: Some((*aid).to_string()),
            }),
            _ => None,
        };
    }

    match segments.as_slice() {
        ["search"] => {
            let query = url
                .query_pairs()
                .find(|(k, _)| k == "query" || k == "q")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            let sorting = url
                .query_pairs()
                .find(|(k, _)| k == "sort_by")
                .map(|(_, v)| v.into_owned().to_ascii_lowercase())
                .unwrap_or_else(|| "relevance".into());
            Some(Mode::Search { query, sorting })
        }
        [user] | [user, "albums", "all"]
            if !matches!(*user, "artwork" | "projects" | "search" | "challenges" | "contests") =>
        {
            Some(Mode::User {
                user: (*user).to_string(),
                album_id: None,
            })
        }
        [user, "albums", aid]
            if !matches!(*user, "artwork" | "projects" | "search") =>
        {
            Some(Mode::User {
                user: (*user).to_string(),
                album_id: Some((*aid).to_string()),
            })
        }
        [user, "likes"] => Some(Mode::Likes {
            user: (*user).to_string(),
        }),
        [user, "collections"] => Some(Mode::Collections {
            user: (*user).to_string(),
        }),
        [_, "collections", id] => Some(Mode::Collection {
            id: (*id).to_string(),
        }),
        [user, "following"] => Some(Mode::Following {
            user: (*user).to_string(),
        }),
        [kind, _slug, sub_kind, cid, ..]
            if matches!(*kind, "challenges" | "contests")
                && matches!(*sub_kind, "categories" | "challenges")
                && cid.chars().all(|c| c.is_ascii_digit()) =>
        {
            let sorting = url
                .query_pairs()
                .find(|(k, _)| k == "sorting")
                .map(|(_, v)| v.into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "popular".into());
            Some(Mode::Challenge {
                id: (*cid).to_string(),
                sorting,
            })
        }
        _ => None,
    }
}

fn generate_token(len: usize) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut state = nanos ^ COUNTER.fetch_add(0x9e3779b97f4a7c15, Ordering::Relaxed);
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push(ALPHABET[(state as usize) % ALPHABET.len()] as char);
    }
    out
}

fn no_cache(url: &str) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    let token = generate_token(8);
    format!("{url}{sep}{}={}", &token[..4], &token[4..])
}

fn upgrade_image_url(raw: &str) -> (String, Vec<String>) {
    if raw.contains("/images/images/") {
        if let Some((lhs, rhs)) = raw.split_once("/large/") {
            let primary = format!("{lhs}/8k/{rhs}");
            let fallbacks = ["4k", "large", "medium", "small"]
                .iter()
                .map(|size| format!("{lhs}/{size}/{rhs}"))
                .collect();
            return (primary, fallbacks);
        }
    }
    (raw.to_string(), Vec::new())
}

fn extract_project_assets(project: &Value, user_hint: &str) -> Vec<MediaItem> {
    let hash_id = project
        .get("hash_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let title = project
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let username = project
        .pointer("/user/username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(user_hint)
        .to_string();

    let Some(assets) = project.get("assets").and_then(Value::as_array) else {
        return Vec::new();
    };
    let count = assets.len();
    let mut items = Vec::new();
    for (idx, asset) in assets.iter().enumerate() {
        let asset_id = asset
            .get("id")
            .and_then(Value::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| (idx + 1).to_string());
        let has_image = asset
            .get("has_image")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !has_image {
            continue;
        }
        let Some(raw_url) = asset.get("image_url").and_then(Value::as_str) else {
            continue;
        };
        let (upgraded, fallbacks) = upgrade_image_url(raw_url);
        let url = no_cache(&upgraded);
        let num = idx + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "artstation".into());
        fields.insert("id".into(), hash_id.clone());
        fields.insert("asset_id".into(), asset_id.clone());
        fields.insert("title".into(), title.clone());
        fields.insert(
            "userinfo".into(),
            serde_json::json!({"username": username.clone(), "id": project.pointer("/user/id").cloned().unwrap_or(Value::Null)}).to_string(),
        );
        fields.insert(
            "asset".into(),
            serde_json::json!({
                "id": asset_id.clone(),
                "has_image": has_image,
                "image_url": raw_url,
            })
            .to_string(),
        );
        fields.insert("user".into(), username.clone());
        fields.insert("username".into(), username.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("artstation_{hash_id}_{asset_id}"));
        fields.insert(
            "extension".into(),
            extension_from_url(&url).unwrap_or_else(|| "jpg".into()),
        );
        if !fallbacks.is_empty() {
            fields.insert(
                "_fallback".into(),
                serde_json::to_string(&fallbacks).unwrap_or_default(),
            );
        }
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/artwork/{hash_id}")),
        });
    }
    items
}

async fn paginate_projects(ctx: &Ctx<'_>, base_url: &str, extra: &[(&str, &str)]) -> Result<Vec<String>> {
    let mut hash_ids = Vec::new();
    let mut fetched = 0usize;
    for page in 1..=200u32 {
        let mut url = Url::parse(base_url)?;
        {
            let mut qp = url.query_pairs_mut();
            for (k, v) in extra {
                qp.append_pair(k, v);
            }
            qp.append_pair("page", &page.to_string());
        }
        let resp = ctx
            .client
            .get_json(
                url.as_str(),
                &[
                    ("Accept", "application/json, text/plain, */*"),
                    ("Cache-Control", "max-age=0"),
                    ("Origin", ROOT),
                    ("Referer", "https://www.artstation.com/"),
                    ("Sec-Fetch-Dest", "empty"),
                    ("Sec-Fetch-Mode", "cors"),
                    ("Sec-Fetch-Site", "same-origin"),
                ],
            )
            .await?;
        let Some(arr) = resp.get("data").and_then(Value::as_array) else {
            break;
        };
        if arr.is_empty() {
            break;
        }
        for proj in arr {
            if let Some(hid) = proj.get("hash_id").and_then(Value::as_str) {
                hash_ids.push(hid.to_string());
            }
        }
        fetched += arr.len();
        let total = resp.get("total_count").and_then(Value::as_u64).unwrap_or(0) as usize;
        if fetched >= total {
            break;
        }
    }
    if let Some(max_posts) = ctx
        .config
        .extractor_value("artstation", "max-posts")
        .and_then(Value::as_u64)
    {
        hash_ids.truncate(max_posts as usize);
    }
    Ok(hash_ids)
}

#[async_trait]
impl Extractor for ArtstationExtractor {
    fn name(&self) -> &'static str {
        "ArtStation"
    }

    fn category(&self) -> &'static str {
        "artstation"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported artstation URL"))?;
        match mode {
            Mode::Project { hash_id } => {
                let data = ctx
                    .client
                    .get_json(
                        &format!("{ROOT}/projects/{hash_id}.json"),
                        &[
                            ("Accept", "application/json, text/plain, */*"),
                            ("Cache-Control", "max-age=0"),
                            ("Referer", "https://www.artstation.com/"),
                            ("Sec-Fetch-Dest", "empty"),
                            ("Sec-Fetch-Mode", "cors"),
                            ("Sec-Fetch-Site", "same-origin"),
                        ],
                    )
                    .await?;
                Ok(Extraction {
                    items: extract_project_assets(&data, ""),
                    queue: Vec::new(),
                })
            }
            Mode::User { user, album_id } => {
                let aid = album_id.unwrap_or_else(|| "all".into());
                let hash_ids = paginate_projects(
                    ctx,
                    &format!("{ROOT}/users/{user}/projects.json"),
                    &[("album_id", &aid)],
                )
                .await?;
                let queue = hash_ids
                    .into_iter()
                    .map(|hid| format!("{ROOT}/artwork/{hid}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Likes { user } => {
                let hash_ids =
                    paginate_projects(ctx, &format!("{ROOT}/users/{user}/likes.json"), &[]).await?;
                let queue = hash_ids
                    .into_iter()
                    .map(|hid| format!("{ROOT}/artwork/{hid}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Collection { id } => {
                let hash_ids = paginate_projects(
                    ctx,
                    &format!("{ROOT}/collections/{id}/projects.json"),
                    &[("collection_id", &id)],
                )
                .await?;
                let queue = hash_ids
                    .into_iter()
                    .map(|hid| format!("{ROOT}/artwork/{hid}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Collections { user } => {
                let data = ctx
                    .client
                    .get_json(
                        &format!("{ROOT}/collections.json?username={user}"),
                        &[("Cache-Control", "max-age=0")],
                    )
                    .await?;
                let mut queue = Vec::new();
                if let Some(arr) = data.as_array() {
                    for c in arr {
                        if let Some(id) = c.get("id").and_then(Value::as_u64) {
                            queue.push(format!("{ROOT}/{user}/collections/{id}"));
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Following { user } => {
                let mut queue = Vec::new();
                let mut fetched = 0usize;
                for page in 1..=100u32 {
                    let resp = ctx
                        .client
                        .get_json(
                            &format!("{ROOT}/users/{user}/following.json?page={page}"),
                            &[("Cache-Control", "max-age=0")],
                        )
                        .await?;
                    let Some(arr) = resp.get("data").and_then(Value::as_array) else {
                        break;
                    };
                    if arr.is_empty() {
                        break;
                    }
                    for u in arr {
                        if let Some(uname) = u.get("username").and_then(Value::as_str) {
                            queue.push(format!("{ROOT}/{uname}"));
                        }
                    }
                    fetched += arr.len();
                    let total = resp.get("total_count").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if fetched >= total {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { query, sorting } => {
                let csrf = ctx
                    .client
                    .post_json(
                        &format!("{ROOT}/api/v2/csrf_protection/token.json"),
                        &json!({}),
                        &[("Accept", "*/*"), ("Origin", ROOT)],
                    )
                    .await?
                    .get("public_csrf_token")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();

                let mut queue = Vec::new();
                let mut fetched = 0usize;
                for page in 1..=50u32 {
                    let pro_first = if ctx.config.extractor_bool("artstation", "pro-first", true) {
                        "1"
                    } else {
                        "0"
                    };
                    let body = json!({
                        "query": query,
                        "page": page,
                        "per_page": 50,
                        "sorting": sorting,
                        "pro_first": pro_first,
                        "filters": [],
                        "additional_fields": [],
                    });
                    let resp = ctx
                        .client
                        .post_json(
                            &format!("{ROOT}/api/v2/search/projects.json"),
                            &body,
                            &[
                                ("Accept", "application/json, text/plain, */*"),
                                ("Origin", ROOT),
                                ("PUBLIC-CSRF-TOKEN", &csrf),
                            ],
                        )
                        .await?;
                    let Some(arr) = resp.get("data").and_then(Value::as_array) else {
                        break;
                    };
                    if arr.is_empty() {
                        break;
                    }
                    for p in arr {
                        if let Some(hid) = p.get("hash_id").and_then(Value::as_str) {
                            queue.push(format!("{ROOT}/artwork/{hid}"));
                        }
                    }
                    fetched += arr.len();
                    let total = resp.get("total_count").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if fetched >= total {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Challenge { id, sorting } => {
                let comp_root = format!("{ROOT}/api/v2/competition");
                let _challenge = ctx
                    .client
                    .get_json(
                        &format!("{comp_root}/challenges/{id}.json"),
                        &[("Cache-Control", "max-age=0")],
                    )
                    .await?;
                let mut items = Vec::new();
                let mut seen_urls = std::collections::HashSet::new();
                for sub_page in 1..=100u32 {
                    let sub_url = format!(
                        "{comp_root}/submissions.json?page={sub_page}&per_page=50&challenge_id={id}&sort_by={sorting}"
                    );
                    let resp = ctx
                        .client
                        .get_json(&sub_url, &[("Cache-Control", "max-age=0")])
                        .await?;
                    let subs = resp.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
                    if subs.is_empty() {
                        break;
                    }
                    for sub in &subs {
                        let Some(sid) = sub.get("id").and_then(Value::as_u64) else {
                            continue;
                        };
                        for up_page in 1..=50u32 {
                            let up_url = format!(
                                "{comp_root}/submissions/{sid}/submission_updates.json?page={up_page}&per_page=50"
                            );
                            let up_resp = ctx
                                .client
                                .get_json(&up_url, &[("Cache-Control", "max-age=0")])
                                .await?;
                            let updates = up_resp.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
                            if updates.is_empty() {
                                break;
                            }
                            for update in &updates {
                                let body = update.get("body").and_then(Value::as_str).unwrap_or("");
                                let mut rest = body;
                                while let Some(pos) = rest.find(" href=\"") {
                                    let after = &rest[pos + " href=\"".len()..];
                                    let Some(end) = after.find('"') else { break };
                                    let asset_url = after[..end].to_string();
                                    rest = &after[end..];
                                    if !asset_url.starts_with("http") || !seen_urls.insert(asset_url.clone()) {
                                        continue;
                                    }
                                    let no_query = asset_url.split('?').next().unwrap_or(&asset_url).to_string();
                                    let media_url = no_cache(&asset_url);
                                    let stem = no_query
                                        .rsplit('/')
                                        .next()
                                        .and_then(|n| n.rsplit_once('.'))
                                        .map(|(s, _)| s.to_string())
                                        .unwrap_or_else(|| sid.to_string());
                                    let ext = extension_from_url(&no_query).unwrap_or_else(|| "jpg".into());
                                    let num = items.len() + 1;
                                    let mut fields = BTreeMap::new();
                                    fields.insert("category".into(), "artstation".into());
                                    fields.insert("id".into(), sid.to_string());
                                    fields.insert("asset_id".into(), format!("{sid}_{num}"));
                                    fields.insert("submission_id".into(), sid.to_string());
                                    fields.insert("challenge_id".into(), id.clone());
                                    fields.insert("username".into(), format!("challenge_{id}"));
                                    fields.insert("num".into(), num.to_string());
                                    fields.insert("filename".into(), stem);
                                    fields.insert("extension".into(), ext);
                                    items.push(MediaItem {
                                        url: media_url,
                                        fields,
                                        referer: Some(format!("{ROOT}/")),
                                    });
                                }
                            }
                            let up_total = up_resp.get("total_count").and_then(Value::as_u64).unwrap_or(0) as usize;
                            if updates.len() < 50 || up_total <= (up_page as usize) * 50 {
                                break;
                            }
                        }
                    }
                    let total = resp.get("total_count").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if subs.len() < 50 || total <= (sub_page as usize) * 50 {
                        break;
                    }
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Artwork { query_params } => {
                let extra: Vec<(&str, &str)> = query_params
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                let hash_ids =
                    paginate_projects(ctx, &format!("{ROOT}/projects.json"), &extra).await?;
                let queue = hash_ids
                    .into_iter()
                    .map(|hid| format!("{ROOT}/artwork/{hid}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{userinfo[username]}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{asset[id]}_{title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{asset[id]}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_artstation_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.artstation.com/artwork/abc123").unwrap()),
            Some(Mode::Project { hash_id }) if hash_id == "abc123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.artstation.com/").unwrap()),
            Some(Mode::User { user, album_id: None }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://artstn.co/p/xyz99").unwrap()),
            Some(Mode::Project { hash_id }) if hash_id == "xyz99"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.artstation.com/challenges/medieval/categories/123?sorting=latest").unwrap()),
            Some(Mode::Challenge { id, sorting }) if id == "123" && sorting == "latest"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.artstation.com/artwork?sorting=trending").unwrap()),
            Some(Mode::Artwork { .. })
        ));
    }

    #[test]
    fn upgrades_large_image_to_8k_with_no_cache_and_fallbacks() {
        let project = json!({
            "hash_id": "abc123",
            "title": "Concept",
            "user": { "username": "alice" },
            "assets": [{
                "id": 999,
                "has_image": true,
                "image_url": "https://cdna.artstation.com/p/assets/images/images/000/111/222/large/art.jpg?123"
            }]
        });
        let items = extract_project_assets(&project, "");
        assert_eq!(items.len(), 1);
        let parsed = Url::parse(&items[0].url).unwrap();
        assert!(parsed.path().contains("/8k/art.jpg"));
        assert_eq!(parsed.query_pairs().count(), 2);
        assert!(parsed.query().is_some_and(|q| q.starts_with("123&")));
        let fallback = items[0].fields.get("_fallback").unwrap();
        assert!(fallback.contains("/4k/art.jpg"));
        assert!(fallback.contains("/medium/art.jpg"));
    }
}
