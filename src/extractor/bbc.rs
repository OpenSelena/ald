use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, queue_cap, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.bbc.co.uk";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Gallery { path: String, programme: String },
    Programme { path: String, start_page: u64 },
}

pub struct BbcExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "bbc.co.uk" | "www.bbc.co.uk") {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["programmes", id, "galleries"] if !id.is_empty() => {
            let start_page = url
                .query_pairs()
                .find(|(k, _)| k == "page")
                .and_then(|(_, v)| v.parse::<u64>().ok())
                .unwrap_or(1)
                .max(1);
            Some(Mode::Programme {
                path: format!("/programmes/{id}/galleries"),
                start_page,
            })
        }
        ["programmes", id] if !id.is_empty() => Some(Mode::Gallery {
            path: format!("/programmes/{id}"),
            programme: (*id).to_string(),
        }),
        ["programmes", id, sub] if !id.is_empty() && !sub.is_empty() && *sub != "galleries" => {
            Some(Mode::Gallery {
                path: format!("/programmes/{id}/{sub}"),
                programme: (*id).to_string(),
            })
        }
        _ => None,
    }
}

fn extract_jsonld_path(page: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for chunk in page.split("<script type=\"application/ld+json\"").skip(1) {
        let Some((_, after_gt)) = chunk.split_once('>') else {
            continue;
        };
        let raw_json = after_gt.split("</script>").next().unwrap_or("").trim();
        let Ok(val) = serde_json::from_str::<Value>(raw_json) else {
            continue;
        };
        if let Some(elements) = val.get("itemListElement").and_then(Value::as_array) {
            for elem in elements {
                if let Some(name) = elem.get("name").and_then(Value::as_str) {
                    if !name.is_empty() && !parts.iter().any(|p| p == name) {
                        parts.push(name.to_string());
                    }
                }
            }
            if !parts.is_empty() {
                break;
            }
        }
    }
    parts.join("/")
}

fn nameext_from_url(url: &str) -> (String, String) {
    let seg = Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments()?.next_back().map(str::to_string))
        .unwrap_or_else(|| {
            url.split('?')
                .next()
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string()
        });
    let decoded = percent_decode_str(&seg).decode_utf8_lossy().into_owned();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    let ext = extension_from_url(url).unwrap_or_else(|| "jpg".to_string());
    (decoded, ext)
}

fn extract_gallery_items(
    page: &str,
    page_url: &str,
    programme: &str,
    requested_width: Option<u64>,
) -> Vec<MediaItem> {
    let h1 = between(page, "<h1>", "</h1>");
    let title = unescape_html(h1.rsplit_once("</span>").map_or(h1, |(_, t)| t).trim());
    let description = unescape_html(between(page, "property=\"og:description\" content=\"", "\""));
    let path = extract_jsonld_path(page);

    let width = match requested_width {
        Some(w) if w > 0 => w - (w % 16),
        _ => 1920,
    };
    let dimensions = format!("/{width}xn/");

    let mut entries = Vec::new();
    for chunk in page.split("class=\"gallery__thumbnail").skip(1) {
        let tag = chunk.split('>').next().unwrap_or("");
        let src = between(tag, "data-image-src=\"", "\"");
        if src.is_empty() {
            continue;
        }
        let img_url = src.replace("/320x180_b/", &dimensions);
        let title_image = unescape_html(between(tag, "data-gallery-title=\"", "\""));
        let synopsis = unescape_html(between(tag, "data-gallery-synopsis=\"", "\""));
        entries.push((img_url, title_image, synopsis));
    }

    let count = entries.len();
    entries
        .into_iter()
        .enumerate()
        .map(|(idx, (img_url, title_image, synopsis))| {
            let num = idx + 1;
            let (mut stem, ext) = nameext_from_url(&img_url);
            if stem.is_empty() {
                stem = format!("{num:02}");
            }
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "bbc".into());
            fields.insert("programme".into(), programme.to_string());
            fields.insert("title".into(), title.clone());
            fields.insert("description".into(), description.clone());
            fields.insert("path".into(), path.clone());
            fields.insert("title_image".into(), title_image);
            fields.insert("synopsis".into(), synopsis);
            fields.insert("num".into(), num.to_string());
            fields.insert("count".into(), count.to_string());
            fields.insert("filename".into(), stem);
            fields.insert("extension".into(), ext);
            MediaItem {
                url: img_url,
                fields,
                referer: Some(page_url.to_string()),
            }
        })
        .collect()
}

