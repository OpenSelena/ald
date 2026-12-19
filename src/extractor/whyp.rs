use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://whyp.it";
const API_ROOT: &str = "https://api.whyp.it";
const MAX_PAGES: u32 = 1000;

pub struct WhypExtractor;

enum Mode {
    Audio {
        id: String,
        query: Vec<(String, String)>,
    },
    User {
        id: String,
        query: Vec<(String, String)>,
    },
    Collection {
        id: String,
        query: Vec<(String, String)>,
    },
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("whyp.it") | Some("www.whyp.it")
    )
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !matches!(url.scheme(), "http" | "https") || !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let query: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    match segments.as_slice() {
        ["tracks", id, ..] if is_digits(id) => Some(Mode::Audio {
            id: (*id).to_string(),
            query,
        }),
        ["users", id, ..] if is_digits(id) => Some(Mode::User {
            id: (*id).to_string(),
            query,
        }),
        ["collections", id, ..] if is_digits(id) => Some(Mode::Collection {
            id: (*id).to_string(),
            query,
        }),
        _ => None,
    }
}

fn api_headers() -> [(&'static str, &'static str); 6] {
    [
        ("Accept", "application/json"),
        ("Origin", ROOT),
        ("Referer", "https://whyp.it/"),
        ("Sec-Fetch-Dest", "empty"),
        ("Sec-Fetch-Mode", "cors"),
        ("Sec-Fetch-Site", "same-site"),
    ]
}

fn build_api_url(
    base: &str,
    params: &[(String, String)],
    cursor: Option<&str>,
) -> Result<String> {
    let mut url = Url::parse(base)?;
    if !params.is_empty() || cursor.is_some() {
        let mut qp = url.query_pairs_mut();
        for (k, v) in params {
            if cursor.is_some() && k == "cursor" {
                continue;
            }
            qp.append_pair(k, v);
        }
        if let Some(c) = cursor {
            qp.append_pair("cursor", c);
        }
    }
    Ok(url.into())
}

fn json_id(value: Option<&Value>) -> String {
    value
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_i64().map(|n| n.to_string()))
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default()
}

fn stem_from_url(raw_url: &str) -> String {
    let Ok(parsed) = Url::parse(raw_url) else {
        return String::new();
    };
    let Some(seg) = parsed.path_segments().and_then(|mut s| s.next_back()) else {
        return String::new();
    };
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, _)) => stem.to_string(),
        None => decoded.into_owned(),
    }
}

fn track_to_item(
    track: &Value,
    collection_meta: Option<(&str, &str)>,
) -> Option<MediaItem> {
    let (media_url, original) = match track
        .get("lossless_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(url) => (url.to_string(), true),
        None => (
            track
                .get("lossy_url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?
                .to_string(),
            false,
        ),
    };

    let id = json_id(track.get("id"));
    let title = track
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let date = track
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user_id = json_id(track.pointer("/user/id"));
    let username = track
        .pointer("/user/username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user_dir = if !username.is_empty() && !user_id.is_empty() {
        format!("{username} ({user_id})")
    } else if !username.is_empty() {
        username.clone()
    } else {
        user_id.clone()
    };

    let url_stem = stem_from_url(&media_url);
    let extension = extension_from_url(&media_url).unwrap_or_else(|| "mp3".to_string());
    let filename = if !id.is_empty() && !title.is_empty() {
        format!("{id} {title}")
    } else if !id.is_empty() {
        id.clone()
    } else if !url_stem.is_empty() {
        url_stem
    } else {
        "track".to_string()
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "whyp".into());
    if !id.is_empty() {
        fields.insert("id".into(), id);
    }
    fields.insert("title".into(), title);
    fields.insert("original".into(), original.to_string());
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    if !user_id.is_empty() {
        fields.insert("user_id".into(), user_id.clone());
    }
    if !username.is_empty() {
        fields.insert("username".into(), username.clone());
    }
    if !username.is_empty() || !user_id.is_empty() {
        fields.insert(
            "user".into(),
            serde_json::json!({"id": user_id, "username": username}).to_string(),
        );
    }
    fields.insert("user_dir".into(), user_dir);
    if let Some((cid, ctitle)) = collection_meta {
        fields.insert("collection_id".into(), cid.to_string());
        if !ctitle.is_empty() {
            fields.insert("collection_title".into(), ctitle.to_string());
        }
    }
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), extension);

    Some(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}/")),
    })
}

fn next_cursor_value(resp: &Value) -> Option<String> {
    let val = resp.get("next_cursor")?;
    match val {
        Value::Null => None,
        Value::String(s) if !s.is_empty() && s != "0" => Some(s.clone()),
        Value::Number(n) => {
            let s = n.to_string();
            (s != "0").then_some(s)
        }
        _ => None,
    }
}

