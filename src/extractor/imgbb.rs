use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const IBB_ROOT: &str = "https://ibb.co";

enum Mode {
    Album { id: String, pathname: String },
    Image { id: String },
    User { user: String },
}

pub struct ImgbbExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();

    if matches!(host.as_str(), "ibb.co" | "www.ibb.co") {
        match segments.as_slice() {
            ["album", id] if !id.is_empty() => Some(Mode::Album {
                id: (*id).to_string(),
                pathname: format!("/album/{id}"),
            }),
            [id] if !id.is_empty() && !matches!(*id, "album" | "login" | "json") => {
                Some(Mode::Image {
                    id: (*id).to_string(),
                })
            }
            _ => None,
        }
    } else if let Some(user) = host.strip_suffix(".imgbb.com") {
        if !user.is_empty() && !matches!(user, "www" | "api") && !user.contains('.') {
            Some(Mode::User {
                user: user.to_string(),
            })
        } else {
            None
        }
    } else {
        None
    }
}

fn parse_data_objects(html: &str, album_title: &str, user_hint: &str) -> Vec<MediaItem> {
    let mut items = Vec::new();
    for chunk in html.split("data-object='").skip(1) {
        let Some(raw) = chunk.split('\'').next() else {
            continue;
        };
        let decoded = percent_decode_str(raw).decode_utf8_lossy();
        let Ok(post) = serde_json::from_str::<Value>(&decoded) else {
            continue;
        };
        let Some(image) = post.get("image") else {
            continue;
        };
        let Some(media_url) = image.get("url").and_then(Value::as_str) else {
            continue;
        };
        let id = post
            .get("id_encoded")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let title = post
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let name = image
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        let ext = image
            .get("extension")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .or_else(|| extension_from_url(media_url))
            .unwrap_or_else(|| "jpg".to_string());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "imgbb".into());
        fields.insert("id".into(), id.clone());
        fields.insert("title".into(), title);
        if !album_title.is_empty() {
            fields.insert("album".into(), album_title.to_string());
        }
        if !user_hint.is_empty() {
            fields.insert("user".into(), user_hint.to_string());
        }
        fields.insert("filename".into(), name);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url.to_string(),
            fields,
            referer: Some(format!("{IBB_ROOT}/{id}")),
        });
    }
    items
}

fn parse_single_image(id_hint: &str, html: &str) -> Result<MediaItem> {
    let media_url = unescape_html(between(html, "\"og:image\" content=\"", "\""));
    if media_url.is_empty() {
        return Err(anyhow!("imgbb {id_hint}: missing og:image"));
    }
    let og_url = between(html, "property=\"og:url\" content=\"https://ibb.co/", "\"");
    let id = if og_url.is_empty() { id_hint } else { og_url };
    let title = unescape_html(
        between(html, "\"og:title\" content=\"", " hosted at ImgBB\"").trim(),
    );
    let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "imgbb".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("title".into(), title);
    fields.insert("filename".into(), format!("imgbb_{id}"));
    fields.insert("extension".into(), ext);
    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{IBB_ROOT}/{id}")),
    })
}

fn emit_item_batch(
    batch: Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
    items: &mut Vec<MediaItem>,
) -> bool {
    if let Some(sender) = tx {
        for item in batch {
            if sender.send(item).is_err() {
                return true;
            }
        }
    } else {
        items.extend(batch);
    }
    false
}

