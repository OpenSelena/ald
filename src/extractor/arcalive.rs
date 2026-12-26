use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, queue_cap, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://arca.live";
const ARCA_UA: &str = "net.umanle.arca.android.playstore/0.9.75";

#[derive(Debug, Clone)]
enum Mode {
    Post { id: String },
    Board { board: String, params: Vec<(String, String)> },
    User { user: String, params: Vec<(String, String)> },
}

pub struct ArcaliveExtractor;

fn parse_query_vec(url: &Url) -> Vec<(String, String)> {
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "arca.live" && host != "www.arca.live" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["b", board, id]
            if !board.is_empty() && !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Post {
                id: (*id).to_string(),
            })
        }
        ["b", board] if !board.is_empty() => Some(Mode::Board {
            board: (*board).to_string(),
            params: parse_query_vec(url),
        }),
        ["u", user_seg] if user_seg.starts_with('@') && user_seg.len() > 1 => Some(Mode::User {
            user: percent_decode_str(&user_seg[1..]).decode_utf8_lossy().into_owned(),
            params: parse_query_vec(url),
        }),
        _ => None,
    }
}

fn device_token() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    format!("{now:032x}{:032x}", now.wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

fn media_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<(?:img|vide(o)) ([^>]+)").unwrap())
}

fn normalize_media_url(raw_src: &str, orig_ext: &str, prefer_gif: bool, is_video: bool) -> String {
    let unescaped = unescape_html(raw_src);
    let (src, query) = unescaped.split_once('?').unwrap_or((&unescaped, ""));
    let mut base = if src.starts_with("//") {
        format!("https:{}", src.replacen("//ac-p.namu", "//ac-o.namu", 1))
    } else if src.starts_with('/') {
        format!("{ROOT}{src}")
    } else {
        src.to_string()
    };

    if !orig_ext.is_empty() {
        if let Some((path, ext)) = base.rsplit_once('.') {
            if ext != orig_ext {
                base = format!("{path}.{orig_ext}");
            }
        }
    } else if is_video && prefer_gif {
        if let Some((path, _)) = base.rsplit_once('.') {
            base = format!("{path}.gif");
        }
    }

    if query.is_empty() {
        format!("{base}?type=orig")
    } else {
        format!("{base}?type=orig&{query}")
    }
}

