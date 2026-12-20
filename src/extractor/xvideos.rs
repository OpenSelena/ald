use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.xvideos.com";

#[derive(Debug, Clone)]
enum Mode {
    Gallery { user: String, gallery_id: String },
    User { user: String },
}

pub struct XvideosExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("xvideos.com" | "www.xvideos.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let prefix = *segments.first()?;
    if !matches!(
        prefix,
        "profiles" | "channels" | "amateur-channels" | "model-channels"
    ) {
        return None;
    }
    match segments.as_slice() {
        [_, user, "photos", gid, ..]
            if !user.is_empty() && !gid.is_empty() && gid.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Gallery {
                user: (*user).to_string(),
                gallery_id: (*gid).to_string(),
            })
        }
        [_, user] if !user.is_empty() => Some(Mode::User {
            user: (*user).to_string(),
        }),
        _ => None,
    }
}

fn advance_between<'a>(cursor: &mut &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = cursor.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &cursor[start..];
    match rest.find(end) {
        Some(stop) => {
            *cursor = &rest[stop + end.len()..];
            &rest[..stop]
        }
        None => "",
    }
}

fn parse_gallery_metadata(
    html: &str,
    user: &str,
    gallery_id: &str,
) -> BTreeMap<String, String> {
    let mut cursor = html;
    let user_id = advance_between(&mut cursor, "\"id_user\":", ",").trim().to_string();
    let display = unescape_html(advance_between(&mut cursor, "\"display\":\"", "\""));
    let sex = advance_between(&mut cursor, "\"sex\":\"", "\"").to_string();
    let raw_title = advance_between(&mut cursor, "\"title\":\"", "\"");
    let title = unescape_html(raw_title);
    let description = unescape_html(
        advance_between(&mut cursor, "<small class=\"mobile-hide\">", "</small>").trim(),
    );
    let tags = unescape_html(
        advance_between(&mut cursor, "<em>Tagged:</em>", "<").trim(),
    );

    let mut fields = BTreeMap::new();
    let gallery_title = if title.is_empty() {
        gallery_id.to_string()
    } else {
        title
    };
    fields.insert("category".into(), "xvideos".into());
    fields.insert("user_id".into(), user_id.clone());
    fields.insert("user_display".into(), display.clone());
    fields.insert("user_sex".into(), sex.clone());
    fields.insert("user_name".into(), user.to_string());
    fields.insert("user_description".into(), description);
    fields.insert(
        "user".into(),
        serde_json::json!({
            "id": user_id,
            "name": user,
            "display": display,
            "sex": sex,
        })
        .to_string(),
    );
    fields.insert("gallery_id".into(), gallery_id.to_string());
    fields.insert(
        "gallery".into(),
        serde_json::json!({
            "id": gallery_id,
            "title": gallery_title,
        })
        .to_string(),
    );
    fields.insert("gallery_title".into(), gallery_title);
    fields.insert("tags".into(), tags);
    fields
}

fn extract_gallery_images(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = html;
    let marker = "<a class=\"embed-responsive-item\" href=\"";
    while let Some(pos) = rest.find(marker) {
        rest = &rest[pos + marker.len()..];
        let Some(end) = rest.find('"') else {
            break;
        };
        let href = &rest[..end];
        if !href.is_empty() {
            urls.push(join_url(ROOT, &unescape_html(href)));
        }
        rest = &rest[end + 1..];
    }
    urls
}

fn extract_next_page_path(html: &str) -> Option<String> {
    let next_pos = html.find(">Next</")?;
    let prefix = &html[..next_pos];
    let href_start = prefix.rfind(" href=\"")? + 7;
    let rest = &prefix[href_start..];
    let href_end = rest.find('"')?;
    let raw = &rest[..href_end];
    if raw.is_empty() {
        None
    } else {
        Some(unescape_html(raw))
    }
}

fn parse_user_galleries(html: &str, user: &str) -> Result<Vec<String>> {
    let raw = between(html, "xv.conf=", ";</script>");
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let json: Value = serde_json::from_str(raw)?;
    let Some(map) = json
        .get("data")
        .and_then(|d| d.get("galleries"))
        .and_then(Value::as_object)
    else {
        return Ok(Vec::new());
    };

    let mut pairs: Vec<(u64, &str)> = map
        .keys()
        .filter(|gid| gid.as_str() != "0")
        .filter_map(|gid| gid.parse::<u64>().ok().map(|num| (num, gid.as_str())))
        .collect();
    pairs.sort_by_key(|(num, _)| *num);

    Ok(pairs
        .into_iter()
        .map(|(_, gid)| format!("{ROOT}/profiles/{user}/photos/{gid}"))
        .collect())
}

