use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};
use crate::oauth::resolve_token_value;

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "mastodon", root: "https://mastodon.social" },
    Instance { category: "mastodon", root: "https://pawoo.net" },
    Instance { category: "mastodon", root: "https://baraag.net" },
];

enum Mode {
    User { username: String },
    Bookmarks,
    Favorites,
    List { id: String },
    Following { username: String },
    Tag { tag: String },
    Status { id: String },
}

pub struct MastodonExtractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.to_ascii_lowercase();
    INSTANCES.iter().find(|inst| {
        Url::parse(inst.root)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_string()))
            .map(|h| h == host)
            .unwrap_or(false)
    }).copied()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    resolve(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["bookmarks"] => Some(Mode::Bookmarks),
        ["favourites"] | ["favorites"] => Some(Mode::Favorites),
        ["lists", id] => Some(Mode::List { id: (*id).to_string() }),
        [user] if user.starts_with('@') => Some(Mode::User {
            username: user[1..].to_string(),
        }),
        ["web", user] if user.starts_with('@') => Some(Mode::User {
            username: user[1..].to_string(),
        }),
        ["web", "users", user] => Some(Mode::User {
            username: (*user).to_string(),
        }),
        ["statuses", id] => Some(Mode::Status { id: (*id).to_string() }),
        [user, "media"] if user.starts_with('@') => Some(Mode::User {
            username: user[1..].to_string(),
        }),
        [user, "following"] if user.starts_with('@') => Some(Mode::Following {
            username: user[1..].to_string(),
        }),
        ["users", user] | ["users", user, "media"] => Some(Mode::User {
            username: (*user).to_string(),
        }),
        ["users", user, "following"] => Some(Mode::Following {
            username: (*user).to_string(),
        }),
        ["tags", tag] => Some(Mode::Tag { tag: (*tag).to_string() }),
        [user, id] if user.starts_with('@') && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Status { id: (*id).to_string() })
        }
        ["users", _, "statuses", id] => Some(Mode::Status { id: (*id).to_string() }),
        _ => None,
    }
}

fn status_items(status: &Value, inst: &Instance) -> Vec<MediaItem> {
    let id = status.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    if id.is_empty() {
        return Vec::new();
    }
    let acct = status
        .pointer("/account/acct")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let username = status
        .pointer("/account/username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| acct.split('@').next().unwrap_or("").to_string());
    let account_id = status
        .pointer("/account/id")
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .unwrap_or_default();
    let instance = inst.root.trim_start_matches("https://").to_string();
    let created = status
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let attachments: Vec<Value> = status
        .get("media_attachments")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut items = Vec::new();
    for (index, media) in attachments.iter().enumerate() {
        let url = media
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| media.get("remote_url").and_then(Value::as_str))
            .unwrap_or("");
        if url.is_empty() {
            continue;
        }
        let stem = url
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| id.clone());
        let mut fields = BTreeMap::new();
        let media_id = media
            .get("id")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_else(|| (index + 1).to_string());
        fields.insert("category".into(), inst.category.to_string());
        fields.insert("id".into(), id.clone());
        fields.insert("status_id".into(), id.clone());
        fields.insert("instance".into(), instance.clone());
        fields.insert("username".into(), username.clone());
        fields.insert(
            "account".into(),
            serde_json::json!({
                "id": account_id,
                "username": username.clone(),
                "acct": acct,
            })
            .to_string(),
        );
        fields.insert("user".into(), username.clone());
        fields.insert(
            "media".into(),
            serde_json::json!({
                "id": media_id,
                "type": media.get("type").cloned().unwrap_or(Value::Null),
                "url": url,
            })
            .to_string(),
        );
        fields.insert("created_at".into(), created.clone());
        fields.insert("date".into(), created.clone());
        fields.insert("num".into(), (index + 1).to_string());
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(url).unwrap_or_else(|| "bin".into()),
        );
        fields.insert(
            "description".into(),
            media.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
        );
        items.push(MediaItem {
            url: url.to_string(),
            fields,
            referer: status.get("url").and_then(Value::as_str).map(str::to_string),
        });
    }
    items
}

async fn resolve_account_id(
    ctx: &Ctx<'_>,
    inst: &Instance,
    username: &str,
    headers: &[(&str, &str)],
) -> Result<String> {
    if let Some(uid) = username.strip_prefix("id:") {
        return Ok(uid.to_string());
    }
    let lookup = ctx
        .client
        .get_json(
            &format!("{}/api/v1/accounts/lookup?acct={username}", inst.root),
            headers,
        )
        .await?;
    Ok(lookup
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string())
}

