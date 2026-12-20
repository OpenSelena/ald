use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const API_ROOT: &str = "https://apiv3.fansly.com/api";
const SITE_ROOT: &str = "https://fansly.com";

enum Mode {
    Post { id: String },
    Home { mode: Option<&'static str>, list_id: Option<String> },
    Lists,
    List { id: String },
    CreatorPosts { creator: String, wall_id: Option<String> },
    CreatorMedia { creator: String, wall_id: Option<String> },
}

pub struct FanslyExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("fansly.com") | Some("www.fansly.com")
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
        ["post", id] => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        ["home"] => Some(Mode::Home {
            mode: Some("0"),
            list_id: None,
        }),
        ["home", "subscribed"] => Some(Mode::Home {
            mode: Some("1"),
            list_id: None,
        }),
        ["home", "list", id] => Some(Mode::Home {
            mode: None,
            list_id: Some((*id).to_string()),
        }),
        ["lists"] => Some(Mode::Lists),
        ["lists", id] => Some(Mode::List {
            id: (*id).to_string(),
        }),
        [creator, "posts"] => Some(Mode::CreatorPosts {
            creator: (*creator).to_string(),
            wall_id: None,
        }),
        [creator, "posts", "wall", wall_id] => Some(Mode::CreatorPosts {
            creator: (*creator).to_string(),
            wall_id: Some((*wall_id).to_string()),
        }),
        [creator, "media"] => Some(Mode::CreatorMedia {
            creator: (*creator).to_string(),
            wall_id: None,
        }),
        [creator, "media", "wall", wall_id] => Some(Mode::CreatorMedia {
            creator: (*creator).to_string(),
            wall_id: Some((*wall_id).to_string()),
        }),
        [creator] if !matches!(*creator, "explore" | "messages" | "notifications" | "settings") => {
            Some(Mode::CreatorPosts {
                creator: (*creator).to_string(),
                wall_id: None,
            })
        }
        _ => None,
    }
}

fn now_ms() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_else(|_| "0".into())
}

fn token_from_ctx(ctx: &Ctx<'_>) -> Option<String> {
    ctx.config
        .extractor_value("fansly", "token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn api_call(ctx: &Ctx<'_>, endpoint: &str, params: &[(&str, &str)], token: Option<&str>) -> Result<Value> {
    let mut url = Url::parse(&format!("{API_ROOT}{endpoint}"))?;
    {
        let mut qp = url.query_pairs_mut();
        for (k, v) in params {
            qp.append_pair(k, v);
        }
        qp.append_pair("ngsw-bypass", "true");
    }
    let ts = now_ms();
    let mut headers: Vec<(&str, &str)> = vec![
        ("Origin", SITE_ROOT),
        ("Referer", "https://fansly.com/"),
        ("fansly-client-ts", &ts),
    ];
    if let Some(tok) = token {
        headers.push(("authorization", tok));
    }
    let data = ctx.client.get_json(url.as_str(), &headers).await?;
    Ok(data.get("response").cloned().unwrap_or(Value::Null))
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn pick_best_variant<'a>(media: &'a Value) -> Option<&'a Value> {
    let mut candidates: Vec<&'a Value> = Vec::new();
    if let Some(variants) = media.get("variants").and_then(Value::as_array) {
        for v in variants {
            if v.get("locations").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
                candidates.push(v);
            }
        }
    }
    if media
        .get("locations")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        candidates.push(media);
    }
    candidates.into_iter().max_by_key(|v| {
        let width = v.get("width").and_then(Value::as_i64).unwrap_or(0);
        let t = v.get("type").and_then(Value::as_i64).unwrap_or(0);
        let adj = if t > 256 { t - 500 } else { t };
        (width, adj)
    })
}

