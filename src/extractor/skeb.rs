use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://skeb.jp";
const ALGOLIA_URL: &str = "https://hb1jt3kre9-2.algolianet.com/1/indexes/*/queries?x-algolia-agent=Algolia%20for%20JavaScript%20(4.13.1)%3B%20Browser";

enum Mode {
    Post { user: String, num: String },
    Works { user: String, role: &'static str },
    User { user: String },
    FollowingCreators { user: String },
    FollowingUsers,
    Search { query: String },
}

pub struct SkebExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("skeb.jp") | Some("www.skeb.jp")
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
        ["following_users"] => Some(Mode::FollowingUsers),
        ["search"] => url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, q)| Mode::Search {
                query: q.into_owned(),
            }),
        [at_user, "works", num] if at_user.starts_with('@') && num.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Post {
                user: at_user[1..].to_string(),
                num: (*num).to_string(),
            })
        }
        [at_user, "works"] if at_user.starts_with('@') => Some(Mode::Works {
            user: at_user[1..].to_string(),
            role: "creator",
        }),
        [at_user, seg]
            if at_user.starts_with('@')
                && matches!(*seg, "sentrequests" | "sent_requests" | "sent-requests") =>
        {
            Some(Mode::Works {
                user: at_user[1..].to_string(),
                role: "client",
            })
        }
        [at_user, "following_creators"] if at_user.starts_with('@') => {
            Some(Mode::FollowingCreators {
                user: at_user[1..].to_string(),
            })
        }
        [at_user] if at_user.starts_with('@') => Some(Mode::User {
            user: at_user[1..].to_string(),
        }),
        _ => None,
    }
}

fn api_headers() -> [(&'static str, &'static str); 4] {
    [
        ("Accept", "application/json, text/plain, */*"),
        ("sec-fetch-mode", "cors"),
        ("sec-fetch-site", "same-origin"),
        ("Authorization", "Bearer null"),
    ]
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

async fn fetch_work(
    ctx: &Ctx<'_>,
    user: &str,
    post_num: &str,
    thumbnails: bool,
    article: bool,
) -> Result<Vec<MediaItem>> {
    let url = format!("{ROOT}/api/users/{user}/works/{post_num}");
    let resp = ctx.client.get_json(&url, &api_headers()).await?;
    let post_id = str_val(resp.get("id"));
    let screen_name = resp
        .pointer("/creator/screen_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(user)
        .to_string();

    let mut entries: Vec<(String, String)> = Vec::new();
    if thumbnails {
        if let Some(u) = resp.get("og_image_url").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            entries.push(("thumb".into(), u.to_string()));
        }
    }
    if article {
        if let Some(u) = resp.get("article_image_url").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            entries.push(("article".into(), u.to_string()));
        }
    }
    if let Some(previews) = resp.get("previews").and_then(Value::as_array) {
        for p in previews {
            let fid = str_val(p.get("id"));
            if let Some(u) = p.get("url").and_then(Value::as_str) {
                entries.push((fid, u.to_string()));
            }
        }
    }

    let count = entries.len();
    let mut items = Vec::with_capacity(count);
    for (idx, (fid, file_url)) in entries.into_iter().enumerate() {
        let num = idx + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "skeb".into());
        fields.insert("id".into(), format!("{post_num}_{fid}"));
        fields.insert("post_id".into(), post_id.clone());
        fields.insert("post_num".into(), post_num.to_string());
        fields.insert("file_id".into(), fid.clone());
        fields.insert("user".into(), screen_name.clone());
        fields.insert(
            "creator".into(),
            serde_json::json!({"screen_name": screen_name.clone()}).to_string(),
        );
        fields.insert("creator_screen_name".into(), screen_name.clone());
        fields.insert("_file_id".into(), fid.clone());
        fields.insert("content_category".into(), "preview".into());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("{post_num}_{fid}"));
        fields.insert(
            "extension".into(),
            extension_from_url(&file_url).unwrap_or_else(|| "png".into()),
        );
        items.push(MediaItem {
            url: file_url,
            fields,
            referer: Some(format!("{ROOT}/@{screen_name}/works/{post_num}")),
        });
    }
    Ok(items)
}

