use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://discord.com";
const API_ROOT: &str = "https://discord.com/api/v10";
const THREADS_BATCH: usize = 25;
const MESSAGES_BATCH: usize = 100;
const SEARCH_BATCH: usize = 25;

const INVALID_TOKEN_MSG: &str = "\
Invalid or missing token.
Please provide a valid token following these instructions:

1) Open Discord in your browser (https://discord.com/app);
2) Open your browser's Developer Tools (F12) and switch to the Network panel;
3) Reload the page and select any request going to https://discord.com/api/...;
4) In the \"Headers\" tab, look for an entry beginning with \"Authorization: \";
5) Right-click the entry and click \"Copy Value\";
6) Paste the token in your configuration file under \"extractor.discord.token\",
or run this command with the -o \"token=[your token]\" argument.";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Channel {
        server_id: String,
        channel_id: String,
    },
    Message {
        server_id: String,
        channel_id: String,
        message_id: String,
    },
    ServerAssets {
        server_id: String,
        asset_type: Option<String>,
    },
    ServerSearch {
        server_id: String,
        params: Vec<(String, String)>,
    },
    Server {
        server_id: String,
    },
    DirectMessages {
        channel_id: String,
    },
    DirectMessage {
        channel_id: String,
        message_id: String,
    },
}

#[derive(Debug, Clone)]
struct ServerMeta {
    name: String,
    id: String,
    owner_id: String,
}

#[derive(Debug, Clone)]
struct ChannelMeta {
    channel: String,
    channel_id: String,
    channel_type: i64,
    channel_topic: String,
    parent_id: Option<String>,
    parent: Option<String>,
    parent_type: Option<i64>,
    is_thread: bool,
    recipients: Vec<String>,
    recipients_id: Vec<String>,
}

enum ApiOutcome {
    Ok(Value),
    Forbidden,
}

struct DiscordState<'a> {
    ctx: &'a Ctx<'a>,
    token: &'a str,
    enabled_embeds: Vec<String>,
    enabled_threads: bool,
    server: Option<ServerMeta>,
    channels: HashMap<String, ChannelMeta>,
    channel_order: Vec<String>,
}

pub struct DiscordExtractor;

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn is_asset_type(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ','))
}

fn parse_search_params(url: &Url) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (k, v) in url.query_pairs() {
        let mapped = match k.as_ref() {
            "from" => "author_id",
            "in" => "channel_id",
            "has" | "mentions" | "author_id" | "channel_id" => k.as_ref(),
            _ => continue,
        };
        out.push((mapped.to_string(), v.into_owned()));
    }
    out
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "discord.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["channels", "@me", channel_id] if is_digits(channel_id) => Some(Mode::DirectMessages {
            channel_id: (*channel_id).to_string(),
        }),
        ["channels", "@me", channel_id, message_id]
            if is_digits(channel_id) && is_digits(message_id) =>
        {
            Some(Mode::DirectMessage {
                channel_id: (*channel_id).to_string(),
                message_id: (*message_id).to_string(),
            })
        }
        ["channels", server_id] if is_digits(server_id) => Some(Mode::Server {
            server_id: (*server_id).to_string(),
        }),
        ["channels", server_id, "search"] if is_digits(server_id) => {
            url.query().filter(|q| !q.is_empty())?;
            Some(Mode::ServerSearch {
                server_id: (*server_id).to_string(),
                params: parse_search_params(url),
            })
        }
        ["channels", server_id, "asset" | "assets" | "files"] if is_digits(server_id) => {
            Some(Mode::ServerAssets {
                server_id: (*server_id).to_string(),
                asset_type: None,
            })
        }
        ["channels", server_id, "asset" | "assets" | "files", asset_type]
            if is_digits(server_id) && is_asset_type(asset_type) =>
        {
            Some(Mode::ServerAssets {
                server_id: (*server_id).to_string(),
                asset_type: Some((*asset_type).to_string()),
            })
        }
        ["channels", server_id, channel_id] if is_digits(server_id) && is_digits(channel_id) => {
            Some(Mode::Channel {
                server_id: (*server_id).to_string(),
                channel_id: (*channel_id).to_string(),
            })
        }
        ["channels", server_id, parent_id, "threads", channel_id]
            if is_digits(server_id) && is_digits(parent_id) && is_digits(channel_id) =>
        {
            Some(Mode::Channel {
                server_id: (*server_id).to_string(),
                channel_id: (*channel_id).to_string(),
            })
        }
        ["channels", server_id, channel_id, message_id]
            if is_digits(server_id) && is_digits(channel_id) && is_digits(message_id) =>
        {
            Some(Mode::Message {
                server_id: (*server_id).to_string(),
                channel_id: (*channel_id).to_string(),
                message_id: (*message_id).to_string(),
            })
        }
        _ => None,
    }
}

