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

const CP1251_HIGH: [char; 128] = [
    '\u{0402}', '\u{0403}', '\u{201A}', '\u{0453}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{20AC}', '\u{2030}', '\u{0409}', '\u{2039}', '\u{040A}', '\u{040C}', '\u{040B}', '\u{040F}',
    '\u{0452}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{FFFD}', '\u{2122}', '\u{0459}', '\u{203A}', '\u{045A}', '\u{045C}', '\u{045B}', '\u{045F}',
    '\u{00A0}', '\u{040E}', '\u{045E}', '\u{0408}', '\u{00A4}', '\u{0490}', '\u{00A6}', '\u{00A7}',
    '\u{0401}', '\u{00A9}', '\u{0404}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{0407}',
    '\u{00B0}', '\u{00B1}', '\u{0406}', '\u{0456}', '\u{0491}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
    '\u{0451}', '\u{2116}', '\u{0454}', '\u{00BB}', '\u{0458}', '\u{0405}', '\u{0455}', '\u{0457}',
    '\u{0410}', '\u{0411}', '\u{0412}', '\u{0413}', '\u{0414}', '\u{0415}', '\u{0416}', '\u{0417}',
    '\u{0418}', '\u{0419}', '\u{041A}', '\u{041B}', '\u{041C}', '\u{041D}', '\u{041E}', '\u{041F}',
    '\u{0420}', '\u{0421}', '\u{0422}', '\u{0423}', '\u{0424}', '\u{0425}', '\u{0426}', '\u{0427}',
    '\u{0428}', '\u{0429}', '\u{042A}', '\u{042B}', '\u{042C}', '\u{042D}', '\u{042E}', '\u{042F}',
    '\u{0430}', '\u{0431}', '\u{0432}', '\u{0433}', '\u{0434}', '\u{0435}', '\u{0436}', '\u{0437}',
    '\u{0438}', '\u{0439}', '\u{043A}', '\u{043B}', '\u{043C}', '\u{043D}', '\u{043E}', '\u{043F}',
    '\u{0440}', '\u{0441}', '\u{0442}', '\u{0443}', '\u{0444}', '\u{0445}', '\u{0446}', '\u{0447}',
    '\u{0448}', '\u{0449}', '\u{044A}', '\u{044B}', '\u{044C}', '\u{044D}', '\u{044E}', '\u{044F}',
];

fn decode_vk_json_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        if b < 0x80 {
            out.push(b as char);
        } else {
            out.push(CP1251_HIGH[(b - 0x80) as usize]);
        }
    }
    std::borrow::Cow::Owned(out)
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
        let text = decode_vk_json_bytes(&bytes);
        let resp: Value = serde_json::from_str(&text)?;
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

    fn directory_format(&self) -> &'static str {
        "{category}/{user[name]|user[id]}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{user[id]}_{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported VK URL"))?;
        let start_offset = ctx
            .config
            .extractor_value("vk", "offset")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(0) as usize;

        let (photos_id, uid, kind, extra_id) = match mode {
            Mode::Album { user_id, album_id } => (
                format!("album{user_id}_{album_id}"),
                user_id,
                "album",
                album_id,
            ),
            Mode::Tagged { user_id } => (format!("tag{user_id}"), user_id, "tagged", String::new()),
            Mode::Wall { user_id, wall_id } => (
                format!("wall{user_id}_{wall_id}"),
                user_id,
                "wall",
                wall_id,
            ),
            Mode::Photos { user_id, slug } => {
                let uid = resolve_profile_id(ctx, user_id.as_deref(), slug.as_deref()).await?;
                (format!("photos{uid}"), uid, "photos", String::new())
            }
        };

        let mut items = paginate_al_photos(ctx, &photos_id, &uid, start_offset).await?;
        let count = items.len();
        for (idx, item) in items.iter_mut().enumerate() {
            item.fields
                .insert("user".into(), serde_json::json!({"id": uid}).to_string());
            item.fields
                .insert("num".into(), (start_offset + idx + 1).to_string());
            item.fields.insert("count".into(), count.to_string());
            match kind {
                "album" => {
                    item.fields.insert(
                        "album".into(),
                        serde_json::json!({"id": extra_id}).to_string(),
                    );
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/{user[id]}/{album[id]}".into(),
                    );
                }
                "tagged" => {
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/{user[id]}/tags".into(),
                    );
                }
                "wall" => {
                    item.fields.insert(
                        "wall".into(),
                        serde_json::json!({"id": extra_id}).to_string(),
                    );
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/{user[id]}/wall".into(),
                    );
                    item.fields.insert(
                        "_filename_format".into(),
                        "{wall[id]}_{num}.{extension}".into(),
                    );
                }
                _ => {}
            }
        }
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

        let cp1251_json = b"{\"text\":\"\xCA\xEE\xF1\xEF\xEB\xE5\xE9\"}";
        let decoded = decode_vk_json_bytes(cp1251_json);
        let v: Value = serde_json::from_str(&decoded).unwrap();
        assert_eq!(v["text"].as_str(), Some("Косплей"));
    }
}
