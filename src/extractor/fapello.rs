use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const MAX_PAGES: usize = 10_000;

enum Mode {
    Post {
        root: String,
        model: String,
        id: String,
    },
    Model {
        root: String,
        model: String,
    },
    Path {
        root: String,
        path: String,
    },
}

pub struct FapelloExtractor;

fn site_root(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    match host.as_str() {
        "fapello.com" | "www.fapello.com" | "fapello.su" | "www.fapello.su" => {
            Some(format!("https://{host}"))
        }
        _ => None,
    }
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let root = site_root(url)?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["popular_videos", sub] if !sub.is_empty() => Some(Mode::Path {
            root,
            path: format!("popular_videos/{sub}"),
        }),
        [seg] if matches!(*seg, "top-likes" | "top-followers" | "videos" | "trending") => {
            Some(Mode::Path {
                root,
                path: (*seg).to_string(),
            })
        }
        [model] if !matches!(*model, "search" | "popular_videos") && !model.is_empty() => {
            Some(Mode::Model {
                root,
                model: (*model).to_string(),
            })
        }
        [model, id, ..]
            if !matches!(*model, "search" | "popular_videos") && !model.is_empty() && is_digits(id) =>
        {
            Some(Mode::Post {
                root,
                model: (*model).to_string(),
                id: (*id).to_string(),
            })
        }
        _ => None,
    }
}

fn nameext_from_url(url: &str) -> (String, String) {
    let path_part = url.split(['?', '#']).next().unwrap_or(url);
    let seg = path_part.rsplit('/').next().unwrap_or("");
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (decoded.into_owned(), String::new()),
    }
}

fn parse_post_html(root: &str, model: &str, id: &str, html: &str) -> Result<MediaItem> {
    if !html.contains("class=\"uk-align-center\"") {
        bail!("fapello {model}/{id}: post not found");
    }
    let block = between(html, "class=\"uk-align-center\"", "</div>");
    let media_type = if block.contains("type=\"video") {
        "video"
    } else {
        "photo"
    };
    let thumbnail = between(block, "poster=\"", "\"");
    let raw_src = between(block, "src=\"", "\"")
        .replace(".md", "")
        .replace(".th", "");
    if raw_src.is_empty() {
        bail!("fapello {model}/{id}: media src not found");
    }
    let media_url = join_url(root, &unescape_html(&raw_src));
    let (stem, ext) = nameext_from_url(&media_url);
    let ext = if ext.is_empty() {
        extension_from_url(&media_url).unwrap_or_else(|| {
            if media_type == "video" {
                "mp4".to_string()
            } else {
                "jpg".to_string()
            }
        })
    } else {
        ext
    };
    let parsed_id = id.parse::<u64>().unwrap_or(0).to_string();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "fapello".into());
    fields.insert("model".into(), model.to_string());
    fields.insert("id".into(), parsed_id);
    fields.insert("type".into(), media_type.to_string());
    fields.insert(
        "thumbnail".into(),
        if thumbnail.is_empty() {
            String::new()
        } else {
            join_url(root, &unescape_html(thumbnail))
        },
    );
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);

    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{root}/{model}/{id}/")),
    })
}

fn parse_model_ajax(root: &str, page: &str) -> Vec<String> {
    page.split("<a href=\"")
        .skip(1)
        .filter_map(|chunk| chunk.split('"').next())
        .filter(|href| !href.is_empty() && *href != "javascript:void(0);")
        .map(|href| join_url(root, &unescape_html(href)))
        .collect()
}

fn parse_path_ajax(root: &str, page: &str) -> Vec<String> {
    page.split("uk-transition-toggle\">")
        .skip(1)
        .filter_map(|chunk| chunk.split("</a>").next())
        .map(|item| between(item, "<a href=\"", "\""))
        .filter(|href| !href.is_empty())
        .map(|href| join_url(root, &unescape_html(href)))
        .collect()
}

