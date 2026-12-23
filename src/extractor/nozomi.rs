use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use tokio::sync::mpsc;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://nozomi.la";
const CDN_DOMAIN: &str = "gold-usergeneratedcontent.net";
const N_HOST: &str = "https://n.nozomi.la";

enum Mode {
    Post { id: String },
    Index { path: String, pnum: u64 },
    Tag { tags: String, pnum: u64 },
    Search { raw_query: String },
}

pub struct NozomiExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("nozomi.la") | Some("www.nozomi.la")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if path == "/" || path.is_empty() {
        return Some(Mode::Index {
            path: "/index.nozomi".to_string(),
            pnum: 1,
        });
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["post", raw_id] => {
            let id = raw_id.strip_suffix(".html").unwrap_or(raw_id);
            (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then(|| Mode::Post {
                id: id.to_string(),
            })
        }
        ["tag", rest] => {
            let stem = rest.strip_suffix(".html").unwrap_or(rest);
            let (tags_enc, p_str) = stem.rsplit_once('-')?;
            let pnum = p_str.parse::<u64>().ok()?.max(1);
            let tags = percent_decode_str(tags_enc).decode_utf8_lossy().into_owned();
            Some(Mode::Tag { tags, pnum })
        }
        ["search.html"] => url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.into_owned())
            .filter(|q| !q.is_empty())
            .map(|raw_query| Mode::Search { raw_query }),
        [seg] => {
            let stem = seg.strip_suffix(".html")?;
            if let Some((kind, p_str)) = stem.rsplit_once('-') {
                if matches!(kind, "index" | "index-Popular") {
                    let pnum = p_str.parse::<u64>().ok()?.max(1);
                    return Some(Mode::Index {
                        path: format!("/{kind}.nozomi"),
                        pnum,
                    });
                }
            }
            None
        }
        _ => None,
    }
}

fn sharded_path(id: &str) -> Option<(&str, &str)> {
    if !id.is_ascii() || id.len() < 3 {
        return None;
    }
    let n = id.len();
    Some((&id[n - 1..], &id[n - 3..n - 1]))
}

fn decode_nozomi(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_be_bytes)
        .collect()
}

fn extract_tag_list(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t.get("tagname_display").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn post_json_to_items(post_id: &str, post: &Value) -> Vec<MediaItem> {
    let Some(images) = post.get("imageurls").and_then(Value::as_array) else {
        return Vec::new();
    };
    let tags = extract_tag_list(post.get("general")).join(" ");
    let artists = extract_tag_list(post.get("artist")).join(" ");
    let date = post
        .get("date")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let count = images.len();
    let mut items = Vec::with_capacity(count);
    for (idx, image) in images.iter().enumerate() {
        let Some(did) = image.get("dataid").and_then(Value::as_str) else {
            continue;
        };
        let Some((last, mid)) = sharded_path(did) else {
            continue;
        };
        let is_video = image
            .get("is_video")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let raw_ext = image
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("jpg");
        let (subdomain, ext) = if is_video {
            ("v", raw_ext)
        } else if raw_ext == "gif" {
            ("g", "gif")
        } else {
            ("w", "webp")
        };

        let url = format!("https://{subdomain}.{CDN_DOMAIN}/{last}/{mid}/{did}.{ext}");
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "nozomi".into());
        fields.insert("id".into(), post_id.to_string());
        fields.insert("postid".into(), post_id.to_string());
        fields.insert("post_id".into(), post_id.to_string());
        fields.insert("dataid".into(), did.to_string());
        fields.insert("tags".into(), tags.clone());
        fields.insert("artist".into(), artists.clone());
        fields.insert("date".into(), date.clone());
        fields.insert("num".into(), (idx + 1).to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), did.to_string());
        fields.insert("extension".into(), ext.to_string());
        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/")),
        });
    }
    items
}

async fn fetch_nozomi_range(ctx: &Ctx<'_>, url: &str, pnum: u64) -> Result<Vec<u32>> {
    let mut offset = pnum.saturating_sub(1).saturating_mul(256);
    let mut ids = Vec::new();
    for _ in 0..4 {
        let range = format!("bytes={offset}-{}", offset.saturating_add(255));
        let bytes = ctx
            .client
            .get_bytes(
                url,
                &[
                    ("Range", &range),
                    ("Origin", ROOT),
                    ("Accept-Encoding", "identity"),
                ],
            )
            .await?;
        let chunk = decode_nozomi(&bytes[..bytes.len().min(256)]);
        if chunk.is_empty() {
            break;
        }
        ids.extend(chunk);
        if bytes.len() < 256 {
            break;
        }
        offset = offset.saturating_add(256);
    }
    Ok(ids)
}

async fn stream_posts(
    ctx: &Ctx<'_>,
    listing_url: &str,
    pnum: u64,
    tx: &mpsc::UnboundedSender<MediaItem>,
) -> Result<()> {
    for id in fetch_nozomi_range(ctx, listing_url, pnum).await? {
        let id = id.to_string();
        let (last, mid) =
            sharded_path(&id).ok_or_else(|| anyhow!("nozomi post {id}: invalid id"))?;
        let json_url = format!("https://j.{CDN_DOMAIN}/post/{last}/{mid}/{id}.json");
        let post = ctx
            .client
            .get_json(&json_url, &[("Origin", ROOT)])
            .await?;
        for item in post_json_to_items(&id, &post) {
            if tx.send(item).is_err() {
                return Ok(());
            }
        }
    }
    Ok(())
}

