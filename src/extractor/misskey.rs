use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "misskey", root: "https://misskey.io" },
    Instance { category: "misskey", root: "https://misskey.design" },
    Instance { category: "misskey", root: "https://misskey.art" },
    Instance { category: "misskey", root: "https://lesbian.energy" },
    Instance { category: "misskey", root: "https://sushi.ski" },
];

enum Mode {
    UserNotes { username: String },
    Info { username: String },
    Avatar { username: String },
    Background { username: String },
    Following { username: String },
    Favorite,
    Note { id: String },
}

pub struct MisskeyExtractor;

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
        [user] if user.starts_with('@') && user.len() > 1 => Some(Mode::UserNotes {
            username: user[1..].to_string(),
        }),
        [user, "notes"] if user.starts_with('@') => Some(Mode::UserNotes {
            username: user[1..].to_string(),
        }),
        [user, "info"] if user.starts_with('@') => Some(Mode::Info {
            username: user[1..].to_string(),
        }),
        [user, "avatar"] if user.starts_with('@') => Some(Mode::Avatar {
            username: user[1..].to_string(),
        }),
        [user, "banner" | "background"] if user.starts_with('@') => Some(Mode::Background {
            username: user[1..].to_string(),
        }),
        [user, "following"] if user.starts_with('@') => Some(Mode::Following {
            username: user[1..].to_string(),
        }),
        ["my", "favorites"] | ["api", "i", "favorites"] => Some(Mode::Favorite),
        ["notes", id] => Some(Mode::Note { id: (*id).to_string() }),
        _ => None,
    }
}

fn note_items(
    note: &Value,
    inst: &Instance,
    username_hint: &str,
) -> Vec<MediaItem> {
    let user = note.get("user");
    let username = user
        .and_then(|u| u.get("username"))
        .and_then(Value::as_str)
        .unwrap_or(username_hint)
        .to_string();
    let host = user
        .and_then(|u| u.get("host"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let note_id = note.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let created = note
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let files: Vec<Value> = note
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let instance = inst.root.trim_start_matches("https://").to_string();
    let mut items = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let Some(url) = file.get("url").and_then(Value::as_str) else {
            continue;
        };
        if url.is_empty() {
            continue;
        }
        let stem = url
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| note_id.clone());
        let file_id = file
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&stem)
            .to_string();
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), inst.category.to_string());
        fields.insert("id".into(), note_id.clone());
        fields.insert("note_id".into(), note_id.clone());
        fields.insert("instance".into(), instance.clone());
        fields.insert("username".into(), username.clone());
        fields.insert(
            "user".into(),
            serde_json::json!({
                "username": username.clone(),
                "host": host.clone(),
            })
            .to_string(),
        );
        fields.insert("host".into(), host.clone());
        fields.insert(
            "file".into(),
            serde_json::json!({
                "id": file_id,
                "url": url,
                "type": file.get("type").cloned().unwrap_or(Value::Null),
            })
            .to_string(),
        );
        fields.insert("created_at".into(), created.clone());
        fields.insert("date".into(), created.clone());
        fields.insert("num".into(), (index + 1).to_string());
        fields.insert(
            "filename".into(),
            file.get("name")
                .and_then(Value::as_str)
                .map(|name| name.rsplit_once('.').map(|(s, _)| s.to_string()).unwrap_or_else(|| name.to_string()))
                .unwrap_or(stem),
        );
        fields.insert(
            "extension".into(),
            extension_from_url(url)
                .or_else(|| {
                    file.get("type")
                        .and_then(Value::as_str)
                        .and_then(|t| t.rsplit('/').next().map(str::to_string))
                })
                .unwrap_or_else(|| "bin".into()),
        );
        fields.insert(
            "description".into(),
            file.get("comment")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        );
        items.push(MediaItem {
            url: url.to_string(),
            fields,
            referer: Some(format!("{}/notes/{note_id}", inst.root)),
        });
    }
    items
}

async fn users_show(ctx: &Ctx<'_>, inst: &Instance, username: &str) -> Result<Value> {
    let (uname, host) = match username.split_once('@') {
        Some((u, h)) if !h.is_empty() => (u, Value::String(h.to_string())),
        _ => (username, Value::Null),
    };
    ctx.client
        .post_json(
            &format!("{}/api/users/show", inst.root),
            &json!({ "username": uname, "host": host }),
            &[],
        )
        .await
}

