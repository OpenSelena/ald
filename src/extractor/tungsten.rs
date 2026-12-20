use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{between, extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://tungsten.run";
const API_ROOT: &str = "https://api.tungsten.run";
const PER_PAGE: usize = 40;
const MAX_PAGES: u32 = 1000;

pub struct TungstenExtractor;

enum Mode {
    Post { id: String },
    Model { uuid: String, version: Option<String> },
    User { user: String, query: Vec<(String, String)> },
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("tungsten.run") | Some("www.tungsten.run")
    )
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.is_empty())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !matches!(url.scheme(), "http" | "https") || !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["post", id, ..] if is_word(id) => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        ["model", uuid, ..] if is_word(uuid) => Some(Mode::Model {
            uuid: (*uuid).to_string(),
            version: query_param(url, "model_version").filter(|v| is_word(v)),
        }),
        ["user", user] | ["user", user, "posts"] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
            query: url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        }),
        _ => None,
    }
}

fn extract_next_data(html: &str) -> Result<Value> {
    let marker_pos = html
        .find("id=\"__NEXT_DATA__\"")
        .or_else(|| html.find("id='__NEXT_DATA__'"))
        .ok_or_else(|| anyhow!("tungsten: missing __NEXT_DATA__ script"))?;
    let after_marker = &html[marker_pos..];
    let gt = after_marker
        .find('>')
        .ok_or_else(|| anyhow!("tungsten: malformed __NEXT_DATA__ tag"))?;
    let json_start = &after_marker[gt + 1..];
    let end = json_start
        .find("</script>")
        .ok_or_else(|| anyhow!("tungsten: unterminated __NEXT_DATA__ tag"))?;
    serde_json::from_str(json_start[..end].trim())
        .map_err(|e| anyhow!("tungsten: invalid __NEXT_DATA__ JSON: {e}"))
}

fn post_to_item(post: &Value, search_tags: &str, referer: &str) -> Option<MediaItem> {
    let media_url = post
        .get("original_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let uuid = post
        .get("uuid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let title = post
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let date = post
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let username = post
        .pointer("/user/username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let extension = extension_from_url(&media_url).unwrap_or_else(|| "webp".to_string());

    let mut filename = String::new();
    if !date.is_empty() {
        filename.push_str(&date);
        filename.push(' ');
    }
    if !title.is_empty() {
        filename.push_str(&title);
        filename.push(' ');
    }
    if !uuid.is_empty() {
        filename.push_str(&uuid);
    } else {
        let tail = media_url.rsplit('/').next().unwrap_or("post");
        filename.push_str(tail);
    }

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "tungsten".into());
    fields.insert("uuid".into(), uuid.clone());
    fields.insert("id".into(), uuid);
    if !title.is_empty() {
        fields.insert("title".into(), title);
    }
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    fields.insert("username".into(), username.clone());
    fields.insert(
        "user".into(),
        serde_json::json!({"username": username}).to_string(),
    );
    if !search_tags.is_empty() {
        fields.insert("search_tags".into(), search_tags.to_string());
    }
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), extension);

    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(referer.to_string()),
    })
}

fn build_paginated_url(base: &str, params: &[(String, String)], page: u32) -> Result<String> {
    let mut url = Url::parse(base)?;
    {
        let mut qp = url.query_pairs_mut();
        for (k, v) in params {
            if k != "page" && k != "per_page" {
                qp.append_pair(k, v);
            }
        }
        qp.append_pair("page", &page.to_string());
        qp.append_pair("per_page", &PER_PAGE.to_string());
    }
    Ok(url.into())
}

async fn paginate_posts(
    ctx: &Ctx<'_>,
    base_url: &str,
    params: &[(String, String)],
    search_tags: &str,
    referer: &str,
) -> Result<Vec<MediaItem>> {
    let headers = [
        ("Origin", ROOT),
        ("Sec-Fetch-Dest", "empty"),
        ("Sec-Fetch-Mode", "cors"),
        ("Sec-Fetch-Site", "same-site"),
    ];
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    for page in 1..=MAX_PAGES {
        let req_url = build_paginated_url(base_url, params, page)?;
        let data = ctx.client.get_json(&req_url, &headers).await?;
        let Some(arr) = data.as_array() else {
            break;
        };
        if arr.is_empty() {
            break;
        }
        let mut added = false;
        for post in arr {
            let Some(item) = post_to_item(post, search_tags, referer) else {
                continue;
            };
            let key = item
                .fields
                .get("uuid")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| item.url.clone());
            if seen.insert(key) {
                items.push(item);
                added = true;
            }
        }
        if !added || arr.len() < PER_PAGE {
            break;
        }
    }

    Ok(items)
}

