use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://nudostar.tv";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Model { slug: String, path: String },
    Image { slug: String, num: String, path: String },
}

pub struct NudostarExtractor;

fn is_nudostar_host(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    if lower == "nudostar.tv" {
        return true;
    }
    lower
        .strip_suffix(".nudostar.tv")
        .is_some_and(|sub| {
            !sub.contains('.')
                && (sub == "www" || (sub.len() == 2 && sub.bytes().all(|b| b.is_ascii_lowercase())))
        })
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_nudostar_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["models", slug] if !slug.is_empty() => Some(Mode::Model {
            slug: (*slug).to_string(),
            path: format!("/models/{slug}/"),
        }),
        ["models", slug, num]
            if !slug.is_empty() && !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Some(Mode::Image {
                slug: (*slug).to_string(),
                num: (*num).to_string(),
                path: format!("/models/{slug}/{num}/"),
            })
        }
        _ => None,
    }
}

fn parse_metadata(html: &str) -> (String, String) {
    let raw_title = unescape_html(between(html, "<title>", "<"));
    let names_part = raw_title
        .rsplit_once(" Nude ")
        .map(|(left, _)| left)
        .unwrap_or_else(|| raw_title.trim());
    let names: Vec<String> = names_part
        .split(" / ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let model = names.first().cloned().unwrap_or_default();
    let model_names = names.join(", ");
    (model, model_names)
}

fn insert_base_fields(fields: &mut BTreeMap<String, String>, slug: &str, model: &str, model_names: &str) {
    fields.insert("category".into(), "nudostar".into());
    fields.insert("gallery_id".into(), slug.to_string());
    fields.insert("model_slug".into(), slug.to_string());
    fields.insert("model".into(), model.to_string());
    fields.insert("model_names".into(), model_names.to_string());
    fields.insert("title".into(), String::new());
}

fn nameext_from_media_url(media_url: &str) -> (String, String) {
    let path_part = media_url.split(['?', '#']).next().unwrap_or(media_url);
    let last = path_part.rsplit('/').next().unwrap_or("image");
    match last.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (
            last.to_string(),
            extension_from_url(media_url).unwrap_or_else(|| "jpg".into()),
        ),
    }
}

