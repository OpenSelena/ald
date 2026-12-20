use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://danke.moe";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Chapter { slug: String, ch: String },
    Manga { slug: String },
}

pub struct DankefuerslesenExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("danke.moe") | Some("www.danke.moe")
    )
}

fn is_word_dash(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["read" | "reader", "manga" | "series", slug, ch, ..]
            if is_word_dash(slug) && is_word_dash(ch) =>
        {
            Some(Mode::Chapter {
                slug: (*slug).to_string(),
                ch: (*ch).to_string(),
            })
        }
        ["read" | "reader", "manga" | "series", slug] if is_word_dash(slug) => Some(Mode::Manga {
            slug: (*slug).to_string(),
        }),
        _ => None,
    }
}

fn epoch_to_iso(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn value_as_str(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn parse_chapter_items(
    manga: &Value,
    slug: &str,
    ch: &str,
    zip_mode: bool,
    page_reverse: bool,
) -> Result<Vec<MediaItem>> {
    let (chapter_str, ch_lookup, minor) = if let Some((maj, min)) = ch.rsplit_once('-') {
        (maj.to_string(), ch.replace('-', "."), format!(".{min}"))
    } else {
        (ch.to_string(), ch.to_string(), String::new())
    };
    let chapter_num = chapter_str
        .parse::<i64>()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "0".to_string());

    let data = manga
        .get("chapters")
        .and_then(|c| c.get(&ch_lookup))
        .ok_or_else(|| anyhow!("chapter {ch_lookup} not found for {slug}"))?;

    let (group_id, files_val) = data
        .get("groups")
        .and_then(Value::as_object)
        .and_then(|m| m.iter().next())
        .ok_or_else(|| anyhow!("no release groups for chapter {ch_lookup}"))?;

    let manga_title = value_as_str(manga.get("title"));
    let manga_slug = {
        let s = value_as_str(manga.get("slug"));
        if s.is_empty() {
            slug.to_string()
        } else {
            s
        }
    };
    let title = value_as_str(data.get("title"));
    let volume = value_as_str(data.get("volume"))
        .parse::<i64>()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "0".to_string());
    let group_name = manga
        .get("groups")
        .and_then(|g| g.get(group_id))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date = data
        .get("release_date")
        .and_then(|r| r.get(group_id))
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
        .map(epoch_to_iso)
        .unwrap_or_default();

    let mut base_fields = BTreeMap::new();
    base_fields.insert("category".into(), "dankefuerslesen".into());
    base_fields.insert("manga".into(), manga_title.clone());
    base_fields.insert("manga_slug".into(), manga_slug.clone());
    base_fields.insert("author".into(), value_as_str(manga.get("author")));
    base_fields.insert("artist".into(), value_as_str(manga.get("artist")));
    base_fields.insert("description".into(), value_as_str(manga.get("description")));
    base_fields.insert("title".into(), title.clone());
    base_fields.insert("volume".into(), volume.clone());
    base_fields.insert("chapter".into(), chapter_num.clone());
    base_fields.insert("chapter_minor".into(), minor.clone());
    base_fields.insert("group".into(), group_name);
    base_fields.insert(
        "group_id".into(),
        group_id
            .parse::<i64>()
            .map(|n| n.to_string())
            .unwrap_or_else(|_| group_id.clone()),
    );
    base_fields.insert("date".into(), date);

    let referer = Some(format!("{ROOT}/read/manga/{slug}/{ch}/1/"));

    if zip_mode {
        let mut fields = base_fields;
        let vol_prefix = if volume != "0" && !volume.is_empty() {
            format!("v{volume:0>2} ")
        } else {
            String::new()
        };
        let title_suffix = if title.is_empty() {
            String::new()
        } else {
            format!(" - {title}")
        };
        fields.insert("type".into(), "archive".into());
        fields.insert("page".into(), "0".into());
        fields.insert("extension".into(), "zip".into());
        fields.insert(
            "filename".into(),
            format!("{vol_prefix}c{chapter_num:0>3}{minor}{title_suffix}"),
        );
        return Ok(vec![MediaItem {
            url: format!("{ROOT}/api/download_chapter/{slug}/{ch}/"),
            fields,
            referer,
        }]);
    }

    let folder = value_as_str(data.get("folder"));
    let base_url = format!("{ROOT}/media/manga/{slug}/chapters/{folder}/{group_id}/");
    let files: Vec<String> = files_val
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let count = files.len();

    let mut items = Vec::with_capacity(count);
    for (idx, file) in files.into_iter().enumerate() {
        let page_num = if page_reverse { count - idx } else { idx + 1 };
        let media_url = format!("{base_url}{file}");
        let mut fields = base_fields.clone();
        fields.insert("count".into(), count.to_string());
        fields.insert("page".into(), page_num.to_string());
        fields.insert(
            "filename".into(),
            format!("{manga_title}_c{chapter_num:0>3}{minor}_{page_num:03}"),
        );
        fields.insert(
            "extension".into(),
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string()),
        );
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: referer.clone(),
        });
    }
    Ok(items)
}

