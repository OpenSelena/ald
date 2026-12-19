use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;
use tokio::sync::mpsc;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.patreon.com";
const PATREON_UA: &str = "Patreon/126.9.0.15 (Android; Android 14; Scale/2.10)";

const API_FIELDS: &str = "include=campaign,access_rules,attachments,attachments_media,audio,images,media,user,user_defined_tags\
&fields[campaign]=name,url,is_nsfw\
&fields[post]=content,current_user_can_view,image,is_paid,post_file,published_at,title,url\
&fields[user]=full_name,url\
&fields[media]=id,image_urls,download_url,file_name\
&json-api-version=1.0";

enum Mode {
    Post { slug: String, creator: String },
    Collection { id: String },
    Home,
    Creator { creator: String, query: String },
}

pub struct PatreonExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("patreon.com") | Some("www.patreon.com")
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
    let query = url.query().unwrap_or("").to_string();
    match segments.as_slice() {
        ["posts", slug] => Some(Mode::Post {
            slug: (*slug).to_string(),
            creator: String::new(),
        }),
        [creator, "posts", id] => Some(Mode::Post {
            slug: (*id).to_string(),
            creator: (*creator).to_string(),
        }),
        ["collection", id] => Some(Mode::Collection {
            id: (*id).to_string(),
        }),
        ["home"] => Some(Mode::Home),
        ["profile", "creators"] => Some(Mode::Creator {
            creator: String::new(),
            query,
        }),
        ["c" | "cw", creator] | ["c" | "cw", creator, "posts"] => Some(Mode::Creator {
            creator: (*creator).to_string(),
            query,
        }),
        ["user"] | ["user", "posts"] if query.contains("u=") || query.contains("c=") => {
            Some(Mode::Creator {
                creator: String::new(),
                query,
            })
        }
        [creator] | [creator, "posts"] => Some(Mode::Creator {
            creator: (*creator).to_string(),
            query,
        }),
        _ => None,
    }
}

fn between<'a>(text: &'a str, begin: &str, end: &str) -> Option<&'a str> {
    let start = text.find(begin)? + begin.len();
    let rest = &text[start..];
    let stop = rest.find(end)?;
    Some(&rest[..stop])
}

fn extract_bootstrap(html: &str) -> Option<Value> {
    if let Some(next_raw) = between(html, "<script id=\"__NEXT_DATA__\" type=\"application/json\">", "</script>") {
        if let Ok(next_json) = serde_json::from_str::<Value>(next_raw) {
            if let Some(env) = next_json.pointer("/props/pageProps/bootstrapEnvelope") {
                if let Some(bs) = env.get("pageBootstrap").or_else(|| env.get("bootstrap")) {
                    return Some(bs.clone());
                }
            }
        }
    }
    if let Some(raw) = between(html, "window.patreon = {\"bootstrap\":", "},\"apiServer\"") {
        let candidate = format!("{raw}}}");
        if let Ok(v) = serde_json::from_str::<Value>(&candidate) {
            return Some(v);
        }
    }
    if let Some(raw) = between(html, "window.patreon = wrapInProxy({\"bootstrap\":", "},\"apiServer\"") {
        let candidate = format!("{raw}}}");
        if let Ok(v) = serde_json::from_str::<Value>(&candidate) {
            return Some(v);
        }
    }
    None
}