fn config_embeds(ctx: &Ctx<'_>) -> Vec<String> {
    let default = || vec!["image".into(), "gifv".into(), "video".into()];
    match ctx.config.extractor_value("discord", "embeds") {
        None => default(),
        Some(Value::Bool(false)) => Vec::new(),
        Some(Value::Bool(true)) => default(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::String(s)) => {
            if s.trim().is_empty() {
                Vec::new()
            } else {
                s.split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            }
        }
        Some(_) => default(),
    }
}

fn nameext_from_url(url: &str) -> (String, String) {
    let seg = Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments()?.next_back().map(str::to_string))
        .unwrap_or_else(|| {
            url.split('?')
                .next()
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string()
        });
    let decoded = percent_decode_str(&seg).decode_utf8_lossy().into_owned();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    let ext = extension_from_url(url).unwrap_or_else(|| "bin".to_string());
    (decoded, ext)
}

fn sanitize_path_part(s: &str) -> String {
    let cleaned = s.replace(['/', '\\'], "_");
    if cleaned.is_empty() {
        "_".to_string()
    } else {
        cleaned
    }
}

fn build_threads_url(channel_id: &str, offset: usize) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("sort_by", "last_message_time");
    ser.append_pair("sort_order", "desc");
    ser.append_pair("limit", &THREADS_BATCH.to_string());
    ser.append_pair("offset", &offset.to_string());
    format!("{API_ROOT}/channels/{channel_id}/threads/search?{}", ser.finish())
}

fn build_messages_url(channel_id: &str, before: Option<&str>) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("limit", &MESSAGES_BATCH.to_string());
    if let Some(b) = before {
        ser.append_pair("before", b);
    }
    format!("{API_ROOT}/channels/{channel_id}/messages?{}", ser.finish())
}

fn build_search_url(
    server_id: &str,
    params: &[(String, String)],
    max_id: Option<u64>,
) -> String {
    let mut ser = Serializer::new(String::new());
    for (k, v) in params {
        ser.append_pair(k, v);
    }
    ser.append_pair("sort_by", "timestamp");
    ser.append_pair("sort_order", "desc");
    if let Some(mid) = max_id {
        ser.append_pair("max_id", &mid.to_string());
    }
    format!("{API_ROOT}/guilds/{server_id}/messages/search?{}", ser.finish())
}

fn extract_message_text(message: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(content) = message.get("content").and_then(Value::as_str) {
        if !content.is_empty() {
            parts.push(content.to_string());
        }
    }
    if let Some(embeds) = message.get("embeds").and_then(Value::as_array) {
        for embed in embeds {
            if embed.get("type").and_then(Value::as_str) != Some("rich") {
                continue;
            }
            if let Some(author) = embed.pointer("/author/name").and_then(Value::as_str) {
                if !author.is_empty() {
                    parts.push(author.to_string());
                }
            }
            for key in ["title", "description"] {
                if let Some(text) = embed.get(key).and_then(Value::as_str) {
                    if !text.is_empty() {
                        parts.push(text.to_string());
                    }
                }
            }
            if let Some(fields) = embed.get("fields").and_then(Value::as_array) {
                for field in fields {
                    for key in ["name", "value"] {
                        if let Some(text) = field.get(key).and_then(Value::as_str) {
                            if !text.is_empty() {
                                parts.push(text.to_string());
                            }
                        }
                    }
                }
            }
            if let Some(footer) = embed.pointer("/footer/text").and_then(Value::as_str) {
                if !footer.is_empty() {
                    parts.push(footer.to_string());
                }
            }
        }
    }
    if let Some(poll) = message.get("poll") {
        if let Some(q) = poll.pointer("/question/text").and_then(Value::as_str) {
            if !q.is_empty() {
                parts.push(q.to_string());
            }
        }
        if let Some(answers) = poll.get("answers").and_then(Value::as_array) {
            for ans in answers {
                if let Some(t) = ans.pointer("/poll_media/text").and_then(Value::as_str) {
                    if !t.is_empty() {
                        parts.push(t.to_string());
                    }
                }
            }
        }
    }
    parts.join("\n")
}