fn extract_programme_links(page: &str) -> Vec<String> {
    let prefix = "<a href=\"https://www.bbc.co.uk/programmes/";
    let mut urls = Vec::new();
    for chunk in page.split(prefix).skip(1) {
        let pid = chunk.split('"').next().unwrap_or("");
        if !pid.is_empty() {
            urls.push(format!("{ROOT}/programmes/{pid}"));
        }
    }
    urls
}

#[async_trait]
impl Extractor for BbcExtractor {
    fn name(&self) -> &'static str {
        "BBC"
    }

    fn category(&self) -> &'static str {
        "bbc"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported BBC URL: {url}"))?;
        match mode {
            Mode::Gallery { path, programme } => {
                let page_url = format!("{ROOT}{path}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let req_width = ctx
                    .config
                    .extractor_value("bbc", "width")
                    .and_then(Value::as_u64);
                Ok(Extraction {
                    items: extract_gallery_items(&page, &page_url, &programme, req_width),
                    queue: Vec::new(),
                })
            }
            Mode::Programme { path, start_page } => {
                let galleries_url = format!("{ROOT}{path}");
                let mut page_num = start_page;
                let mut queue = Vec::new();
                let mut seen_urls = HashSet::new();
                let mut seen_pages = HashSet::new();

                while seen_pages.insert(page_num) {
                    let req_url = format!("{galleries_url}?page={page_num}");
                    let page = ctx.client.get_text(&req_url, &[]).await?;
                    let mut added = 0usize;
                    for item_url in extract_programme_links(&page) {
                        if seen_urls.insert(item_url.clone()) {
                            queue.push(item_url);
                            added += 1;
                        }
                    }
                    if queue_cap(ctx).is_some_and(|cap| queue.len() >= cap) {
                        break;
                    }
                    if !page.contains("rel=\"next\"") || added == 0 {
                        break;
                    }
                    page_num += 1;
                }

                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{path:I}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{programme}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bbc_urls() {
        assert_eq!(
            parse_mode(&Url::parse("https://www.bbc.co.uk/programmes/b006q2x0/galleries?page=2").unwrap()),
            Some(Mode::Programme {
                path: "/programmes/b006q2x0/galleries".into(),
                start_page: 2
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://bbc.co.uk/programmes/p0123456").unwrap()),
            Some(Mode::Gallery {
                path: "/programmes/p0123456".into(),
                programme: "p0123456".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://www.bbc.co.uk/programmes/p0123456/stills").unwrap()),
            Some(Mode::Gallery {
                path: "/programmes/p0123456/stills".into(),
                programme: "p0123456".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://www.bbc.co.uk/news").unwrap()).is_none());
    }

    #[test]
    fn extracts_gallery_metadata_and_images() {
        let html = r#"
<meta property="og:description" content="Behind the scenes &amp; more">
<script type="application/ld+json">
{"itemListElement":[{"name":"BBC One"},{"name":"Drama"},{"name":"Drama"},{"name":"Episode 1"}]}
</script>
<h1><span>Gallery:</span> Episode 1 Stills</h1>
<div class="gallery__thumbnail" data-image-src="https://ichef.bbci.co.uk/images/ic/320x180_b/p0abc.jpg" data-gallery-title="Shot 1" data-gallery-synopsis="Opening scene"></div>
<div class="gallery__thumbnail" data-image-src="https://ichef.bbci.co.uk/images/ic/320x180_b/p0def.png" data-gallery-title="Shot 2" data-gallery-synopsis="Ending"></div>
"#;
        let items = extract_gallery_items(
            html,
            "https://www.bbc.co.uk/programmes/p0123456",
            "p0123456",
            Some(1290),
        );
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://ichef.bbci.co.uk/images/ic/1280xn/p0abc.jpg"
        );
        assert_eq!(items[0].fields["title"], "Episode 1 Stills");
        assert_eq!(items[0].fields["description"], "Behind the scenes & more");
        assert_eq!(items[0].fields["path"], "BBC One/Drama/Episode 1");
        assert_eq!(items[0].fields["title_image"], "Shot 1");
        assert_eq!(items[0].fields["synopsis"], "Opening scene");
        assert_eq!(items[1].fields["extension"], "png");
    }

    #[test]
    fn extracts_programme_links() {
        let html = r#"
<a href="https://www.bbc.co.uk/programmes/p00001">One</a>
<a href="https://www.bbc.co.uk/programmes/p00002">Two</a>
"#;
        assert_eq!(
            extract_programme_links(html),
            vec![
                "https://www.bbc.co.uk/programmes/p00001",
                "https://www.bbc.co.uk/programmes/p00002",
            ]
        );
    }
}
