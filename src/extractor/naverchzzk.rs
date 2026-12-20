use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const API_ROOT: &str = "https://apis.naver.com/nng_main/nng_comment_api/v1/type/CHANNEL_POST/id";
const PAGE_LIMIT: u64 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Comment { uid: String, id: String },
    Community { uid: String },
}

pub struct NaverchzzkExtractor;

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "chzzk.naver.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [uid, "community", "detail", id] if is_word(uid) && is_digits(id) => Some(Mode::Comment {
            uid: (*uid).to_string(),
            id: (*id).to_string(),
        }),
        [uid, "community", ..] if is_word(uid) => Some(Mode::Community {
            uid: (*uid).to_string(),
        }),
        _ => None,
    }
}

fn build_community_api_url(uid: &str, offset: u64) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("limit", &PAGE_LIMIT.to_string());
    ser.append_pair("offset", &offset.to_string());
    ser.append_pair("pagingType", "PAGE");
    format!("{API_ROOT}/{uid}/comments/?{}", ser.finish())
}

fn json_str(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn format_yyyymmddhhmmss(raw: &str) -> String {
    if raw.len() == 14 && raw.chars().all(|c| c.is_ascii_digit()) {
        format!(
            "{}-{}-{}T{}:{}:{}",
            &raw[0..4],
            &raw[4..6],
            &raw[6..8],
            &raw[8..10],
            &raw[10..12],
            &raw[12..14]
        )
    } else {
        raw.to_string()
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
    let ext = extension_from_url(url).unwrap_or_else(|| "jpg".to_string());
    (decoded, ext)
}

fn extract_comment_items(entry: &Value) -> Vec<MediaItem> {
    let Some(comment) = entry.get("comment") else {
        return Vec::new();
    };
    let Some(files) = comment.get("attaches").and_then(Value::as_array) else {
        return Vec::new();
    };

    let id = json_str(comment.get("commentId"));
    let uid = json_str(comment.get("objectId"));
    let user_nickname = entry
        .pointer("/user/userNickname")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date = format_yyyymmddhhmmss(&json_str(comment.get("createdDate")));
    let content = json_str(comment.get("contents"));
    let referer = format!("https://chzzk.naver.com/{uid}/community/detail/{id}");
    let user_obj = entry
        .get("user")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"userNickname": user_nickname}));

    let mut merged_files: Vec<(String, String, String)> = Vec::new();
    for file in files {
        let mut obj = file.as_object().cloned().unwrap_or_default();
        if let Some(extra_raw) = obj
            .get("extraJson")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if let Ok(Value::Object(extra_map)) = serde_json::from_str::<Value>(extra_raw) {
                for (k, v) in extra_map {
                    obj.insert(k, v);
                }
            }
        }
        let attach_url = json_str(obj.get("attachValue"));
        if attach_url.is_empty() {
            continue;
        }
        let file_date = json_str(obj.get("createdDate"));
        let file_updated = json_str(obj.get("updatedDate"));
        merged_files.push((attach_url, file_date, file_updated));
    }

    let count = merged_files.len();
    merged_files
        .into_iter()
        .enumerate()
        .map(|(idx, (attach_url, file_date, file_updated))| {
            let num = idx + 1;
            let (mut stem, ext) = nameext_from_url(&attach_url);
            if stem.is_empty() {
                stem = format!("{uid}_{id}_{num}");
            }
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "naver-chzzk".into());
            fields.insert("uid".into(), uid.clone());
            fields.insert("id".into(), id.clone());
            fields.insert("user_nickname".into(), user_nickname.clone());
            fields.insert("user".into(), user_obj.to_string());
            fields.insert("date".into(), date.clone());
            fields.insert("content".into(), content.clone());
            fields.insert("file_date".into(), file_date);
            fields.insert("file_date_updated".into(), file_updated);
            fields.insert("num".into(), num.to_string());
            fields.insert("count".into(), count.to_string());
            fields.insert("filename".into(), stem);
            fields.insert("extension".into(), ext);

            MediaItem {
                url: attach_url,
                fields,
                referer: Some(referer.clone()),
            }
        })
        .collect()
}

fn parse_offset_config(ctx: &Ctx<'_>) -> u64 {
    match ctx.config.extractor_value("naver-chzzk", "offset") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

#[async_trait]
impl Extractor for NaverchzzkExtractor {
    fn name(&self) -> &'static str {
        "Naver Chzzk"
    }

    fn category(&self) -> &'static str {
        "naver-chzzk"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported Naver Chzzk URL: {url}"))?;
        let mut items = Vec::new();

        match mode {
            Mode::Comment { uid, id } => {
                let api_url = format!("{API_ROOT}/{uid}/comments/{id}");
                let resp = ctx.client.get_json(&api_url, &[]).await?;
                let content = resp
                    .get("content")
                    .ok_or_else(|| anyhow!("naver-chzzk {uid}/{id}: missing content"))?;
                let entry = serde_json::json!({
                    "comment": content.get("comment").cloned().unwrap_or(Value::Null),
                    "user": content.get("user").cloned().unwrap_or(Value::Null),
                });
                items.extend(extract_comment_items(&entry));
            }
            Mode::Community { uid } => {
                let mut offset = parse_offset_config(ctx);
                let mut seen_offsets = HashSet::new();
                while seen_offsets.insert(offset) {
                    let api_url = build_community_api_url(&uid, offset);
                    let resp = ctx.client.get_json(&api_url, &[]).await?;
                    let Some(comments) = resp.pointer("/content/comments") else {
                        break;
                    };
                    let data = comments
                        .get("data")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if data.is_empty() {
                        break;
                    }
                    for entry in &data {
                        items.extend(extract_comment_items(entry));
                    }
                    let has_next = match comments.pointer("/page/next") {
                        Some(Value::Bool(b)) => *b,
                        Some(Value::Null) | None => false,
                        Some(_) => true,
                    };
                    if !has_next {
                        break;
                    }
                    offset += PAGE_LIMIT;
                }
            }
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[userNickname]}"
    }

    fn filename_format(&self) -> &'static str {
        "{uid}_{id}_{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{uid}_{id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_naverchzzk_urls() {
        assert_eq!(
            parse_mode(&Url::parse("https://chzzk.naver.com/0123abcd/community/detail/999").unwrap()),
            Some(Mode::Comment {
                uid: "0123abcd".into(),
                id: "999".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://chzzk.naver.com/0123abcd/community").unwrap()),
            Some(Mode::Community {
                uid: "0123abcd".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://chzzk.naver.com/live/0123abcd").unwrap()).is_none());
    }

    #[test]
    fn extracts_comment_attachments() {
        let entry = json!({
            "user": {"userNickname": "StreamerOne"},
            "comment": {
                "commentId": 42,
                "objectId": "0123abcd",
                "createdDate": "20250102131415",
                "contents": "Hello stream",
                "attaches": [
                    {
                        "attachValue": "https://nng-phinf.pstatic.net/a/pic1.png",
                        "createdDate": "2025-01-02T13:14:15+09:00",
                        "updatedDate": "2025-01-02T13:15:00+09:00",
                        "extraJson": "{\"width\":1200}"
                    }
                ]
            }
        });
        let items = extract_comment_items(&entry);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://nng-phinf.pstatic.net/a/pic1.png");
        assert_eq!(items[0].fields["uid"], "0123abcd");
        assert_eq!(items[0].fields["id"], "42");
        assert_eq!(items[0].fields["user_nickname"], "StreamerOne");
        assert_eq!(items[0].fields["date"], "2025-01-02T13:14:15");
        assert_eq!(items[0].fields["extension"], "png");
    }
}
