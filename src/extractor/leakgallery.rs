use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, range_cap, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://leakgallery.com";
const API_ROOT: &str = "https://api.leakgallery.com";
const CDN_ROOT: &str = "https://cdn.leakgallery.com";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    User {
        creator: String,
        mtype: String,
        msort: String,
    },
    Trending {
        period: String,
    },
    Mostliked,
    Post {
        creator: String,
        post_id: String,
    },
}

pub struct LeakgalleryExtractor;

fn video_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"https://cdn\.leakgallery\.com/content[^?#"]*/(?:compressed_)?watermark_[^"]+\.(?:mp4|mov|m4a|webm)"#,
        )
        .unwrap()
    })
}

fn image_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"https://cdn\.leakgallery\.com/content[^?#"]*/watermark_[^"]+\.(?:jpe?g|png)"#)
            .unwrap()
    })
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("leakgallery.com") | Some("www.leakgallery.com")
    )
}

fn is_mtype(s: &str) -> bool {
    matches!(s, "Photos" | "Videos" | "All")
}

fn is_msort(s: &str) -> bool {
    matches!(s, "MostRecent" | "MostViewed" | "MostLiked")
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
        ["trending-medias"] => Some(Mode::Trending {
            period: "Last-Hour".to_string(),
        }),
        ["trending-medias", period]
            if !period.is_empty()
                && period
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') =>
        {
            Some(Mode::Trending {
                period: (*period).to_string(),
            })
        }
        ["most-liked", ..] => Some(Mode::Mostliked),
        ["random", "medias", ..] => None,
        [creator, post_id, ..]
            if !matches!(*creator, "trending-medias" | "most-liked")
                && !post_id.is_empty()
                && post_id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Post {
                creator: (*creator).to_string(),
                post_id: (*post_id).to_string(),
            })
        }
        [creator] if !matches!(*creator, "trending-medias" | "most-liked") => Some(Mode::User {
            creator: (*creator).to_string(),
            mtype: "All".to_string(),
            msort: "MostRecent".to_string(),
        }),
        [creator, seg1] if !matches!(*creator, "trending-medias" | "most-liked") => {
            if is_mtype(seg1) {
                Some(Mode::User {
                    creator: (*creator).to_string(),
                    mtype: (*seg1).to_string(),
                    msort: "MostRecent".to_string(),
                })
            } else if is_msort(seg1) {
                Some(Mode::User {
                    creator: (*creator).to_string(),
                    mtype: "All".to_string(),
                    msort: (*seg1).to_string(),
                })
            } else {
                None
            }
        }
        [creator, mtype, msort]
            if !matches!(*creator, "trending-medias" | "most-liked")
                && is_mtype(mtype)
                && is_msort(msort) =>
        {
            Some(Mode::User {
                creator: (*creator).to_string(),
                mtype: (*mtype).to_string(),
                msort: (*msort).to_string(),
            })
        }
        _ => None,
    }
}

fn scalar_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn filename_stem_from_url(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut s| s.next_back())
                .map(str::to_string)
        })
        .map(|seg| match seg.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 => {
                stem.to_string()
            }
            _ => seg,
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "file".to_string())
}

fn build_user_api_url(creator: &str, pnum: u32, mtype: &str, msort: &str) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("type", mtype);
    ser.append_pair("sort", msort);
    format!("{API_ROOT}/profile/{creator}/{pnum}?{}", ser.finish())
}

fn parse_medias_page(
    json: &Value,
    creator_override: Option<&str>,
    seen_paths: &mut HashSet<String>,
) -> Option<Vec<MediaItem>> {
    if json.is_null() {
        return None;
    }
    let arr = if let Some(inner) = json.get("medias") {
        inner.as_array()?
    } else {
        json.as_array()?
    };
    if arr.is_empty() {
        return None;
    }

    let mut items = Vec::new();
    for media in arr {
        let Some(path) = media.get("file_path").and_then(Value::as_str) else {
            continue;
        };
        if path.is_empty() || !seen_paths.insert(path.to_string()) {
            continue;
        }
        let creator = creator_override
            .map(str::to_string)
            .unwrap_or_else(|| {
                media
                    .pointer("/profile/username")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("unknown")
                    .to_string()
            });
        let media_url = format!("{CDN_ROOT}/{path}");
        let stem = filename_stem_from_url(&media_url);
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let id = media
            .get("id")
            .and_then(scalar_string)
            .unwrap_or_else(|| stem.clone());

        let mut fields = BTreeMap::new();
        if let Some(obj) = media.as_object() {
            for (k, v) in obj {
                if let Some(s) = scalar_string(v) {
                    fields.insert(k.clone(), s);
                }
            }
        }
        fields.insert("category".into(), "leakgallery".into());
        fields.insert("id".into(), id.clone());
        fields.insert("creator".into(), creator);
        fields.insert("url".into(), media_url.clone());
        fields.insert("filename".into(), stem.clone());
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/")),
        });
    }
    Some(items)
}

