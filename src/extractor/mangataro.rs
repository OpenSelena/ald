use anyhow::{anyhow, Result};
use async_trait::async_trait;
use md5::{Digest, Md5};
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://mangataro.org";

#[derive(Debug, Clone)]
enum Mode {
    Manga { slug: String },
    Chapter { slug: String, chapter_id: String, segment: String },
}

pub struct MangataroExtractor;

fn trailing_digits(segment: &str) -> Option<String> {
    let start = segment
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_ascii_digit())
        .map(|(idx, c)| idx + c.len_utf8())
        .unwrap_or(0);
    if start < segment.len() {
        segment.get(start..).map(str::to_string)
    } else {
        None
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "mangataro.org" && host != "www.mangataro.org" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["manga", slug] => Some(Mode::Manga {
            slug: (*slug).to_string(),
        }),
        ["read", slug, chapter_segment] => {
            let chapter_id = trailing_digits(chapter_segment)?;
            Some(Mode::Chapter {
                slug: (*slug).to_string(),
                chapter_id,
                segment: (*chapter_segment).to_string(),
            })
        }
        _ => None,
    }
}

fn md5_hex(input: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn civil_from_epoch(secs: i64) -> (i64, u64, u64, u64) {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let hour = (rem / 3600) as u64;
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
    (year, month, day, hour)
}

fn chapter_token(ts: i64) -> String {
    let (year, month, day, hour) = civil_from_epoch(ts);
    let secret = format!("{ts}mng_ch_{year:04}{month:02}{day:02}{hour:02}");
    md5_hex(&secret).chars().take(16).collect()
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_secs() as i64)
        .unwrap_or(0)
}

fn parse_jsonld(html: &str) -> Option<Value> {
    let start_marker = html.find("application/ld+json")?;
    let tag_end = html[start_marker..].find('>')? + start_marker + 1;
    let rest = &html[tag_end..];
    let end = rest.find("</script>")?;
    serde_json::from_str(rest[..end].trim()).ok()
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new("<[^>]*>").unwrap())
}

