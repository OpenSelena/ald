use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const DEFAULT_API_KEY: &str = "25HYZenXTICjzBZXzFSg98uJtcQVrDs2";
const API_ROOT: &str = "https://wallhaven.cc/api";
const SITE_ROOT: &str = "https://wallhaven.cc";

enum Mode {
    Image { id: String },
    Search { params: Vec<(String, String)> },
    Collection { user: String, id: String },
    Collections { user: String },
    Uploads { user: String },
}

pub struct WallhavenExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match host.as_str() {
        "whvn.cc" => segments.first().map(|id| Mode::Image {
            id: (*id).to_string(),
        }),
        "w.wallhaven.cc" => {
            let last = segments.last()?;
            let stem = last.split('.').next()?;
            stem.strip_prefix("wallhaven-").map(|id| Mode::Image {
                id: id.to_string(),
            })
        }
        "wallhaven.cc" | "www.wallhaven.cc" => match segments.as_slice() {
            ["w", id] => Some(Mode::Image {
                id: (*id).to_string(),
            }),
            ["search"] => Some(Mode::Search {
                params: url
                    .query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect(),
            }),
            ["user", user] | ["user", user, "uploads"] => Some(Mode::Uploads {
                user: (*user).to_string(),
            }),
            ["user", user, "favorites"] => Some(Mode::Collections {
                user: (*user).to_string(),
            }),
            ["user", user, "favorites", id] => Some(Mode::Collection {
                user: (*user).to_string(),
                id: (*id).to_string(),
            }),
            _ => None,
        },
        _ => None,
    }
}

fn wp_to_item(wp: &Value, user_hint: &str) -> Option<MediaItem> {
    let id = wp.get("id").and_then(Value::as_str)?.to_string();
    let img_url = wp.get("path").and_then(Value::as_str)?.to_string();
    let res = wp
        .get("resolution")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let width = wp
        .get("dimension_x")
        .and_then(Value::as_u64)
        .map(|n| n.to_string())
        .unwrap_or_default();
    let height = wp
        .get("dimension_y")
        .and_then(Value::as_u64)
        .map(|n| n.to_string())
        .unwrap_or_default();
    let wh_cat = wp
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "wallhaven".into());
    fields.insert("id".into(), id.clone());
    fields.insert("resolution".into(), res.clone());
    fields.insert("width".into(), width);
    fields.insert("height".into(), height);
    fields.insert("wh_category".into(), wh_cat);
    fields.insert("user".into(), user_hint.to_string());
    fields.insert("filename".into(), format!("wallhaven_{id}_{res}"));
    fields.insert(
        "extension".into(),
        extension_from_url(&img_url).unwrap_or_else(|| "jpg".into()),
    );
    Some(MediaItem {
        url: img_url,
        fields,
        referer: Some(format!("{SITE_ROOT}/w/{id}")),
    })
}

async fn paginate_wallpapers(
    ctx: &Ctx<'_>,
    endpoint: &str,
    api_key: &str,
    base_params: &[(String, String)],
    user_hint: &str,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    for page in 1..=200u64 {
        let mut url = Url::parse(&format!("{API_ROOT}{endpoint}"))?;
        {
            let mut qp = url.query_pairs_mut();
            for (k, v) in base_params {
                if k != "page" {
                    qp.append_pair(k, v);
                }
            }
            qp.append_pair("page", &page.to_string());
        }
        let resp = ctx
            .client
            .get_json(url.as_str(), &[("X-API-Key", api_key)])
            .await?;
        if let Some(arr) = resp.get("data").and_then(Value::as_array) {
            let mut closed = false;
            for wp in arr {
                if let Some(item) = wp_to_item(wp, user_hint) {
                    if let Some(sender) = tx {
                        if sender.send(item).is_err() {
                            closed = true;
                            break;
                        }
                    } else {
                        items.push(item);
                    }
                }
            }
            if closed {
                break;
            }
        }
        let cur = resp
            .pointer("/meta/current_page")
            .and_then(Value::as_u64)
            .unwrap_or(page);
        let last = resp
            .pointer("/meta/last_page")
            .and_then(Value::as_u64)
            .unwrap_or(cur);
        if cur >= last {
            break;
        }
    }
    Ok(items)
}

async fn extract_wallhaven_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported wallhaven URL"))?;
    let api_key = ctx
        .config
        .extractor_value("wallhaven", "api-key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_API_KEY);

    match mode {
        Mode::Image { id } => {
            let resp = ctx
                .client
                .get_json(&format!("{API_ROOT}/v1/w/{id}"), &[("X-API-Key", api_key)])
                .await?;
            let wp = resp
                .get("data")
                .ok_or_else(|| anyhow!("wallhaven {id}: missing data"))?;
            let item = wp_to_item(wp, "")
                .ok_or_else(|| anyhow!("wallhaven {id}: missing image path"))?;
            if let Some(sender) = tx {
                let _ = sender.send(item);
                return Ok(Extraction::default());
            }
            Ok(Extraction {
                items: vec![item],
                queue: Vec::new(),
            })
        }
        Mode::Search { params } => {
            let items = paginate_wallpapers(ctx, "/v1/search", api_key, &params, "", tx).await?;
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Uploads { user } => {
            let params = vec![("q".into(), format!("@{user}"))];
            let items = paginate_wallpapers(ctx, "/v1/search", api_key, &params, &user, tx).await?;
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Collection { user, id } => {
            let items = paginate_wallpapers(
                ctx,
                &format!("/v1/collections/{user}/{id}"),
                api_key,
                &[],
                &user,
                tx,
            )
            .await?;
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Collections { user } => {
            let resp = ctx
                .client
                .get_json(
                    &format!("{API_ROOT}/v1/collections/{user}"),
                    &[("X-API-Key", api_key)],
                )
                .await?;
            let mut queue = Vec::new();
            if let Some(arr) = resp.get("data").and_then(Value::as_array) {
                for c in arr {
                    if let Some(id) = c.get("id").and_then(Value::as_u64) {
                        queue.push(format!("{SITE_ROOT}/user/{user}/favorites/{id}"));
                    }
                }
            }
            Ok(Extraction {
                items: Vec::new(),
                queue,
            })
        }
    }
}

#[async_trait]
impl Extractor for WallhavenExtractor {
    fn name(&self) -> &'static str {
        "Wallhaven"
    }

    fn category(&self) -> &'static str {
        "wallhaven"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_wallhaven_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_wallhaven_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{resolution}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_wallhaven_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://wallhaven.cc/w/9mjoy1").unwrap()),
            Some(Mode::Image { id }) if id == "9mjoy1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://whvn.cc/9mjoy1").unwrap()),
            Some(Mode::Image { id }) if id == "9mjoy1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://w.wallhaven.cc/full/9m/wallhaven-9mjoy1.jpg").unwrap()),
            Some(Mode::Image { id }) if id == "9mjoy1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://wallhaven.cc/user/alice/favorites/123").unwrap()),
            Some(Mode::Collection { user, id }) if user == "alice" && id == "123"
        ));
    }

    #[test]
    fn converts_api_wallpaper() {
        let wp = json!({
            "id": "9mjoy1",
            "path": "https://w.wallhaven.cc/full/9m/wallhaven-9mjoy1.png",
            "resolution": "1920x1080",
            "dimension_x": 1920,
            "dimension_y": 1080,
            "category": "anime"
        });
        let item = wp_to_item(&wp, "alice").unwrap();
        assert_eq!(item.url, "https://w.wallhaven.cc/full/9m/wallhaven-9mjoy1.png");
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("png"));
    }
}