fn parse_post_page(creator: &str, post_id: &str, page: &str, page_url: &str) -> Vec<MediaItem> {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for cap in video_re()
        .find_iter(page)
        .chain(image_re().find_iter(page))
    {
        let u = cap.as_str().to_string();
        if seen.insert(u.clone()) {
            urls.push(u);
        }
    }

    let mut items = Vec::with_capacity(urls.len());
    for media_url in urls {
        let stem = filename_stem_from_url(&media_url);
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "leakgallery".into());
        fields.insert("id".into(), post_id.to_string());
        fields.insert("creator".into(), creator.to_string());
        fields.insert("url".into(), media_url.clone());
        fields.insert("filename".into(), stem.clone());
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

async fn paginate_api(
    ctx: &Ctx<'_>,
    kind: Mode,
) -> Result<Vec<MediaItem>> {
    let creator_override = match &kind {
        Mode::User { creator, .. } => Some(creator.clone()),
        _ => None,
    };
    let mut items = Vec::new();
    let mut seen_paths = HashSet::new();

    for pnum in 1u32..=1000 {
        let api_url = match &kind {
            Mode::User {
                creator,
                mtype,
                msort,
            } => build_user_api_url(creator, pnum, mtype, msort),
            Mode::Trending { period } => format!("{API_ROOT}/popular/media/{period}/{pnum}"),
            Mode::Mostliked => format!("{API_ROOT}/most-liked/{pnum}"),
            Mode::Post { .. } => unreachable!(),
        };
        let (status, body) = ctx.client.get_text_status(&api_url, &[]).await?;
        if !(200..300).contains(&status) {
            if pnum == 1 && status != 404 {
                bail!("GET {api_url} failed with status {status}");
            }
            break;
        }
        let Ok(json) = serde_json::from_str::<Value>(&body) else {
            break;
        };
        let Some(batch) = parse_medias_page(&json, creator_override.as_deref(), &mut seen_paths) else {
            break;
        };
        if batch.is_empty() {
            break;
        }
        items.extend(batch);
        if range_cap(ctx).is_some_and(|cap| items.len() >= cap) {
            break;
        }
    }

    Ok(items)
}

#[async_trait]
impl Extractor for LeakgalleryExtractor {
    fn name(&self) -> &'static str {
        "LeakGallery"
    }

    fn category(&self) -> &'static str {
        "leakgallery"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{creator}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{creator}_{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported leakgallery URL: {url}"))?;
        let items = match mode {
            Mode::Post { creator, post_id } => {
                let page_url = format!("{ROOT}/{creator}/{post_id}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                parse_post_page(&creator, &post_id, &page, &page_url)
            }
            other => paginate_api(ctx, other).await?,
        };
        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_leakgallery_routes() {
        assert_eq!(
            parse_mode(&Url::parse("https://leakgallery.com/alice/Photos/MostLiked").unwrap()),
            Some(Mode::User {
                creator: "alice".into(),
                mtype: "Photos".into(),
                msort: "MostLiked".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://leakgallery.com/trending-medias/Week").unwrap()),
            Some(Mode::Trending {
                period: "Week".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://leakgallery.com/most-liked").unwrap()),
            Some(Mode::Mostliked)
        );
        assert_eq!(
            parse_mode(&Url::parse("https://leakgallery.com/alice/12345").unwrap()),
            Some(Mode::Post {
                creator: "alice".into(),
                post_id: "12345".into(),
            })
        );
        assert!(parse_mode(&Url::parse("https://leakgallery.com/random/medias").unwrap()).is_none());
    }

    #[test]
    fn parses_api_and_post_html() {
        let api = json!({
            "medias": [
                {"id": 10, "file_path": "content/a/img1.jpg", "profile": {"username": "bob"}},
                {"id": 11, "file_path": "content/a/vid1.mp4"}
            ]
        });
        let mut seen = HashSet::new();
        let items = parse_medias_page(&api, None, &mut seen).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn.leakgallery.com/content/a/img1.jpg");
        assert_eq!(items[0].fields["creator"], "bob");
        assert_eq!(items[1].fields["creator"], "unknown");
        assert_eq!(items[1].fields["extension"], "mp4");

        let post_html = r#"
            <video src="https://cdn.leakgallery.com/content/u/compressed_watermark_1.mp4"></video>
            <img src="https://cdn.leakgallery.com/content/u/watermark_2.jpeg">
        "#;
        let post_items = parse_post_page(
            "alice",
            "999",
            post_html,
            "https://leakgallery.com/alice/999",
        );
        assert_eq!(post_items.len(), 2);
        assert_eq!(post_items[0].fields["extension"], "mp4");
        assert_eq!(post_items[1].fields["extension"], "jpeg");
    }
}
