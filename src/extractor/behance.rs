use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.behance.net";
const DEFAULT_BCP: &str = "4c34489d-914c-46cd-b44c-dfd0e661136d";

const QUERY_PROFILE_PROJECTS: &str = "query GetProfileProjects($username: String, $after: String) { user(username: $username) { profileProjects(first: 12, after: $after) { pageInfo { endCursor hasNextPage } nodes { url } } } }";
const QUERY_MOODBOARD: &str = "query GetMoodboardItemsAndRecommendations($id: Int!, $firstItem: Int!, $afterItem: String, $shouldGetRecommendations: Boolean!, $shouldGetItems: Boolean!, $shouldGetMoodboardFields: Boolean!) { moodboard(id: $id) { items(first: $firstItem, after: $afterItem) @include(if: $shouldGetItems) { pageInfo { endCursor hasNextPage } nodes { entity { ... on Project { url } ... on ImageModule { project { url } } ... on MediaCollectionComponent { project { url } } } } } } }";

enum Mode {
    Gallery { id: String },
    User { user: String },
    Collection { id: u64 },
}

pub struct BehanceExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("behance.net") | Some("www.behance.net")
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
        ["gallery", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Gallery {
            id: (*id).to_string(),
        }),
        ["collection", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Collection {
                id: id.parse().ok()?,
            })
        }
        [user] if !matches!(*user, "gallery" | "collection" | "search" | "galleries") => {
            Some(Mode::User {
                user: (*user).to_string(),
            })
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

fn pick_best_image(module: &Value) -> Option<String> {
    let all = module
        .pointer("/imageSizes/allAvailable")
        .and_then(Value::as_array)?;
    for target in ["source", "max_3840", "fs", "hd", "disp"] {
        for size in all {
            if let Some(u) = size.get("url").and_then(Value::as_str) {
                if u.contains(&format!("/{target}/")) {
                    return Some(u.to_string());
                }
            }
        }
    }
    all.first()
        .and_then(|s| s.get("url"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn extract_gallery_items(gallery_id: &str, store_json: &Value) -> Result<Vec<MediaItem>> {
    let project = store_json
        .pointer("/project/project")
        .ok_or_else(|| anyhow!("behance {gallery_id}: missing project payload"))?;
    let name = project
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let owner = project
        .get("owners")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|o| o.get("display_name").or_else(|| o.get("displayName")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let modules = project
        .get("modules")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("behance {gallery_id}: missing modules (may be mature-gated)"))?;

    let mut urls: Vec<(String, &'static str)> = Vec::new();
    for m in modules {
        let tname = m
            .get("__typename")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if tname.starts_with("image") {
            if let Some(u) = pick_best_image(m) {
                urls.push((u, "jpg"));
            }
        } else if tname.starts_with("video") {
            if let Some(renditions) = m.pointer("/videoData/renditions").and_then(Value::as_array) {
                if let Some(mp4) = renditions.iter().rev().find_map(|r| {
                    let u = r.get("url").and_then(Value::as_str)?;
                    (extension_from_url(u).as_deref() != Some("m3u8")).then(|| u.to_string())
                }) {
                    urls.push((mp4, "mp4"));
                } else if let Some(hls) = renditions
                    .last()
                    .and_then(|r| r.get("url"))
                    .and_then(Value::as_str)
                {
                    urls.push((format!("ytdl:{hls}"), "mp4"));
                }
            }
        } else if tname.starts_with("mediacollection") {
            if let Some(comps) = m.get("components").and_then(Value::as_array) {
                for comp in comps {
                    if let Some(sizes) = comp.get("imageSizes").and_then(Value::as_object) {
                        if let Some(u) = sizes
                            .values()
                            .filter(|v| !v.is_null())
                            .find_map(|v| v.get("url").and_then(Value::as_str))
                        {
                            let mut parts: Vec<&str> = u.split('/').collect();
                            if parts.len() > 4 {
                                parts[4] = "source";
                            }
                            urls.push((parts.join("/"), "jpg"));
                        }
                    }
                }
            }
        } else if tname.starts_with("embed") {
            let embed = m
                .get("originalEmbed")
                .or_else(|| m.get("fluidEmbed"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let src = between(embed, "src=\"", "\"").replace("&amp;", "&");
            if !src.is_empty() {
                urls.push((format!("ytdl:{src}"), "mp4"));
            }
        }
    }

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, (media_url, def_ext)) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = if media_url.starts_with("ytdl:") {
            def_ext.to_string()
        } else {
            extension_from_url(&media_url).unwrap_or_else(|| def_ext.to_string())
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "behance".into());
        fields.insert("id".into(), gallery_id.to_string());
        fields.insert("name".into(), name.clone());
        fields.insert("owners".into(), owner.clone());
        fields.insert("user".into(), owner.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("behance_{gallery_id}_{num:02}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/gallery/{gallery_id}/a")),
        });
    }
    Ok(items)
}

async fn graphql(ctx: &Ctx<'_>, query: &str, variables: Value) -> Result<Value> {
    let bcp = ctx
        .client
        .cookie_value(ROOT, "bcp")
        .unwrap_or_else(|| DEFAULT_BCP.into());
    let resp = ctx
        .client
        .post_json(
            &format!("{ROOT}/v3/graphql"),
            &json!({ "query": query, "variables": variables }),
            &[
                ("Origin", ROOT),
                ("X-BCP", &bcp),
                ("X-Requested-With", "XMLHttpRequest"),
                ("Cookie", &format!("bcp={bcp}")),
            ],
        )
        .await?;
    Ok(resp.get("data").cloned().unwrap_or(Value::Null))
}

#[async_trait]
impl Extractor for BehanceExtractor {
    fn name(&self) -> &'static str {
        "Behance"
    }

    fn category(&self) -> &'static str {
        "behance"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported behance URL"))?;
        match mode {
            Mode::Gallery { id } => {
                let html = ctx
                    .client
                    .get_text(
                        &format!("{ROOT}/gallery/{id}/a"),
                        &[("Cookie", "gk_suid=14118261; ilo0=true")],
                    )
                    .await?;
                let raw_json = between(&html, "id=\"beconfig-store_state\">", "</script>");
                let store: Value = serde_json::from_str(raw_json)
                    .map_err(|e| anyhow!("behance {id}: invalid store_state JSON: {e}"))?;
                Ok(Extraction {
                    items: extract_gallery_items(&id, &store)?,
                    queue: Vec::new(),
                })
            }
            Mode::User { user } => {
                let mut after = "MAo=".to_string();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    let data = graphql(
                        ctx,
                        QUERY_PROFILE_PROJECTS,
                        json!({ "username": user, "after": after }),
                    )
                    .await?;
                    let Some(pp) = data.pointer("/user/profileProjects") else { break };
                    if let Some(nodes) = pp.get("nodes").and_then(Value::as_array) {
                        for n in nodes {
                            if let Some(u) = n.get("url").and_then(Value::as_str) {
                                queue.push(u.to_string());
                            }
                        }
                    }
                    let has_next = pp
                        .pointer("/pageInfo/hasNextPage")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let end_cur = pp
                        .pointer("/pageInfo/endCursor")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !has_next || end_cur.is_empty() {
                        break;
                    }
                    after = end_cur.to_string();
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Collection { id } => {
                let mut after = "MAo=".to_string();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    let data = graphql(
                        ctx,
                        QUERY_MOODBOARD,
                        json!({
                            "id": id,
                            "firstItem": 40,
                            "afterItem": after,
                            "shouldGetItems": true,
                            "shouldGetMoodboardFields": false,
                            "shouldGetRecommendations": false,
                        }),
                    )
                    .await?;
                    let Some(items) = data.pointer("/moodboard/items") else { break };
                    if let Some(nodes) = items.get("nodes").and_then(Value::as_array) {
                        for n in nodes {
                            let u = n
                                .pointer("/entity/url")
                                .or_else(|| n.pointer("/entity/project/url"))
                                .and_then(Value::as_str);
                            if let Some(u) = u {
                                if !queue.contains(&u.to_string()) {
                                    queue.push(u.to_string());
                                }
                            }
                        }
                    }
                    let has_next = items
                        .pointer("/pageInfo/hasNextPage")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let end_cur = items
                        .pointer("/pageInfo/endCursor")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !has_next || end_cur.is_empty() {
                        break;
                    }
                    after = end_cur.to_string();
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{owners}/{id} {name}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_behance_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.behance.net/gallery/123456/Demo").unwrap()),
            Some(Mode::Gallery { id }) if id == "123456"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.behance.net/alice").unwrap()),
            Some(Mode::User { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.behance.net/collection/987/Mood").unwrap()),
            Some(Mode::Collection { id: 987 })
        ));
    }

    #[test]
    fn extracts_store_state_images() {
        let store = json!({
            "project": {
                "project": {
                    "name": "Showcase",
                    "owners": [{ "displayName": "Alice" }],
                    "modules": [{
                        "__typename": "ImageModule",
                        "imageSizes": {
                            "allAvailable": [
                                { "url": "https://mir.behance.net/project_modules/disp/1.jpg" },
                                { "url": "https://mir.behance.net/project_modules/source/1.png" }
                            ]
                        }
                    }]
                }
            }
        });
        let items = extract_gallery_items("123", &store).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://mir.behance.net/project_modules/source/1.png");
    }
}