fn parse_post_items(post: &Value, emoticons: bool, prefer_gif: bool) -> Vec<MediaItem> {
    let id = post
        .get("id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();
    let board_slug = post
        .get("boardSlug")
        .and_then(Value::as_str)
        .unwrap_or("breaking");
    let title = post.get("title").and_then(Value::as_str).unwrap_or("");
    let content = post.get("content").and_then(Value::as_str).unwrap_or("");
    let post_url = format!("{ROOT}/b/{board_slug}/{id}?p=1");

    let mut items = Vec::new();
    for caps in media_tag_re().captures_iter(content) {
        let is_video = caps.get(1).is_some();
        let attrs = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        if !emoticons && attrs.contains(r#"class="arca-emoticon""#) {
            continue;
        }
        let raw_src = {
            let orig_attr = between(attrs, r#"data-originalurl=""#, "\"");
            if !orig_attr.is_empty() {
                orig_attr
            } else {
                between(attrs, r#"src=""#, "\"")
            }
        };
        if raw_src.is_empty() {
            continue;
        }
        let orig_ext = between(attrs, r#"data-orig=""#, "\"");
        let media_url = normalize_media_url(raw_src, orig_ext, prefer_gif, is_video);

        let num = items.len() + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "arcalive".into());
        fields.insert("boardSlug".into(), board_slug.to_string());
        fields.insert("id".into(), id.clone());
        if !title.is_empty() {
            fields.insert("title".into(), title.to_string());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{id}_{num}"));
        if let Some(ext) = extension_from_url(&media_url) {
            fields.insert("extension".into(), ext);
        }
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(post_url.clone()),
        });
    }
    items
}

fn encode_query(params: &[(String, String)]) -> String {
    let mut ser = Serializer::new(String::new());
    for (k, v) in params {
        ser.append_pair(k, v);
    }
    ser.finish()
}

async fn collect_listing(
    ctx: &Ctx<'_>,
    endpoint: &str,
    mut params: Vec<(String, String)>,
    board_hint: Option<&str>,
    headers: &[(&str, &str)],
) -> Result<Vec<String>> {
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..100 {
        let qs = encode_query(&params);
        let url = if qs.is_empty() {
            format!("{ROOT}/api/app{endpoint}")
        } else {
            format!("{ROOT}/api/app{endpoint}?{qs}")
        };
        let data = ctx.client.get_json(&url, headers).await?;
        let Some(articles) = data.get("articles").and_then(Value::as_array) else {
            break;
        };
        if articles.is_empty() {
            break;
        }
        if queue_cap(ctx).is_some_and(|cap| queue.len() >= cap) {
            break;
        }
        for article in articles {
            let aid = article
                .get("id")
                .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
                .unwrap_or_default();
            if aid.is_empty() {
                continue;
            }
            let board = board_hint
                .or_else(|| article.get("boardSlug").and_then(Value::as_str))
                .unwrap_or("breaking");
            let post_url = format!("{ROOT}/b/{board}/{aid}");
            if seen.insert(post_url.clone()) {
                queue.push(post_url);
            }
        }
        let Some(next_obj) = data.get("next").and_then(Value::as_object) else {
            break;
        };
        if next_obj.is_empty() {
            break;
        }
        for (k, v) in next_obj {
            let val = v
                .as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
                .unwrap_or_default();
            if let Some(entry) = params.iter_mut().find(|(pk, _)| pk == k) {
                entry.1 = val;
            } else {
                params.push((k.clone(), val));
            }
        }
    }
    Ok(queue)
}

#[async_trait]
impl Extractor for ArcaliveExtractor {
    fn name(&self) -> &'static str {
        "Arca.live"
    }

    fn category(&self) -> &'static str {
        "arcalive"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}/{boardSlug}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{num}{title:? //[b:230]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Arca.live URL"))?;
        let token = device_token();
        let headers = [("User-Agent", ARCA_UA), ("X-Device-Token", token.as_str())];

        let emoticons = ctx
            .config
            .extractor_value("arcalive", "emoticons")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let gifs = ctx
            .config
            .extractor_value("arcalive", "gifs")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        match mode {
            Mode::Post { id } => {
                let post = ctx
                    .client
                    .get_json(&format!("{ROOT}/api/app/view/article/breaking/{id}"), &headers)
                    .await?;
                Ok(Extraction {
                    items: parse_post_items(&post, emoticons, gifs),
                    queue: Vec::new(),
                })
            }
            Mode::Board { board, params } => {
                let queue = collect_listing(
                    ctx,
                    &format!("/list/channel/{board}"),
                    params,
                    Some(&board),
                    &headers,
                )
                .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::User { user, mut params } => {
                params.push(("target".into(), "nickname".into()));
                params.push(("keyword".into(), user));
                let queue =
                    collect_listing(ctx, "/list/channel/breaking", params, None, &headers).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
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
    fn route_matching() {
        for raw in [
            "https://arca.live/b/breaking/123456789",
            "https://arca.live/b/breaking?p=2",
            "https://arca.live/u/@alice",
        ] {
            assert!(ArcaliveExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_post_media_and_gif_upgrade() {
        let post = json!({
            "id": 999,
            "boardSlug": "art",
            "title": "Sample",
            "content": r#"<img src="//ac-p.namu.la/i/1.jpg?w=500" data-orig="png"><video src="//ac-o.namu.la/v/2.mp4">"#
        });
        let items = parse_post_items(&post, false, true);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://ac-o.namu.la/i/1.png?type=orig&w=500");
        assert_eq!(items[1].url, "https://ac-o.namu.la/v/2.gif?type=orig");
    }
}
