use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://soundgasm.net";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Audio { user: String, slug: String },
    User { user: String },
}

pub struct SoundgasmExtractor;

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    fn next(&mut self, begin: &str, end: &str) -> &'a str {
        let Some(start) = self.rest.find(begin).map(|p| p + begin.len()) else {
            return "";
        };
        let after = &self.rest[start..];
        let Some(stop) = after.find(end) else {
            return "";
        };
        self.rest = &after[stop + end.len()..];
        &after[..stop]
    }
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("soundgasm.net") | Some("www.soundgasm.net")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["u" | "user", user, slug] if !user.is_empty() && !slug.is_empty() => Some(Mode::Audio {
            user: (*user).to_string(),
            slug: (*slug).to_string(),
        }),
        ["u" | "user", user] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
        }),
        _ => None,
    }
}

fn strip_html(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn stem_from_url(url: &str, fallback: &str) -> String {
    let seg = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("");
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    let stem = decoded
        .rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| decoded.into_owned());
    if stem.is_empty() {
        fallback.to_string()
    } else {
        stem
    }
}

fn parse_audio_page(html: &str, sound_url: &str, user: &str, slug: &str) -> Result<MediaItem> {
    let mut extr = Cursor::new(html);
    let raw_title = unescape_html(extr.next("aria-label=\"title\">", "<"))
        .trim()
        .to_string();
    let title = if raw_title.is_empty() {
        slug.to_string()
    } else {
        raw_title
    };
    let description = unescape_html(&strip_html(extr.next("class=\"jp-description\">", "</div>")));
    let formats = extr.next("\"setMedia\", {", "}");
    let raw_media = {
        let a = between(formats, ": \"", "\"");
        if !a.is_empty() {
            a
        } else {
            let b = between(formats, ":\"", "\"");
            if !b.is_empty() {
                b
            } else {
                between(formats, ": '", "'")
            }
        }
    };
    if raw_media.trim().is_empty() {
        bail!("missing audio URL on {sound_url}");
    }
    let media_url = join_url(ROOT, raw_media.trim());
    let filename = stem_from_url(&media_url, slug);
    let extension = extension_from_url(&media_url).unwrap_or_else(|| "m4a".to_string());

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "soundgasm".into());
    fields.insert("user".into(), user.to_string());
    fields.insert("slug".into(), slug.to_string());
    fields.insert("title".into(), title);
    fields.insert("description".into(), description);
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), extension);

    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(sound_url.to_string()),
    })
}

fn parse_user_sounds(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    let marker = "class=\"sound-details\">";
    while let Some(pos) = rest.find(marker) {
        let after = &rest[pos + marker.len()..];
        let Some(end) = after.find("</a>") else {
            break;
        };
        let block = &after[..end];
        rest = &after[end + 4..];
        let href = unescape_html(between(block, "<a href=\"", "\"")).trim().to_string();
        if href.is_empty() {
            continue;
        }
        let full = join_url(ROOT, &href);
        if seen.insert(full.clone()) {
            urls.push(full);
        }
    }
    urls
}

fn user_slug_from_url(sound_url: &str, fallback_user: &str) -> (String, String) {
    let trimmed = sound_url.trim_end_matches('/');
    let mut parts = trimmed.rsplit('/');
    let slug = parts.next().unwrap_or("").to_string();
    let user = parts.next().unwrap_or(fallback_user).to_string();
    (user, slug)
}

#[async_trait]
impl Extractor for SoundgasmExtractor {
    fn name(&self) -> &'static str {
        "Soundgasm"
    }

    fn category(&self) -> &'static str {
        "soundgasm"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}"
    }

    fn filename_format(&self) -> &'static str {
        "{title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{user}_{slug}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Soundgasm URL"))?;
        let mut items = Vec::new();
        match mode {
            Mode::Audio { user, slug } => {
                let sound_url = format!("{ROOT}/u/{user}/{slug}");
                let html = ctx.client.get_text(&sound_url, &[]).await?;
                items.push(parse_audio_page(&html, &sound_url, &user, &slug)?);
            }
            Mode::User { user } => {
                let user_url = format!("{ROOT}/user/{user}");
                let html = ctx.client.get_text(&user_url, &[]).await?;
                for sound_url in parse_user_sounds(&html) {
                    let (u, slug) = user_slug_from_url(&sound_url, &user);
                    let page = ctx.client.get_text(&sound_url, &[]).await?;
                    items.push(parse_audio_page(&page, &sound_url, &u, &slug)?);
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

    #[test]
    fn route_matching() {
        assert_eq!(
            parse_mode(&Url::parse("https://soundgasm.net/u/alice/my-track").unwrap()),
            Some(Mode::Audio {
                user: "alice".into(),
                slug: "my-track".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://www.soundgasm.net/user/alice/").unwrap()),
            Some(Mode::User {
                user: "alice".into(),
            })
        );
        assert!(parse_mode(&Url::parse("https://soundgasm.net/").unwrap()).is_none());
    }

    #[test]
    fn parses_audio_and_user_html() {
        let sound_html = r##"
            <div aria-label="title">Rainy &amp; Calm</div>
            <div class="jp-description"><p>Hello <b>world</b></p></div>
            <script>$("#jp").jPlayer("setMedia", { m4a: "https://media.soundgasm.net/sounds/abc123.m4a" });</script>
        "##;
        let item = parse_audio_page(
            sound_html,
            "https://soundgasm.net/u/alice/rainy",
            "alice",
            "rainy",
        )
        .unwrap();
        assert_eq!(item.url, "https://media.soundgasm.net/sounds/abc123.m4a");
        assert_eq!(item.fields["title"], "Rainy & Calm");
        assert_eq!(item.fields["description"], "Hello world");
        assert_eq!(item.fields["extension"], "m4a");

        let user_html = r#"
            <div class="sound-details"><a href="https://soundgasm.net/u/alice/track-1">Track 1</a></div>
            <div class="sound-details"><a href="/u/alice/track-2">Track 2</a></div>
        "#;
        assert_eq!(
            parse_user_sounds(user_html),
            vec![
                "https://soundgasm.net/u/alice/track-1",
                "https://soundgasm.net/u/alice/track-2",
            ]
        );
    }
}