#[async_trait]
impl Extractor for TungstenExtractor {
    fn name(&self) -> &'static str {
        "Tungsten"
    }

    fn category(&self) -> &'static str {
        "tungsten"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[username]}"
    }

    fn filename_format(&self) -> &'static str {
        "{date} {title:?/ /}{uuid}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{uuid}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported tungsten URL: {url}"))?;
        let items = match mode {
            Mode::Post { id } => {
                let page_url = format!("{ROOT}/post/{id}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let next = extract_next_data(&page)?;
                let post = next
                    .pointer("/props/pageProps/post")
                    .ok_or_else(|| anyhow!("tungsten post {id}: missing post payload"))?;
                post_to_item(post, "", &page_url).into_iter().collect()
            }
            Mode::Model { uuid, version } => {
                let referer = format!("{ROOT}/model/{uuid}/");
                let uuid_version = match version {
                    Some(v) => v,
                    None => {
                        let page = ctx.client.get_text(&referer, &[]).await?;
                        let v = between(&page, "\"modelVersionUUID\":\"", "\"");
                        if v.is_empty() {
                            return Err(anyhow!("tungsten model {uuid}: missing modelVersionUUID"));
                        }
                        v.to_string()
                    }
                };
                let params = vec![
                    ("sort".to_string(), "top_all_time".to_string()),
                    ("tweakable_only".to_string(), "false".to_string()),
                    ("following".to_string(), "false".to_string()),
                    ("model_version_uuid".to_string(), uuid_version),
                ];
                let api_url = format!("{API_ROOT}/v1/posts");
                paginate_posts(ctx, &api_url, &params, "", &referer).await?
            }
            Mode::User { user, mut query } => {
                let referer = format!("{ROOT}/user/{user}");
                let page = ctx.client.get_text(&referer, &[]).await?;
                let uuid_user = between(&page, "\"user\":{\"uuid\":\"", "\"");
                if uuid_user.is_empty() {
                    return Err(anyhow!("tungsten user {user}: missing user UUID"));
                }
                if !query.iter().any(|(k, _)| k == "sort") {
                    query.push(("sort".to_string(), "top_all_time".to_string()));
                }
                let search_tags = query
                    .iter()
                    .find(|(k, _)| k == "tag")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                let api_url = format!("{API_ROOT}/v1/users/{uuid_user}/posts");
                paginate_posts(ctx, &api_url, &query, &search_tags, &referer).await?
            }
        };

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
        assert!(matches!(
            parse_mode(&Url::parse("https://tungsten.run/post/AbCdEfGhIjKlMnOp").unwrap()),
            Some(Mode::Post { id }) if id == "AbCdEfGhIjKlMnOp"
        ));
        assert!(matches!(
            parse_mode(
                &Url::parse("https://tungsten.run/model/AbCdEfGhIjKlM?model_version=V123")
                    .unwrap()
            ),
            Some(Mode::Model { uuid, version: Some(v) }) if uuid == "AbCdEfGhIjKlM" && v == "V123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://tungsten.run/user/alice/posts?tag=art").unwrap()),
            Some(Mode::User { user, .. }) if user == "alice"
        ));
        assert!(parse_mode(&Url::parse("https://tungsten.run/explore").unwrap()).is_none());
    }

    #[test]
    fn extracts_next_data_post() {
        let html = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"post":{"uuid":"u1","title":"Neon","created_at":"2025-01-01T00:00:00Z","original_url":"https://cdn.tungsten.run/img/u1","user":{"username":"alice"}}}}}</script></html>"#;
        let next = extract_next_data(html).unwrap();
        let post = next.pointer("/props/pageProps/post").unwrap();
        let item = post_to_item(post, "", "https://tungsten.run/post/u1").unwrap();
        assert_eq!(item.url, "https://cdn.tungsten.run/img/u1");
        assert_eq!(item.fields["extension"], "webp");
        assert_eq!(item.fields["username"], "alice");
        assert_eq!(item.fields["filename"], "2025-01-01T00:00:00Z Neon u1");
    }
}