#[async_trait]
impl Extractor for NozomiExtractor {
    fn name(&self) -> &'static str {
        "Nozomi"
    }

    fn category(&self) -> &'static str {
        "nozomi"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported nozomi URL"))?;
        match mode {
            Mode::Index { path, pnum } => {
                stream_posts(ctx, &format!("{N_HOST}{path}"), pnum, &tx).await?;
                Ok(Vec::new())
            }
            Mode::Tag { tags, pnum } => {
                let enc = utf8_percent_encode(&tags, NON_ALPHANUMERIC).to_string();
                stream_posts(ctx, &format!("{N_HOST}/nozomi/{enc}.nozomi"), pnum, &tx).await?;
                Ok(Vec::new())
            }
            _ => {
                let out = self.extract(ctx, url).await?;
                for item in out.items {
                    if tx.send(item).is_err() {
                        break;
                    }
                }
                Ok(out.queue)
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{postid} {dataid}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{dataid}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported nozomi URL"))?;
        match mode {
            Mode::Post { id } => {
                let (last, mid) =
                    sharded_path(&id).ok_or_else(|| anyhow!("nozomi post {id}: invalid id"))?;
                let json_url = format!("https://j.{CDN_DOMAIN}/post/{last}/{mid}/{id}.json");
                let post = ctx
                    .client
                    .get_json(&json_url, &[("Origin", ROOT)])
                    .await?;
                Ok(Extraction {
                    items: post_json_to_items(&id, &post),
                    queue: Vec::new(),
                })
            }
            Mode::Index { path, pnum } => {
                let ids = fetch_nozomi_range(ctx, &format!("{N_HOST}{path}"), pnum).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: ids.into_iter().map(|id| format!("{ROOT}/post/{id}.html")).collect(),
                })
            }
            Mode::Tag { tags, pnum } => {
                let enc = utf8_percent_encode(&tags, NON_ALPHANUMERIC).to_string();
                let ids =
                    fetch_nozomi_range(ctx, &format!("{N_HOST}/nozomi/{enc}.nozomi"), pnum).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: ids.into_iter().map(|id| format!("{ROOT}/post/{id}.html")).collect(),
                })
            }
            Mode::Search { raw_query } => {
                let mut result: Option<HashSet<u32>> = None;
                let mut positive = Vec::new();
                let mut negative = Vec::new();
                for token in raw_query.split_whitespace() {
                    if let Some(neg) = token.strip_prefix('-') {
                        if !neg.is_empty() {
                            negative.push(neg.replace('/', ""));
                        }
                    } else {
                        positive.push(token.replace('/', ""));
                    }
                }
                for tag in positive {
                    let enc = utf8_percent_encode(&tag, NON_ALPHANUMERIC).to_string();
                    let url = format!("https://j.{CDN_DOMAIN}/nozomi/{enc}.nozomi");
                    let set: HashSet<u32> = decode_nozomi(
                        &ctx.client.get_bytes(&url, &[("Origin", ROOT)]).await?,
                    )
                    .into_iter()
                    .collect();
                    result = Some(match result {
                        Some(cur) => cur.intersection(&set).copied().collect(),
                        None => set,
                    });
                }
                let mut set = match result {
                    Some(s) => s,
                    None => decode_nozomi(
                        &ctx.client
                            .get_bytes(&format!("https://j.{CDN_DOMAIN}/index.nozomi"), &[("Origin", ROOT)])
                            .await?,
                    )
                    .into_iter()
                    .collect(),
                };
                for tag in negative {
                    let enc = utf8_percent_encode(&tag, NON_ALPHANUMERIC).to_string();
                    let url = format!("https://j.{CDN_DOMAIN}/nozomi/{enc}.nozomi");
                    if let Ok(bytes) = ctx.client.get_bytes(&url, &[("Origin", ROOT)]).await {
                        for id in decode_nozomi(&bytes) {
                            set.remove(&id);
                        }
                    }
                }
                let mut sorted: Vec<u32> = set.into_iter().collect();
                sorted.sort_unstable_by(|a, b| b.cmp(a));
                sorted.truncate(256);
                Ok(Extraction {
                    items: Vec::new(),
                    queue: sorted
                        .into_iter()
                        .map(|id| format!("{ROOT}/post/{id}.html"))
                        .collect(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_decode_and_post_json() {
        for raw in [
            "https://nozomi.la/post/123456.html",
            "https://nozomi.la/index-1.html",
            "https://nozomi.la/tag/knight-1.html",
            "https://nozomi.la/search.html?q=knight+-armor",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let bytes = [0x00, 0x01, 0xE2, 0x40, 0x00, 0x00, 0x00, 0x07];
        assert_eq!(decode_nozomi(&bytes), vec![123456, 7]);

        let post = json!({
            "date": "2024-01-02 03:04",
            "general": [{ "tagname_display": "sword" }],
            "imageurls": [{
                "dataid": "abcdef123",
                "type": "png",
                "is_video": false
            }]
        });
        let items = post_json_to_items("123456", &post);
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].url,
            "https://w.gold-usergeneratedcontent.net/3/12/abcdef123.webp"
        );
        assert_eq!(items[0].fields["tags"], "sword");
    }
}
