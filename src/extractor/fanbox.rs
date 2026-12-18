use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const API_ROOT: &str = "https://api.fanbox.cc";
const SITE_ROOT: &str = "https://www.fanbox.cc";

enum Mode {
    Post { id: String },
    Creator { creator: String },
    Tag { creator: String, tag: String },
    Home,
    Supporting,
    Redirect { creator_num: String },
}

pub struct FanboxExtractor;

fn creator_from_url(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if let Some(sub) = host.strip_suffix(".fanbox.cc") {
        if !sub.is_empty() && sub != "www" && sub != "api" && !sub.contains('.') {
            return Some(sub.to_string());
        }
    }
    None
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();

    if matches!(host.as_str(), "pixiv.net" | "www.pixiv.net") {
        if let ["fanbox", "creator", id] = segments.as_slice() {
            return Some(Mode::Redirect {
                creator_num: (*id).to_string(),
            });
        }
        return None;
    }

    if let Some(creator) = creator_from_url(url) {
        return match segments.as_slice() {
            ["posts", id] => Some(Mode::Post {
                id: (*id).to_string(),
            }),
            ["tags", tag] => Some(Mode::Tag {
                creator,
                tag: (*tag).to_string(),
            }),
            [] | ["posts"] => Some(Mode::Creator { creator }),
            _ => None,
        };
    }

    if !matches!(host.as_str(), "fanbox.cc" | "www.fanbox.cc") {
        return None;
    }

    match segments.as_slice() {
        [] => Some(Mode::Home),
        ["home", "supporting"] => Some(Mode::Supporting),
        [at_creator, "posts", id] if at_creator.starts_with('@') => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        [at_creator, "tags", tag] if at_creator.starts_with('@') => Some(Mode::Tag {
            creator: at_creator[1..].to_string(),
            tag: (*tag).to_string(),
        }),
        [at_creator] | [at_creator, "posts"] if at_creator.starts_with('@') => {
            Some(Mode::Creator {
                creator: at_creator[1..].to_string(),
            })
        }
        _ => None,
    }
}

fn api_headers() -> [(&'static str, &'static str); 3] {
    [
        ("Accept", "application/json, text/plain, */*"),
        ("Origin", SITE_ROOT),
        ("Referer", "https://www.fanbox.cc/"),
    ]
}

fn cover_crop_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/c/[0-9a-z_]+").unwrap())
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn push_item(
    meta: (&str, &str, &str),
    num: usize,
    url: String,
    stem_override: Option<&str>,
    ext_override: Option<&str>,
    out: &mut Vec<MediaItem>,
) {
    let (post_id, creator, title) = meta;
    let ext = ext_override
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .or_else(|| extension_from_url(&url))
        .unwrap_or_else(|| "jpg".into());
    let stem = stem_override
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{post_id}_{num}"));
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "fanbox".into());
    fields.insert("id".into(), post_id.to_string());
    fields.insert("creatorId".into(), creator.to_string());
    fields.insert("user".into(), creator.to_string());
    fields.insert("title".into(), title.to_string());
    fields.insert("num".into(), num.to_string());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    out.push(MediaItem {
        url,
        fields,
        referer: Some(format!("{SITE_ROOT}/")),
    });
}

