use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://speakerdeck.com";

pub struct SpeakerdeckExtractor;

fn whitespace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

fn parse_deck(url: &Url) -> Option<(String, String)> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "speakerdeck.com" && host != "www.speakerdeck.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [user, presentation]
            if !user.is_empty()
                && !presentation.is_empty()
                && !matches!(*user, "c" | "player" | "search" | "signin" | "signup") =>
        {
            Some(((*user).to_string(), (*presentation).to_string()))
        }
        _ => None,
    }
}

fn build_oembed_url(user: &str, presentation: &str) -> String {
    let deck_url = format!("{ROOT}/{user}/{presentation}");
    let mut ser = Serializer::new(String::new());
    ser.append_pair("url", &deck_url);
    format!("{ROOT}/oembed.json?{}", ser.finish())
}

fn extract_presentation_id(oembed_html: &str) -> Option<String> {
    let marker = "//speakerdeck.com/player/";
    let (_, rest) = oembed_html.split_once(marker)?;
    let id = rest.split(['"', '?']).next().unwrap_or("");
    (!id.is_empty()).then(|| id.to_string())
}

fn extract_slide_urls(player_html: &str) -> Vec<String> {
    let collapsed = whitespace_re().replace_all(player_html, " ");
    let mut urls = Vec::new();
    for chunk in collapsed.split(r#"js-sd-slide" data-url=""#).skip(1) {
        let slide = unescape_html(chunk.split('"').next().unwrap_or(""));
        if !slide.is_empty() {
            urls.push(slide);
        }
    }
    if urls.is_empty() {
        for chunk in collapsed.split(r#"data-url=""#).skip(1) {
            let slide = unescape_html(chunk.split('"').next().unwrap_or(""));
            if slide.starts_with("http") && !urls.contains(&slide) {
                urls.push(slide);
            }
        }
    }
    urls
}

#[async_trait]
impl Extractor for SpeakerdeckExtractor {
    fn name(&self) -> &'static str {
        "Speaker Deck"
    }

    fn category(&self) -> &'static str {
        "speakerdeck"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_deck(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{presentation}-{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{presentation}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (user, presentation) =
            parse_deck(&url).ok_or_else(|| anyhow!("unsupported Speaker Deck URL: {url}"))?;
        let oembed_url = build_oembed_url(&user, &presentation);
        let oembed: Value = ctx.client.get_json(&oembed_url, &[]).await?;

        let oembed_html = oembed
            .get("html")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("speakerdeck oembed html missing"))?;
        let presentation_id = extract_presentation_id(oembed_html)
            .ok_or_else(|| anyhow!("speakerdeck presentation id missing"))?;
        let title = oembed
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let author = oembed
            .get("author_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let player_url = format!("{ROOT}/player/{presentation_id}");
        let player_html = ctx
            .client
            .get_text(&player_url, &[("Referer", &format!("{ROOT}/{user}/{presentation}"))])
            .await?;
        let slide_urls = extract_slide_urls(&player_html);

        let mut items = Vec::with_capacity(slide_urls.len());
        for (idx, slide_url) in slide_urls.into_iter().enumerate() {
            let num = idx + 1;
            let ext = extension_from_url(&slide_url).unwrap_or_else(|| "jpg".to_string());
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "speakerdeck".into());
            fields.insert("user".into(), user.clone());
            fields.insert("presentation".into(), presentation.clone());
            fields.insert("presentation_id".into(), presentation_id.clone());
            if !title.is_empty() {
                fields.insert("title".into(), title.clone());
            }
            if !author.is_empty() {
                fields.insert("author".into(), author.clone());
            }
            fields.insert("num".into(), num.to_string());
            fields.insert("filename".into(), format!("{presentation}-{num:02}"));
            fields.insert("extension".into(), ext);

            items.push(MediaItem {
                url: slide_url,
                fields,
                referer: Some(player_url.clone()),
            });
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

    #[test]
    fn parses_speakerdeck_urls() {
        assert_eq!(
            parse_deck(&Url::parse("https://speakerdeck.com/alice/my-talk").unwrap()),
            Some(("alice".to_string(), "my-talk".to_string()))
        );
        assert_eq!(
            parse_deck(&Url::parse("https://speakerdeck.com/c/programming").unwrap()),
            None
        );
    }

    #[test]
    fn extracts_player_id_and_slide_urls() {
        let embed = r#"<iframe src="//speakerdeck.com/player/abcd1234ef56" allowfullscreen></iframe>"#;
        assert_eq!(
            extract_presentation_id(embed).as_deref(),
            Some("abcd1234ef56")
        );

        let player = r#"
<div class="js-sd-slide"
     data-url="https://files.speakerdeck.com/presentations/abcd/slide_0.jpg"></div>
<div class="js-sd-slide" data-url="https://files.speakerdeck.com/presentations/abcd/slide_1.jpg"></div>
"#;
        assert_eq!(
            extract_slide_urls(player),
            vec![
                "https://files.speakerdeck.com/presentations/abcd/slide_0.jpg",
                "https://files.speakerdeck.com/presentations/abcd/slide_1.jpg",
            ]
        );
    }
}
