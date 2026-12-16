use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://toyhou.se";

enum Mode {
    Art { user: String },
    Image { id: String },
}

pub struct ToyhouseExtractor;

fn cdn_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/file/[^/]+/(?:image|watermark)s/(\d+)").unwrap())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();

    if host.ends_with(".toyhou.se") && host != "www.toyhou.se" {
        if let Some(cap) = cdn_id_re().captures(url.path()) {
            return Some(Mode::Image {
                id: cap[1].to_string(),
            });
        }
        return None;
    }

    if !matches!(host.as_str(), "toyhou.se" | "www.toyhou.se") {
        return None;
    }

    match segments.as_slice() {
        ["~images", id] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Image {
            id: (*id).to_string(),
        }),
        [user, "art"] => Some(Mode::Art {
            user: (*user).to_string(),
        }),
        _ => None,
    }
}

fn between<'a>(text: &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = text.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &text[start..];
    match rest.find(end) {
        Some(stop) => &rest[..stop],
        None => "",
    }
}

fn make_item(raw_url: &str, user_hint: &str) -> Option<MediaItem> {
    if raw_url.is_empty() {
        return None;
    }
    let clean_url = raw_url.replace("&amp;", "&");
    let leaf = clean_url
        .split('?')
        .next()
        .unwrap_or(&clean_url)
        .rsplit('/')
        .next()
        .unwrap_or("img");
    let stem = leaf.rsplit_once('.').map(|(s, _)| s).unwrap_or(leaf);
    let id = stem.split('_').next().unwrap_or(stem).to_string();
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "toyhouse".into());
    fields.insert("id".into(), id);
    fields.insert("user".into(), user_hint.to_string());
    fields.insert("filename".into(), stem.to_string());
    fields.insert(
        "extension".into(),
        extension_from_url(&clean_url).unwrap_or_else(|| "png".into()),
    );
    Some(MediaItem {
        url: clean_url,
        fields,
        referer: Some(format!("{ROOT}/")),
    })
}

fn parse_gallery_items(html: &str, user_hint: &str) -> Vec<MediaItem> {
    let mut items = Vec::new();
    for block in html.split("<li class=\"gallery-item\">").skip(1) {
        let card = block.split("</li>").next().unwrap_or(block);
        let href = between(card, "<a href=\"", "\"");
        if let Some(item) = make_item(href, user_hint) {
            items.push(item);
        }
    }
    items
}

async fn try_accept_warning(ctx: &Ctx<'_>, html: &str) -> bool {
    let Some(pos) = html.find(" name=\"_token\"") else {
        return false;
    };
    let rest = &html[pos..];
    let token = between(rest, " value=\"", "\"");
    let after_tok = rest.split(" value=\"").nth(2).unwrap_or("");
    let user = after_tok.split('"').next().unwrap_or("");
    if token.is_empty() || user.is_empty() {
        return false;
    }
    ctx.client
        .post_form(
            &format!("{ROOT}/~account/warnings/accept"),
            &[("_token", token), ("user", user)],
            &[],
        )
        .await
        .is_ok()
}

#[async_trait]
impl Extractor for ToyhouseExtractor {
    fn name(&self) -> &'static str {
        "Toyhouse"
    }

    fn category(&self) -> &'static str {
        "toyhouse"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported toyhouse URL"))?;
        match mode {
            Mode::Image { id } => {
                let html = ctx.client.get_text(&format!("{ROOT}/~images/{id}"), &[]).await?;
                let src = between(&html, "<img class=\"mw-100\" src=\"", "\"");
                let item = make_item(src, "")
                    .ok_or_else(|| anyhow!("toyhouse image {id}: src not found"))?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::Art { user } => {
                let mut items = Vec::new();
                let mut warned = false;
                let mut page = 1u32;
                for _ in 0..200 {
                    let html = ctx
                        .client
                        .get_text(&format!("{ROOT}/{user}/art?page={page}"), &[])
                        .await?;
                    let batch = parse_gallery_items(&html, &user);
                    if batch.is_empty() && page == 1 && !warned && try_accept_warning(ctx, &html).await {
                        warned = true;
                        continue;
                    }
                    let count = batch.len();
                    items.extend(batch);
                    if count < 18 {
                        break;
                    }
                    page += 1;
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_toyhouse_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://toyhou.se/alice/art").unwrap()),
            Some(Mode::Art { user }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://toyhou.se/~images/123456").unwrap()),
            Some(Mode::Image { id }) if id == "123456"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://f2.toyhou.se/file/f2-toyhou-se/images/9988_abc.png").unwrap()),
            Some(Mode::Image { id }) if id == "9988"
        ));
    }

    #[test]
    fn parses_gallery_item_blocks() {
        let html = r#"<li class="gallery-item"><a href="https://f2.toyhou.se/file/f2-toyhou-se/images/123_hash.png">img</a></li>"#;
        let items = parse_gallery_items(html, "alice");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("123"));
    }
}
