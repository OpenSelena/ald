use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://kabe-uchiroom.com";

pub struct KabeuchiExtractor;

fn parse_user_id(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "kabe-uchiroom.com" && host != "www.kabe-uchiroom.com" {
        return None;
    }
    let path = url.path().trim_matches('/');
    if path != "mypage" {
        return None;
    }
    url.query_pairs()
        .find(|(k, _)| k == "id")
        .map(|(_, v)| v.into_owned())
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
}

fn post_to_items(post: &Value, uid: &str) -> Vec<MediaItem> {
    if post
        .get("is_ad")
        .is_some_and(|v| v.as_bool() == Some(true) || v.as_u64() == Some(1) || v.as_str() == Some("1"))
    {
        return Vec::new();
    }
    if post
        .get("image1")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Vec::new();
    }

    let Some(uid_last) = uid.chars().last() else {
        return Vec::new();
    };
    let base = format!("{ROOT}/accounts/upfile/{uid_last}/{uid}/");

    let post_id = post
        .get("id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();
    let title = post.get("title").and_then(Value::as_str).unwrap_or("");
    let twitter_id = post.get("twitter_id").and_then(Value::as_str).unwrap_or("");
    let twitter_user_id = post
        .get("twitter_user_id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();

    let mut items = Vec::new();
    for (idx, key) in ["image1", "image2", "image3", "image4", "image5", "image6"]
        .into_iter()
        .enumerate()
    {
        let Some(name) = post.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            break;
        };
        let num = idx + 1;
        let url = format!("{base}{name}");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "kabeuchi".into());
        fields.insert("id".into(), post_id.clone());
        fields.insert("num".into(), num.to_string());
        if !title.is_empty() {
            fields.insert("title".into(), title.to_string());
        }
        if !twitter_id.is_empty() {
            fields.insert("twitter_id".into(), twitter_id.to_string());
        }
        if !twitter_user_id.is_empty() {
            fields.insert("twitter_user_id".into(), twitter_user_id.clone());
        }
        fields.insert("filename".into(), format!("{post_id}_{num:02}"));
        if let Some(ext) = extension_from_url(&url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/mypage/?id={uid}")),
        });
    }

    items
}

#[async_trait]
impl Extractor for KabeuchiExtractor {
    fn name(&self) -> &'static str {
        "Kabeuchi"
    }

    fn category(&self) -> &'static str {
        "kabeuchi"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_user_id(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}/{twitter_user_id} {twitter_id}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{num:>02}{title:?_//}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let uid = parse_user_id(&url).ok_or_else(|| anyhow!("unsupported Kabeuchi URL"))?;
        let page_url = format!("{ROOT}/mypage/?id={uid}");
        let (html, final_url) = ctx.client.get_text_final(&page_url, &[]).await?;
        if final_url.path() == "/" {
            bail!("kabeuchi user {uid} not found");
        }
        let target_id = between(&html, r#"user_friend_id = ""#, "\"");
        if target_id.is_empty() {
            bail!("kabeuchi target user_friend_id not found for {uid}");
        }

        let mut items = Vec::new();
        let mut latest_post = String::new();
        for page_num in 0..200u32 {
            let page_str = page_num.to_string();
            let bytes = ctx
                .client
                .post_form(
                    &format!("{ROOT}/get_posts.php"),
                    &[
                        ("user_id", "0"),
                        ("target_id", target_id),
                        ("type", "uploads"),
                        ("sort_type", "0"),
                        ("category_id", "all"),
                        ("latest_post", latest_post.as_str()),
                        ("page_num", page_str.as_str()),
                    ],
                    &[("Referer", page_url.as_str())],
                )
                .await?;
            let info: Value = serde_json::from_slice(&bytes)?;
            let Some(datas) = info.get("datas").and_then(Value::as_array) else {
                break;
            };
            if datas.is_empty() {
                break;
            }
            for post in datas {
                items.extend(post_to_items(post, &uid));
            }
            let last_id = datas
                .last()
                .and_then(|p| p.get("id"))
                .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
                .unwrap_or_default();
            let last_data = info
                .get("last_data")
                .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
                .unwrap_or_default();
            if last_id.is_empty() || last_id == last_data {
                break;
            }
            latest_post = last_id;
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
        assert!(KabeuchiExtractor.matches(&Url::parse("https://kabe-uchiroom.com/mypage/?id=12345").unwrap()));
        assert!(!KabeuchiExtractor.matches(&Url::parse("https://kabe-uchiroom.com/").unwrap()));
    }

    #[test]
    fn parses_post_images() {
        let post = json!({
            "id": 987,
            "title": "sketch",
            "twitter_id": "alice",
            "twitter_user_id": 12345,
            "image1": "a.jpg",
            "image2": "b.png",
            "image3": ""
        });
        let items = post_to_items(&post, "12345");
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://kabe-uchiroom.com/accounts/upfile/5/12345/a.jpg"
        );
        assert_eq!(items[1].fields.get("extension").map(String::as_str), Some("png"));
    }
}
