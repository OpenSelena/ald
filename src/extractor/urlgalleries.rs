use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::HashSet;
use url::Url;

use crate::extractor::{between, join_url, unescape_html, Ctx, Extraction, Extractor};

const ROOT: &str = "https://urlgalleries.com";

#[derive(Debug, Clone)]
struct Route {
    blog: String,
    gallery_id: String,
    slug: Option<String>,
}

pub struct UrlgalleriesExtractor;

fn is_host(url: &Url) -> bool {
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host == "urlgalleries.com"
        || (host.ends_with(".urlgalleries.com") && host.len() > ".urlgalleries.com".len())
}

fn parse_route(url: &Url) -> Option<Route> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segments.len() < 2 {
        return None;
    }
    let blog = segments[0];
    let gallery_id = segments[1];
    if blog.is_empty() || gallery_id.is_empty() || !gallery_id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(Route {
        blog: blog.to_string(),
        gallery_id: gallery_id.to_string(),
        slug: segments.get(2).map(|s| (*s).to_string()),
    })
}

fn extract_image_page_paths(html: &str) -> Vec<String> {
    let section = between(html, "<section ", "</section>");
    let mut paths = Vec::new();
    let mut rest = section;
    let marker = " href=\"";
    while let Some(pos) = rest.find(marker) {
        rest = &rest[pos + marker.len()..];
        let Some(end) = rest.find('"') else {
            break;
        };
        let href = &rest[..end];
        if !href.is_empty() {
            paths.push(unescape_html(href));
        }
        rest = &rest[end + 1..];
    }
    paths
}

fn extract_image_url(html: &str) -> Option<String> {
    let raw = [
        between(html, " IMAGE_URL = \"", "\""),
        between(html, "IMAGE_URL = \"", "\""),
        between(html, "IMAGE_URL='", "'"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())?;
    Some(join_url(ROOT, &unescape_html(raw)))
}

#[async_trait]
impl Extractor for UrlgalleriesExtractor {
    fn name(&self) -> &'static str {
        "URLGalleries"
    }

    fn category(&self) -> &'static str {
        "urlgalleries"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_route(url).is_some()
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

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let route = parse_route(&url).ok_or_else(|| anyhow!("unsupported urlgalleries URL"))?;
        let slug_part = match &route.slug {
            Some(s) => format!("/{s}"),
            None => String::new(),
        };
        let gallery_url = format!(
            "{ROOT}/{}/{}{slug_part}/?a=10000",
            route.blog, route.gallery_id
        );
        let page = ctx.client.get_text(&gallery_url, &[]).await?;
        let paths = extract_image_page_paths(&page);

        let mut queue = Vec::new();
        let mut seen_pages = HashSet::new();
        let mut seen_targets = HashSet::new();
        for rel in paths {
            let img_page_url = join_url(ROOT, &rel);
            if !seen_pages.insert(img_page_url.clone()) {
                continue;
            }
            let img_page = ctx.client.get_text(&img_page_url, &[]).await?;
            if let Some(target) = extract_image_url(&img_page) {
                if seen_targets.insert(target.clone()) {
                    queue.push(target);
                }
            }
        }

        Ok(Extraction {
            items: Vec::new(),
            queue,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        let r1 = parse_route(&Url::parse("https://urlgalleries.com/BLOG/12345/TITLE").unwrap()).unwrap();
        assert_eq!(r1.blog, "BLOG");
        assert_eq!(r1.gallery_id, "12345");
        assert_eq!(r1.slug.as_deref(), Some("TITLE"));

        let r2 = parse_route(&Url::parse("https://sub.urlgalleries.com/blog/99/").unwrap()).unwrap();
        assert_eq!(r2.blog, "blog");
        assert_eq!(r2.gallery_id, "99");
        assert_eq!(r2.slug, None);

        assert!(parse_route(&Url::parse("https://urlgalleries.com/BLOG/notdigits").unwrap()).is_none());
        assert!(parse_route(&Url::parse("https://example.com/BLOG/12345").unwrap()).is_none());
    }

    #[test]
    fn parses_gallery_section_and_image_url() {
        let gallery_html = r#"
            <section class="gallery">
                <a href="/img/1"><img src="t1.jpg"></a>
                <a href="/img/2"><img src="t2.jpg"></a>
            </section>
        "#;
        assert_eq!(
            extract_image_page_paths(gallery_html),
            vec!["/img/1", "/img/2"]
        );

        let img_page = r#"<script>var IMAGE_URL = "https://imgbox.com/abc123";</script>"#;
        assert_eq!(
            extract_image_url(img_page).as_deref(),
            Some("https://imgbox.com/abc123")
        );
    }
}