fn extract_post_media(post: &Value, items_out: &mut Vec<MediaItem>, queue_out: &mut Vec<String>) {
    let post_id = str_val(post.get("id"));
    let creator = str_val(post.get("creatorId"));
    let title = str_val(post.get("title"));
    let mut num = 0usize;

    if let Some(cover) = post.get("coverImageUrl").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let full = cover_crop_re().replace(cover, "").into_owned();
        push_item((&post_id, &creator, &title), num, full, None, None, items_out);
        num += 1;
    }

    let Some(body) = post.get("body") else {
        return;
    };

    if let Some(blocks) = body.get("blocks").and_then(Value::as_array) {
        let img_map = body.get("imageMap").and_then(Value::as_object);
        let file_map = body.get("fileMap").and_then(Value::as_object);
        let embed_map = body.get("embedMap").and_then(Value::as_object);
        for block in blocks {
            if let Some(iid) = block.get("imageId").and_then(Value::as_str) {
                if let Some(img) = img_map.and_then(|m| m.get(iid)) {
                    if let Some(u) = img.get("originalUrl").and_then(Value::as_str) {
                        let ext = img.get("extension").and_then(Value::as_str);
                        push_item((&post_id, &creator, &title), num, u.to_string(), None, ext, items_out);
                        num += 1;
                    }
                }
            }
            if let Some(fid) = block.get("fileId").and_then(Value::as_str) {
                if let Some(file) = file_map.and_then(|m| m.get(fid)) {
                    if let Some(u) = file.get("url").and_then(Value::as_str) {
                        let name = file.get("name").and_then(Value::as_str);
                        let ext = file.get("extension").and_then(Value::as_str);
                        push_item((&post_id, &creator, &title), num, u.to_string(), name, ext, items_out);
                        num += 1;
                    }
                }
            }
            if let Some(eid) = block.get("embedId").and_then(Value::as_str) {
                if let Some(embed) = embed_map.and_then(|m| m.get(eid)) {
                    if let Some(u) = embed_target(embed) {
                        queue_out.push(u);
                    }
                }
            }
        }
    }

    if let Some(images) = body.get("images").and_then(Value::as_array) {
        for img in images {
            if let Some(u) = img.get("originalUrl").and_then(Value::as_str) {
                let ext = img.get("extension").and_then(Value::as_str);
                push_item((&post_id, &creator, &title), num, u.to_string(), None, ext, items_out);
                num += 1;
            }
        }
    }
    if let Some(files) = body.get("files").and_then(Value::as_array) {
        for file in files {
            if let Some(u) = file.get("url").and_then(Value::as_str) {
                let name = file.get("name").and_then(Value::as_str);
                let ext = file.get("extension").and_then(Value::as_str);
                push_item((&post_id, &creator, &title), num, u.to_string(), name, ext, items_out);
                num += 1;
            }
        }
    }
    if let Some(video) = body.get("video") {
        if let Some(u) = embed_target(video) {
            queue_out.push(u);
        }
    }
}

fn embed_target(embed: &Value) -> Option<String> {
    let provider = embed.get("serviceProvider").and_then(Value::as_str)?;
    let cid = embed
        .get("videoId")
        .or_else(|| embed.get("contentId"))
        .and_then(Value::as_str)?;
    match provider {
        "youtube" => Some(format!("https://www.youtube.com/watch?v={cid}")),
        "vimeo" => Some(format!("https://vimeo.com/{cid}")),
        "soundcloud" => Some(format!("https://soundcloud.com/{cid}")),
        "twitter" => Some(format!("https://x.com/_/status/{cid}")),
        _ => None,
    }
}

fn unwrap_post_body(resp: &Value) -> Option<&Value> {
    let body = resp.get("body")?;
    Some(body.get("post").unwrap_or(body))
}