fn user_asset_item(kind: &str, inst: &Instance, user: &Value, img_url: &str, username: &str) -> MediaItem {
    let stem = img_url
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| kind.to_string());
    let host = user
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), inst.category.to_string());
    fields.insert("id".into(), kind.to_string());
    fields.insert(
        "instance".into(),
        inst.root.trim_start_matches("https://").to_string(),
    );
    fields.insert("username".into(), username.to_string());
    fields.insert(
        "user".into(),
        serde_json::json!({
            "username": username.clone(),
            "host": host.clone(),
        })
        .to_string(),
    );
    fields.insert("host".into(), host);
    fields.insert(
        "file".into(),
        serde_json::json!({"id": stem.clone(), "url": img_url}).to_string(),
    );
    fields.insert("filename".into(), kind.to_string());
    fields.insert(
        "extension".into(),
        extension_from_url(img_url).unwrap_or_else(|| "jpg".into()),
    );
    fields.insert("num".into(), "1".into());
    MediaItem {
        url: img_url.to_string(),
        fields,
        referer: Some(format!("{}/@{username}", inst.root)),
    }
}

#[async_trait]
impl Extractor for MisskeyExtractor {
    fn name(&self) -> &'static str {
        "Misskey instances"
    }

    fn category(&self) -> &'static str {
        "misskey"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_misskey_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_misskey_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "misskey/{instance}/{user[username]}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{file[id]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{file[id]}"
    }
}

