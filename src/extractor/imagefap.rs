use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.imagefap.com";

enum Mode {
    Image { id: String },
    Gallery { id: String },
    Folder { url: String },
    User { base_url: String },
}

pub struct ImagefapExtractor;

fn gid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"id="gid-(\d+)""#).unwrap())
}

fn partial_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<a\s+href="([^"]+)""#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("imagefap.com") | Some("www.imagefap.com") | Some("beta.imagefap.com")
    )
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.is_empty())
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
        ["photo", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Image {
            id: (*id).to_string(),
        }),
        ["gallery", id, ..] | ["pictures", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Gallery {
                id: (*id).to_string(),
            })
        }
        ["gallery.php"] => query_param(url, "gid")
            .filter(|id| id.chars().all(|c| c.is_ascii_digit()))
            .map(|id| Mode::Gallery { id }),
        ["organizer", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Folder {
            url: format!("{ROOT}/organizer/{id}/"),
        }),
        ["profile", user, "galleries"] => {
            if let Some(fid) = query_param(url, "folderid") {
                if fid != "0" {
                    return Some(Mode::Folder {
                        url: format!("{ROOT}/profile/{user}/galleries?folderid={fid}"),
                    });
                }
            }
            Some(Mode::User {
                base_url: format!("{ROOT}/profile/{user}/galleries"),
            })
        }
        ["profile", user] => Some(Mode::User {
            base_url: format!("{ROOT}/profile/{user}/galleries"),
        }),
        ["profile.php"] => query_param(url, "user").map(|user| Mode::User {
            base_url: format!("{ROOT}/profile/{user}/galleries"),
        }),
        ["usergallery.php"] => {
            if let Some(user) = query_param(url, "user") {
                if let Some(fid) = query_param(url, "folderid")
                    .filter(|f| f != "0" && f != "-1")
                {
                    return Some(Mode::Folder {
                        url: format!("{ROOT}/usergallery.php?user={user}&folderid={fid}"),
                    });
                }
                return Some(Mode::User {
                    base_url: format!("{ROOT}/usergallery.php?user={user}"),
                });
            }
            if let Some(fid) = query_param(url, "folderid").filter(|f| f != "0") {
                if let Some(uid) = query_param(url, "userid") {
                    return Some(Mode::Folder {
                        url: format!("{ROOT}/usergallery.php?userid={uid}&folderid={fid}"),
                    });
                }
            }
            query_param(url, "userid").map(|uid| Mode::User {
                base_url: format!("{ROOT}/usergallery.php?userid={uid}"),
            })
        }
        _ => None,
    }
}

fn nameext_from_url(raw_url: &str) -> (String, String) {
    let leaf = Url::parse(raw_url)
        .ok()
        .and_then(|u| u.path_segments().and_then(|mut s| s.next_back().map(str::to_string)))
        .unwrap_or_default();
    match leaf.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), ext.to_ascii_lowercase()),
        _ => (leaf, String::new()),
    }
}

fn parse_int_str(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let stripped = trimmed.trim_start_matches('0');
    Some(if stripped.is_empty() { "0".to_string() } else { stripped.to_string() })
}

fn check_human_verification(final_url: &Url) -> Result<()> {
    if final_url.path().ends_with("/human-verification") {
        return Err(anyhow!(
            "imagefap: redirected to human verification check ({final_url})"
        ));
    }
    Ok(())
}

fn parse_single_image(id: &str, html: &str) -> Result<MediaItem> {
    let raw_url = between(html, "original=\"", "\"");
    if raw_url.is_empty() {
        return Err(anyhow!("imagefap photo {id}: missing original URL"));
    }
    let media_url = join_url(ROOT, raw_url);
    let gallery_id = between(html, "id=\"galleryid_input\" value=\"", "\"").to_string();
    let title = unescape_html(between(html, "<title>", "<").trim());
    let (stem, url_ext) = nameext_from_url(&media_url);
    let ext = if url_ext.is_empty() {
        extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
    } else {
        url_ext
    };
    let raw_image_id = between(html, "id=\"imageid_input\" value=\"", "\"");
    let image_id = if raw_image_id.is_empty() {
        parse_int_str(&stem).unwrap_or_else(|| stem.clone())
    } else {
        raw_image_id.to_string()
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "imagefap".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("image_id".into(), image_id);
    fields.insert("gallery_id".into(), gallery_id);
    fields.insert("title".into(), title);
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}/photo/{id}/")),
    })
}

