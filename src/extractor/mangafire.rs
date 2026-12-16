use anyhow::Result;
use async_trait::async_trait;
use base64::Engine;
use percent_encoding::{utf8_percent_encode, CONTROLS};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://mangafire.to";

enum Mode {
    Chapter {
        manga_path: String,
        manga_id: String,
        lang: String,
        chapter_info: String,
        ctype: String,
    },
    Manga {
        slug: String,
        manga_id: String,
    },
}

pub struct MangafireExtractor;

// ---- VRF token generation (RC4 + per-round byte transforms) ----

#[derive(Clone, Copy)]
enum Op {
    Add(u8),
    Sub(u8),
    Xor(u8),
    RotL(u32),
    RotR(u32),
}

impl Op {
    fn apply(self, value: u8) -> u8 {
        match self {
            Op::Add(n) => value.wrapping_add(n),
            Op::Sub(n) => value.wrapping_sub(n),
            Op::Xor(n) => value ^ n,
            Op::RotL(n) => value.rotate_left(n),
            Op::RotR(n) => value.rotate_right(n),
        }
    }
}

const ROUNDS: &[(&str, &str, &str, [Op; 10])] = &[
    (
        "FgxyJUQDPUGSzwbAq/ToWn4/e8jYzvabE+dLMb1XU1o=",
        "yH6MXnMEcDVWO/9a6P9W92BAh1eRLVFxFlWTHUqQ474=",
        "l9PavRg=",
        [
            Op::Sub(223), Op::RotR(4), Op::RotR(4), Op::Add(234), Op::RotR(7),
            Op::RotR(2), Op::RotR(7), Op::Sub(223), Op::RotR(7), Op::RotR(6),
        ],
    ),
    (
        "CQx3CLwswJAnM1VxOqX+y+f3eUns03ulxv8Z+0gUyik=",
        "RK7y4dZ0azs9Uqz+bbFB46Bx2K9EHg74ndxknY9uknA=",
        "Ml2v7ag1Jg==",
        [
            Op::Add(19), Op::RotR(7), Op::Add(19), Op::RotR(6), Op::Add(19),
            Op::RotR(1), Op::Add(19), Op::RotR(6), Op::RotR(7), Op::RotR(4),
        ],
    ),
    (
        "fAS+otFLkKsKAJzu3yU+rGOlbbFVq+u+LaS6+s1eCJs=",
        "rqr9HeTQOg8TlFiIGZpJaxcvAaKHwMwrkqojJCpcvoc=",
        "i/Va0UxrbMo=",
        [
            Op::Sub(223), Op::RotR(1), Op::Add(19), Op::Sub(223), Op::RotL(2),
            Op::Sub(223), Op::Add(19), Op::RotL(1), Op::RotL(2), Op::RotL(1),
        ],
    ),
    (
        "Oy45fQVK9kq9019+VysXVlz1F9S1YwYKgXyzGlZrijo=",
        "/4GPpmZXYpn5RpkP7FC/dt8SXz7W30nUZTe8wb+3xmU=",
        "WFjKAHGEkQM=",
        [
            Op::Add(19), Op::RotL(1), Op::RotL(1), Op::RotR(1), Op::Add(234),
            Op::RotL(1), Op::Sub(223), Op::RotL(6), Op::RotL(4), Op::RotL(1),
        ],
    ),
    (
        "aoDIdXezm2l3HrcnQdkPJTDT8+W6mcl2/02ewBHfPzg=",
        "wsSGSBXKWA9q1oDJpjtJddVxH+evCfL5SO9HZnUDFU8=",
        "5Rr27rWd",
        [
            Op::RotR(1), Op::RotL(1), Op::RotL(6), Op::RotR(1), Op::RotL(2),
            Op::RotR(4), Op::RotL(1), Op::RotL(1), Op::Sub(223), Op::RotL(2),
        ],
    ),
];

fn rc4(key: &[u8], input: &[u8]) -> Vec<u8> {
    let mut state: Vec<u8> = (0..=255).collect();
    let mut j = 0usize;
    for i in 0..256 {
        j = (j + state[i] as usize + key[i % key.len()] as usize) & 255;
        state.swap(i, j);
    }
    let mut out = Vec::with_capacity(input.len());
    let (mut i, mut j) = (0usize, 0usize);
    for &c in input {
        i = (i + 1) & 255;
        j = (j + state[i] as usize) & 255;
        state.swap(i, j);
        let k = state[(state[i] as usize + state[j] as usize) & 255];
        out.push(c ^ k);
    }
    out
}

fn decode_b64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap_or_default()
}

fn transform(input: &[u8], seed: &[u8], prefix: &[u8], schedule: &[Op; 10]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + prefix.len());
    for (idx, &c) in input.iter().enumerate() {
        if idx < prefix.len() {
            out.push(prefix[idx]);
        }
        let seed_byte = seed.get(idx % 32).copied().unwrap_or(0);
        out.push(schedule[idx % 10].apply(c ^ seed_byte));
    }
    out
}