fn strip_tags(text: &str) -> String {
    let replaced = tag_re().replace_all(text, " ");
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn split_html_text(text: &str) -> Vec<String> {
    tag_re()
        .split(text)
        .map(|piece| unescape_html(piece).trim().to_string())
        .filter(|piece| !piece.is_empty())
        .collect()
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => text
            .split(", ")
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(|item| match item {
                Value::String(text) => Some(text.clone()),
                Value::Object(_) => item
                    .get("name")
                    .or_else(|| item.get("title"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .collect(),
        Some(Value::Object(_)) => value
            .and_then(|item| item.get("name").or_else(|| item.get("title")))
            .and_then(Value::as_str)
            .map(str::to_string)
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn manga_info_fields(html: &str) -> Result<BTreeMap<String, String>> {
    let ld = parse_jsonld(html).ok_or_else(|| anyhow!("mangataro JSON-LD not found"))?;
    let raw_name = ld.get("name").and_then(Value::as_str).unwrap_or("");
    let manga = raw_name.split(" | ").next().unwrap_or(raw_name).trim();
    let manga = manga.strip_prefix("Read ").unwrap_or(manga).trim();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "mangataro".into());
    fields.insert("manga".into(), manga.to_string());
    fields.insert("manga_id".into(), between(html, "data-manga-id=\"", "\"").to_string());
    fields.insert(
        "manga_url".into(),
        ld.get("url").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert(
        "cover".into(),
        ld.get("image").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert("author".into(), string_list(ld.get("author")).join(", "));
    fields.insert("genre".into(), string_list(ld.get("genre")).join(" "));
    fields.insert(
        "status".into(),
        ld.get("status")
            .or_else(|| ld.get("bookStatus"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    );
    fields.insert(
        "description".into(),
        unescape_html(&strip_tags(between(
            html,
            "id=\"description-content-tab\">",
            "</div></div>",
        ))),
    );
    fields.insert(
        "tags".into(),
        split_html_text(between(html, ">Genres</h4>", "</div>")).join(" "),
    );
    fields.insert(
        "publisher".into(),
        unescape_html(&strip_tags(between(html, ">Serialization</h4>", "</div>"))),
    );
    Ok(fields)
}

fn chapter_meta_fields(
    html: &str,
    slug: &str,
    chapter_id: &str,
    manga_fields: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let ld = parse_jsonld(html).ok_or_else(|| anyhow!("mangataro chapter JSON-LD not found"))?;
    let comic = ld
        .get("@graph")
        .and_then(Value::as_array)
        .and_then(|graph| graph.first())
        .unwrap_or(&ld);

    let position = comic.get("position").and_then(Value::as_f64).unwrap_or(0.0);
    let chapter = position.trunc() as i64;
    let minor_value = position - chapter as f64;
    let chapter_minor = if minor_value.abs() > f64::EPSILON {
        let formatted = format!("{:.5}", minor_value);
        let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
        match trimmed.strip_prefix('0') {
            Some(rest) => rest.to_string(),
            None => trimmed.to_string(),
        }
    } else {
        String::new()
    };

    let description = comic
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let parts: Vec<&str> = description.splitn(4, " - ").collect();
    let title = if parts.len() > 3 { parts[1] } else { "" }.to_string();

    let mut fields = manga_fields.clone();
    fields.insert("category".into(), "mangataro".into());
    fields.insert("manga_slug".into(), slug.to_string());
    fields.insert("title".into(), title);
    fields.insert("chapter".into(), chapter.to_string());
    fields.insert("chapter_minor".into(), chapter_minor);
    fields.insert("chapter_id".into(), chapter_id.to_string());
    fields.insert(
        "chapter_url".into(),
        comic.get("url").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert(
        "date".into(),
        comic.get("datePublished").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    fields.insert(
        "date_updated".into(),
        comic.get("dateModified").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    Ok(fields)
}

fn chapter_images(data: &Value) -> Vec<String> {
    data.get("images")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .filter(|url| !url.is_empty())
                .map(|url| join_url(ROOT, url))
                .collect()
        })
        .unwrap_or_default()
}

fn chapter_queue_url(chapter: &Value) -> Option<String> {
    let raw = chapter.get("url")?.as_str()?;
    if raw.is_empty() {
        return None;
    }
    Some(join_url(ROOT, raw))
}

async fn fetch_manga_info(ctx: &Ctx<'_>, slug: &str) -> Result<BTreeMap<String, String>> {
    let html = ctx.client.get_text(&format!("{ROOT}/manga/{slug}"), &[]).await?;
    manga_info_fields(&html)
}

#[async_trait]
impl Extractor for MangataroExtractor {
    fn name(&self) -> &'static str {
        "MangaTaro"
    }

    fn category(&self) -> &'static str {
        "mangataro"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported mangataro URL"))?;
        match mode {
            Mode::Manga { slug } => {
                let info = fetch_manga_info(ctx, &slug).await?;
                let manga_id = info.get("manga_id").cloned().unwrap_or_default();
                let manga_url = info
                    .get("manga_url")
                    .cloned()
                    .unwrap_or_else(|| format!("{ROOT}/manga/{slug}"));
                let headers = [
                    ("Referer", manga_url.as_str()),
                    ("Sec-Fetch-Dest", "empty"),
                    ("Sec-Fetch-Mode", "cors"),
                    ("Sec-Fetch-Site", "same-origin"),
                ];
                let mut queue = Vec::new();
                let mut offset = 0u64;
                for _ in 0..10_000 {
                    let ts = now_secs();
                    let query = Serializer::new(String::new())
                        .append_pair("manga_id", &manga_id)
                        .append_pair("offset", &offset.to_string())
                        .append_pair("limit", "500")
                        .append_pair("order", "DESC")
                        .append_pair("_t", &chapter_token(ts))
                        .append_pair("_ts", &ts.to_string())
                        .finish();
                    let data = ctx
                        .client
                        .get_json(&format!("{ROOT}/auth/manga-chapters?{query}"), &headers)
                        .await?;
                    let chapters = data
                        .get("chapters")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if chapters.is_empty() {
                        break;
                    }
                    for chapter in &chapters {
                        if let Some(queue_url) = chapter_queue_url(chapter) {
                            queue.push(queue_url);
                        }
                    }
                    let has_more = data.get("has_more").and_then(Value::as_bool).unwrap_or(false);
                    if !has_more {
                        break;
                    }
                    let limit = data
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(500)
                        .max(1);
                    offset += limit;
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Chapter { slug, chapter_id, segment } => {
                let page_url = format!("{ROOT}/read/{slug}/{segment}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let manga_fields = fetch_manga_info(ctx, &slug).await?;
                let base_fields = chapter_meta_fields(&html, &slug, &chapter_id, &manga_fields)?;

                let images_url = format!("{ROOT}/auth/chapter-content?chapter_id={chapter_id}");
                let data = ctx.client.get_json(&images_url, &[]).await?;
                let urls = chapter_images(&data);
                let count = urls.len();
                let mut items = Vec::with_capacity(count);
                for (idx, media_url) in urls.into_iter().enumerate() {
                    let num = idx + 1;
                    let mut fields = base_fields.clone();
                    fields.insert("num".into(), num.to_string());
                    fields.insert("page".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert(
                        "filename".into(),
                        format!("{slug}_{chapter_id}_{num:03}"),
                    );
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string()),
                    );
                    items.push(MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(page_url.clone()),
                    });
                }
                Ok(Extraction { items, queue: Vec::new() })
            }
        }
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://mangataro.org/manga/solo-leveling").unwrap()),
            Some(Mode::Manga { .. })
        ));
        assert_eq!(
            trailing_digits("ch123-12345"),
            Some("12345".to_string())
        );
        assert_eq!(trailing_digits("12345"), Some("12345".to_string()));
        assert_eq!(trailing_digits("chapter-12-99"), Some("99".to_string()));
        assert!(parse_mode(&Url::parse("https://mangataro.org/read/solo-leveling/ch1-999").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://example.org/manga/x").unwrap()).is_none());
    }

    #[test]
    fn computes_signed_tokens() {
        assert_eq!(chapter_token(0), "decbec8a1e726a57");
        assert_eq!(chapter_token(1_700_000_000), "86e204ec6bff4315");
    }

    #[test]
    fn parses_manga_and_chapter_pages() {
        let manga_html = concat!(
            "<script type=\"application/ld+json\">",
            "{\"@type\":\"Book\",\"name\":\"Solo Leveling | MangaTaro\",",
            "\"url\":\"https://mangataro.org/manga/solo-leveling\",",
            "\"image\":\"https://img.example/cover.jpg\",",
            "\"author\":{\"name\":\"Chugong\"},\"genre\":[\"Action\",\"Fantasy\"],",
            "\"status\":\"Ongoing\"}</script>",
            "<div data-manga-id=\"77\"></div>",
            "<div id=\"description-content-tab\">A hunter <b>rises</b>.</div></div>",
            "<h4>Genres</h4><div><a>Action</a><a>Fantasy</a></div>",
            "<h4>Serialization</h4><div>KakaoPage</div>"
        );
        let fields = manga_info_fields(manga_html).unwrap();
        assert_eq!(fields["manga"], "Solo Leveling");
        assert_eq!(fields["manga_id"], "77");
        assert_eq!(fields["author"], "Chugong");
        assert_eq!(fields["genre"], "Action Fantasy");
        assert_eq!(fields["tags"], "Action Fantasy");
        assert_eq!(fields["publisher"], "KakaoPage");

        let chapter_html = concat!(
            "<script type=\"application/ld+json\">",
            "{\"@graph\":[{\"position\":12.5,",
            "\"description\":\"Read Solo Leveling - The Rise - Extra - Mangataro\",",
            "\"url\":\"https://mangataro.org/read/solo-leveling/ch12-999\",",
            "\"datePublished\":\"2024-01-02T03:04:05Z\",",
            "\"dateModified\":\"2024-01-03T03:04:05Z\"}]}</script>"
        );
        let chapter_fields =
            chapter_meta_fields(chapter_html, "solo-leveling", "999", &fields).unwrap();
        assert_eq!(chapter_fields["chapter"], "12");
        assert_eq!(chapter_fields["chapter_minor"], ".5");
        assert_eq!(chapter_fields["title"], "The Rise");
        assert_eq!(chapter_fields["chapter_id"], "999");
        assert_eq!(chapter_fields["date"], "2024-01-02T03:04:05Z");
    }

    #[test]
    fn parses_chapter_images_and_queue_urls() {
        let data = json!({"images": ["https://img.example/1.jpg", ""]});
        assert_eq!(chapter_images(&data), vec!["https://img.example/1.jpg".to_string()]);
        assert_eq!(
            chapter_queue_url(&json!({"url": "/read/solo-leveling/ch1-1"})).as_deref(),
            Some("https://mangataro.org/read/solo-leveling/ch1-1")
        );
    }
}
