use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://vk.com";

#[derive(Debug, Clone)]
enum Mode {
    Album { user_id: String, album_id: String },
    Tagged { user_id: String },
    Wall { user_id: String, wall_id: String },
    Photos { user_id: Option<String>, slug: Option<String> },
}

pub struct VkExtractor;

fn parse_signed_digits(s: &str) -> bool {
    let rest = s.strip_prefix('-').unwrap_or(s);
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "vk.com" | "www.vk.com" | "m.vk.com") {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [seg] => {
            if let Some(rest) = seg.strip_prefix("album") {
                if let Some((uid, aid)) = rest.split_once('_') {
                    if parse_signed_digits(uid)
                        && !aid.is_empty()
                        && aid.chars().all(|c| c.is_ascii_digit())
                    {
                        return Some(Mode::Album {
                            user_id: uid.to_string(),
                            album_id: aid.to_string(),
                        });
                    }
                }
            }
            if let Some(rest) = seg.strip_prefix("wall") {
                if let Some((uid, wid)) = rest.split_once('_') {
                    if parse_signed_digits(uid)
                        && !wid.is_empty()
                        && wid.chars().all(|c| c.is_ascii_digit())
                    {
                        return Some(Mode::Wall {
                            user_id: uid.to_string(),
                            wall_id: wid.to_string(),
                        });
                    }
                }
            }
            if let Some(uid) = seg.strip_prefix("tag") {
                if parse_signed_digits(uid) {
                    return Some(Mode::Tagged {
                        user_id: uid.to_string(),
                    });
                }
            }
            for prefix in ["albums", "photos", "id"] {
                if let Some(uid) = seg.strip_prefix(prefix) {
                    if parse_signed_digits(uid) {
                        return Some(Mode::Photos {
                            user_id: Some(uid.to_string()),
                            slug: None,
                        });
                    }
                }
            }
            if !seg.contains('.') {
                return Some(Mode::Photos {
                    user_id: None,
                    slug: Some((*seg).to_string()),
                });
            }
            None
        }
        _ => None,
    }
}

fn imp_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/imp[fg]/").unwrap())
}

fn clean_vk_url(raw: &str) -> String {
    let base = raw.split('?').next().unwrap_or(raw);
    if imp_re().is_match(base) {
        imp_re().replace_all(base, "/").into_owned()
    } else {
        raw.to_string()
    }
}

fn photo_to_item(photo: &Value, default_uid: &str, referer: &str) -> Option<MediaItem> {
    let mut chosen_url: Option<&str> = None;
    for key in ["w_src", "z_src", "y_src", "x_src", "r_src", "q_src", "p_src", "o_src"] {
        if let Some(u) = photo.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            chosen_url = Some(u);
            break;
        }
    }
    let raw_url = chosen_url?;
    let media_url = clean_vk_url(raw_url);
    let raw_id = photo.get("id").and_then(Value::as_str).unwrap_or("");
    let id = raw_id
        .rsplit_once('_')
        .map(|(_, r)| r)
        .unwrap_or(raw_id)
        .to_string();
    let desc = unescape_html(between(
        photo.get("desc").and_then(Value::as_str).unwrap_or(""),
        ">",
        "<",
    ));

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "vk".into());
    fields.insert("user_id".into(), default_uid.to_string());
    if !id.is_empty() {
        fields.insert("id".into(), id.clone());
    }
    if !desc.is_empty() {
        fields.insert("description".into(), desc);
    }
    fields.insert(
        "filename".into(),
        if id.is_empty() {
            "vk".to_string()
        } else {
            id
        },
    );
    if let Some(ext) = extension_from_url(&media_url) {
        fields.insert("extension".into(), ext);
    }

    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(referer.to_string()),
    })
}