fn extract_campaign_id_from_html(html: &str) -> Option<String> {
    if let Some(bs) = extract_bootstrap(html) {
        if let Some(cid) = bs.pointer("/campaign/data/id").and_then(Value::as_str) {
            return Some(cid.to_string());
        }
    }
    if let Some(cid) = between(html, r#"{\"value\":{\"campaign\":{\"data\":{\"id\":\""#, r#"\""#) {
        if !cid.is_empty() {
            return Some(cid.to_string());
        }
    }
    static RE_CAMPAIGN_DATA: OnceLock<Regex> = OnceLock::new();
    let re_data = RE_CAMPAIGN_DATA.get_or_init(|| {
        Regex::new(r#""campaign"\s*:\s*\{\s*"data"\s*:\s*\{\s*"id"\s*:\s*"(\d+)""#).unwrap()
    });
    if let Some(caps) = re_data.captures(html) {
        return Some(caps[1].to_string());
    }
    static RE_CAMPAIGN_PATH: OnceLock<Regex> = OnceLock::new();
    let re_path = RE_CAMPAIGN_PATH.get_or_init(|| Regex::new(r#"/campaign/(\d+)/"#).unwrap());
    if let Some(caps) = re_path.captures(html) {
        return Some(caps[1].to_string());
    }
    None
}

fn og_value(html: &str, property: &str) -> Option<String> {
    let marker = format!("property=\"{property}\"");
    let pos = html.find(&marker)?;
    let rest = &html[pos..];
    let content_pos = rest.find("content=")?;
    let after = &rest[content_pos + 8..];
    let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
    let end = after.find('"').or_else(|| after.find('\''))?;
    Some(after[..end].replace("&amp;", "&").replace("&quot;", "\""))
}

fn content_img_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"><figure><img src="([^"]+)""#).unwrap())
}

fn file_hash(url: &str) -> String {
    url.split('?')
        .next()
        .unwrap_or(url)
        .split('/')
        .rev()
        .find(|seg| seg.len() == 32 && seg.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or("")
        .to_string()
}

fn index_included(included: Option<&Value>) -> HashMap<(String, String), Value> {
    let mut map = HashMap::new();
    let Some(arr) = included.and_then(Value::as_array) else {
        return map;
    };
    for inc in arr {
        let Some(kind) = inc.get("type").and_then(Value::as_str) else { continue };
        let Some(id) = inc.get("id").and_then(Value::as_str) else { continue };
        if let Some(attrs) = inc.get("attributes") {
            map.insert((kind.to_string(), id.to_string()), attrs.clone());
        }
    }
    map
}

fn rel_files<'a>(post: &Value, inc: &'a HashMap<(String, String), Value>, key: &str) -> Vec<&'a Value> {
    let Some(arr) = post.pointer(&format!("/relationships/{key}/data")).and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let kind = item.get("type")?.as_str()?;
            let id = item.get("id")?.as_str()?;
            inc.get(&(kind.to_string(), id.to_string()))
        })
        .collect()
}

fn extract_post_items(
    post: &Value,
    inc: &HashMap<(String, String), Value>,
    fallback_creator: &str,
    items_out: &mut Vec<MediaItem>,
) {
    let post_id = post
        .get("id")
        .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))
        .unwrap_or_default();
    let Some(attr) = post.get("attributes") else { return };
    if attr.get("current_user_can_view").and_then(Value::as_bool) == Some(false) {
        return;
    }
    let title = attr.get("title").and_then(Value::as_str).unwrap_or("").to_string();
    let creator = post
        .pointer("/relationships/user/data/id")
        .and_then(Value::as_str)
        .and_then(|uid| inc.get(&("user".to_string(), uid.to_string())))
        .and_then(|u| u.get("full_name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_creator)
        .to_string();

    let mut candidates: Vec<(String, String)> = Vec::new();
    for img in rel_files(post, inc, "images") {
        if let Some(url) = img.get("download_url").and_then(Value::as_str) {
            let name = img.get("file_name").and_then(Value::as_str).unwrap_or("");
            candidates.push((url.to_string(), name.to_string()));
        }
    }
    if let Some(url) = attr.pointer("/image/large_url").and_then(Value::as_str) {
        let name = attr.pointer("/image/file_name").and_then(Value::as_str).unwrap_or("");
        candidates.push((url.to_string(), name.to_string()));
    }
    for att in rel_files(post, inc, "attachments_media") {
        if let Some(url) = att.get("download_url").and_then(Value::as_str) {
            let name = att.get("file_name").and_then(Value::as_str).unwrap_or("");
            candidates.push((url.to_string(), name.to_string()));
        }
    }
    if let Some(url) = attr.pointer("/post_file/url").and_then(Value::as_str) {
        let name = attr.pointer("/post_file/name").and_then(Value::as_str).unwrap_or("");
        candidates.push((url.to_string(), name.to_string()));
    }
    if let Some(content) = attr.get("content").and_then(Value::as_str) {
        for cap in content_img_re().captures_iter(content) {
            let u = cap[1].replace("&amp;", "&");
            candidates.push((u, String::new()));
        }
    }

    let mut seen_hashes = HashSet::new();
    let mut deduped = Vec::new();
    for (url, name) in candidates {
        let h = file_hash(&url);
        if !h.is_empty() && !seen_hashes.insert(h) {
            continue;
        }
        deduped.push((url, name));
    }

    let count = deduped.len();
    for (idx, (raw_url, name)) in deduped.into_iter().enumerate() {
        let num = idx + 1;
        let is_hls = extension_from_url(&raw_url).as_deref() == Some("m3u8");
        let final_url = if is_hls {
            format!("ytdl:{raw_url}")
        } else {
            raw_url.clone()
        };
        let ext = if is_hls {
            "mp4".to_string()
        } else {
            extension_from_url(&name)
                .or_else(|| extension_from_url(&raw_url))
                .unwrap_or_else(|| "jpg".into())
        };
        let stem = if !name.is_empty() {
            name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name).to_string()
        } else {
            format!("{post_id}_{num:02}")
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "patreon".into());
        fields.insert("id".into(), post_id.clone());
        fields.insert(
            "creator".into(),
            serde_json::json!({"full_name": creator.clone()}).to_string(),
        );
        fields.insert("creator_name".into(), creator.clone());
        fields.insert("user".into(), creator.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items_out.push(MediaItem {
            url: final_url,
            fields,
            referer: Some(format!("{ROOT}/")),
        });
    }
}

async fn paginate_api(
    ctx: &Ctx<'_>,
    initial_url: String,
    fallback_creator: &str,
    tx: Option<&mpsc::UnboundedSender<MediaItem>>,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut next_url = Some(initial_url);
    let headers = [
        ("Content-Type", "application/vnd.api+json"),
        ("User-Agent", PATREON_UA),
    ];
    for _ in 0..400 {
        let Some(url) = next_url.take() else { break };
        let resp = ctx.client.get_json(&url, &headers).await?;
        let inc = index_included(resp.get("included"));
        let mut batch = Vec::new();
        if let Some(posts) = resp.get("data").and_then(Value::as_array) {
            for post in posts {
                extract_post_items(post, &inc, fallback_creator, &mut batch);
            }
        }
        if let Some(sender) = tx {
            let mut closed = false;
            for item in batch {
                if sender.send(item).is_err() {
                    closed = true;
                    break;
                }
            }
            if closed {
                break;
            }
        } else {
            items.extend(batch);
        }
        next_url = resp
            .pointer("/links/next")
            .and_then(Value::as_str)
            .map(|u| {
                if u.starts_with("http") {
                    u.to_string()
                } else {
                    format!("https://{u}")
                }
            });
    }
    Ok(items)
}

async fn extract_patreon_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported patreon URL"))?;
    let ua_headers = [("User-Agent", PATREON_UA)];
    match mode {
        Mode::Home => {
            let api_url = format!(
                "{ROOT}/api/stream?{API_FIELDS}&filter[is_following]=true&json-api-use-default-includes=false"
            );
            let items = paginate_api(ctx, api_url, "home", tx).await?;
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Collection { id } => {
            let coll = ctx
                .client
                .get_json(&format!("{ROOT}/api/collection/{id}"), &ua_headers)
                .await?;
            let thumb = coll
                .pointer("/data/attributes/thumbnail/url")
                .and_then(Value::as_str)
                .unwrap_or("");
            let campaign_id = between(thumb, "/campaign/", "/").unwrap_or("");
            if campaign_id.is_empty() {
                return Err(anyhow!("patreon collection {id}: missing campaign_id"));
            }
            let api_url = format!(
                "{ROOT}/api/posts?{API_FIELDS}&filter[campaign_id]={campaign_id}&filter[contains_exclusive_posts]=true&filter[is_draft]=false&filter[collection_id]={id}&filter[include_drops]=true&sort=collection_order"
            );
            let items = paginate_api(ctx, api_url, &id, tx).await?;
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Creator { creator, query } => {
            let campaign_id = if let Some(id) = creator.strip_prefix("id:") {
                id.to_string()
            } else if let Some(cid) = url
                .query_pairs()
                .find(|(k, _)| k == "c" || k == "campaign_id")
                .map(|(_, v)| v.into_owned())
            {
                cid
            } else {
                let page_url = if !creator.is_empty() {
                    format!("{ROOT}/{creator}")
                } else {
                    format!("{ROOT}/user?{query}")
                };
                let html = ctx.client.get_text(&page_url, &ua_headers).await?;
                extract_campaign_id_from_html(&html)
                    .ok_or_else(|| anyhow!("patreon: unable to resolve campaign_id for {page_url}"))?
            };
            let api_url = format!(
                "{ROOT}/api/posts?{API_FIELDS}&filter[campaign_id]={campaign_id}&filter[contains_exclusive_posts]=true&filter[is_draft]=false&sort=-published_at"
            );
            let items = paginate_api(ctx, api_url, &creator, tx).await?;
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Post { slug, creator } => {
            let page_url = if creator.is_empty() {
                format!("{ROOT}/posts/{slug}")
            } else {
                format!("{ROOT}/{creator}/posts/{slug}")
            };
            let html = ctx.client.get_text(&page_url, &ua_headers).await?;
            if let Some(bs) = extract_bootstrap(&html) {
                if let Some(post_obj) = bs.get("post") {
                    if let Some(data) = post_obj.get("data") {
                        let inc = index_included(post_obj.get("included"));
                        let mut items = Vec::new();
                        extract_post_items(data, &inc, &creator, &mut items);
                        if !items.is_empty() {
                            if let Some(sender) = tx {
                                for item in items {
                                    let _ = sender.send(item);
                                }
                                return Ok(Extraction::default());
                            }
                            return Ok(Extraction {
                                items,
                                queue: Vec::new(),
                            });
                        }
                    }
                }
            }
            // Fallback to OpenGraph if bootstrap is absent or restricted.
            let Some(media_url) = og_value(&html, "og:video")
                .or_else(|| og_value(&html, "og:image"))
            else {
                return Ok(Extraction::default());
            };
            let stem = media_url
                .split('?')
                .next()
                .unwrap_or(&media_url)
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| slug.clone());
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "patreon".into());
            fields.insert("id".into(), slug.clone());
            fields.insert(
                "creator".into(),
                serde_json::json!({"full_name": creator.clone()}).to_string(),
            );
            fields.insert("creator_name".into(), creator.clone());
            fields.insert("user".into(), creator);
            fields.insert("title".into(), og_value(&html, "og:title").unwrap_or_default());
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(&media_url).unwrap_or_else(|| "jpg".into()),
            );
            let item = MediaItem {
                url: media_url,
                fields,
                referer: Some(page_url),
            };
            if let Some(sender) = tx {
                let _ = sender.send(item);
                return Ok(Extraction::default());
            }
            Ok(Extraction {
                items: vec![item],
                queue: Vec::new(),
            })
        }
    }
}