async fn paginate_works_queue(ctx: &Ctx<'_>, user: &str, role: &str) -> Result<Vec<String>> {
    let mut queue = Vec::new();
    let mut offset = 0usize;
    for _ in 0..200 {
        let url = format!("{ROOT}/api/users/{user}/works?role={role}&sort=date&offset={offset}");
        let posts = ctx.client.get_json(&url, &api_headers()).await?;
        let Some(arr) = posts.as_array() else { break };
        for post in arr {
            if post.get("private").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            if let Some(path) = post.get("path").and_then(Value::as_str) {
                queue.push(format!("{ROOT}{path}"));
            }
        }
        if arr.len() < 30 {
            break;
        }
        offset += 30;
    }
    Ok(queue)
}

async fn paginate_users_queue(ctx: &Ctx<'_>, endpoint: &str) -> Result<Vec<String>> {
    let mut queue = Vec::new();
    let mut offset = 0usize;
    for _ in 0..100 {
        let sep = if endpoint.contains('?') { '&' } else { '?' };
        let url = format!("{ROOT}/api{endpoint}{sep}offset={offset}&limit=90");
        let data = ctx.client.get_json(&url, &api_headers()).await?;
        let Some(arr) = data.as_array() else { break };
        for user in arr {
            if let Some(sn) = user.get("screen_name").and_then(Value::as_str) {
                queue.push(format!("{ROOT}/@{sn}"));
            }
        }
        if arr.len() < 90 {
            break;
        }
        offset += 90;
    }
    Ok(queue)
}

#[async_trait]
impl Extractor for SkebExtractor {
    fn name(&self) -> &'static str {
        "Skeb"
    }

    fn category(&self) -> &'static str {
        "skeb"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported skeb URL"))?;
        let thumbnails = ctx
            .config
            .extractor_value("skeb", "thumbnails")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let article = ctx
            .config
            .extractor_value("skeb", "article")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        match mode {
            Mode::Post { user, num } => {
                let items = fetch_work(ctx, &user, &num, thumbnails, article).await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Works { user, role } => {
                let queue = paginate_works_queue(ctx, &user, role).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::User { user } => {
                let mut queue = paginate_works_queue(ctx, &user, "creator").await?;
                if ctx
                    .config
                    .extractor_value("skeb", "sent-requests")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    let mut sent = paginate_works_queue(ctx, &user, "client").await?;
                    queue.append(&mut sent);
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::FollowingCreators { user } => {
                let queue =
                    paginate_users_queue(ctx, &format!("/users/{user}/following_creators?sort=date"))
                        .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::FollowingUsers => {
                let queue = paginate_users_queue(ctx, "/following_users").await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Search { query } => {
                let filters = ctx
                    .config
                    .extractor_value("skeb", "filters")
                    .and_then(Value::as_str)
                    .unwrap_or("genre:art OR genre:voice OR genre:novel OR genre:video OR genre:music OR genre:correction");
                let mut queue = Vec::new();
                for page in 0..50u64 {
                    let mut params_str = String::from("hitsPerPage=40&filters=");
                    for b in filters.as_bytes() {
                        match b {
                            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                                params_str.push(*b as char);
                            }
                            _ => params_str.push_str(&format!("%{:02X}", b)),
                        }
                    }
                    params_str.push_str(&format!("&page={page}"));
                    let body = json!({
                        "requests": [{
                            "indexName": "Request",
                            "query": query,
                            "params": params_str,
                        }]
                    });
                    let resp = ctx
                        .client
                        .post_json(
                            ALGOLIA_URL,
                            &body,
                            &[
                                ("Origin", ROOT),
                                ("x-algolia-api-key", "9a4ce7d609e71bf29e977925e4c6740c"),
                                ("x-algolia-application-id", "HB1JT3KRE9"),
                            ],
                        )
                        .await?;
                    let Some(res) = resp.get("results").and_then(Value::as_array).and_then(|a| a.first()) else {
                        break;
                    };
                    if let Some(hits) = res.get("hits").and_then(Value::as_array) {
                        for hit in hits {
                            if let Some(path) = hit.get("path").and_then(Value::as_str) {
                                queue.push(format!("{ROOT}{path}"));
                            }
                        }
                    }
                    let nb_pages = res.get("nbPages").and_then(Value::as_u64).unwrap_or(0);
                    if page >= nb_pages {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{creator[screen_name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{post_num}_{file_id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post_num}_{_file_id}_{content_category}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_skeb_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://skeb.jp/@alice/works/42").unwrap()),
            Some(Mode::Post { user, num }) if user == "alice" && num == "42"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://skeb.jp/@alice").unwrap()),
            Some(Mode::User { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://skeb.jp/search?q=cat").unwrap()),
            Some(Mode::Search { query }) if query == "cat"
        ));
    }
}
