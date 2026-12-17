use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

enum Mode {
    Post {
        category: &'static str,
        root: String,
        service: String,
        user: String,
        post_id: String,
    },
    User {
        category: &'static str,
        root: String,
        service: String,
        user: String,
        offset: usize,
        query: Option<String>,
        tag: Option<String>,
    },
    Posts {
        category: &'static str,
        root: String,
        offset: usize,
        query: Option<String>,
        tag: Option<String>,
    },
    DiscordChannel {
        category: &'static str,
        root: String,
        server_id: String,
        channel_id: String,
    },
    DiscordServer {
        root: String,
        server_id: String,
    },
    Favorites {
        root: String,
        fav_type: String,
        sort: Option<String>,
        descending: bool,
    },
    Artists {
        root: String,
        service: Option<String>,
        query: Option<String>,
        sort_by: String,
        descending: bool,
    },
}

pub struct KemonoExtractor;

fn site_info(url: &Url) -> Option<(&'static str, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    let stripped = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("beta."))
        .unwrap_or(&host);
    match stripped {
        "kemono.cr" | "kemono.su" | "kemono.party" => {
            Some(("kemono", "https://kemono.cr".to_string()))
        }
        "coomer.st" | "coomer.su" | "coomer.party" => {
            Some(("coomer", "https://coomer.st".to_string()))
        }
        _ => None,
    }
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (category, root) = site_info(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    let offset = query_param(url, "o")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let query = query_param(url, "q");
    let tag = query_param(url, "tag");

    match segments.as_slice() {
        [service, "user", user, "post", post_id, ..] => Some(Mode::Post {
            category,
            root,
            service: (*service).to_string(),
            user: (*user).to_string(),
            post_id: (*post_id).to_string(),
        }),
        [service, "user", user] => Some(Mode::User {
            category,
            root,
            service: (*service).to_string(),
            user: (*user).to_string(),
            offset,
            query,
            tag,
        }),
        ["posts"] => Some(Mode::Posts {
            category,
            root,
            offset,
            query,
            tag,
        }),
        ["discord", "server", server_id, channel_id] => Some(Mode::DiscordChannel {
            category,
            root,
            server_id: (*server_id).to_string(),
            channel_id: (*channel_id).to_string(),
        }),
        ["discord", "server", server_id] => {
            if let Some(frag) = url.fragment().filter(|f| !f.is_empty()) {
                let channel_id = frag.strip_prefix("channel/").unwrap_or(frag);
                if channel_id.chars().all(|c| c.is_ascii_digit()) {
                    return Some(Mode::DiscordChannel {
                        category,
                        root,
                        server_id: (*server_id).to_string(),
                        channel_id: channel_id.to_string(),
                    });
                }
            }
            Some(Mode::DiscordServer {
                root,
                server_id: (*server_id).to_string(),
            })
        }
        ["favorites"] | ["account", "favorites"] | ["account", "favorites", _] => {
            let sub_default = segments
                .get(2)
                .and_then(|s| match *s {
                    "posts" => Some("post"),
                    "artists" => Some("artist"),
                    _ => None,
                })
                .unwrap_or("artist");
            let fav_type = query_param(url, "type").unwrap_or_else(|| sub_default.to_string());
            let sort = query_param(url, "sort");
            let descending = query_param(url, "order").as_deref() != Some("asc");
            Some(Mode::Favorites {
                root,
                fav_type,
                sort,
                descending,
            })
        }
        ["artists"] => {
            let service = query_param(url, "service").map(|s| s.to_ascii_lowercase());
            let sort_by = query_param(url, "sort_by").unwrap_or_else(|| "favorited".to_string());
            let descending = query_param(url, "order").as_deref() != Some("asc");
            Some(Mode::Artists {
                root,
                service,
                query,
                sort_by,
                descending,
            })
        }
        _ => None,
    }
}

fn hash_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/[0-9a-f]{2}/[0-9a-f]{2}/([0-9a-f]{64})").unwrap())
}

fn inline_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"src="(?:https?://(?:kemono\.cr|coomer\.st))?(/inline/[^"]+|/[0-9a-f]{2}/[0-9a-f]{2}/[0-9a-f]{64}\.[^"]+)""#).unwrap()
    })
}

