use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Gallery { root: String, path: String },
    User { root: String, username: String },
}

pub struct XhamsterExtractor;

fn host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:[a-zA-Z0-9_-]+\.)?xhamster(?:\d?\.(?:com|one|desi)|\.porncache\.net)$")
            .unwrap()
    })
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !host_re().is_match(&host) {
        return None;
    }
    let root = format!("https://{host}");
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["photos", "gallery", slug, ..] if !slug.is_empty() => Some(Mode::Gallery {
            root,
            path: format!("/photos/gallery/{slug}"),
        }),
        ["users", username] | ["users", username, "photos"] if !username.is_empty() => {
            Some(Mode::User {
                root,
                username: (*username).to_string(),
            })
        }
        _ => None,
    }
}

fn unix_to_iso8601(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let rem = ts.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn value_as_string(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn extract_initials_json(html: &str) -> Result<Value> {
    let raw = between(html, "window.initials=", "</script>")
        .trim_end_matches(['\n', '\r', ';', ' ', '\t']);
    if raw.is_empty() {
        return Err(anyhow!("xhamster: window.initials JSON not found"));
    }
    Ok(serde_json::from_str(raw)?)
}

fn gallery_base_fields(data: &Value) -> BTreeMap<String, String> {
    let gallery = data.get("galleryPage").unwrap_or(&Value::Null);
    let info = gallery.get("infoProps").unwrap_or(&Value::Null);
    let model = gallery.get("galleryModel").unwrap_or(&Value::Null);
    let author = info.get("authorInfoProps").unwrap_or(&Value::Null);
    let rating = model.get("rating").unwrap_or(&Value::Null);

    let tags = info
        .get("categoriesTags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t.get("label").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();

    let date = model
        .get("created")
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .map(unix_to_iso8601)
        .unwrap_or_default();

    let verified = author
        .get("verified")
        .is_some_and(|v| match v {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_u64().unwrap_or(0) > 0,
            Value::String(s) => !s.is_empty() && s != "0" && s != "false",
            _ => false,
        });

    let mut fields = BTreeMap::new();
    let user_id = model.get("userId").map(value_as_string).unwrap_or_default();
    let user_url = author
        .get("authorLink")
        .map(value_as_string)
        .unwrap_or_default();
    let user_name = author
        .get("authorName")
        .map(value_as_string)
        .unwrap_or_default();
    fields.insert("category".into(), "xhamster".into());
    fields.insert("user_id".into(), user_id.clone());
    fields.insert("user_url".into(), user_url.clone());
    fields.insert("user_name".into(), user_name.clone());
    fields.insert(
        "user".into(),
        serde_json::json!({"id": user_id, "name": user_name, "url": user_url}).to_string(),
    );
    fields.insert("verified".into(), verified.to_string());
    fields.insert(
        "subscribers".into(),
        info.get("subscribeButtonProps")
            .and_then(|s| s.get("subscribers"))
            .map(value_as_string)
            .unwrap_or_default(),
    );
    let gallery_id = gallery.get("id").map(value_as_string).unwrap_or_default();
    let gallery_title = model.get("title").map(value_as_string).unwrap_or_default();
    fields.insert("gallery_id".into(), gallery_id.clone());
    fields.insert(
        "gallery".into(),
        serde_json::json!({"id": gallery_id, "title": gallery_title}).to_string(),
    );
    fields.insert("tags".into(), tags);
    fields.insert("date".into(), date);
    fields.insert(
        "views".into(),
        model.get("views").map(value_as_string).unwrap_or_default(),
    );
    fields.insert(
        "likes".into(),
        rating.get("likes").map(value_as_string).unwrap_or_default(),
    );
    fields.insert(
        "dislikes".into(),
        rating
            .get("dislikes")
            .map(value_as_string)
            .unwrap_or_default(),
    );
    fields.insert("gallery_title".into(), gallery_title);
    fields.insert(
        "description".into(),
        model
            .get("description")
            .map(value_as_string)
            .unwrap_or_default(),
    );
    fields.insert(
        "thumbnail".into(),
        model
            .get("thumbURL")
            .map(value_as_string)
            .unwrap_or_default(),
    );
    fields.insert(
        "count".into(),
        gallery
            .get("photosCount")
            .map(value_as_string)
            .unwrap_or_default(),
    );
    fields
}

fn collect_page_photos(
    data: &Value,
    root: &str,
    referer: &str,
    base_fields: &BTreeMap<String, String>,
    items: &mut Vec<MediaItem>,
    seen_urls: &mut HashSet<String>,
) -> Option<String> {
    if let Some(photos) = data
        .pointer("/photosGalleryModel/photos")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .or_else(|| {
            data.pointer("/galleryPage/photoItems")
                .and_then(Value::as_array)
        })
    {
        for photo in photos {
            let Some(raw_url) = photo
                .get("imageURL")
                .or_else(|| photo.get("imgSrc"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let media_url = join_url(root, raw_url);
            if !seen_urls.insert(media_url.clone()) {
                continue;
            }
            let num = items.len() + 1;
            let photo_id = photo
                .get("id")
                .map(value_as_string)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| num.to_string());

            let mut fields = base_fields.clone();
            fields.insert("id".into(), photo_id.clone());
            fields.insert("num".into(), num.to_string());
            fields.insert("filename".into(), format!("{num:03}_{photo_id}"));
            fields.insert("extension".into(), "webp".into());

            items.push(MediaItem {
                url: media_url,
                fields,
                referer: Some(referer.to_string()),
            });
        }
    }

    let pagination = data
        .get("galleryPage")
        .and_then(|g| g.get("paginationProps"))?;
    let current = pagination.get("currentPageNumber").and_then(Value::as_u64)?;
    let last = pagination.get("lastPageNumber").and_then(Value::as_u64)?;
    if current >= last {
        return None;
    }
    let template = pagination
        .get("pageLinkTemplate")
        .and_then(Value::as_str)?;
    let count = template.chars().count();
    if count < 3 {
        return None;
    }
    let prefix: String = template.chars().take(count - 3).collect();
    Some(join_url(root, &format!("{prefix}{}", current + 1)))
}

fn parse_user_page(html: &str, root: &str) -> (Vec<String>, Option<String>) {
    let mut galleries = Vec::new();
    let mut rest = html;
    let marker = " role-pop\" href=\"";
    while let Some(pos) = rest.find(marker) {
        rest = &rest[pos + marker.len()..];
        let Some(end) = rest.find('"') else {
            break;
        };
        let href = &rest[..end];
        if !href.is_empty() {
            galleries.push(join_url(root, &unescape_html(href)));
        }
        rest = &rest[end + 1..];
    }

    let next_raw = between(rest, "data-page=\"next\" href=\"", "\"");
    let next_url = if next_raw.is_empty() {
        None
    } else {
        Some(join_url(root, &unescape_html(next_raw)))
    };
    (galleries, next_url)
}

#[async_trait]
impl Extractor for XhamsterExtractor {
    fn name(&self) -> &'static str {
        "xHamster"
    }

    fn category(&self) -> &'static str {
        "xhamster"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[name]}/{gallery[id]} {gallery[title]}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported xhamster URL"))?;
        match mode {
            Mode::Gallery { root, path } => {
                let first_url = format!("{root}{path}");
                let first_html = ctx.client.get_text(&first_url, &[]).await?;
                let mut data = extract_initials_json(&first_html)?;
                let base_fields = gallery_base_fields(&data);

                let mut items = Vec::new();
                let mut seen_urls = HashSet::new();
                let mut seen_pages = HashSet::from([first_url.clone()]);
                let mut page_url = first_url;

                for _ in 0..500 {
                    let Some(next_url) = collect_page_photos(
                        &data,
                        &root,
                        &page_url,
                        &base_fields,
                        &mut items,
                        &mut seen_urls,
                    ) else {
                        break;
                    };
                    if !seen_pages.insert(next_url.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&next_url, &[]).await?;
                    data = extract_initials_json(&html)?;
                    page_url = next_url;
                }

                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::User { root, username } => {
                let mut page_url = format!("{root}/users/{username}/photos");
                let mut queue = Vec::new();
                let mut seen_pages = HashSet::new();
                let mut seen_galleries = HashSet::new();

                for _ in 0..500 {
                    if !seen_pages.insert(page_url.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    let (galleries, next_url) = parse_user_page(&html, &root);
                    for g in galleries {
                        if seen_galleries.insert(g.clone()) {
                            queue.push(g);
                        }
                    }
                    match next_url {
                        Some(next) if next != page_url => page_url = next,
                        _ => break,
                    }
                }

                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://xhamster.com/photos/gallery/12345").unwrap()),
            Some(Mode::Gallery { ref path, .. }) if path == "/photos/gallery/12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fr.xhamster2.one/photos/gallery/slug-999").unwrap()),
            Some(Mode::Gallery { ref root, .. }) if root == "https://fr.xhamster2.one"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://xhamster.com/users/alice/photos").unwrap()),
            Some(Mode::User { ref username, .. }) if username == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://xhamster.porncache.net/users/bob").unwrap()),
            Some(Mode::User { ref username, .. }) if username == "bob"
        ));
        assert!(parse_mode(&Url::parse("https://xhamster.com/videos/123").unwrap()).is_none());
    }

    #[test]
    fn parses_initials_json_and_user_page() {
        let html = r#"
            <script>window.initials={"galleryPage":{"id":"77","photosCount":2,"infoProps":{"authorInfoProps":{"authorLink":"https://xhamster.com/users/alice","authorName":"Alice","verified":true},"subscribeButtonProps":{"subscribers":42},"categoriesTags":[{"label":"Portrait"}]},"galleryModel":{"userId":"5","created":1700000000,"views":100,"rating":{"likes":9,"dislikes":1},"title":"Demo","description":"Desc","thumbURL":"https://cdn/t.jpg"},"paginationProps":{"currentPageNumber":1,"lastPageNumber":2,"pageLinkTemplate":"https://xhamster.com/photos/gallery/77/{#}"}},"photosGalleryModel":{"photos":[{"id":501,"imageURL":"https://cdn/1.jpg"},{"id":502,"imageURL":"https://cdn/2.jpg"}]}};</script>
        "#;
        let data = extract_initials_json(html).unwrap();
        let base = gallery_base_fields(&data);
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let next = collect_page_photos(
            &data,
            "https://xhamster.com",
            "https://xhamster.com/photos/gallery/77",
            &base,
            &mut items,
            &mut seen,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["user_name"], "Alice");
        assert_eq!(items[0].fields["date"], "2023-11-14T22:13:20Z");
        assert_eq!(items[0].fields["extension"], "webp");
        assert_eq!(
            next.as_deref(),
            Some("https://xhamster.com/photos/gallery/77/2")
        );

        let user_html = r#"
            <a class="thumb role-pop" href="/photos/gallery/10">10</a>
            <a class="thumb role-pop" href="https://xhamster.com/photos/gallery/11">11</a>
            <a data-page="next" href="/users/alice/photos/2">Next</a>
        "#;
        let (gals, nxt) = parse_user_page(user_html, "https://xhamster.com");
        assert_eq!(gals.len(), 2);
        assert_eq!(
            nxt.as_deref(),
            Some("https://xhamster.com/users/alice/photos/2")
        );

        let item_html = r#"<script>window.initials={"galleryPage":{"id":"88","photosCount":1,"infoProps":{"authorInfoProps":{"authorName":"Bob"}},"galleryModel":{"title":"NewLayout"},"photoItems":[{"id":601,"imgSrc":"https://cdn/new.jpg"}]}};</script>"#;
        let item_data = extract_initials_json(item_html).unwrap();
        let item_base = gallery_base_fields(&item_data);
        let mut photo_items = Vec::new();
        let mut seen_urls = HashSet::new();
        collect_page_photos(
            &item_data,
            "https://xhamster.com",
            "https://xhamster.com/photos/gallery/88",
            &item_base,
            &mut photo_items,
            &mut seen_urls,
        );
        assert_eq!(photo_items.len(), 1);
        assert_eq!(photo_items[0].url, "https://cdn/new.jpg");
    }
}