fn parse_model_gallery(slug: &str, page_url: &str, html: &str) -> Result<Vec<MediaItem>> {
    let path = {
        let primary = between(html, "\" src=\"https://nudostar.tv", "\"");
        if primary.is_empty() {
            between(html, "src=\"https://nudostar.tv", "\"")
        } else {
            primary
        }
    };
    if path.is_empty() {
        bail!("nudostar model {slug}: image URL pattern not found");
    }

    let (dir_prefix, rhs) = path
        .rsplit_once('/')
        .ok_or_else(|| anyhow!("nudostar model {slug}: malformed image path {path}"))?;
    let (lhs, _index) = dir_prefix
        .rsplit_once('/')
        .ok_or_else(|| anyhow!("nudostar model {slug}: malformed image directory {path}"))?;
    let (name_and_cnt, end) = rhs
        .rsplit_once('_')
        .ok_or_else(|| anyhow!("nudostar model {slug}: malformed image filename {rhs}"))?;
    let (name, cnt_str) = name_and_cnt
        .rsplit_once('_')
        .ok_or_else(|| anyhow!("nudostar model {slug}: missing image count in {rhs}"))?;

    let cnt: usize = cnt_str
        .parse()
        .map_err(|_| anyhow!("nudostar model {slug}: invalid image count {cnt_str}"))?;
    let cnt = cnt.min(100_000);
    let ext = end
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "jpg".to_string());

    let (model, model_names) = parse_metadata(html);
    let lhs_trimmed = lhs.trim_matches('/');
    let mut items = Vec::with_capacity(cnt);
    for i in 1..=cnt {
        let bucket = i / 1000 + 1;
        let filename = format!("{name}_{i:04}");
        let url = format!("{ROOT}/{lhs_trimmed}/{bucket}000/{filename}.{ext}");
        let mut fields = BTreeMap::new();
        insert_base_fields(&mut fields, slug, &model, &model_names);
        fields.insert("id".into(), format!("{slug}_{i:04}"));
        fields.insert("num".into(), i.to_string());
        fields.insert("count".into(), cnt.to_string());
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), ext.clone());
        fields.insert("url".into(), url.clone());
        items.push(MediaItem {
            url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    Ok(items)
}

fn parse_single_image(slug: &str, num_str: &str, page_url: &str, html: &str) -> Result<MediaItem> {
    let headline_pos = html
        .find("class=\"headline\"")
        .ok_or_else(|| anyhow!("nudostar image {slug}/{num_str}: headline marker not found"))?;
    let raw_src = unescape_html(between(&html[headline_pos..], "src=\"", "\""));
    if raw_src.is_empty() {
        bail!("nudostar image {slug}/{num_str}: image src not found");
    }
    let img_url = join_url(ROOT, &raw_src);
    let (model, model_names) = parse_metadata(html);
    let (stem, ext) = nameext_from_media_url(&img_url);
    let num = num_str.parse::<u64>().unwrap_or(0).to_string();

    let mut fields = BTreeMap::new();
    insert_base_fields(&mut fields, slug, &model, &model_names);
    fields.insert("id".into(), format!("{slug}_{num}"));
    fields.insert("num".into(), num);
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    fields.insert("url".into(), img_url.clone());

    Ok(MediaItem {
        url: img_url,
        fields,
        referer: Some(page_url.to_string()),
    })
}

#[async_trait]
impl Extractor for NudostarExtractor {
    fn name(&self) -> &'static str {
        "NudoStar"
    }

    fn category(&self) -> &'static str {
        "nudostar"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported nudostar URL: {url}"))?;
        match mode {
            Mode::Model { slug, path } => {
                let page_url = format!("{ROOT}{path}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let items = parse_model_gallery(&slug, &page_url, &html)?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Image { slug, num, path } => {
                let page_url = format!("{ROOT}{path}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let item = parse_single_image(&slug, &num, &page_url, &html)?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{gallery_id} {title}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery_id}_{num:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_nudostar_model_and_image_urls() {
        assert_eq!(
            parse_mode(&Url::parse("https://nudostar.tv/models/MODEL/").unwrap()),
            Some(Mode::Model {
                slug: "MODEL".into(),
                path: "/models/MODEL/".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://en.nudostar.tv/models/alice-doe").unwrap()),
            Some(Mode::Model {
                slug: "alice-doe".into(),
                path: "/models/alice-doe/".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://nudostar.tv/models/MODEL/123/").unwrap()),
            Some(Mode::Image {
                slug: "MODEL".into(),
                num: "123".into(),
                path: "/models/MODEL/123/".into(),
            })
        );
        assert!(parse_mode(&Url::parse("https://nudostar.com/forum/threads/x.1/").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://nudostar.tv/videos/123").unwrap()).is_none());
    }

    #[test]
    fn parses_model_gallery_buckets_and_metadata() {
        let html = r#"
        <html>
          <head><title>Alice Doe / Ali D. Nude Leaks</title></head>
          <body>
            <img class="thumb" src="https://nudostar.tv/content/alice/1000/alice_doe_1002_t.jpg">
          </body>
        </html>
        "#;
        let items =
            parse_model_gallery("alice-doe", "https://nudostar.tv/models/alice-doe/", html)
                .unwrap();
        assert_eq!(items.len(), 1002);
        assert_eq!(
            items[0].url,
            "https://nudostar.tv/content/alice/1000/alice_doe_0001.jpg"
        );
        assert_eq!(items[0].fields["model"], "Alice Doe");
        assert_eq!(items[0].fields["model_names"], "Alice Doe, Ali D.");
        assert_eq!(items[0].fields["gallery_id"], "alice-doe");
        assert_eq!(items[0].fields["count"], "1002");
        assert_eq!(items[0].fields["num"], "1");
        assert_eq!(
            items[998].url,
            "https://nudostar.tv/content/alice/1000/alice_doe_0999.jpg"
        );
        assert_eq!(
            items[999].url,
            "https://nudostar.tv/content/alice/2000/alice_doe_1000.jpg"
        );
        assert_eq!(
            items[1001].url,
            "https://nudostar.tv/content/alice/2000/alice_doe_1002.jpg"
        );
    }

    #[test]
    fn parses_single_image_page() {
        let html = r#"
        <html>
          <head><title>Model Name Nude Photos</title></head>
          <body>
            <div class="headline"><h1>Photo</h1></div>
            <div class="photo"><img src="https://nudostar.tv/content/m/1000/m_0123.webp"></div>
          </body>
        </html>
        "#;
        let item =
            parse_single_image("model-name", "0123", "https://nudostar.tv/models/model-name/0123/", html)
                .unwrap();
        assert_eq!(item.url, "https://nudostar.tv/content/m/1000/m_0123.webp");
        assert_eq!(item.fields["model"], "Model Name");
        assert_eq!(item.fields["num"], "123");
        assert_eq!(item.fields["filename"], "m_0123");
        assert_eq!(item.fields["extension"], "webp");
    }
}