async fn paginate_chevereto_listing(
    ctx: &Ctx<'_>,
    root: &str,
    initial_html: &str,
    pathname: &str,
    album_title: &str,
    user_hint: &str,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    if emit_item_batch(
        parse_data_objects(initial_html, album_title, user_hint),
        tx,
        &mut items,
    ) {
        return Ok(items);
    }
    let mut seek = between(initial_html, "data-seek=\"", "\"").to_string();
    let token = between(initial_html, "PF.obj.config.auth_token=\"", "\"").to_string();
    if seek.is_empty() || token.is_empty() || !initial_html.contains("class=\"pagination-next\"") {
        return Ok(items);
    }

    let json_url = format!("{root}/json");
    for page in 2..=100 {
        let page_str = page.to_string();
        let raw = ctx
            .client
            .post_form(
                &json_url,
                &[
                    ("action", "list"),
                    ("page", &page_str),
                    ("seek", &seek),
                    ("auth_token", &token),
                    ("pathname", pathname),
                ],
                &[
                    ("Accept", "application/json, text/javascript, */*; q=0.01"),
                    ("X-Requested-With", "XMLHttpRequest"),
                    ("Origin", root),
                ],
            )
            .await?;
        let resp: Value = serde_json::from_slice(&raw)?;
        let html_chunk = resp.get("html").and_then(Value::as_str).unwrap_or("");
        if emit_item_batch(
            parse_data_objects(html_chunk, album_title, user_hint),
            tx,
            &mut items,
        ) {
            return Ok(items);
        }
        let next_seek = resp
            .get("seekEnd")
            .and_then(Value::as_str)
            .unwrap_or("");
        if next_seek.is_empty() || next_seek == seek {
            break;
        }
        seek = next_seek.to_string();
    }
    Ok(items)
}

async fn extract_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imgbb URL"))?;
    let mut items = Vec::new();
    match mode {
        Mode::Image { id } => {
            let html = ctx.client.get_text(&format!("{IBB_ROOT}/{id}"), &[]).await?;
            let item = parse_single_image(&id, &html)?;
            emit_item_batch(vec![item], tx, &mut items);
        }
        Mode::Album { id, pathname } => {
            let html = ctx
                .client
                .get_text(&format!("{IBB_ROOT}/album/{id}"), &[])
                .await?;
            let title = unescape_html(between(&html, "property=\"og:title\" content=\"", "\""));
            let real_id = between(&html, "data-text=\"album-name\" href=\"https://ibb.co/album/", "\"");
            let actual_path = if real_id.is_empty() {
                pathname
            } else {
                format!("/album/{real_id}")
            };
            items = paginate_chevereto_listing(
                ctx,
                IBB_ROOT,
                &html,
                &actual_path,
                &title,
                "",
                tx,
            )
            .await?;
        }
        Mode::User { user } => {
            let root = format!("https://{user}.imgbb.com");
            let html = ctx.client.get_text(&format!("{root}/"), &[]).await?;
            items = paginate_chevereto_listing(ctx, &root, &html, "/", "", &user, tx).await?;
        }
    }
    Ok(Extraction {
        items,
        queue: Vec::new(),
    })
}

#[async_trait]
impl Extractor for ImgbbExtractor {
    fn name(&self) -> &'static str {
        "ImgBB"
    }

    fn category(&self) -> &'static str {
        "imgbb"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_object_parsing() {
        for raw in [
            "https://ibb.co/abc123",
            "https://ibb.co/album/xyz987",
            "https://alice.imgbb.com/",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let single = r#"<meta property="og:url" content="https://ibb.co/abc123"><meta property="og:title" content="Sunset hosted at ImgBB"><meta property="og:image" content="https://i.ibb.co/1/sunset.jpg">"#;
        let item = parse_single_image("abc123", single).unwrap();
        assert_eq!(item.url, "https://i.ibb.co/1/sunset.jpg");
        assert_eq!(item.fields["title"], "Sunset");

        let obj_json = r#"{"id_encoded":"img1","title":"One","image":{"name":"one","extension":"png","url":"https://i.ibb.co/img1/one.png"}}"#;
        let enc = percent_encoding::utf8_percent_encode(obj_json, percent_encoding::NON_ALPHANUMERIC);
        let list_html = format!("<div data-object='{enc}'></div>");
        let items = parse_data_objects(&list_html, "Alb", "");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://i.ibb.co/img1/one.png");
        assert_eq!(items[0].fields["extension"], "png");
    }
}