async fn paginate_linked_statuses(
    ctx: &Ctx<'_>,
    first_url: String,
    inst: &Instance,
    headers: &[(&str, &str)],
    items: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<()> {
    let mut next_url = Some(first_url);
    let mut produced = 0usize;
    for page_idx in 0..100 {
        let Some(endpoint) = next_url.take() else {
            break;
        };
        let (data, link_next) = match ctx.client.get_json_and_next_link(&endpoint, headers).await {
            Ok(pair) => pair,
            Err(err) if tx.is_some() && produced > 0 => {
                eprintln!(
                    "[{}] page {} failed ({err:#}), keeping {produced} emitted items",
                    inst.category,
                    page_idx + 1
                );
                break;
            }
            Err(err) => return Err(err),
        };
        let Value::Array(list) = data else {
            break;
        };
        if list.is_empty() {
            break;
        }
        let mut batch = Vec::new();
        for status in &list {
            batch.extend(status_items(status, inst));
        }
        if tx.is_some() {
            let sent = batch.len();
            produced += sent;
            eprintln!(
                "[{}] fetched page {} (+{sent} items, {produced} total)",
                inst.category,
                page_idx + 1
            );
            if let Some(sender) = tx {
                for item in batch {
                    if sender.send(item).is_err() {
                        return Ok(());
                    }
                }
            }
        } else {
            items.extend(batch);
        }
        next_url = link_next;
        if next_url.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(())
}

#[async_trait]
impl Extractor for MastodonExtractor {
    fn name(&self) -> &'static str {
        "Mastodon instances"
    }

    fn category(&self) -> &'static str {
        "mastodon"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_mastodon_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_mastodon_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "mastodon/{instance}/{account[username]}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{media[id]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{media[id]}"
    }
}