fn discord_inline_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"https?://(?:cdn\.discordapp\.com|media\.discordapp\.net)(/[A-Za-z0-9._~:/?#\[\]@!$&'()*+,;=%-]+)"#).unwrap()
    })
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn resolve_data_url(root: &str, raw_path: &str) -> String {
    let clean = raw_path.replace('\\', "/");
    if clean.starts_with("http://") || clean.starts_with("https://") {
        if let Some(rest) = clean.strip_prefix(root) {
            if !rest.starts_with("/data/") {
                return format!("{root}/data{rest}");
            }
        }
        clean
    } else if clean.starts_with('/') {
        format!("{root}/data{clean}")
    } else {
        format!("{root}/data/{clean}")
    }
}

fn collect_post_files(category: &str, root: &str, post: &Value, items_out: &mut Vec<MediaItem>) {
    let post = post.get("post").unwrap_or(post);
    let post_id = str_val(post.get("id"));
    let service = str_val(post.get("service"));
    let user = str_val(post.get("user"));
    let title = str_val(post.get("title"));
    let referer = format!("{root}/{service}/user/{user}/post/{post_id}");

    let mut raw_files: Vec<(String, String)> = Vec::new();
    let push_file = |node: &Value, dest: &mut Vec<(String, String)>| {
        if let Some(path) = node.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) {
            let name = node
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            dest.push((path.replace('\\', "/"), name));
        }
    };

    if category == "coomer" {
        if let Some(f) = post.get("file") {
            push_file(f, &mut raw_files);
        }
        if let Some(arr) = post.get("attachments").and_then(Value::as_array) {
            for a in arr {
                push_file(a, &mut raw_files);
            }
        }
    } else {
        if let Some(arr) = post.get("attachments").and_then(Value::as_array) {
            for a in arr {
                push_file(a, &mut raw_files);
            }
        }
        if let Some(f) = post.get("file") {
            push_file(f, &mut raw_files);
        }
    }
    if let Some(content) = post.get("content").and_then(Value::as_str) {
        for cap in inline_re().captures_iter(content) {
            raw_files.push((cap[1].to_string(), cap[1].to_string()));
        }
    }

    let mut seen_hashes = HashSet::new();
    let mut deduped = Vec::new();
    for (path, name) in raw_files {
        if let Some(cap) = hash_re().captures(&path) {
            if !seen_hashes.insert(cap[1].to_string()) {
                continue;
            }
        }
        deduped.push((path, name));
    }

    let count = deduped.len();
    for (idx, (path, name)) in deduped.into_iter().enumerate() {
        let num = idx + 1;
        let url = resolve_data_url(root, &path);
        let (stem, ext) = if !name.is_empty() {
            let leaf = name.rsplit('/').next().unwrap_or(&name);
            match leaf.rsplit_once('.') {
                Some((s, e)) => (s.to_string(), e.to_ascii_lowercase()),
                None => (
                    leaf.to_string(),
                    extension_from_url(&url).unwrap_or_else(|| "bin".into()),
                ),
            }
        } else {
            let leaf = url
                .split('?')
                .next()
                .unwrap_or(&url)
                .rsplit('/')
                .next()
                .unwrap_or("file");
            match leaf.rsplit_once('.') {
                Some((s, e)) => (s.to_string(), e.to_ascii_lowercase()),
                None => (leaf.to_string(), "bin".into()),
            }
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), category.into());
        fields.insert("service".into(), service.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("id".into(), post_id.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items_out.push(MediaItem {
            url,
            fields,
            referer: Some(referer.clone()),
        });
    }
}

async fn api_get(ctx: &Ctx<'_>, url: &str) -> Result<Value> {
    ctx.client.get_json(url, &[("Accept", "text/css")]).await
}

fn compare_json_field(a: Option<&Value>, b: Option<&Value>) -> std::cmp::Ordering {
    let key = |v: Option<&Value>| -> (i64, String) {
        match v {
            Some(Value::Number(n)) => (n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64), String::new()),
            Some(Value::String(s)) => (0, s.clone()),
            _ => (0, String::new()),
        }
    };
    key(a).cmp(&key(b))
}