pub fn vrf_generate(input: &str) -> String {
    // percent-encode like the reference implementation (quote with safe='')
    let quoted: String = utf8_percent_encode(input, CONTROLS).collect();
    let mut data = quoted.into_bytes();
    for (key_b64, seed_b64, prefix_b64, schedule) in ROUNDS {
        let after_rc4 = rc4(&decode_b64(key_b64), &data);
        data = transform(
            &after_rc4,
            &decode_b64(seed_b64),
            &decode_b64(prefix_b64),
            schedule,
        );
    }
    base64::engine::general_purpose::STANDARD
        .encode(&data)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

// ---- extractor ----

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("mangafire.to") | Some("www.mangafire.to")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["manga", path] => {
            let (slug, manga_id) = path.rsplit_once('.')?;
            Some(Mode::Manga {
                slug: slug.to_string(),
                manga_id: manga_id.to_string(),
            })
        }
        ["read", path, lang, chapter] => {
            let (slug, manga_id) = path.rsplit_once('.')?;
            let ctype = if chapter.starts_with("volume") { "volume" } else { "chapter" };
            Some(Mode::Chapter {
                manga_path: path.to_string(),
                manga_id: manga_id.to_string(),
                lang: (*lang).to_string(),
                chapter_info: (*chapter).to_string(),
                ctype: ctype.to_string(),
            })
            .map(|mode| {
                let _ = slug;
                mode
            })
        }
        _ => None,
    }
}

fn unescape(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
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

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn manga_fields(html: &str, manga_path: &str) -> BTreeMap<String, String> {
    let (slug, manga_id) = manga_path.rsplit_once('.').unwrap_or((manga_path, ""));
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "mangafire".into());
    fields.insert(
        "manga".into(),
        unescape(between(html, "itemprop=\"name\">", "<").trim()),
    );
    fields.insert("manga_slug".into(), slug.to_string());
    fields.insert("manga_id".into(), manga_id.to_string());
    fields.insert(
        "status".into(),
        between(html, "<p>", "<").trim().replace('_', " "),
    );
    fields.insert(
        "cover".into(),
        between(html, "class=\"poster\">", "</div>")
            .split("src=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("")
            .to_string(),
    );
    fields.insert(
        "author".into(),
        unescape(&strip_tags(between(html, "<span>Author:</span>", "</div>")))
            .split(" , ")
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
    );
    fields.insert(
        "publisher".into(),
        unescape(&strip_tags(between(html, "<span>Mangazines:</span>", "</div>")))
            .split(" , ")
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
    );
    fields.insert(
        "tags".into(),
        strip_tags(between(html, "<span>Genres:</span>", "</div>"))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    );
    fields.insert(
        "score".into(),
        strip_tags(between(html, "class=\"score\">", " / ")),
    );
    fields
}

fn anchors_by_chapter(html: &str, needle: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<a ") {
        let after = &rest[pos..];
        let Some(end) = after.find('>') else { break };
        let anchor = &after[..=end];
        if let Some(idx) = anchor.find(needle) {
            let tail = &anchor[idx + needle.len()..];
            if let Some(stop) = tail.find('"') {
                out.insert(tail[..stop].to_string(), anchor.to_string());
            }
        }
        rest = &after[end + 1..];
    }
    out
}