fn extract_media_items_from_response(
    response: &Value,
    extra_media: &HashMap<String, Value>,
    previews: bool,
    items_out: &mut Vec<MediaItem>,
    extra_ids_needed: Option<&mut Vec<String>>,
) -> Vec<String> {
    let mut post_ids = Vec::new();
    let mut accounts: HashMap<String, &Value> = HashMap::new();
    if let Some(arr) = response.get("accounts").and_then(Value::as_array) {
        for acc in arr {
            let id = str_val(acc.get("id"));
            if !id.is_empty() {
                accounts.insert(id, acc);
            }
        }
    }
    let mut media_map: HashMap<String, Value> = extra_media.clone();
    if let Some(arr) = response.get("accountMedia").and_then(Value::as_array) {
        for m in arr {
            let id = str_val(m.get("id"));
            if !id.is_empty() {
                media_map.insert(id, m.clone());
            }
        }
    }
    let mut bundles: HashMap<String, &Value> = HashMap::new();
    if let Some(arr) = response.get("accountMediaBundles").and_then(Value::as_array) {
        for b in arr {
            let id = str_val(b.get("id"));
            if !id.is_empty() {
                bundles.insert(id, b);
            }
        }
    }

    let Some(posts) = response.get("posts").and_then(Value::as_array) else {
        return post_ids;
    };

    let mut needed = extra_ids_needed;
    for post in posts {
        let post_id = str_val(post.get("id"));
        if post_id.is_empty() {
            continue;
        }
        post_ids.push(post_id.clone());
        let account_id = str_val(post.get("accountId"));
        let username = accounts
            .get(&account_id)
            .and_then(|a| a.get("username"))
            .and_then(Value::as_str)
            .unwrap_or(&account_id)
            .to_string();
        let account_obj = accounts
            .get(&account_id)
            .map(|a| (*a).clone())
            .unwrap_or_else(|| serde_json::json!({"id": account_id, "username": username}));

        let Some(raw_attachments) = post.get("attachments").and_then(Value::as_array) else {
            continue;
        };
        let mut resolved_attachments: Vec<&Value> = Vec::new();
        for att in raw_attachments {
            let cid = str_val(att.get("contentId"));
            if cid.is_empty() {
                resolved_attachments.push(att);
            } else if let Some(m) = media_map.get(&cid) {
                resolved_attachments.push(m);
            } else if let Some(bundle) = bundles.get(&cid) {
                if let Some(bc) = bundle.get("bundleContent").and_then(Value::as_array) {
                    let mut sorted: Vec<&Value> = bc.iter().collect();
                    sorted.sort_by_key(|c| c.get("pos").and_then(Value::as_i64).unwrap_or(0));
                    for c in sorted {
                        let mid = str_val(c.get("accountMediaId"));
                        if let Some(m) = media_map.get(&mid) {
                            resolved_attachments.push(m);
                        } else if let Some(ref mut list) = needed {
                            if !mid.is_empty() {
                                list.push(mid);
                            }
                        }
                    }
                }
            }
        }

        let count = resolved_attachments.len();
        for (idx, att) in resolved_attachments.into_iter().enumerate() {
            let media_node = att.get("media");
            let preview_node = att.get("preview");
            let chosen = media_node
                .and_then(pick_best_variant)
                .or_else(|| if previews { preview_node.and_then(pick_best_variant) } else { None });
            let Some(variant) = chosen else {
                continue;
            };
            let Some(location) = variant.get("locations").and_then(Value::as_array).and_then(|a| a.first()) else {
                continue;
            };
            let Some(raw_loc) = location.get("location").and_then(Value::as_str) else {
                continue;
            };
            let is_manifest = location.get("metadata").is_some();
            let final_url = if is_manifest {
                format!("ytdl:{raw_loc}")
            } else {
                raw_loc.to_string()
            };
            let file_id = str_val(variant.get("id"));
            let mime = variant.get("mimetype").and_then(Value::as_str).unwrap_or("");
            let ext = if is_manifest {
                "mp4".to_string()
            } else {
                extension_from_url(raw_loc).unwrap_or_else(|| {
                    if mime.starts_with("video/") {
                        "mp4".into()
                    } else {
                        "jpg".into()
                    }
                })
            };

            let num = idx + 1;
            let mut file_obj = variant.as_object().cloned().unwrap_or_default();
            file_obj.insert("id".into(), Value::String(file_id.clone()));
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "fansly".into());
            fields.insert("id".into(), post_id.clone());
            fields.insert("post_id".into(), post_id.clone());
            fields.insert("file_id".into(), file_id.clone());
            fields.insert("account_id".into(), account_id.clone());
            fields.insert("username".into(), username.clone());
            fields.insert("user".into(), username.clone());
            fields.insert("account".into(), account_obj.to_string());
            fields.insert("file".into(), Value::Object(file_obj).to_string());
            fields.insert("num".into(), num.to_string());
            fields.insert("count".into(), count.to_string());
            fields.insert("extension".into(), ext);
            items_out.push(MediaItem {
                url: final_url,
                fields,
                referer: Some(format!("{SITE_ROOT}/")),
            });
        }
    }
    post_ids
}

async fn resolve_extra_media(
    ctx: &Ctx<'_>,
    responses: &[Value],
    token: Option<&str>,
) -> HashMap<String, Value> {
    let mut missing = Vec::new();
    let mut dummy = Vec::new();
    for resp in responses {
        extract_media_items_from_response(resp, &HashMap::new(), false, &mut dummy, Some(&mut missing));
    }
    let mut out = HashMap::new();
    if missing.is_empty() {
        return out;
    }
    for chunk in missing.chunks(50) {
        let joined = chunk.join(",");
        if let Ok(Value::Array(arr)) = api_call(ctx, "/v1/account/media", &[("ids", &joined)], token).await {
            for m in arr {
                let id = str_val(m.get("id"));
                if !id.is_empty() {
                    out.insert(id, m);
                }
            }
        }
    }
    out
}