fn collect_server_assets(server: &Value, asset_type: &str) -> Vec<(String, String, String, String)> {
    let server_id = server.get("id").and_then(Value::as_str).unwrap_or("");
    let mut out = Vec::new();
    if !asset_type.is_empty() && asset_type != "general" {
        if let Some(assets) = server.get(asset_type).and_then(Value::as_array) {
            for asset in assets {
                let id = asset.get("id").and_then(Value::as_str).unwrap_or("");
                let name = asset.get("name").and_then(Value::as_str).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                let url = format!("https://cdn.discordapp.com/{asset_type}/{id}.png?size=4096");
                out.push((
                    url,
                    id.to_string(),
                    name.to_string(),
                    asset_type.to_string(),
                ));
            }
        }
    } else {
        for (kind, path) in [
            ("icon", "icons"),
            ("banner", "banners"),
            ("splash", "splashes"),
            ("discovery_splash", "discovery-splashes"),
        ] {
            if let Some(asset_id) = server
                .get(kind)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let url = format!(
                    "https://cdn.discordapp.com/{path}/{server_id}/{asset_id}.png?size=4096"
                );
                let id = format!("{server_id}/{asset_id}");
                out.push((url, id, kind.to_string(), String::new()));
            }
        }
    }
    out
}

fn extract_message_items(
    message: &Value,
    server: Option<&ServerMeta>,
    channel: Option<&ChannelMeta>,
    enabled_embeds: &[String],
) -> Vec<MediaItem> {
    let msg_type = message.get("type").and_then(Value::as_i64).unwrap_or(-1);
    if !matches!(msg_type, 0 | 19 | 21) {
        return Vec::new();
    }

    let message_id = message
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let author = message
        .pointer("/author/username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let author_id = message
        .pointer("/author/id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date = message
        .get("timestamp")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let text_body = extract_message_text(message);

    let mut snapshots: Vec<&Value> = vec![message];
    if let Some(arr) = message.get("message_snapshots").and_then(Value::as_array) {
        for snap in arr {
            if let Some(inner) = snap.get("message") {
                let stype = inner.get("type").and_then(Value::as_i64).unwrap_or(-1);
                if matches!(stype, 0 | 19 | 21) {
                    snapshots.push(inner);
                }
            }
        }
    }

    let mut files: Vec<(String, &'static str)> = Vec::new();
    for snapshot in snapshots {
        if let Some(attachments) = snapshot.get("attachments").and_then(Value::as_array) {
            for att in attachments {
                if let Some(u) = att.get("url").and_then(Value::as_str) {
                    if !u.is_empty() {
                        files.push((u.to_string(), "attachment"));
                    }
                }
            }
        }
        if let Some(embeds) = snapshot.get("embeds").and_then(Value::as_array) {
            for embed in embeds {
                let etype = embed.get("type").and_then(Value::as_str).unwrap_or("");
                if !enabled_embeds.iter().any(|e| e == etype) {
                    continue;
                }
                for field in ["video", "image", "thumbnail"] {
                    if let Some(proxy_url) = embed
                        .get(field)
                        .and_then(|v| v.get("proxy_url"))
                        .and_then(Value::as_str)
                    {
                        if !proxy_url.is_empty() {
                            files.push((proxy_url.to_string(), "embed"));
                            break;
                        }
                    }
                }
            }
        }
    }

    let channel_id = channel
        .map(|c| c.channel_id.clone())
        .or_else(|| {
            message
                .get("channel_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let subdir = if let Some(ch) = channel {
        if matches!(ch.channel_type, 1 | 3) {
            format!(
                "Direct Messages/{}_{}",
                ch.channel_id,
                sanitize_path_part(&ch.recipients.join(","))
            )
        } else if let Some(srv) = server {
            format!(
                "{}_{}/{}_{}",
                srv.id,
                sanitize_path_part(&srv.name),
                ch.channel_id,
                sanitize_path_part(&ch.channel)
            )
        } else {
            format!("{}_{}", ch.channel_id, sanitize_path_part(&ch.channel))
        }
    } else if let Some(srv) = server {
        format!("{}_{}/{}", srv.id, sanitize_path_part(&srv.name), channel_id)
    } else {
        channel_id.clone()
    };

    let referer = match server {
        Some(srv) => format!("{ROOT}/channels/{}/{channel_id}", srv.id),
        None => format!("{ROOT}/channels/@me/{channel_id}"),
    };

    let count = files.len();
    files
        .into_iter()
        .enumerate()
        .map(|(idx, (file_url, file_type))| {
            let num = idx + 1;
            let (raw_stem, ext) = nameext_from_url(&file_url);
            let archive_id = format!("{message_id}_{num}");

            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "discord".into());
            fields.insert("subdir".into(), subdir.clone());
            fields.insert("archive_id".into(), archive_id);
            if let Some(srv) = server {
                fields.insert("server".into(), srv.name.clone());
                fields.insert("server_id".into(), srv.id.clone());
                fields.insert("owner_id".into(), srv.owner_id.clone());
            }
            if let Some(ch) = channel {
                fields.insert("channel".into(), ch.channel.clone());
                fields.insert("channel_id".into(), ch.channel_id.clone());
                fields.insert("channel_type".into(), ch.channel_type.to_string());
                fields.insert("channel_topic".into(), ch.channel_topic.clone());
                fields.insert("is_thread".into(), ch.is_thread.to_string());
                if let Some(pid) = &ch.parent_id {
                    fields.insert("parent_id".into(), pid.clone());
                }
                if let Some(p) = &ch.parent {
                    fields.insert("parent".into(), p.clone());
                }
                if let Some(pt) = ch.parent_type {
                    fields.insert("parent_type".into(), pt.to_string());
                }
                if !ch.recipients.is_empty() {
                    fields.insert(
                        "recipients".into(),
                        serde_json::json!(&ch.recipients).to_string(),
                    );
                    fields.insert(
                        "recipients_id".into(),
                        serde_json::json!(&ch.recipients_id).to_string(),
                    );
                }
                if matches!(ch.channel_type, 1 | 3) {
                    fields.insert(
                        "_directory_format".into(),
                        "{category}/Direct Messages/{channel_id}_{recipients:J,}".into(),
                    );
                }
            } else {
                fields.insert("channel_id".into(), channel_id.clone());
            }
            fields.insert("author".into(), author.clone());
            fields.insert("author_id".into(), author_id.clone());
            fields.insert("message".into(), text_body.clone());
            fields.insert("message_id".into(), message_id.clone());
            fields.insert("date".into(), date.clone());
            fields.insert("type".into(), file_type.to_string());
            fields.insert("num".into(), num.to_string());
            fields.insert("count".into(), count.to_string());
            fields.insert("original_filename".into(), raw_stem.clone());
            fields.insert("filename".into(), raw_stem);
            fields.insert("extension".into(), ext);

            MediaItem {
                url: file_url,
                fields,
                referer: Some(referer.clone()),
            }
        })
        .collect()
}

impl<'a> DiscordState<'a> {
    fn new(ctx: &'a Ctx<'a>, token: &'a str) -> Self {
        let enabled_embeds = config_embeds(ctx);
        let enabled_threads = ctx
            .config
            .extractor_value("discord", "threads")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        Self {
            ctx,
            token,
            enabled_embeds,
            enabled_threads,
            server: None,
            channels: HashMap::new(),
            channel_order: Vec::new(),
        }
    }

    async fn call(&self, url: &str) -> Result<ApiOutcome> {
        let retries = self.ctx.config.retries.max(3);
        let headers = [("Authorization", self.token)];
        let mut last_err = None;
        for attempt in 0..=retries {
            let (status, body) = self.ctx.client.get_text_status(url, &headers).await?;
            if status == 401 {
                bail!("{INVALID_TOKEN_MSG}");
            }
            if status == 403 {
                return Ok(ApiOutcome::Forbidden);
            }
            if (200..300).contains(&status) {
                let json: Value = serde_json::from_str(&body)
                    .with_context(|| format!("invalid JSON from Discord API: {url}"))?;
                return Ok(ApiOutcome::Ok(json));
            }
            if status == 429 && attempt < retries {
                let wait_secs = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| v.get("retry_after").and_then(Value::as_f64))
                    .unwrap_or(1.0)
                    .clamp(0.1, 30.0);
                tokio::time::sleep(Duration::from_secs_f64(wait_secs)).await;
                last_err = Some(anyhow!("Discord API rate limited (429) on {url}"));
                continue;
            }
            if status >= 500 && attempt < retries {
                tokio::time::sleep(Duration::from_millis(1000 * (attempt as u64 + 1))).await;
                last_err = Some(anyhow!("Discord API returned {status} on {url}"));
                continue;
            }
            let snippet: String = body.chars().take(200).collect();
            bail!("Discord API {url} returned {status}: {snippet}");
        }
        Err(last_err.unwrap_or_else(|| anyhow!("Discord API request failed: {url}")))
    }

    async fn call_strict(&self, url: &str) -> Result<Value> {
        match self.call(url).await? {
            ApiOutcome::Ok(v) => Ok(v),
            ApiOutcome::Forbidden => bail!("Discord API 403 Forbidden: {url}"),
        }
    }

    fn parse_server(&mut self, server: &Value) -> ServerMeta {
        let meta = ServerMeta {
            name: server
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            id: server
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            owner_id: server
                .get("owner_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        };
        self.server = Some(meta.clone());
        meta
    }

    fn parse_channel(&mut self, ch: &Value) -> Option<String> {
        let channel_id = ch.get("id").and_then(Value::as_str)?.to_string();
        let channel_type = ch.get("type").and_then(Value::as_i64).unwrap_or(0);
        let parent_id = ch
            .get("parent_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let (parent, parent_type) = parent_id
            .as_ref()
            .and_then(|pid| self.channels.get(pid))
            .map(|pm| (Some(pm.channel.clone()), Some(pm.channel_type)))
            .unwrap_or((None, None));

        let (channel_name, recipients, recipients_id) = if matches!(channel_type, 1 | 3) {
            let recs = ch
                .get("recipients")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let names = recs
                .iter()
                .filter_map(|u| u.get("username").and_then(Value::as_str))
                .map(str::to_string)
                .collect();
            let ids = recs
                .iter()
                .filter_map(|u| u.get("id").and_then(Value::as_str))
                .map(str::to_string)
                .collect();
            ("DMs".to_string(), names, ids)
        } else {
            (
                ch.get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                Vec::new(),
                Vec::new(),
            )
        };

        let meta = ChannelMeta {
            channel: channel_name,
            channel_id: channel_id.clone(),
            channel_type,
            channel_topic: ch
                .get("topic")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            parent_id,
            parent,
            parent_type,
            is_thread: ch.get("thread_metadata").is_some(),
            recipients,
            recipients_id,
        };
        if !self.channels.contains_key(&channel_id) {
            self.channel_order.push(channel_id.clone());
        }
        self.channels.insert(channel_id.clone(), meta);
        Some(channel_id)
    }

    async fn build_server_and_channels(&mut self, server_id: &str) -> Result<()> {
        let srv = self
            .call_strict(&format!("{API_ROOT}/guilds/{server_id}"))
            .await?;
        self.parse_server(&srv);

        let channels_val = self
            .call_strict(&format!("{API_ROOT}/guilds/{server_id}/channels"))
            .await?;
        let mut channels = channels_val.as_array().cloned().unwrap_or_default();
        channels.sort_by_key(|ch| ch.get("type").and_then(Value::as_i64) != Some(4));
        for ch in &channels {
            self.parse_channel(ch);
        }
        Ok(())
    }

    async fn ensure_channel(&mut self, channel_id: &str, safe: bool) -> Result<bool> {
        if self.channels.contains_key(channel_id) {
            return Ok(true);
        }
        match self.call(&format!("{API_ROOT}/channels/{channel_id}")).await? {
            ApiOutcome::Ok(ch) => {
                self.parse_channel(&ch);
                Ok(true)
            }
            ApiOutcome::Forbidden if safe => Ok(false),
            ApiOutcome::Forbidden => bail!("Discord API 403 Forbidden for channel {channel_id}"),
        }
    }

    async fn extract_channel_text(
        &self,
        channel_id: &str,
        safe: bool,
        out: &mut Vec<MediaItem>,
    ) -> Result<()> {
        let mut before: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        loop {
            let cursor_key = before.clone().unwrap_or_default();
            if !seen_cursors.insert(cursor_key) {
                break;
            }
            let req_url = build_messages_url(channel_id, before.as_deref());
            let resp = match self.call(&req_url).await? {
                ApiOutcome::Ok(v) => v,
                ApiOutcome::Forbidden if safe => return Ok(()),
                ApiOutcome::Forbidden => {
                    bail!("Discord API 403 Forbidden reading messages in {channel_id}")
                }
            };
            let messages = resp.as_array().cloned().unwrap_or_default();
            let ch_meta = self.channels.get(channel_id);
            for msg in &messages {
                out.extend(extract_message_items(
                    msg,
                    self.server.as_ref(),
                    ch_meta,
                    &self.enabled_embeds,
                ));
            }
            if messages.len() < MESSAGES_BATCH {
                break;
            }
            before = messages
                .last()
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if before.is_none() {
                break;
            }
        }
        Ok(())
    }

    async fn extract_channel_threads(
        &mut self,
        channel_id: &str,
        safe: bool,
        out: &mut Vec<MediaItem>,
    ) -> Result<()> {
        let mut offset = 0usize;
        let mut thread_ids = Vec::new();
        let mut seen_offsets = HashSet::new();
        while seen_offsets.insert(offset) {
            let req_url = build_threads_url(channel_id, offset);
            let resp = match self.call(&req_url).await? {
                ApiOutcome::Ok(v) => v,
                ApiOutcome::Forbidden if safe => return Ok(()),
                ApiOutcome::Forbidden => {
                    bail!("Discord API 403 Forbidden reading threads in {channel_id}")
                }
            };
            let threads = resp
                .get("threads")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let batch_len = threads.len();
            for thread in &threads {
                if let Some(tid) = self.parse_channel(thread) {
                    thread_ids.push(tid);
                }
            }
            if batch_len < THREADS_BATCH {
                break;
            }
            offset += batch_len;
        }
        for tid in thread_ids {
            self.extract_channel_text(&tid, safe, out).await?;
        }
        Ok(())
    }

    async fn extract_single_channel(
        &mut self,
        channel_id: &str,
        safe: bool,
        out: &mut Vec<MediaItem>,
    ) -> Result<()> {
        let Some(ch_type) = self.channels.get(channel_id).map(|c| c.channel_type) else {
            return Ok(());
        };
        match ch_type {
            0 | 5 => {
                self.extract_channel_text(channel_id, safe, out).await?;
                if self.enabled_threads {
                    self.extract_channel_threads(channel_id, safe, out).await?;
                }
            }
            1 | 3 | 10 | 11 | 12 => {
                self.extract_channel_text(channel_id, safe, out).await?;
            }
            15 | 16 => {
                self.extract_channel_threads(channel_id, safe, out).await?;
            }
            _ if !safe => {
                bail!("This channel type is not supported.");
            }
            _ => {}
        }
        Ok(())
    }

    async fn extract_channel(
        &mut self,
        channel_id: &str,
        safe: bool,
        out: &mut Vec<MediaItem>,
    ) -> Result<()> {
        if !self.ensure_channel(channel_id, safe).await? {
            return Ok(());
        }
        let ch_type = self
            .channels
            .get(channel_id)
            .map(|c| c.channel_type)
            .unwrap_or(-1);
        if ch_type == 4 {
            let children: Vec<String> = self
                .channel_order
                .iter()
                .filter(|id| {
                    self.channels
                        .get(*id)
                        .and_then(|c| c.parent_id.as_deref())
                        == Some(channel_id)
                })
                .cloned()
                .collect();
            for child_id in children {
                self.extract_single_channel(&child_id, true, out).await?;
            }
            return Ok(());
        }
        self.extract_single_channel(channel_id, safe, out).await
    }

    async fn extract_search(
        &mut self,
        server_id: &str,
        params: &[(String, String)],
        out: &mut Vec<MediaItem>,
    ) -> Result<()> {
        let mut max_id: Option<u64> = None;
        let mut seen_max_ids = HashSet::new();
        loop {
            let req_url = build_search_url(server_id, params, max_id);
            let resp = self.call_strict(&req_url).await?;
            let groups = resp
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let batch_len = groups.len();
            let mut next_max: Option<u64> = None;

            for group in &groups {
                let Some(msgs) = group.as_array() else {
                    continue;
                };
                for msg in msgs {
                    if let Some(mid) = msg
                        .get("id")
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<u64>().ok())
                    {
                        next_max = Some(match next_max {
                            Some(cur) => cur.min(mid),
                            None => mid,
                        });
                    }
                    if let Some(cid) = msg.get("channel_id").and_then(Value::as_str) {
                        let _ = self.ensure_channel(cid, true).await?;
                        let ch_meta = self.channels.get(cid);
                        out.extend(extract_message_items(
                            msg,
                            self.server.as_ref(),
                            ch_meta,
                            &self.enabled_embeds,
                        ));
                    }
                }
            }

            if batch_len < SEARCH_BATCH {
                break;
            }
            let Some(nm) = next_max.filter(|&n| n > 0 && seen_max_ids.insert(n)) else {
                break;
            };
            max_id = Some(nm);
        }
        Ok(())
    }
}

#[async_trait]
impl Extractor for DiscordExtractor {
    fn name(&self) -> &'static str {
        "Discord"
    }

    fn category(&self) -> &'static str {
        "discord"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Discord URL: {url}"))?;
        let token = ctx
            .config
            .extractor_value("discord", "token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("{INVALID_TOKEN_MSG}"))?;

        let mut state = DiscordState::new(ctx, token);
        let mut items = Vec::new();

        match mode {
            Mode::Channel {
                server_id,
                channel_id,
            } => {
                state.build_server_and_channels(&server_id).await?;
                state.extract_channel(&channel_id, false, &mut items).await?;
            }
            Mode::Message {
                server_id,
                channel_id,
                message_id,
            } => {
                state.build_server_and_channels(&server_id).await?;
                state.ensure_channel(&channel_id, false).await?;
                let msg_url = format!("{API_ROOT}/channels/{channel_id}/messages?limit=1&around={message_id}");
                let resp = state.call_strict(&msg_url).await?;
                let msg = resp
                    .as_array()
                    .and_then(|a| a.first())
                    .ok_or_else(|| anyhow!("Discord message {message_id} not found"))?;
                let ch_meta = state.channels.get(&channel_id);
                items.extend(extract_message_items(
                    msg,
                    state.server.as_ref(),
                    ch_meta,
                    &state.enabled_embeds,
                ));
            }
            Mode::ServerAssets {
                server_id,
                asset_type,
            } => {
                let srv = state
                    .call_strict(&format!("{API_ROOT}/guilds/{server_id}"))
                    .await?;
                let srv_meta = state.parse_server(&srv);
                let asset_types: Vec<String> = match asset_type {
                    None => vec!["".into(), "emojis".into(), "stickers".into()],
                    Some(at) => at.split(',').map(str::to_string).collect(),
                };
                for at in asset_types {
                    let assets = collect_server_assets(&srv, &at);
                    let count = assets.len();
                    for (idx, (asset_url, id, name, label)) in assets.into_iter().enumerate() {
                        let num = idx + 1;
                        let safe_id = id.replace('/', "_");
                        let safe_name = sanitize_path_part(&name);
                        let subdir = if label.is_empty() {
                            format!("{}_{}/Assets", srv_meta.id, sanitize_path_part(&srv_meta.name))
                        } else {
                            format!(
                                "{}_{}/Assets/{}",
                                srv_meta.id,
                                sanitize_path_part(&srv_meta.name),
                                sanitize_path_part(&label)
                            )
                        };
                        let mut fields = BTreeMap::new();
                        fields.insert("category".into(), "discord".into());
                        fields.insert("subdir".into(), subdir);
                        fields.insert("server".into(), srv_meta.name.clone());
                        fields.insert("server_id".into(), srv_meta.id.clone());
                        fields.insert("owner_id".into(), srv_meta.owner_id.clone());
                        fields.insert("id".into(), id);
                        fields.insert("name".into(), name);
                        fields.insert("label".into(), label);
                        fields.insert("num".into(), num.to_string());
                        fields.insert("count".into(), count.to_string());
                        fields.insert("archive_id".into(), format!("asset_{}_{safe_id}", srv_meta.id));
                        fields.insert("filename".into(), format!("{safe_name} ({safe_id})"));
                        fields.insert("extension".into(), "png".into());
                        fields.insert(
                            "_directory_format".into(),
                            "{category}/{server_id}_{server}/Assets/{label}".into(),
                        );
                        fields.insert("_filename_format".into(), "{name} ({id}).{extension}".into());
                        fields.insert("_archive_format".into(), "asset_{server_id}_{id}".into());
                        items.push(MediaItem {
                            url: asset_url,
                            fields,
                            referer: Some(format!("{ROOT}/channels/{server_id}")),
                        });
                    }
                }
            }
            Mode::ServerSearch { server_id, params } => {
                let srv = state
                    .call_strict(&format!("{API_ROOT}/guilds/{server_id}"))
                    .await?;
                state.parse_server(&srv);
                state.extract_search(&server_id, &params, &mut items).await?;
            }
            Mode::Server { server_id } => {
                state.build_server_and_channels(&server_id).await?;
                let candidate_ids: Vec<String> = state
                    .channel_order
                    .iter()
                    .filter(|id| {
                        state
                            .channels
                            .get(*id)
                            .is_some_and(|c| matches!(c.channel_type, 0 | 5 | 15 | 16))
                    })
                    .cloned()
                    .collect();
                for cid in candidate_ids {
                    state.extract_channel(&cid, true, &mut items).await?;
                }
            }
            Mode::DirectMessages { channel_id } => {
                state.extract_channel(&channel_id, false, &mut items).await?;
            }
            Mode::DirectMessage {
                channel_id,
                message_id,
            } => {
                state.ensure_channel(&channel_id, false).await?;
                let msg_url = format!("{API_ROOT}/channels/{channel_id}/messages?limit=1&around={message_id}");
                let resp = state.call_strict(&msg_url).await?;
                let msg = resp
                    .as_array()
                    .and_then(|a| a.first())
                    .ok_or_else(|| anyhow!("Discord DM message {message_id} not found"))?;
                let ch_meta = state.channels.get(&channel_id);
                items.extend(extract_message_items(
                    msg,
                    None,
                    ch_meta,
                    &state.enabled_embeds,
                ));
            }
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{server_id}_{server}/{channel_id}_{channel}"
    }

    fn filename_format(&self) -> &'static str {
        "{message_id}_{num:>02}_{filename[:220]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{message_id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_discord_urls() {
        assert_eq!(
            parse_mode(&Url::parse("https://discord.com/channels/111/222").unwrap()),
            Some(Mode::Channel {
                server_id: "111".into(),
                channel_id: "222".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://discord.com/channels/111/222/threads/333").unwrap()),
            Some(Mode::Channel {
                server_id: "111".into(),
                channel_id: "333".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://discord.com/channels/111/222/333").unwrap()),
            Some(Mode::Message {
                server_id: "111".into(),
                channel_id: "222".into(),
                message_id: "333".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://discord.com/channels/111/assets/emojis").unwrap()),
            Some(Mode::ServerAssets {
                server_id: "111".into(),
                asset_type: Some("emojis".into()),
            })
        );
        assert!(matches!(
            parse_mode(&Url::parse("https://discord.com/channels/111/search?from=222&has=image").unwrap()),
            Some(Mode::ServerSearch { server_id, params })
                if server_id == "111"
                && params == vec![("author_id".into(), "222".into()), ("has".into(), "image".into())]
        ));
        assert_eq!(
            parse_mode(&Url::parse("https://discord.com/channels/111").unwrap()),
            Some(Mode::Server {
                server_id: "111".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://discord.com/channels/@me/444").unwrap()),
            Some(Mode::DirectMessages {
                channel_id: "444".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://discord.com/channels/@me/444/555").unwrap()),
            Some(Mode::DirectMessage {
                channel_id: "444".into(),
                message_id: "555".into()
            })
        );
    }

    #[test]
    fn extracts_message_attachments_embeds_and_text() {
        let srv = ServerMeta {
            name: "Guild".into(),
            id: "100".into(),
            owner_id: "1".into(),
        };
        let ch = ChannelMeta {
            channel: "art".into(),
            channel_id: "200".into(),
            channel_type: 0,
            channel_topic: "Art channel".into(),
            parent_id: None,
            parent: None,
            parent_type: None,
            is_thread: false,
            recipients: Vec::new(),
            recipients_id: Vec::new(),
        };
        let msg = json!({
            "id": "999",
            "type": 0,
            "channel_id": "200",
            "timestamp": "2026-01-01T00:00:00+00:00",
            "content": "Hello",
            "author": {"id": "77", "username": "alice"},
            "attachments": [{"url": "https://cdn.discordapp.com/attachments/200/1/pic.png"}],
            "embeds": [
                {
                    "type": "image",
                    "image": {"proxy_url": "https://media.discordapp.net/external/x/https/example.com/a.jpg"}
                },
                {
                    "type": "rich",
                    "title": "EmbedTitle",
                    "description": "EmbedDesc"
                }
            ]
        });
        let items = extract_message_items(
            &msg,
            Some(&srv),
            Some(&ch),
            &["image".into(), "gifv".into(), "video".into()],
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["filename"], "pic");
        assert_eq!(items[0].fields["extension"], "png");
        assert_eq!(items[0].fields["subdir"], "100_Guild/200_art");
        assert_eq!(items[0].fields["message"], "Hello\nEmbedTitle\nEmbedDesc");
        assert_eq!(items[1].fields["filename"], "a");
        assert_eq!(items[1].fields["type"], "embed");
    }

    #[test]
    fn extracts_server_assets_metadata() {
        let srv = json!({
            "id": "100",
            "icon": "abc",
            "emojis": [{"id": "555", "name": "wave"}]
        });
        let general = collect_server_assets(&srv, "");
        assert_eq!(general.len(), 1);
        assert_eq!(
            general[0].0,
            "https://cdn.discordapp.com/icons/100/abc.png?size=4096"
        );
        let emojis = collect_server_assets(&srv, "emojis");
        assert_eq!(emojis.len(), 1);
        assert_eq!(emojis[0].2, "wave");
        assert_eq!(
            emojis[0].0,
            "https://cdn.discordapp.com/emojis/555.png?size=4096"
        );
    }
}