fn parse_chapter_sort_key(key: &str) -> (u8, i64, i64, String) {
    let (maj, min) = key.split_once('.').unwrap_or((key, "0"));
    if let (Ok(a), Ok(b)) = (maj.parse::<i64>(), min.parse::<i64>()) {
        (0, a, b, key.to_string())
    } else {
        (1, 0, 0, key.to_string())
    }
}

fn parse_manga_chapters(manga: &Value, fallback_slug: &str, chapter_reverse: bool) -> Vec<String> {
    let slug = manga
        .get("slug")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_slug);
    let Some(chapters_obj) = manga.get("chapters").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = chapters_obj.keys().cloned().collect();
    keys.sort_by_key(|k| parse_chapter_sort_key(k));
    if chapter_reverse {
        keys.reverse();
    }
    keys.into_iter()
        .map(|ch| {
            let ch_url = ch.replace('.', "-");
            format!("{ROOT}/read/manga/{slug}/{ch_url}/1/")
        })
        .collect()
}

#[async_trait]
impl Extractor for DankefuerslesenExtractor {
    fn name(&self) -> &'static str {
        "Danke fürs Lesen"
    }

    fn category(&self) -> &'static str {
        "dankefuerslesen"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}"
    }

    fn filename_format(&self) -> &'static str {
        "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{manga}_{chapter}{chapter_minor}_{page}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported danke.moe URL"))?;
        match mode {
            Mode::Chapter { slug, ch } => {
                let api_url = format!("{ROOT}/api/series/{slug}/");
                let manga = ctx.client.get_json(&api_url, &[]).await?;
                let zip_mode = ctx
                    .config
                    .extractor_value("dankefuerslesen", "zip")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let page_reverse = ctx
                    .config
                    .extractor_value("dankefuerslesen", "page-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(Extraction {
                    items: parse_chapter_items(&manga, &slug, &ch, zip_mode, page_reverse)?,
                    queue: Vec::new(),
                })
            }
            Mode::Manga { slug } => {
                let api_url = format!("{ROOT}/api/series/{slug}/");
                let manga = ctx.client.get_json(&api_url, &[]).await?;
                let chapter_reverse = ctx
                    .config
                    .extractor_value("dankefuerslesen", "chapter-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_manga_chapters(&manga, &slug, chapter_reverse),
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
        assert_eq!(
            parse_mode(&Url::parse("https://danke.moe/read/manga/TITLE/123-5/1/").unwrap()),
            Some(Mode::Chapter {
                slug: "TITLE".into(),
                ch: "123-5".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://danke.moe/reader/series/my-series/").unwrap()),
            Some(Mode::Manga {
                slug: "my-series".into(),
            })
        );
        assert!(parse_mode(&Url::parse("https://danke.moe/").unwrap()).is_none());
    }

    #[test]
    fn parses_api_chapter_and_manga() {
        let manga = json!({
            "title": "Test Manga",
            "slug": "test-manga",
            "author": "AuthorA",
            "artist": "ArtistB",
            "description": "Desc",
            "groups": {"1": "Group A & Group B"},
            "chapters": {
                "2": {
                    "title": "Two",
                    "volume": "1",
                    "folder": "002",
                    "release_date": {"1": 1700000000},
                    "groups": {"1": ["01.png"]}
                },
                "1.5": {
                    "title": "Extra",
                    "volume": "1",
                    "folder": "001_5",
                    "release_date": {"1": 1699999900},
                    "groups": {"1": ["a.jpg", "b.jpg"]}
                }
            }
        });
        let items = parse_chapter_items(&manga, "test-manga", "1-5", false, false).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://danke.moe/media/manga/test-manga/chapters/001_5/1/a.jpg"
        );
        assert_eq!(items[0].fields["chapter"], "1");
        assert_eq!(items[0].fields["chapter_minor"], ".5");
        assert_eq!(items[0].fields["filename"], "Test Manga_c001.5_001");

        let zip_items = parse_chapter_items(&manga, "test-manga", "1-5", true, false).unwrap();
        assert_eq!(zip_items.len(), 1);
        assert_eq!(
            zip_items[0].url,
            "https://danke.moe/api/download_chapter/test-manga/1-5/"
        );
        assert_eq!(zip_items[0].fields["extension"], "zip");

        assert_eq!(
            parse_manga_chapters(&manga, "test-manga", false),
            vec![
                "https://danke.moe/read/manga/test-manga/1-5/1/",
                "https://danke.moe/read/manga/test-manga/2/1/",
            ]
        );
    }
}
