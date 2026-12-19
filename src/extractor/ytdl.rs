use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{Ctx, Extractor, Extraction, MediaItem};

pub struct YtdlExtractor;

fn video_id(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match host.as_str() {
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            if segments.first() == Some(&"watch") {
                return url
                    .query_pairs()
                    .find(|(k, _)| k == "v")
                    .map(|(_, v)| v.into_owned());
            }
            match segments.as_slice() {
                ["shorts", id] | ["live", id] | ["embed", id] => Some((*id).to_string()),
                _ => None,
            }
        }
        "youtu.be" => segments.first().map(|id| (*id).to_string()),
        "vimeo.com" | "www.vimeo.com" => segments
            .first()
            .filter(|id| id.chars().all(|c| c.is_ascii_digit()))
            .map(|id| (*id).to_string()),
        "twitch.tv" | "www.twitch.tv" => match segments.as_slice() {
            [_, "clip", id] => Some((*id).to_string()),
            ["videos", id] => Some((*id).to_string()),
            _ => None,
        },
        "dailymotion.com" | "www.dailymotion.com" => match segments.as_slice() {
            ["video", id] => Some((*id).to_string()),
            _ => None,
        },
        _ => None,
    }
}

#[async_trait]
impl Extractor for YtdlExtractor {
    fn name(&self) -> &'static str {
        "yt-dlp (YouTube, Vimeo, Twitch, Dailymotion)"
    }

    fn category(&self) -> &'static str {
        "ytdl"
    }

    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let host = url.host_str().unwrap_or("").to_ascii_lowercase();
        let generic_mode = ctx
            .config
            .extractor_value("ytdl", "generic")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("force"));
        let allow_generic = ctx
            .config
            .extractor_bool("ytdl", "generic", true);
        let site_key = match host.as_str() {
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be" => "Youtube",
            "vimeo.com" | "www.vimeo.com" => "Vimeo",
            "twitch.tv" | "www.twitch.tv" => "Twitch",
            "dailymotion.com" | "www.dailymotion.com" => "Dailymotion",
            _ => "Generic",
        };
        let extractor_key = if generic_mode { "Generic" } else { site_key };
        if extractor_key == "Generic" && !allow_generic {
            return Err(anyhow!("ytdl: generic extractor is disabled"));
        }
        let id = if generic_mode {
            None
        } else {
            video_id(&url)
        }
        .unwrap_or_else(|| {
            url.path_segments()
                .and_then(|mut segments| segments.rfind(|s| !s.is_empty()).map(str::to_string))
                .and_then(|name| name.rsplit_once('.').map(|(stem, _)| stem.to_string()))
                .unwrap_or_else(|| "video".to_string())
        });
        let generic_category = extractor_key == "Generic"
            && ctx
                .config
                .extractor_bool("ytdl", "generic-category", true);
        let subcategory = if generic_category {
            url.host_str().unwrap_or("generic").to_string()
        } else {
            extractor_key.to_string()
        };
        let category = if generic_category {
            "ytdl-generic"
        } else {
            "ytdl"
        };
        let title = id.clone();
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), category.to_string());
        fields.insert("subcategory".into(), subcategory);
        fields.insert("extractor_key".into(), extractor_key.to_string());
        fields.insert("id".into(), id.clone());
        fields.insert("title".into(), title);
        fields.insert("filename".into(), id);
        fields.insert("extension".into(), "mp4".into());
        fields.insert("url".into(), url.to_string());
        Ok(Extraction {
            items: vec![MediaItem {
                url: format!("ytdl:{}", url),
                fields,
                referer: None,
            }],
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{subcategory}"
    }

    fn filename_format(&self) -> &'static str {
        "{title}-{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{extractor_key} {id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_video_urls() {
        assert_eq!(
            video_id(&Url::parse("https://www.youtube.com/watch?v=abc123").unwrap()).as_deref(),
            Some("abc123")
        );
        assert_eq!(
            video_id(&Url::parse("https://youtu.be/xyz789").unwrap()).as_deref(),
            Some("xyz789")
        );
        assert_eq!(
            video_id(&Url::parse("https://www.youtube.com/shorts/qqq").unwrap()).as_deref(),
            Some("qqq")
        );
        assert_eq!(
            video_id(&Url::parse("https://vimeo.com/123456").unwrap()).as_deref(),
            Some("123456")
        );
        assert!(video_id(&Url::parse("https://www.youtube.com/@channel").unwrap()).is_none());
        assert!(video_id(&Url::parse("https://example.org/watch?v=1").unwrap()).is_none());
    }
}