async fn fetch_and_extract_posts(
    ctx: &Ctx<'_>,
    summaries: Vec<Value>,
    items_out: &mut Vec<MediaItem>,
    queue_out: &mut Vec<String>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<bool> {
    for summary in summaries {
        let pid = str_val(summary.get("id"));
        if pid.is_empty() {
            continue;
        }
        let restricted = summary
            .get("isRestricted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let detail_resp = if restricted {
            None
        } else {
            ctx.client
                .get_json(&format!("{API_ROOT}/post.info?postId={pid}"), &api_headers())
                .await
                .ok()
        };
        let post_val = detail_resp
            .as_ref()
            .and_then(unwrap_post_body)
            .unwrap_or(&summary);
        let mut batch = Vec::new();
        extract_post_media(post_val, &mut batch, queue_out);
        if let Some(sender) = tx {
            for item in batch {
                if sender.send(item).is_err() {
                    return Ok(true);
                }
            }
        } else {
            items_out.extend(batch);
        }
    }
    Ok(false)
}

fn extract_post_list(body: &Value) -> Option<&[Value]> {
    body.as_array()
        .or_else(|| body.get("items").and_then(Value::as_array))
        .or_else(|| body.get("posts").and_then(Value::as_array))
        .map(Vec::as_slice)
}

async fn paginate_and_emit_list_endpoint(
    ctx: &Ctx<'_>,
    initial: String,
    items_out: &mut Vec<MediaItem>,
    queue_out: &mut Vec<String>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<()> {
    let mut next_url = Some(initial);
    for _ in 0..200 {
        let Some(u) = next_url.take() else { break };
        let resp = ctx.client.get_json(&u, &api_headers()).await?;
        let Some(body) = resp.get("body") else { break };
        if let Some(arr) = extract_post_list(body) {
            if fetch_and_extract_posts(ctx, arr.to_vec(), items_out, queue_out, tx).await? {
                break;
            }
        }
        next_url = body
            .get("nextUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    Ok(())
}

async fn extract_fanbox_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported fanbox URL"))?;
    let mut items = Vec::new();
    let mut queue = Vec::new();
    match mode {
        Mode::Redirect { creator_num } => {
            let (_, final_url) = ctx
                .client
                .get_text_final(&format!("https://www.pixiv.net/fanbox/creator/{creator_num}"), &[])
                .await?;
            queue.push(final_url.to_string());
        }
        Mode::Post { id } => {
            let resp = ctx
                .client
                .get_json(&format!("{API_ROOT}/post.info?postId={id}"), &api_headers())
                .await?;
            let post = unwrap_post_body(&resp)
                .ok_or_else(|| anyhow!("fanbox post {id}: missing body"))?;
            extract_post_media(post, &mut items, &mut queue);
            if let Some(sender) = tx {
                for item in items.drain(..) {
                    let _ = sender.send(item);
                }
            }
        }
        Mode::Creator { creator } => {
            let pages_resp = ctx
                .client
                .get_json(
                    &format!("{API_ROOT}/post.paginateCreator?creatorId={creator}"),
                    &api_headers(),
                )
                .await?;
            let page_urls = pages_resp
                .pointer("/body/pageUrls")
                .or_else(|| pages_resp.get("body"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for val in page_urls {
                let Some(page_url) = val.as_str() else { continue };
                let resp = ctx.client.get_json(page_url, &api_headers()).await?;
                if let Some(arr) = resp.get("body").and_then(extract_post_list) {
                    if fetch_and_extract_posts(ctx, arr.to_vec(), &mut items, &mut queue, tx).await? {
                        break;
                    }
                }
            }
        }
        Mode::Tag { creator, tag } => {
            paginate_and_emit_list_endpoint(
                ctx,
                format!("{API_ROOT}/post.listTagged?creatorId={creator}&tag={tag}"),
                &mut items,
                &mut queue,
                tx,
            )
            .await?;
        }
        Mode::Home => {
            paginate_and_emit_list_endpoint(
                ctx,
                format!("{API_ROOT}/post.listHome?limit=10"),
                &mut items,
                &mut queue,
                tx,
            )
            .await?;
        }
        Mode::Supporting => {
            paginate_and_emit_list_endpoint(
                ctx,
                format!("{API_ROOT}/post.listSupporting?limit=10"),
                &mut items,
                &mut queue,
                tx,
            )
            .await?;
        }
    }
    Ok(Extraction { items, queue })
}

#[async_trait]
impl Extractor for FanboxExtractor {
    fn name(&self) -> &'static str {
        "Pixiv Fanbox"
    }

    fn category(&self) -> &'static str {
        "fanbox"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_fanbox_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_fanbox_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{creatorId}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_fanbox_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://alice.fanbox.cc/posts/12345").unwrap()),
            Some(Mode::Post { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.fanbox.cc/@alice").unwrap()),
            Some(Mode::Creator { creator }) if creator == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pixiv.net/fanbox/creator/999").unwrap()),
            Some(Mode::Redirect { creator_num }) if creator_num == "999"
        ));
    }

    #[test]
    fn extracts_blocks_and_cover() {
        let post = json!({
            "id": "12345",
            "creatorId": "alice",
            "title": "Sketch",
            "coverImageUrl": "https://downloads.fanbox.cc/images/post/1/c/w1200/cover.png",
            "body": {
                "blocks": [
                    { "type": "image", "imageId": "img1" },
                    { "type": "file", "fileId": "f1" }
                ],
                "imageMap": {
                    "img1": { "originalUrl": "https://downloads.fanbox.cc/images/post/1/a.png", "extension": "png" }
                },
                "fileMap": {
                    "f1": { "url": "https://downloads.fanbox.cc/files/post/1/pack.zip", "name": "pack", "extension": "zip" }
                }
            }
        });
        let mut items = Vec::new();
        let mut queue = Vec::new();
        extract_post_media(&post, &mut items, &mut queue);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].url, "https://downloads.fanbox.cc/images/post/1/cover.png");
        assert_eq!(items[1].url, "https://downloads.fanbox.cc/images/post/1/a.png");
        assert_eq!(items[2].url, "https://downloads.fanbox.cc/files/post/1/pack.zip");
    }

    #[test]
    fn extracts_creator_posts_and_nested_post_body() {
        let page_resp = json!({
            "body": {
                "posts": [{ "id": "101", "creatorId": "xub" }]
            }
        });
        let posts = page_resp.get("body").and_then(extract_post_list).unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["id"], "101");

        let detail = json!({ "body": { "post": { "id": "101", "creatorId": "xub" } } });
        assert_eq!(unwrap_post_body(&detail).unwrap()["id"], "101");
    }
}