#[async_trait]
impl Extractor for FapelloExtractor {
    fn name(&self) -> &'static str {
        "Fapello"
    }

    fn category(&self) -> &'static str {
        "fapello"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported fapello URL"))?;
        let html_headers = [
            (
                "Accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8",
            ),
            ("Sec-Fetch-Dest", "document"),
            ("Sec-Fetch-Mode", "navigate"),
            ("Sec-Fetch-Site", "same-origin"),
        ];
        match mode {
            Mode::Post { root, model, id } => {
                let page_url = format!("{root}/{model}/{id}/");
                let html = ctx.client.get_text(&page_url, &html_headers).await?;
                let item = parse_post_html(&root, &model, &id, &html)?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::Model { root, model } => {
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for num in 1..=MAX_PAGES {
                    let ajax_url = format!("{root}/ajax/model/{model}/page-{num}/");
                    let page = ctx.client.get_text(&ajax_url, &html_headers).await?;
                    if page.trim().is_empty() {
                        break;
                    }
                    let mut added = 0usize;
                    for link in parse_model_ajax(&root, &page) {
                        if seen.insert(link.clone()) {
                            queue.push(link);
                            added += 1;
                        }
                    }
                    if added == 0 {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Path { root, mut path } => {
                if root.contains("fapello.su") {
                    path = path.replace('-', "/");
                }
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for num in 1..=MAX_PAGES {
                    let ajax_url = format!("{root}/ajax/{path}/page-{num}/");
                    let page = ctx.client.get_text(&ajax_url, &html_headers).await?;
                    if page.trim().is_empty() {
                        break;
                    }
                    let mut added = 0usize;
                    for link in parse_path_ajax(&root, &page) {
                        if seen.insert(link.clone()) {
                            queue.push(link);
                            added += 1;
                        }
                    }
                    if added == 0 {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{model}"
    }

    fn filename_format(&self) -> &'static str {
        "{model}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{type}_{model}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://fapello.com/model/12345/",
            "https://fapello.com/model/",
            "https://fapello.com/trending/",
            "https://fapello.su/top-likes/",
            "https://fapello.com/popular_videos/today/",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "failed {raw}");
        }
        assert!(parse_mode(&Url::parse("https://fapello.com/search/").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.com/model/123/").unwrap()).is_none());
    }

    #[test]
    fn parses_post_and_ajax_pages() {
        let photo_html = r#"<div class="uk-align-center"><img src="https://fapello.com/content/m/o/model/1000/model_0123.md.jpg" alt=""></div>"#;
        let item = parse_post_html("https://fapello.com", "model", "123", photo_html).unwrap();
        assert_eq!(
            item.url,
            "https://fapello.com/content/m/o/model/1000/model_0123.jpg"
        );
        assert_eq!(item.fields["type"], "photo");

        let video_html = r#"<div class="uk-align-center"><video poster="/thumb.jpg"><source type="video/mp4" src="https://cdn.fapello.com/v.th.mp4"></video></div>"#;
        let vitem = parse_post_html("https://fapello.com", "model", "124", video_html).unwrap();
        assert_eq!(vitem.url, "https://cdn.fapello.com/v.mp4");
        assert_eq!(vitem.fields["type"], "video");
        assert_eq!(vitem.fields["thumbnail"], "https://fapello.com/thumb.jpg");

        let model_ajax = r#"<a href="javascript:void(0);">skip</a><a href="https://fapello.com/model/1/">1</a>"#;
        assert_eq!(
            parse_model_ajax("https://fapello.com", model_ajax),
            vec!["https://fapello.com/model/1/"]
        );

        let path_ajax = r#"<div class="uk-transition-toggle"><a href="/model/2/">2</a></div>"#;
        assert_eq!(
            parse_path_ajax("https://fapello.com", path_ajax),
            vec!["https://fapello.com/model/2/"]
        );
    }
}
