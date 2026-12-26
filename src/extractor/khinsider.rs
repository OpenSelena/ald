use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://downloads.khinsider.com";

pub struct KhinsiderExtractor;

fn row_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<td class="clickable-row album-track-title"><a href="([^"]+)""#).unwrap()
    })
}

fn dl_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<p class="song-format"><a href="([^"]+)""#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("downloads.khinsider.com")
    )
}

fn parse_album_slug(url: &Url) -> Option<String> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["game-soundtracks", "album", slug, ..] if !slug.is_empty() => Some((*slug).to_string()),
        _ => None,
    }
}

fn preferred_formats(ctx: &Ctx<'_>) -> Option<Vec<String>> {
    match ctx.config.extractor_value("khinsider", "format") {
        Some(Value::String(s)) => {
            let lower = s.trim().to_ascii_lowercase();
            if lower == "all" {
                None
            } else {
                Some(
                    lower
                        .split(',')
                        .map(|f| f.trim().to_string())
                        .filter(|f| !f.is_empty())
                        .collect(),
                )
            }
        }
        Some(Value::Array(arr)) => {
            let fmts: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            (!fmts.is_empty()).then_some(fmts)
        }
        _ => Some(vec!["mp3".to_string()]),
    }
}

fn extract_covers(html: &str) -> Vec<String> {
    let mut covers = Vec::new();
    for chunk in html.split(" class=\"albumImage").skip(1) {
        let block = chunk.split("</").next().unwrap_or("");
        let raw = between(block, " href=\"", "\"");
        if !raw.is_empty() {
            covers.push(join_url(ROOT, &unescape_html(raw)));
        }
    }
    covers
}

fn pick_track_urls(track_html: &str, wanted: Option<&[String]>) -> Vec<String> {
    let candidates: Vec<String> = dl_link_re()
        .captures_iter(track_html)
        .map(|c| join_url(ROOT, &unescape_html(&c[1])))
        .collect();
    if let Some(fmts) = wanted {
        let matched: Vec<String> = candidates
            .iter()
            .filter(|u| {
                extension_from_url(u).is_some_and(|e| fmts.iter().any(|w| w == &e))
            })
            .cloned()
            .collect();
        if !matched.is_empty() {
            return matched;
        }
        return candidates.into_iter().take(1).collect();
    }
    candidates
}

fn track_row_urls(html: &str) -> Vec<String> {
    let table = between(html, "<table id=\"songlist\">", "</table>");
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    for caps in row_link_re().captures_iter(table) {
        let u = join_url(ROOT, &caps[1]);
        if seen.insert(u.clone()) {
            urls.push(u);
        }
    }
    urls
}

#[async_trait]
impl Extractor for KhinsiderExtractor {
    fn name(&self) -> &'static str {
        "KHInsider"
    }

    fn category(&self) -> &'static str {
        "khinsider"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_album_slug(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{album[name]}"
    }

    fn archive_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let album = parse_album_slug(&url).ok_or_else(|| anyhow!("unsupported khinsider URL"))?;
        let page_url = format!("{ROOT}/game-soundtracks/album/{album}");
        let html = ctx.client.get_text(&page_url, &[]).await?;
        if !html.contains("Download all songs at once:") {
            return Err(anyhow!("khinsider soundtrack {album}: not found"));
        }

        let album_name = unescape_html(between(&html, "<h2>", "<").trim());
        let album_json = serde_json::json!({"name": album_name}).to_string();
        let mut items = Vec::new();

        let include_covers = ctx
            .config
            .extractor_value("khinsider", "covers")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if include_covers {
            for (idx, cover_url) in extract_covers(&html).into_iter().enumerate() {
                let num = idx + 1;
                let ext = extension_from_url(&cover_url).unwrap_or_else(|| "jpg".to_string());
                let cover_stem = Url::parse(&cover_url)
                    .ok()
                    .and_then(|u| {
                        u.path_segments()
                            .and_then(|mut segs| segs.next_back().map(str::to_string))
                    })
                    .and_then(|leaf| leaf.rsplit_once('.').map(|(s, _)| s.to_string()))
                    .unwrap_or_else(|| format!("{album_name}_cover_{num:02}"));
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "khinsider".into());
                fields.insert("album".into(), album_json.clone());
                fields.insert("type".into(), "cover".into());
                fields.insert("num".into(), num.to_string());
                fields.insert("filename".into(), cover_stem);
                fields.insert("extension".into(), ext);
                items.push(MediaItem {
                    url: cover_url,
                    fields,
                    referer: Some(page_url.clone()),
                });
            }
        }

        let wanted = preferred_formats(ctx);
        for (idx, song_page_url) in track_row_urls(&html).into_iter().enumerate() {
            let num = idx + 1;
            let song_html = ctx.client.get_text(&song_page_url, &[]).await?;
            for media_url in pick_track_urls(&song_html, wanted.as_deref()) {
                let ext = extension_from_url(&media_url).unwrap_or_else(|| "mp3".to_string());
                let stem = media_url
                    .rsplit('/')
                    .next()
                    .and_then(|s| s.rsplit_once('.').map(|(n, _)| n))
                    .unwrap_or("track")
                    .to_string();
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "khinsider".into());
                fields.insert("album".into(), album_json.clone());
                fields.insert("type".into(), "track".into());
                fields.insert("num".into(), num.to_string());
                fields.insert("filename".into(), stem);
                fields.insert("extension".into(), ext);
                items.push(MediaItem {
                    url: media_url,
                    fields,
                    referer: Some(song_page_url.clone()),
                });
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
    fn route_and_track_parsing() {
        assert_eq!(
            parse_album_slug(
                &Url::parse("https://downloads.khinsider.com/game-soundtracks/album/ost-demo").unwrap()
            )
            .as_deref(),
            Some("ost-demo")
        );

        let list_html = r#"<table id="songlist"><tr><td class="clickable-row album-track-title"><a href="/game-soundtracks/album/ost-demo/01.mp3">1</a></td></tr></table>"#;
        assert_eq!(
            track_row_urls(list_html),
            vec!["https://downloads.khinsider.com/game-soundtracks/album/ost-demo/01.mp3"]
        );

        let track_html = r#"<p class="song-format"><a href="https://dl.khinsider.com/01.flac">FLAC</a></p><p class="song-format"><a href="https://dl.khinsider.com/01.mp3">MP3</a></p>"#;
        let mp3_only = pick_track_urls(track_html, Some(&["mp3".to_string()]));
        assert_eq!(mp3_only, vec!["https://dl.khinsider.com/01.mp3"]);
        let all = pick_track_urls(track_html, None);
        assert_eq!(all.len(), 2);
    }
}