#[async_trait]
impl Extractor for WhypExtractor {
    fn name(&self) -> &'static str {
        "Whyp"
    }

    fn category(&self) -> &'static str {
        "whyp"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[username]} ({user[id]})"
    }

    fn filename_format(&self) -> &'static str {
        "{id} {title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported whyp URL: {url}"))?;
        let headers = api_headers();
        let mut items = Vec::new();

        match mode {
            Mode::Audio { id, query } => {
                let api_url = build_api_url(&format!("{API_ROOT}/api/tracks/{id}"), &query, None)?;
                let resp = ctx.client.get_json(&api_url, &headers).await?;
                let track = resp
                    .get("track")
                    .ok_or_else(|| anyhow!("whyp track {id}: missing track payload"))?;
                if let Some(item) = track_to_item(track, None) {
                    items.push(item);
                }
            }
            Mode::User { id, query } => {
                let base = format!("{API_ROOT}/api/users/{id}/tracks");
                let mut cursor: Option<String> = None;
                let mut seen_cursors = HashSet::new();
                let mut seen_tracks = HashSet::new();

                for _ in 0..MAX_PAGES {
                    let api_url = build_api_url(&base, &query, cursor.as_deref())?;
                    let resp = ctx.client.get_json(&api_url, &headers).await?;
                    let Some(tracks) = resp.get("tracks").and_then(Value::as_array) else {
                        break;
                    };
                    if tracks.is_empty() {
                        break;
                    }
                    for track in tracks {
                        if let Some(item) = track_to_item(track, None) {
                            let key = item
                                .fields
                                .get("id")
                                .cloned()
                                .unwrap_or_else(|| item.url.clone());
                            if seen_tracks.insert(key) {
                                items.push(item);
                            }
                        }
                    }
                    let Some(next) = next_cursor_value(&resp) else {
                        break;
                    };
                    if !seen_cursors.insert(next.clone()) {
                        break;
                    }
                    cursor = Some(next);
                }
            }
            Mode::Collection { id, query } => {
                let col_url =
                    build_api_url(&format!("{API_ROOT}/api/collections/{id}"), &query, None)?;
                let col_resp = ctx.client.get_json(&col_url, &headers).await?;
                let collection = col_resp
                    .get("collection")
                    .ok_or_else(|| anyhow!("whyp collection {id}: missing collection payload"))?;
                let token = collection
                    .get("token")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("whyp collection {id}: missing token"))?
                    .to_string();
                let col_title = collection
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();

                let tracks_url = build_api_url(
                    &format!("{API_ROOT}/api/collections/{id}/tracks"),
                    &[("token".to_string(), token)],
                    None,
                )?;
                let tracks_resp = ctx.client.get_json(&tracks_url, &headers).await?;
                if let Some(tracks) = tracks_resp.get("tracks").and_then(Value::as_array) {
                    for track in tracks {
                        if let Some(item) = track_to_item(track, Some((&id, &col_title))) {
                            items.push(item);
                        }
                    }
                }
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
        assert!(matches!(
            parse_mode(&Url::parse("https://whyp.it/tracks/12345/my-song").unwrap()),
            Some(Mode::Audio { id, .. }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.whyp.it/users/123/artist").unwrap()),
            Some(Mode::User { id, .. }) if id == "123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://whyp.it/collections/99/mix?token=abc").unwrap()),
            Some(Mode::Collection { id, query }) if id == "99" && query == vec![("token".into(), "abc".into())]
        ));
        assert!(parse_mode(&Url::parse("https://whyp.it/about").unwrap()).is_none());
    }

    #[test]
    fn parses_track_and_cursor() {
        let lossless = json!({
            "id": 12345,
            "title": "Demo Track",
            "created_at": "2025-03-01T10:00:00Z",
            "lossless_url": "https://cdn.whyp.it/12345.flac",
            "lossy_url": "https://cdn.whyp.it/12345.mp3",
            "user": { "id": 77, "username": "alice" }
        });
        let item = track_to_item(&lossless, None).unwrap();
        assert_eq!(item.url, "https://cdn.whyp.it/12345.flac");
        assert_eq!(item.fields["original"], "true");
        assert_eq!(item.fields["extension"], "flac");
        assert_eq!(item.fields["filename"], "12345 Demo Track");
        assert_eq!(item.fields["user_dir"], "alice (77)");

        let lossy = json!({
            "id": 12346,
            "title": "Compressed",
            "lossy_url": "https://cdn.whyp.it/12346.mp3",
            "user": { "id": 77, "username": "alice" }
        });
        let item2 = track_to_item(&lossy, None).unwrap();
        assert_eq!(item2.url, "https://cdn.whyp.it/12346.mp3");
        assert_eq!(item2.fields["original"], "false");

        assert_eq!(
            next_cursor_value(&json!({ "next_cursor": "cur_2" })).as_deref(),
            Some("cur_2")
        );
        assert!(next_cursor_value(&json!({ "next_cursor": null })).is_none());
    }
}