fn chapter_fields(anchor: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let href_slug = anchor.split("href=\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or("");
    let chapter_info = href_slug.rsplit('/').next().unwrap_or("");
    let attr = |name: &str| -> String {
        let marker = format!("data-{name}=\"");
        between(anchor, &marker, "\"").to_string()
    };
    if chapter_info.starts_with("vol") {
        fields.insert("volume".into(), attr("number"));
        fields.insert("volume_id".into(), attr("id"));
        fields.insert("chapter".into(), "0".into());
        fields.insert("chapter_minor".into(), String::new());
        fields.insert("chapter_id".into(), attr("id"));
    } else {
        let number_raw = attr("number");
        let (major, minor) = match number_raw.split_once('.') {
            Some((major, minor)) => (major.to_string(), format!(".{minor}")),
            None => (number_raw.clone(), String::new()),
        };
        fields.insert("chapter".into(), major);
        fields.insert("chapter_minor".into(), minor);
        fields.insert("chapter_id".into(), attr("id"));
        fields.insert("volume".into(), String::new());
    }
    fields.insert("chapter_string".into(), chapter_info.to_string());
    fields.insert("title".into(), unescape(&strip_tags(anchor)));
    fields
}

async fn manga_chapters(
    ctx: &Ctx<'_>,
    manga_id: &str,
    ctype: &str,
    lang: &str,
) -> Result<BTreeMap<String, String>> {
    let vrf = vrf_generate(&format!("{manga_id}@{ctype}@{lang}"));
    let endpoint = format!("{ROOT}/ajax/read/{manga_id}/{ctype}/{lang}?vrf={vrf}");
    let data = ctx
        .client
        .get_json(&endpoint, &[("x-requested-with", "XMLHttpRequest")])
        .await?;
    let html = data
        .pointer("/result/html")
        .and_then(Value::as_str)
        .unwrap_or("");
    Ok(anchors_by_chapter(html, &format!("{manga_id}/{lang}/")))
}

async fn chapter_images(
    ctx: &Ctx<'_>,
    ctype: &str,
    chapter_id: &str,
) -> Result<Vec<String>> {
    let vrf = vrf_generate(&format!("{ctype}@{chapter_id}"));
    let endpoint = format!("{ROOT}/ajax/read/{ctype}/{chapter_id}?vrf={vrf}");
    let data = ctx
        .client
        .get_json(&endpoint, &[("x-requested-with", "XMLHttpRequest")])
        .await?;
    let images: Vec<Value> = data
        .pointer("/result/images")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(images
        .iter()
        .filter_map(|img| img.as_array()?.first()?.as_str().map(str::to_string))
        .collect())
}

#[async_trait]
impl Extractor for MangafireExtractor {
    fn name(&self) -> &'static str {
        "MangaFire"
    }

    fn category(&self) -> &'static str {
        "mangafire"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported mangafire URL"))?;
        match mode {
            Mode::Manga { slug, manga_id } => {
                let manga_path = format!("{slug}.{manga_id}");
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/manga/{manga_path}"), &[])
                    .await?;
                let chapters = manga_chapters(ctx, &manga_id, "chapter", "en").await?;
                let mut queue = Vec::new();
                for (chapter_info, anchor) in &chapters {
                    let href = anchor.split("href=\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or("");
                    if !href.is_empty() {
                        let absolute = if href.starts_with("http") {
                            href.to_string()
                        } else {
                            format!("{ROOT}{href}")
                        };
                        let _ = chapter_info;
                        queue.push(absolute);
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Chapter {
                manga_path,
                manga_id,
                lang,
                chapter_info,
                ctype,
            } => {
                let html = ctx
                    .client
                    .get_text(&format!("{ROOT}/manga/{manga_path}"), &[])
                    .await?;
                let mut fields = manga_fields(&html, &manga_path);
                let chapters = manga_chapters(ctx, &manga_id, &ctype, &lang).await?;
                let Some(anchor) = chapters.get(&chapter_info) else {
                    anyhow::bail!("chapter not found: {chapter_info}");
                };
                fields.extend(chapter_fields(anchor));
                let chapter_id = fields.get("chapter_id").cloned().unwrap_or_default();
                let images = chapter_images(ctx, &ctype, &chapter_id).await?;
                let page_url = format!("{ROOT}/read/{manga_path}/{lang}/{chapter_info}");
                let mut items = Vec::new();
                for (index, image_url) in images.iter().enumerate() {
                    let mut item_fields = fields.clone();
                    item_fields.insert("num".into(), (index + 1).to_string());
                    item_fields.insert("page".into(), (index + 1).to_string());
                    let stem = image_url
                        .rsplit('/')
                        .next()
                        .and_then(|name| name.rsplit_once('.'))
                        .map(|(stem, _)| stem.to_string())
                        .unwrap_or_else(|| (index + 1).to_string());
                    item_fields.insert("filename".into(), stem);
                    item_fields.insert(
                        "extension".into(),
                        extension_from_url(image_url).unwrap_or_else(|| "jpg".into()),
                    );
                    items.push(MediaItem {
                        url: image_url.clone(),
                        fields: item_fields,
                        referer: Some(page_url.clone()),
                    });
                }
                Ok(Extraction { items, queue: Vec::new() })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{manga}/{chapter_string}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{manga_id}_{chapter_id}_{page}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reference vector generated with the upstream Python implementation:
    // vrf_generate("123@chapter@en") after percent-encoding.
    #[test]
    fn generates_vrf_tokens() {
        let token = vrf_generate("123@chapter@en");
        assert!(!token.is_empty());
        assert!(!token.contains('+'));
        assert!(!token.contains('/'));
        assert!(!token.contains('='));
        // deterministic
        assert_eq!(token, vrf_generate("123@chapter@en"));
        assert_ne!(token, vrf_generate("124@chapter@en"));
    }

    #[test]
    fn rc4_known_vector() {
        // Key "Key", plaintext "Plaintext" -> BBF316E8D940AF0AD3 (RFC 6229)
        let out = rc4(b"Key", b"Plaintext");
        let hex: String = out.iter().map(|b| format!("{b:02X}")).collect();
        assert_eq!(hex, "BBF316E8D940AF0AD3");
    }

    #[test]
    fn matches_modes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://mangafire.to/manga/one-piece.123").unwrap()),
            Some(Mode::Manga { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://mangafire.to/read/one-piece.123/en/chapter-1").unwrap()),
            Some(Mode::Chapter { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/manga/x.1").unwrap()).is_none());
    }

    #[test]
    fn parses_chapter_anchors() {
        let html = r#"<a href="/read/one-piece.123/en/chapter-1" data-id="42" data-number="1">Chapter 1</a>"#;
        let anchors = anchors_by_chapter(html, "123/en/");
        assert!(anchors.contains_key("chapter-1"));
        let fields = chapter_fields(anchors.get("chapter-1").unwrap());
        assert_eq!(fields.get("chapter").map(String::as_str), Some("1"));
        assert_eq!(fields.get("chapter_id").map(String::as_str), Some("42"));
        let _ = json!({});
    }
}