async fn extract_mastodon_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported mastodon host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported mastodon URL"))?;
        let inst_host = inst.root.strip_prefix("https://").unwrap_or(inst.root);
        let auth_header = resolve_token_value(
            ctx.config,
            "mastodon",
            "access-token",
            &format!("mastodon:{inst_host}:access-token"),
        )
        .map(|tok| format!("Bearer {tok}"));
        let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
        if let Some(ref auth) = auth_header {
            headers.push(("Authorization", auth.as_str()));
        }
        let mut items = Vec::new();
        let mut queue = Vec::new();

        match mode {
            Mode::Status { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{}/api/v1/statuses/{id}", inst.root), &headers)
                    .await?;
                items.extend(status_items(&data, &inst));
            }
            Mode::Bookmarks => {
                paginate_linked_statuses(
                    ctx,
                    format!("{}/api/v1/bookmarks", inst.root),
                    &inst,
                    &headers,
                    &mut items,
                    tx,
                )
                .await?;
            }
            Mode::Favorites => {
                paginate_linked_statuses(
                    ctx,
                    format!("{}/api/v1/favourites", inst.root),
                    &inst,
                    &headers,
                    &mut items,
                    tx,
                )
                .await?;
            }
            Mode::List { id } => {
                paginate_linked_statuses(
                    ctx,
                    format!("{}/api/v1/timelines/list/{id}", inst.root),
                    &inst,
                    &headers,
                    &mut items,
                    tx,
                )
                .await?;
            }
            Mode::Following { username } => {
                let account_id = resolve_account_id(ctx, &inst, &username, &headers).await?;
                if !account_id.is_empty() {
                    let mut next_url = Some(format!(
                        "{}/api/v1/accounts/{account_id}/following",
                        inst.root
                    ));
                    for _ in 0..100 {
                        let Some(endpoint) = next_url.take() else {
                            break;
                        };
                        let (data, link_next) =
                            ctx.client.get_json_and_next_link(&endpoint, &headers).await?;
                        let Value::Array(accounts) = data else {
                            break;
                        };
                        if accounts.is_empty() {
                            break;
                        }
                        for acc in accounts {
                            if let Some(acc_url) = acc.get("url").and_then(Value::as_str) {
                                queue.push(acc_url.to_string());
                            }
                        }
                        next_url = link_next;
                        if next_url.is_none() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
            }
            Mode::User { username } => {
                let account_id = resolve_account_id(ctx, &inst, &username, &headers).await?;
                if account_id.is_empty() {
                    return Ok(Extraction::default());
                }
                let mut max_id: Option<String> = None;
                let mut produced = 0usize;
                let mut page_idx = 0u64;
                loop {
                    page_idx += 1;
                    let mut endpoint = format!(
                        "{}/api/v1/accounts/{account_id}/statuses?only_media=true&limit=40",
                        inst.root
                    );
                    if let Some(cursor) = &max_id {
                        endpoint.push_str(&format!("&max_id={cursor}"));
                    }
                    let data = match ctx.client.get_json(&endpoint, &headers).await {
                        Ok(d) => d,
                        Err(err) if tx.is_some() && produced > 0 => {
                            eprintln!("[{}] page {page_idx} failed ({err:#}), keeping {produced} emitted items", inst.category);
                            break;
                        }
                        Err(err) => return Err(err),
                    };
                    let list: Vec<Value> = match &data {
                        Value::Array(list) => list.clone(),
                        _ => Vec::new(),
                    };
                    if list.is_empty() {
                        break;
                    }
                    let count = list.len();
                    let mut batch = Vec::new();
                    for status in &list {
                        batch.extend(status_items(status, &inst));
                    }
                    if tx.is_some() {
                        let sent = batch.len();
                        produced += sent;
                        eprintln!("[{}] fetched page {page_idx} (+{sent} items, {produced} total)", inst.category);
                        if let Some(sender) = tx {
                            for item in batch {
                                if sender.send(item).is_err() {
                                    return Ok(Extraction { items: Vec::new(), queue });
                                }
                            }
                        }
                    } else {
                        items.extend(batch);
                    }
                    let next_max_id = list
                        .last()
                        .and_then(|s| s.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if count < 40 || next_max_id.is_none() || next_max_id == max_id {
                        break;
                    }
                    max_id = next_max_id;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
            Mode::Tag { tag } => {
                let mut max_id: Option<String> = None;
                let mut produced = 0usize;
                let mut page_idx = 0u64;
                loop {
                    page_idx += 1;
                    let mut endpoint =
                        format!("{}/api/v1/timelines/tag/{tag}?limit=40", inst.root);
                    if let Some(cursor) = &max_id {
                        endpoint.push_str(&format!("&max_id={cursor}"));
                    }
                    let data = match ctx.client.get_json(&endpoint, &headers).await {
                        Ok(d) => d,
                        Err(err) if tx.is_some() && produced > 0 => {
                            eprintln!("[{}] page {page_idx} failed ({err:#}), keeping {produced} emitted items", inst.category);
                            break;
                        }
                        Err(err) => return Err(err),
                    };
                    let list: Vec<Value> = match &data {
                        Value::Array(list) => list.clone(),
                        _ => Vec::new(),
                    };
                    if list.is_empty() {
                        break;
                    }
                    let count = list.len();
                    let mut batch = Vec::new();
                    for status in &list {
                        batch.extend(status_items(status, &inst));
                    }
                    if tx.is_some() {
                        let sent = batch.len();
                        produced += sent;
                        eprintln!("[{}] fetched page {page_idx} (+{sent} items, {produced} total)", inst.category);
                        if let Some(sender) = tx {
                            for item in batch {
                                if sender.send(item).is_err() {
                                    return Ok(Extraction { items: Vec::new(), queue });
                                }
                            }
                        }
                    } else {
                        items.extend(batch);
                    }
                    let next_max_id = list
                        .last()
                        .and_then(|s| s.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if count < 40 || next_max_id.is_none() || next_max_id == max_id {
                        break;
                    }
                    max_id = next_max_id;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
        Ok(Extraction { items, queue })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://mastodon.social/@alice").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://pawoo.net/users/bob/media").unwrap()),
            Some(Mode::User { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://baraag.net/tags/art").unwrap()),
            Some(Mode::Tag { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://mastodon.social/@alice/12345").unwrap()),
            Some(Mode::Status { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://mastodon.social/bookmarks").unwrap()),
            Some(Mode::Bookmarks)
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://mastodon.social/favourites").unwrap()),
            Some(Mode::Favorites)
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://mastodon.social/lists/42").unwrap()),
            Some(Mode::List { id }) if id == "42"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://mastodon.social/@alice/following").unwrap()),
            Some(Mode::Following { username }) if username == "alice"
        ));
        assert!(parse_mode(&Url::parse("https://example.org/@alice").unwrap()).is_none());
    }

    #[test]
    fn parses_status_media() {
        let inst = INSTANCES[0];
        let status = json!({
            "id": "99",
            "created_at": "2026-12-16T00:00:00.000Z",
            "url": "https://mastodon.social/@alice/99",
            "account": {"acct": "alice"},
            "media_attachments": [
                {"id": "1", "type": "image", "url": "https://files.example/a.jpg", "description": "art"},
                {"id": "2", "type": "video", "url": "https://files.example/b.mp4", "description": null}
            ]
        });
        let items = status_items(&status, &inst);
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].fields.get("extension").map(String::as_str), Some("mp4"));
        assert_eq!(items[0].fields.get("description").map(String::as_str), Some("art"));
    }
}