async fn emit_misskey_items(
    batch: Vec<MediaItem>,
    items_out: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> bool {
    if let Some(sender) = tx {
        for item in batch {
            if sender.send(item).is_err() {
                return true;
            }
        }
    } else {
        items_out.extend(batch);
    }
    false
}

async fn extract_misskey_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported misskey host"))?;
    let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported misskey URL"))?;
    let mut items = Vec::new();
    let mut queue = Vec::new();

    match mode {
        Mode::Note { id } => {
            let data = ctx
                .client
                .post_json(
                    &format!("{}/api/notes/show", inst.root),
                    &json!({"noteId": id}),
                    &[],
                )
                .await?;
            items.extend(note_items(&data, &inst, ""));
        }
        Mode::Info { username } => {
            let _ = users_show(ctx, &inst, &username).await?;
        }
        Mode::Avatar { username } => {
            let user = users_show(ctx, &inst, &username).await?;
            if let Some(u) = user.get("avatarUrl").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                items.push(user_asset_item("avatar", &inst, &user, u, &username));
            }
        }
        Mode::Background { username } => {
            let user = users_show(ctx, &inst, &username).await?;
            if let Some(u) = user.get("bannerUrl").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                items.push(user_asset_item("background", &inst, &user, u, &username));
            }
        }
        Mode::Following { username } => {
            let user = users_show(ctx, &inst, &username).await?;
            let user_id = user.get("id").and_then(Value::as_str).unwrap_or("");
            if !user_id.is_empty() {
                let mut until_id: Option<String> = None;
                loop {
                    let mut body = json!({ "userId": user_id, "limit": 100 });
                    if let Some(until) = &until_id {
                        body["untilId"] = Value::String(until.clone());
                    }
                    let resp = ctx
                        .client
                        .post_json(&format!("{}/api/users/following", inst.root), &body, &[])
                        .await?;
                    let list = match resp {
                        Value::Array(list) => list,
                        _ => Vec::new(),
                    };
                    if list.is_empty() {
                        break;
                    }
                    let count = list.len();
                    for entry in &list {
                        if let Some(followee) = entry.get("followee") {
                            if let Some(uname) = followee.get("username").and_then(Value::as_str) {
                                let target = match followee.get("host").and_then(Value::as_str) {
                                    Some(h) if !h.is_empty() => format!("{}/@{uname}@{h}", inst.root),
                                    _ => format!("{}/@{uname}", inst.root),
                                };
                                if !queue.contains(&target) {
                                    queue.push(target);
                                }
                            }
                        }
                    }
                    let next_until_id = list.last().and_then(|n| n.get("id")).and_then(Value::as_str).map(str::to_string);
                    if count < 100 || next_until_id.is_none() || next_until_id == until_id {
                        break;
                    }
                    until_id = next_until_id;
                }
            }
        }
        Mode::Favorite => {
            let token = ctx
                .config
                .extractor_value("misskey", "access-token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("misskey favorites require access-token"))?;
            let mut until_id: Option<String> = None;
            loop {
                let mut body = json!({ "i": token, "limit": 100 });
                if let Some(until) = &until_id {
                    body["untilId"] = Value::String(until.clone());
                }
                let notes = ctx
                    .client
                    .post_json(&format!("{}/api/i/favorites", inst.root), &body, &[])
                    .await?;
                let list = match notes {
                    Value::Array(list) => list,
                    _ => Vec::new(),
                };
                if list.is_empty() {
                    break;
                }
                let count = list.len();
                for note in &list {
                    let target_note = note.get("note").unwrap_or(note);
                    if emit_misskey_items(note_items(target_note, &inst, "favorites"), &mut items, tx).await {
                        return Ok(Extraction { items, queue });
                    }
                }
                let next_until_id = list.last().and_then(|n| n.get("id")).and_then(Value::as_str).map(str::to_string);
                if count < 100 || next_until_id.is_none() || next_until_id == until_id {
                    break;
                }
                until_id = next_until_id;
            }
        }
        Mode::UserNotes { username } => {
            let user = users_show(ctx, &inst, &username).await?;
            let user_id = user.get("id").and_then(Value::as_str).unwrap_or("");
            if user_id.is_empty() {
                return Ok(Extraction::default());
            }
            let mut until_id: Option<String> = None;
            loop {
                let mut body = json!({"userId": user_id, "limit": 100});
                if let Some(until) = &until_id {
                    body["untilId"] = Value::String(until.clone());
                }
                let notes = ctx
                    .client
                    .post_json(&format!("{}/api/users/notes", inst.root), &body, &[])
                    .await?;
                let list: Vec<Value> = match &notes {
                    Value::Array(list) => list.clone(),
                    _ => Vec::new(),
                };
                if list.is_empty() {
                    break;
                }
                let count = list.len();
                for note in &list {
                    if emit_misskey_items(note_items(note, &inst, &username), &mut items, tx).await {
                        return Ok(Extraction { items, queue });
                    }
                }
                let next_until_id = list.last().and_then(|n| n.get("id")).and_then(Value::as_str).map(str::to_string);
                if count < 100 || next_until_id.is_none() || next_until_id == until_id {
                    break;
                }
                until_id = next_until_id;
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
            parse_mode(&Url::parse("https://misskey.io/@alice").unwrap()),
            Some(Mode::UserNotes { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://misskey.art/@bob/notes").unwrap()),
            Some(Mode::UserNotes { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://sushi.ski/notes/abc123").unwrap()),
            Some(Mode::Note { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://misskey.io/@alice/info").unwrap()),
            Some(Mode::Info { username }) if username == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://misskey.io/@alice/avatar").unwrap()),
            Some(Mode::Avatar { username }) if username == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://misskey.io/@alice/banner").unwrap()),
            Some(Mode::Background { username }) if username == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://misskey.io/@alice/following").unwrap()),
            Some(Mode::Following { username }) if username == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://misskey.io/my/favorites").unwrap()),
            Some(Mode::Favorite)
        ));
        assert!(parse_mode(&Url::parse("https://example.org/@alice").unwrap()).is_none());
    }

    #[test]
    fn parses_note_files() {
        let inst = INSTANCES[0];
        let note = json!({
            "id": "note1",
            "createdAt": "2026-12-16T00:00:00.000Z",
            "user": {"username": "alice", "host": null},
            "files": [
                {"id": "f1", "name": "photo.jpg", "type": "image/jpeg", "url": "https://misskey.io/files/f1.jpg", "comment": null}
            ]
        });
        let items = note_items(&note, &inst, "alice");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://misskey.io/files/f1.jpg");
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("photo"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("jpg"));
    }
}