async fn lookup_account(ctx: &Ctx<'_>, creator: &str, token: Option<&str>) -> Result<Value> {
    let params = if let Some(id) = creator.strip_prefix("id:") {
        [("ids", id)]
    } else {
        [("usernames", creator)]
    };
    let resp = api_call(ctx, "/v1/account", &params, token).await?;
    resp.as_array()
        .and_then(|a| a.first())
        .cloned()
        .ok_or_else(|| anyhow!("fansly account '{creator}' not found"))
}

#[async_trait]
impl Extractor for FanslyExtractor {
    fn name(&self) -> &'static str {
        "Fansly"
    }

    fn category(&self) -> &'static str {
        "fansly"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported fansly URL"))?;
        let token = token_from_ctx(ctx);
        if token.is_none() {
            eprintln!("warning: fansly has no 'extractor.fansly.token' configured; paid/private posts will be inaccessible");
        }
        let previews = ctx
            .config
            .extractor_value("fansly", "previews")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        match mode {
            Mode::Post { id } => {
                let resp = api_call(ctx, "/v1/post", &[("ids", &id)], token.as_deref()).await?;
                let extra = resolve_extra_media(ctx, std::slice::from_ref(&resp), token.as_deref()).await;
                let mut items = Vec::new();
                extract_media_items_from_response(&resp, &extra, previews, &mut items, None);
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Lists => {
                let resp = api_call(ctx, "/v1/lists/account", &[("itemId", "")], token.as_deref()).await?;
                let mut queue = Vec::new();
                if let Some(arr) = resp.as_array() {
                    for list in arr {
                        let id = str_val(list.get("id"));
                        if !id.is_empty() {
                            queue.push(format!("{SITE_ROOT}/lists/{id}"));
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::List { id } => {
                let mut after = String::new();
                let mut account_ids = Vec::new();
                for _ in 0..100 {
                    let mut params = vec![("listId", id.as_str()), ("limit", "50"), ("sortMode", "3")];
                    if !after.is_empty() {
                        params.push(("after", &after));
                    }
                    let resp = api_call(ctx, "/v1/lists/itemsnew", &params, token.as_deref()).await?;
                    let Some(arr) = resp.as_array() else { break };
                    if arr.is_empty() {
                        break;
                    }
                    for item in arr {
                        let aid = str_val(item.get("id"));
                        if !aid.is_empty() {
                            account_ids.push(aid);
                        }
                    }
                    after = str_val(arr.last().and_then(|v| v.get("sortId")));
                    if after.is_empty() {
                        break;
                    }
                }
                let mut queue = Vec::new();
                for chunk in account_ids.chunks(50) {
                    let joined = chunk.join(",");
                    if let Ok(Value::Array(accs)) =
                        api_call(ctx, "/v1/account", &[("ids", &joined)], token.as_deref()).await
                    {
                        for acc in accs {
                            if let Some(uname) = acc.get("username").and_then(Value::as_str) {
                                queue.push(format!("{SITE_ROOT}/{uname}/posts"));
                            }
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Home { mode, list_id } => {
                let mut before = "0".to_string();
                let mut responses = Vec::new();
                for _ in 0..100 {
                    let mut params = vec![("before", before.as_str()), ("after", "0")];
                    if let Some(m) = mode {
                        params.push(("mode", m));
                    }
                    if let Some(ref lid) = list_id {
                        params.push(("listId", lid.as_str()));
                    }
                    let resp = api_call(ctx, "/v1/timeline/home", &params, token.as_deref()).await?;
                    let min_id = resp
                        .get("posts")
                        .and_then(Value::as_array)
                        .and_then(|posts| {
                            posts
                                .iter()
                                .filter_map(|p| str_val(p.get("id")).parse::<u64>().ok())
                                .min()
                        });
                    let Some(next) = min_id else { break };
                    responses.push(resp);
                    before = next.to_string();
                }
                let extra = resolve_extra_media(ctx, &responses, token.as_deref()).await;
                let mut items = Vec::new();
                for resp in &responses {
                    extract_media_items_from_response(resp, &extra, previews, &mut items, None);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::CreatorPosts { creator, wall_id } => {
                let account = lookup_account(ctx, &creator, token.as_deref()).await?;
                let account_id = str_val(account.get("id"));
                let wall_ids = select_walls(&account, wall_id.as_deref())?;
                let mut responses = Vec::new();
                for wid in wall_ids {
                    let mut before = "0".to_string();
                    for _ in 0..200 {
                        let resp = api_call(
                            ctx,
                            &format!("/v1/timelinenew/{account_id}"),
                            &[
                                ("before", &before),
                                ("after", "0"),
                                ("wallId", &wid),
                                ("contentSearch", ""),
                            ],
                            token.as_deref(),
                        )
                        .await?;
                        let min_id = resp
                            .get("posts")
                            .and_then(Value::as_array)
                            .and_then(|posts| {
                                posts
                                    .iter()
                                    .filter_map(|p| str_val(p.get("id")).parse::<u64>().ok())
                                    .min()
                            });
                        let Some(next) = min_id else { break };
                        responses.push(resp);
                        before = next.to_string();
                    }
                }
                let extra = resolve_extra_media(ctx, &responses, token.as_deref()).await;
                let mut items = Vec::new();
                for resp in &responses {
                    extract_media_items_from_response(resp, &extra, previews, &mut items, None);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::CreatorMedia { creator, wall_id } => {
                let account = lookup_account(ctx, &creator, token.as_deref()).await?;
                let account_id = str_val(account.get("id"));
                let wall_ids = select_walls(&account, wall_id.as_deref())?;
                let mut responses = Vec::new();
                for wid in wall_ids {
                    let mut before = String::new();
                    for _ in 0..200 {
                        let resp = api_call(
                            ctx,
                            "/v1/mediaoffers/location",
                            &[
                                ("locationId", &wid),
                                ("locationType", "1002"),
                                ("accountId", &account_id),
                                ("mediaType", ""),
                                ("before", &before),
                                ("after", "0"),
                                ("limit", "30"),
                                ("offset", "0"),
                            ],
                            token.as_deref(),
                        )
                        .await?;
                        let Some(data) = resp.get("data").and_then(Value::as_array) else {
                            break;
                        };
                        if data.is_empty() {
                            break;
                        }
                        let next_before = str_val(data.last().and_then(|d| d.get("id")));
                        if let Some(agg) = resp.get("aggregationData") {
                            responses.push(agg.clone());
                        }
                        if next_before.is_empty() || next_before == before {
                            break;
                        }
                        before = next_before;
                    }
                }
                let extra = resolve_extra_media(ctx, &responses, token.as_deref()).await;
                let mut items = Vec::new();
                for resp in &responses {
                    extract_media_items_from_response(resp, &extra, previews, &mut items, None);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{account[username]} ({account[id]})"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{num}_{file[id]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{file[id]}"
    }
}

fn select_walls(account: &Value, wall_id: Option<&str>) -> Result<Vec<String>> {
    let walls = account
        .get("walls")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(target) = wall_id {
        if walls.iter().any(|w| str_val(w.get("id")) == target) {
            return Ok(vec![target.to_string()]);
        }
        return Err(anyhow!("fansly wall '{target}' not found"));
    }
    let ids: Vec<String> = walls
        .iter()
        .map(|w| str_val(w.get("id")))
        .filter(|id| !id.is_empty())
        .collect();
    if ids.is_empty() {
        Ok(vec![String::new()])
    } else {
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_fansly_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://fansly.com/post/123456789").unwrap()),
            Some(Mode::Post { id }) if id == "123456789"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fansly.com/alice/posts").unwrap()),
            Some(Mode::CreatorPosts { creator, wall_id: None }) if creator == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fansly.com/alice/media/wall/99").unwrap()),
            Some(Mode::CreatorMedia { creator, wall_id: Some(w) }) if creator == "alice" && w == "99"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fansly.com/home/subscribed").unwrap()),
            Some(Mode::Home { mode: Some("1"), .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/post/1").unwrap()).is_none());
    }

    #[test]
    fn extracts_variants_and_previews() {
        let resp = json!({
            "accounts": [{ "id": "10", "username": "alice" }],
            "accountMedia": [{
                "id": "m1",
                "media": {
                    "id": "555",
                    "mimetype": "image/jpeg",
                    "variants": [
                        { "id": "v1", "type": 1, "width": 600, "mimetype": "image/jpeg", "locations": [{ "location": "https://cdn.fansly.com/small.jpg" }] },
                        { "id": "v2", "type": 1, "width": 2000, "mimetype": "image/jpeg", "locations": [{ "location": "https://cdn.fansly.com/orig.jpg" }] }
                    ],
                    "locations": []
                }
            }],
            "accountMediaBundles": [],
            "posts": [{
                "id": "p1",
                "accountId": "10",
                "attachments": [{ "contentId": "m1" }]
            }]
        });
        let mut items = Vec::new();
        extract_media_items_from_response(&resp, &HashMap::new(), true, &mut items, None);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://cdn.fansly.com/orig.jpg");
        assert_eq!(items[0].fields.get("username").map(String::as_str), Some("alice"));
    }
}