#[async_trait]
impl Extractor for PatreonExtractor {
    fn name(&self) -> &'static str {
        "Patreon"
    }

    fn category(&self) -> &'static str {
        "patreon"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_patreon_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_patreon_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{creator[full_name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{title}_{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.patreon.com/alice/posts/12345").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.patreon.com/posts/title-999").unwrap()),
            Some(Mode::Post { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.patreon.com/c/alice").unwrap()),
            Some(Mode::Creator { creator, .. }) if creator == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.patreon.com/collection/42").unwrap()),
            Some(Mode::Collection { id }) if id == "42"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.patreon.com/home").unwrap()),
            Some(Mode::Home)
        ));
        assert!(parse_mode(&Url::parse("https://example.org/alice/posts/1").unwrap()).is_none());
    }

    #[test]
    fn extracts_post_from_api_payload() {
        let payload = json!({
            "data": [{
                "id": "999",
                "attributes": {
                    "title": "Demo Post",
                    "current_user_can_view": true,
                    "post_file": { "url": "https://stream.mux.com/abc.m3u8", "name": "video.m3u8" }
                },
                "relationships": {
                    "user": { "data": { "type": "user", "id": "u1" } },
                    "images": { "data": [{ "type": "media", "id": "m1" }] }
                }
            }],
            "included": [
                { "type": "user", "id": "u1", "attributes": { "full_name": "Alice" } },
                { "type": "media", "id": "m1", "attributes": { "download_url": "https://c10.patreonusercontent.com/a/b/img.png", "file_name": "art.png" } }
            ]
        });
        let inc = index_included(payload.get("included"));
        let mut items = Vec::new();
        extract_post_items(&payload["data"][0], &inc, "", &mut items);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://c10.patreonusercontent.com/a/b/img.png");
        assert_eq!(items[0].fields.get("creator_name").map(String::as_str), Some("Alice"));
        assert!(items[0].fields.get("creator").is_some_and(|v| v.contains("Alice")));
        assert_eq!(items[1].url, "ytdl:https://stream.mux.com/abc.m3u8");
    }

    #[test]
    fn extracts_campaign_id_without_next_data() {
        let html = r#"<html><script>window.__DATA__={"campaign":{"data":{"id":"369707","type":"campaign"}}};</script></html>"#;
        assert_eq!(extract_campaign_id_from_html(html).as_deref(), Some("369707"));
        let cdn_html = r#"<img src="https://c10.patreonusercontent.com/4/campaign/998877/avatar.jpg">"#;
        assert_eq!(extract_campaign_id_from_html(cdn_html).as_deref(), Some("998877"));
    }
}