fn extract_partial_urls(html: &str, seen: &mut HashSet<String>) -> Vec<String> {
    let mut urls = Vec::new();
    for caps in partial_href_re().captures_iter(html) {
        let u = join_url(ROOT, &caps[1]);
        if seen.insert(u.clone()) {
            urls.push(u);
        }
    }
    urls
}

fn extract_folder_gids(html: &str) -> Vec<String> {
    gid_re().captures_iter(html).map(|c| c[1].to_string()).collect()
}

fn extract_user_folders(html: &str) -> Vec<String> {
    let raw = between(html, " id=\"tgl_all\" value=\"", "\"");
    raw.trim_end_matches('|')
        .split('|')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

#[async_trait]
impl Extractor for ImagefapExtractor {
    fn name(&self) -> &'static str {
        "ImageFap"
    }

    fn category(&self) -> &'static str {
        "imagefap"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_imagefap_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_imagefap_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }
}

async fn extract_imagefap_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported imagefap URL"))?;
    match mode {
        Mode::Image { id } => {
            let page_url = format!("{ROOT}/photo/{id}/");
            let (html, final_url) = ctx.client.get_text_final(&page_url, &[]).await?;
            check_human_verification(&final_url)?;
            Ok(Extraction {
                items: vec![parse_single_image(&id, &html)?],
                queue: Vec::new(),
            })
        }
        Mode::Gallery { id } => {
            let page_url = format!("{ROOT}/gallery/{id}");
            let (html, final_url) = ctx.client.get_text_final(&page_url, &[]).await?;
            check_human_verification(&final_url)?;

            let title = unescape_html(between(&html, "<title>", "<").trim());
            let uploader = between(&html, "porn picture gallery by ", " to see hottest").to_string();
            let total: usize = between(&html, " 1 of ", " pics")
                .trim()
                .parse()
                .unwrap_or(0);
            let image_id = between(&html, "id=\"img_ed_", "\"");
            if image_id.is_empty() {
                return Err(anyhow!("imagefap gallery {id}: missing initial image id"));
            }

            let referer = format!("{ROOT}/photo/{image_id}/?pgid=&gid={image_id}&page=0");
            let mut seen = HashSet::new();
            let mut items = Vec::new();
            let mut idx = 0usize;
            for _ in 0..200 {
                let api_url =
                    format!("{ROOT}/photo/{image_id}/?gid={id}&idx={idx}&partial=true");
                let partial = ctx
                    .client
                    .get_text(
                        &api_url,
                        &[
                            ("X-Requested-With", "XMLHttpRequest"),
                            ("Referer", &referer),
                        ],
                    )
                    .await?;
                let batch = extract_partial_urls(&partial, &mut seen);
                let cnt = batch.len();
                if cnt == 0 {
                    break;
                }
                for media_url in batch {
                    idx += 1;
                    let num = idx;
                    let (stem, url_ext) = nameext_from_url(&media_url);
                    let ext = if url_ext.is_empty() {
                        extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
                    } else {
                        url_ext
                    };
                    let image_id = parse_int_str(&stem).unwrap_or_else(|| num.to_string());
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "imagefap".into());
                    fields.insert("id".into(), id.clone());
                    fields.insert("gallery_id".into(), id.clone());
                    fields.insert("image_id".into(), image_id);
                    fields.insert("title".into(), title.clone());
                    fields.insert("user".into(), uploader.clone());
                    fields.insert("uploader".into(), uploader.clone());
                    fields.insert("num".into(), num.to_string());
                    if total > 0 {
                        fields.insert("count".into(), total.to_string());
                    }
                    fields.insert("filename".into(), stem);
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
                if cnt < 24 && total > 0 && idx >= total {
                    break;
                }
            }

            if tx.is_none() && total == 0 {
                let final_count = items.len().to_string();
                for item in &mut items {
                    item.fields.insert("count".into(), final_count.clone());
                }
            }

            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Folder { url: folder_url } => {
            let mut queue = Vec::new();
            let mut seen = HashSet::new();
            for page in 0..100 {
                let sep = if folder_url.contains('?') { '&' } else { '?' };
                let page_url = format!("{folder_url}{sep}page={page}");
                let (html, final_url) = ctx.client.get_text_final(&page_url, &[]).await?;
                check_human_verification(&final_url)?;
                let gids = extract_folder_gids(&html);
                let cnt = gids.len();
                for gid in gids {
                    if seen.insert(gid.clone()) {
                        queue.push(format!("{ROOT}/gallery/{gid}"));
                    }
                }
                if cnt < 20 {
                    break;
                }
            }
            Ok(Extraction {
                items: Vec::new(),
                queue,
            })
        }
        Mode::User { base_url } => {
            let mut queue = Vec::new();
            let mut seen = HashSet::new();
            let mut resolved_user = String::new();
            for page in 0..50 {
                let sep = if base_url.contains('?') { '&' } else { '?' };
                let page_url = format!("{base_url}{sep}page={page}");
                let (html, final_url) = ctx.client.get_text_final(&page_url, &[]).await?;
                check_human_verification(&final_url)?;
                if resolved_user.is_empty() {
                    if let Some(segs) = final_url.path_segments() {
                        let v: Vec<&str> = segs.filter(|s| !s.is_empty()).collect();
                        if let ["profile", u, ..] = v.as_slice() {
                            resolved_user = (*u).to_string();
                        }
                    }
                }
                let folders = extract_user_folders(&html);
                if folders.is_empty() {
                    break;
                }
                for fid in folders {
                    if !seen.insert(fid.clone()) {
                        continue;
                    }
                    if fid == "-1" && !resolved_user.is_empty() {
                        queue.push(format!(
                            "{ROOT}/profile/{resolved_user}/galleries?folderid=-1"
                        ));
                    } else {
                        queue.push(format!("{ROOT}/organizer/{fid}/"));
                    }
                }
                let next_marker = format!("href=\"?page={}\">", page + 1);
                if !html.contains(&next_marker) {
                    break;
                }
            }
            Ok(Extraction {
                items: Vec::new(),
                queue,
            })
        }
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:?/_/>04}{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{image_id}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://www.imagefap.com/photo/123456/",
            "https://www.imagefap.com/gallery/987654",
            "https://www.imagefap.com/gallery.php?gid=987654",
            "https://www.imagefap.com/organizer/12345",
            "https://www.imagefap.com/profile/alice",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }
    }

    #[test]
    fn parses_photo_partial_and_folders() {
        let photo_html = r#"<title>Sunset Photo</title><a original="https://cdnc.imagefap.com/full.jpg"></a><input id="galleryid_input" value="777">"#;
        let item = parse_single_image("111", photo_html).unwrap();
        assert_eq!(item.url, "https://cdnc.imagefap.com/full.jpg");
        assert_eq!(item.fields["gallery_id"], "777");

        let partial = r#"<a href="https://cdn.imagefap.com/1.jpg">1</a><a href="https://cdn.imagefap.com/2.png">2</a>"#;
        let mut seen = HashSet::new();
        assert_eq!(extract_partial_urls(partial, &mut seen).len(), 2);

        let user_html = r#"<input id="tgl_all" value="10|20|-1|">"#;
        assert_eq!(extract_user_folders(user_html), vec!["10", "20", "-1"]);
    }
}