async fn resolve_profile_id(ctx: &Ctx<'_>, user_id: Option<&str>, slug: Option<&str>) -> Result<String> {
    if let Some(uid) = user_id {
        if let Some(stripped) = uid.strip_prefix('-') {
            let _ = ctx.client.get_text(&format!("{ROOT}/public{stripped}"), &[]).await;
        }
        return Ok(uid.to_string());
    }
    let name = slug.ok_or_else(|| anyhow!("missing vk user identifier"))?;
    let html = ctx.client.get_text(&format!("{ROOT}/{name}"), &[]).await?;
    let og_id = between(&html, r#"property="og:url" content="https://vk.com/id"#, "\"");
    if !og_id.is_empty() {
        return Ok(og_id.to_string());
    }
    let group_id = between(&html, r#"data-from-id=""#, "\"");
    if !group_id.is_empty() {
        return Ok(group_id.to_string());
    }
    bail!("vk user id not found for {name}")
}

async fn paginate_al_photos(
    ctx: &Ctx<'_>,
    photos_id: &str,
    uid: &str,
    start_offset: usize,
) -> Result<Vec<MediaItem>> {
    let referer = format!("{ROOT}/{photos_id}");
    let headers = [
        ("X-Requested-With", "XMLHttpRequest"),
        ("Origin", ROOT),
        ("Referer", referer.as_str()),
    ];
    let mut items = Vec::new();
    let mut offset = start_offset;

    for _ in 0..500 {
        let off_str = offset.to_string();
        let bytes = ctx
            .client
            .post_form(
                &format!("{ROOT}/al_photos.php"),
                &[
                    ("act", "show"),
                    ("al", "1"),
                    ("direction", "1"),
                    ("list", photos_id),
                    ("offset", off_str.as_str()),
                ],
                &headers,
            )
            .await?;
        let resp: Value = serde_json::from_slice(&bytes)?;
        let Some(payload) = resp.pointer("/payload/1").and_then(Value::as_array) else {
            break;
        };
        if payload.len() < 4 {
            let msg = payload
                .first()
                .and_then(Value::as_str)
                .map(unescape_html)
                .unwrap_or_else(|| "vk authorization required".to_string());
            bail!("{msg}");
        }
        let total = payload[1].as_u64().unwrap_or(0) as usize;
        let Some(photos) = payload[3].as_array() else {
            break;
        };
        if photos.is_empty() {
            break;
        }
        let remaining = total.saturating_sub(offset);
        let take_count = if offset + photos.len() >= total {
            remaining.min(photos.len())
        } else {
            photos.len()
        };
        for photo in photos.iter().take(take_count) {
            if let Some(item) = photo_to_item(photo, uid, &referer) {
                items.push(item);
            }
        }
        offset += photos.len();
        if offset >= total {
            break;
        }
    }

    Ok(items)
}

#[async_trait]
impl Extractor for VkExtractor {
    fn name(&self) -> &'static str {
        "VK"
    }

    fn category(&self) -> &'static str {
        "vk"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported VK URL"))?;
        let start_offset = ctx
            .config
            .extractor_value("vk", "offset")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(0) as usize;

        let (photos_id, uid) = match mode {
            Mode::Album { user_id, album_id } => (format!("album{user_id}_{album_id}"), user_id),
            Mode::Tagged { user_id } => (format!("tag{user_id}"), user_id),
            Mode::Wall { user_id, wall_id } => (format!("wall{user_id}_{wall_id}"), user_id),
            Mode::Photos { user_id, slug } => {
                let uid = resolve_profile_id(ctx, user_id.as_deref(), slug.as_deref()).await?;
                (format!("photos{uid}"), uid)
            }
        };

        let items = paginate_al_photos(ctx, &photos_id, &uid, start_offset).await?;
        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        for raw in [
            "https://vk.com/id12345",
            "https://vk.com/album12345_00",
            "https://vk.com/album-999_12",
            "https://vk.com/wall12345_678",
            "https://vk.com/tag12345",
            "https://vk.com/alice",
        ] {
            assert!(VkExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn selects_largest_size_and_cleans_impf() {
        let photo = json!({
            "id": "12345_999",
            "y_src": "https://sun9.userapi.com/y.jpg",
            "w_src": "https://sun9.userapi.com/impf/w.jpg?size=100"
        });
        let item = photo_to_item(&photo, "12345", "https://vk.com/photos12345").unwrap();
        assert_eq!(item.url, "https://sun9.userapi.com/w.jpg");
        assert_eq!(item.fields.get("id").map(String::as_str), Some("999"));
    }
}