#[async_trait]
impl Extractor for XvideosExtractor {
    fn name(&self) -> &'static str {
        "xvideos"
    }

    fn category(&self) -> &'static str {
        "xvideos"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[name]}/{gallery[id]} {gallery[title]}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery[id]}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery[id]}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_xvideos_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_xvideos_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }
}

async fn extract_xvideos_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported xvideos URL"))?;
    match mode {
        Mode::Gallery { user, gallery_id } => {
            let first_url = format!("{ROOT}/profiles/{user}/photos/{gallery_id}");
            let mut page = ctx.client.get_text(&first_url, &[]).await?;
            let base_fields = parse_gallery_metadata(&page, &user, &gallery_id);

            let mut seen_urls = HashSet::new();
            let mut seen_pages = HashSet::from([first_url.clone()]);
            let mut items = Vec::new();
            let mut count = 0usize;
            let mut page_url = first_url;

            for page_idx in 0..200 {
                let urls = extract_gallery_images(&page);
                let mut fresh = 0usize;
                for media_url in urls {
                    if seen_urls.insert(media_url.clone()) {
                        fresh += 1;
                        count += 1;
                        let num = count;
                        let ext =
                            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
                        let mut fields = base_fields.clone();
                        fields.insert("num".into(), num.to_string());
                        fields.insert("filename".into(), format!("xvideos_{gallery_id}_{num:03}"));
                        fields.insert("extension".into(), ext);
                        let item = MediaItem {
                            url: media_url,
                            fields,
                            referer: Some(page_url.clone()),
                        };
                        if let Some(sender) = tx {
                            if sender.send(item).is_err() {
                                return Ok(Extraction::default());
                            }
                        } else {
                            items.push(item);
                        }
                    }
                }

                if fresh == 0 || !count.is_multiple_of(500) || page_idx == 199 {
                    break;
                }
                let Some(next_path) = extract_next_page_path(&page) else {
                    break;
                };
                let next_url = join_url(ROOT, &next_path);
                if !seen_pages.insert(next_url.clone()) {
                    break;
                }
                page = ctx.client.get_text(&next_url, &[]).await?;
                page_url = next_url;
            }

            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::User { user } => {
            let page_url = format!("{ROOT}/profiles/{user}");
            let html = ctx.client.get_text(&page_url, &[]).await?;
            let queue = parse_user_galleries(&html, &user)?;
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
            parse_mode(&Url::parse("https://www.xvideos.com/profiles/USER/photos/12345").unwrap()),
            Some(Mode::Gallery { ref user, ref gallery_id }) if user == "USER" && gallery_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://xvideos.com/amateur-channels/alice/photos/99").unwrap()),
            Some(Mode::Gallery { ref user, ref gallery_id }) if user == "alice" && gallery_id == "99"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.xvideos.com/model-channels/bob/").unwrap()),
            Some(Mode::User { ref user }) if user == "bob"
        ));
        assert!(parse_mode(&Url::parse("https://www.xvideos.com/video123/test").unwrap()).is_none());
    }

    #[test]
    fn parses_gallery_user_and_next_link() {
        let html = r#"
            <script>var x={"id_user":42,"display":"Alice","sex":"Woman","title":"Summer Set"};</script>
            <small class="mobile-hide">Bio text</small>
            <em>Tagged:</em>tag1, tag2<
            <a class="embed-responsive-item" href="https://img.xv/1.jpg"></a>
            <a class="embed-responsive-item" href="https://img.xv/2.png"></a>
            <a class="btn" href="/profiles/alice/photos/10/1">Next</a>
        "#;
        let meta = parse_gallery_metadata(html, "alice", "10");
        assert_eq!(meta["user_id"], "42");
        assert_eq!(meta["user_display"], "Alice");
        assert_eq!(meta["gallery_title"], "Summer Set");
        assert_eq!(meta["tags"], "tag1, tag2");
        assert_eq!(extract_gallery_images(html).len(), 2);
        assert_eq!(
            extract_next_page_path(html).as_deref(),
            Some("/profiles/alice/photos/10/1")
        );

        let user_html = r#"<script>xv.conf={"data":{"galleries":{"0":{"title":"Private","nb_pics":1},"200":{"title":"Two","nb_pics":5},"50":{"title":"One","nb_pics":3}}}};</script>"#;
        assert_eq!(
            parse_user_galleries(user_html, "alice").unwrap(),
            vec![
                "https://www.xvideos.com/profiles/alice/photos/50",
                "https://www.xvideos.com/profiles/alice/photos/200",
            ]
        );
    }
}