#[async_trait]
impl Extractor for KemonoExtractor {
    fn name(&self) -> &'static str {
        "Kemono / Coomer"
    }

    fn category(&self) -> &'static str {
        "kemono"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported kemono/coomer URL"))?;
        match mode {
            Mode::Post {
                category,
                root,
                service,
                user,
                post_id,
            } => {
                let api_url = format!("{root}/api/v1/{service}/user/{user}/post/{post_id}");
                let post = api_get(ctx, &api_url).await?;
                let mut items = Vec::new();
                collect_post_files(category, &root, &post, &mut items);
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::User {
                category,
                root,
                service,
                user,
                offset,
                query,
                tag,
            } => {
                let mut cur = offset - (offset % 50);
                let mut items = Vec::new();
                for _ in 0..400 {
                    let mut api_url = Url::parse(&format!("{root}/api/v1/{service}/user/{user}/posts"))?;
                    {
                        let mut qp = api_url.query_pairs_mut();
                        qp.append_pair("o", &cur.to_string());
                        if let Some(ref q) = query {
                            qp.append_pair("q", q);
                        }
                        if let Some(ref t) = tag {
                            qp.append_pair("tag", t);
                        }
                    }
                    let data = api_get(ctx, api_url.as_str()).await?;
                    let Some(arr) = data.as_array() else { break };
                    if arr.is_empty() {
                        break;
                    }
                    for post in arr {
                        collect_post_files(category, &root, post, &mut items);
                    }
                    if arr.len() < 50 {
                        break;
                    }
                    cur += 50;
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Posts {
                category,
                root,
                offset,
                query,
                tag,
            } => {
                let mut cur = offset - (offset % 50);
                let mut items = Vec::new();
                for _ in 0..200 {
                    let mut api_url = Url::parse(&format!("{root}/api/v1/posts"))?;
                    {
                        let mut qp = api_url.query_pairs_mut();
                        qp.append_pair("o", &cur.to_string());
                        if let Some(ref q) = query {
                            qp.append_pair("q", q);
                        }
                        if let Some(ref t) = tag {
                            qp.append_pair("tag", t);
                        }
                    }
                    let data = api_get(ctx, api_url.as_str()).await?;
                    let Some(arr) = data.get("posts").and_then(Value::as_array) else {
                        break;
                    };
                    if arr.is_empty() {
                        break;
                    }
                    for post in arr {
                        collect_post_files(category, &root, post, &mut items);
                    }
                    if arr.len() < 50 {
                        break;
                    }
                    cur += 50;
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::DiscordServer { root, server_id, .. } => {
                let api_url = format!("{root}/api/v1/discord/server/{server_id}");
                let data = api_get(ctx, &api_url).await?;
                let mut queue = Vec::new();
                if let Some(channels) = data.get("channels").and_then(Value::as_array) {
                    for ch in channels {
                        let cid = str_val(ch.get("id"));
                        if !cid.is_empty() {
                            queue.push(format!("{root}/discord/server/{server_id}/{cid}"));
                        }
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::DiscordChannel {
                category,
                root,
                server_id,
                channel_id,
            } => {
                let mut cur = 0usize;
                let mut items = Vec::new();
                for _ in 0..400 {
                    let api_url = format!("{root}/api/v1/discord/channel/{channel_id}?o={cur}");
                    let data = api_get(ctx, &api_url).await?;
                    let Some(arr) = data.as_array() else { break };
                    if arr.is_empty() {
                        break;
                    }
                    for post in arr {
                        let pid = str_val(post.get("id"));
                        let mut paths: Vec<(String, String)> = Vec::new();
                        if let Some(atts) = post.get("attachments").and_then(Value::as_array) {
                            for att in atts {
                                if let Some(p) = att.get("path").and_then(Value::as_str) {
                                    let name = att.get("name").and_then(Value::as_str).unwrap_or("");
                                    paths.push((resolve_data_url(&root, p), name.to_string()));
                                }
                            }
                        }
                        if let Some(content) = post.get("content").and_then(Value::as_str) {
                            for cap in discord_inline_re().captures_iter(content) {
                                paths.push((format!("https://cdn.discordapp.com{}", &cap[1]), String::new()));
                            }
                        }
                        let total = paths.len();
                        for (idx, (item_url, name)) in paths.into_iter().enumerate() {
                            let num = idx + 1;
                            let mut fields = BTreeMap::new();
                            fields.insert("category".into(), category.into());
                            fields.insert("service".into(), "discord".into());
                            fields.insert("user".into(), format!("{server_id}_{channel_id}"));
                            fields.insert("id".into(), pid.clone());
                            fields.insert("num".into(), num.to_string());
                            fields.insert("count".into(), total.to_string());
                            let stem = if !name.is_empty() {
                                name.rsplit('.').nth(1).unwrap_or(&name).to_string()
                            } else {
                                format!("{pid}_{num:02}")
                            };
                            fields.insert("filename".into(), stem);
                            fields.insert(
                                "extension".into(),
                                extension_from_url(&item_url).unwrap_or_else(|| "png".into()),
                            );
                            items.push(MediaItem {
                                url: item_url,
                                fields,
                                referer: Some(format!("{root}/discord/server/{server_id}/{channel_id}")),
                            });
                        }
                    }
                    if arr.len() < 150 {
                        break;
                    }
                    cur += 150;
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Favorites {
                root,
                fav_type,
                sort,
                descending,
            } => {
                let kind = if fav_type == "post" { "post" } else { "artist" };
                let api_url = format!("{root}/api/v1/account/favorites?type={kind}");
                let data = api_get(ctx, &api_url).await?;
                let mut entries = data.as_array().cloned().unwrap_or_default();
                let sort_key = sort.as_deref().unwrap_or(if kind == "post" {
                    "faved_seq"
                } else {
                    "updated"
                });
                entries.sort_by(|a, b| {
                    let ord = compare_json_field(a.get(sort_key), b.get(sort_key));
                    if descending { ord.reverse() } else { ord }
                });
                let mut queue = Vec::new();
                for entry in entries {
                    let service = str_val(entry.get("service"));
                    let id = str_val(entry.get("id"));
                    if service.is_empty() || id.is_empty() {
                        continue;
                    }
                    if kind == "post" {
                        let user = str_val(entry.get("user"));
                        if !user.is_empty() {
                            queue.push(format!("{root}/{service}/user/{user}/post/{id}"));
                        }
                    } else if service == "discord" {
                        queue.push(format!("{root}/discord/server/{id}"));
                    } else {
                        queue.push(format!("{root}/{service}/user/{id}"));
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Artists {
                root,
                service,
                query,
                sort_by,
                descending,
            } => {
                let data = api_get(ctx, &format!("{root}/api/v1/creators")).await?;
                let mut entries: Vec<Value> = data
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|u| {
                        let svc_mismatch = service.as_ref().is_some_and(|svc| {
                            str_val(u.get("service")).to_ascii_lowercase() != *svc
                        });
                        let name_mismatch = query.as_ref().is_some_and(|q| {
                            let ql = q.to_ascii_lowercase();
                            !str_val(u.get("name")).to_ascii_lowercase().contains(&ql)
                        });
                        !svc_mismatch && !name_mismatch
                    })
                    .collect();
                entries.sort_by(|a, b| {
                    let ord = compare_json_field(a.get(&sort_by), b.get(&sort_by));
                    if descending { ord.reverse() } else { ord }
                });
                let mut queue = Vec::new();
                for entry in entries {
                    let svc = str_val(entry.get("service"));
                    let id = str_val(entry.get("id"));
                    if svc.is_empty() || id.is_empty() {
                        continue;
                    }
                    if svc == "discord" {
                        queue.push(format!("{root}/discord/server/{id}"));
                    } else {
                        queue.push(format!("{root}/{svc}/user/{id}"));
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
        "{category}/{service}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{num:>02}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{service}_{user}_{id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_kemono_and_coomer_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://kemono.cr/patreon/user/12345/post/67890").unwrap()),
            Some(Mode::Post { category: "kemono", service, user, post_id, .. })
                if service == "patreon" && user == "12345" && post_id == "67890"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://coomer.party/onlyfans/user/alice?o=50").unwrap()),
            Some(Mode::User { category: "coomer", offset: 50, .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://kemono.su/discord/server/111/222").unwrap()),
            Some(Mode::DiscordChannel { server_id, channel_id, .. }) if server_id == "111" && channel_id == "222"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://kemono.cr/account/favorites/artists?type=post").unwrap()),
            Some(Mode::Favorites { fav_type, .. }) if fav_type == "post"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://kemono.cr/favorites").unwrap()),
            Some(Mode::Favorites { fav_type, .. }) if fav_type == "artist"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://kemono.cr/artists?service=patreon&q=alice").unwrap()),
            Some(Mode::Artists { service: Some(svc), query: Some(q), .. }) if svc == "patreon" && q == "alice"
        ));
    }

    #[test]
    fn deduplicates_post_files_by_hash() {
        let hash = "a".repeat(64);
        let path = format!("/aa/aa/{hash}.png");
        let post = json!({
            "id": "99",
            "service": "patreon",
            "user": "123",
            "title": "Art",
            "file": { "path": path, "name": "cover.png" },
            "attachments": [{ "path": path, "name": "dup.png" }, { "path": "/bb/bb/extra.jpg", "name": "extra.jpg" }]
        });
        let mut items = Vec::new();
        collect_post_files("kemono", "https://kemono.cr", &post, &mut items);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, format!("https://kemono.cr/data{path}"));
        assert_eq!(items[1].url, "https://kemono.cr/data/bb/bb/extra.jpg");
    }
}
