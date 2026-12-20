use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://vanilla-rock.com";
const MAX_PAGES: u32 = 500;

pub struct VanillarockExtractor;

enum Mode {
    Post { slug: String },
    Tag { path: String },
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("vanilla-rock.com") | Some("www.vanilla-rock.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !matches!(url.scheme(), "http" | "https") || !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["tag" | "category", rest @ ..] if !rest.is_empty() => Some(Mode::Tag {
            path: url.path().to_string(),
        }),
        [slug] if !slug.is_empty() && *slug != "category" && *slug != "tag" => Some(Mode::Post {
            slug: (*slug).to_string(),
        }),
        _ => None,
    }
}

fn split_html_text(fragment: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_tag = false;
    for ch in fragment.chars() {
        match ch {
            '<' => {
                if !in_tag {
                    let trimmed = unescape_html(current.trim());
                    if !trimmed.is_empty() {
                        out.push(trimmed);
                    }
                    current.clear();
                    in_tag = true;
                }
            }
            '>' => {
                in_tag = false;
            }
            _ if !in_tag => current.push(ch),
            _ => {}
        }
    }
    let trimmed = unescape_html(current.trim());
    if !trimmed.is_empty() {
        out.push(trimmed);
    }
    out
}

fn stem_from_url(raw_url: &str) -> String {
    let Ok(parsed) = Url::parse(raw_url) else {
        return String::new();
    };
    let Some(seg) = parsed.path_segments().and_then(|mut s| s.next_back()) else {
        return String::new();
    };
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, _)) => stem.to_string(),
        None => decoded.into_owned(),
    }
}

fn parse_post_html(html: &str, slug: &str, page_url: &str) -> Vec<MediaItem> {
    let (title, mut rest) = match html.find("<h1 class=\"entry-title\">") {
        Some(pos) => {
            let after = &html[pos + "<h1 class=\"entry-title\">".len()..];
            let end = after.find('<').unwrap_or(0);
            (unescape_html(&after[..end]).trim().to_string(), &after[end..])
        }
        None => (String::new(), html),
    };

    let mut imgs = Vec::new();
    while let Some(pos) = rest.find("<div class=\"main-img\">") {
        let after = &rest[pos + "<div class=\"main-img\">".len()..];
        let Some(end) = after.find("</div>") else {
            break;
        };
        let block = &after[..end];
        let href = between(block, "href=\"", "\"");
        if !href.is_empty() {
            imgs.push(join_url(ROOT, &unescape_html(href)));
        }
        rest = &after[end + "</div>".len()..];
    }

    let date = between(rest, "<div class=\"date\">", "</div>")
        .trim()
        .to_string();
    let cat_tag = between(rest, "<div class=\"cat-tag\">", "</div>");
    let tags = split_html_text(cat_tag)
        .into_iter()
        .step_by(2)
        .collect::<Vec<_>>()
        .join(", ");

    let count = imgs.len();
    let mut items = Vec::with_capacity(count);
    for (idx, img_url) in imgs.into_iter().enumerate() {
        let num = idx + 1;
        let url_stem = stem_from_url(&img_url);
        let id = if url_stem.is_empty() {
            format!("{slug}_{num:02}")
        } else {
            url_stem
        };
        let extension = extension_from_url(&img_url).unwrap_or_else(|| "jpg".to_string());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "vanillarock".into());
        fields.insert("path".into(), slug.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("count".into(), count.to_string());
        fields.insert("num".into(), num.to_string());
        if !date.is_empty() {
            fields.insert("date".into(), date.clone());
        }
        if !tags.is_empty() {
            fields.insert("tags".into(), tags.clone());
        }
        fields.insert("id".into(), id.clone());
        fields.insert("filename".into(), id);
        fields.insert("extension".into(), extension);

        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

fn parse_tag_page(html: &str) -> (Vec<String>, Option<String>) {
    let mut links = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<h2 class=\"entry-title\">") {
        let after = &rest[pos + "<h2 class=\"entry-title\">".len()..];
        let Some(end) = after.find("</h2>") else {
            break;
        };
        let block = &after[..end];
        let href = between(block, "href=\"", "\"");
        if !href.is_empty() {
            links.push(join_url(ROOT, &unescape_html(href)));
        }
        rest = &after[end + "</h2>".len()..];
    }
    let next_raw = between(rest, "class=\"next page-numbers\" href=\"", "\"");
    let next = if next_raw.is_empty() {
        None
    } else {
        Some(join_url(ROOT, &unescape_html(next_raw)))
    };
    (links, next)
}

#[async_trait]
impl Extractor for VanillarockExtractor {
    fn name(&self) -> &'static str {
        "Vanilla Rock"
    }

    fn category(&self) -> &'static str {
        "vanillarock"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{path}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{filename}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported vanillarock URL: {url}"))?;
        match mode {
            Mode::Post { slug } => {
                let page_url = format!("{ROOT}/{slug}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_post_html(&html, &slug, &page_url),
                    queue: Vec::new(),
                })
            }
            Mode::Tag { path } => {
                let mut queue = Vec::new();
                let mut seen_pages = HashSet::new();
                let mut seen_posts = HashSet::new();
                let mut current = Some(join_url(ROOT, &path));

                for _ in 0..MAX_PAGES {
                    let Some(page_url) = current.take() else {
                        break;
                    };
                    if !seen_pages.insert(page_url.clone()) {
                        break;
                    }
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    let (links, next) = parse_tag_page(&html);
                    for link in links {
                        if seen_posts.insert(link.clone()) {
                            queue.push(link);
                        }
                    }
                    current = next;
                }

                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://vanilla-rock.com/my-post/").unwrap()),
            Some(Mode::Post { slug }) if slug == "my-post"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.vanilla-rock.com/tag/cute/page/2/").unwrap()),
            Some(Mode::Tag { path }) if path == "/tag/cute/page/2/"
        ));
        assert!(parse_mode(&Url::parse("https://vanilla-rock.com/tag/").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://vanilla-rock.com/").unwrap()).is_none());
    }

    #[test]
    fn parses_post_and_tag_html() {
        let post_html = r##"
<h1 class="entry-title">Sample &amp; Set</h1>
<div class="main-img"><a href="https://vanilla-rock.com/img/a.jpg"><img src="t.jpg"></a></div>
<div class="main-img"><a href="/img/b.png"><img src="t2.jpg"></a></div>
<div class="date">2025-02-03</div>
<div class="cat-tag"><a href="#">Cosplay</a>, <a href="#">Photo</a></div>
"##;
        let items = parse_post_html(post_html, "sample-set", "https://vanilla-rock.com/sample-set");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["title"], "Sample & Set");
        assert_eq!(items[0].fields["filename"], "01");
        assert_eq!(items[1].url, "https://vanilla-rock.com/img/b.png");
        assert_eq!(items[1].fields["extension"], "png");
        assert_eq!(items[1].fields["tags"], "Cosplay, Photo");

        let tag_html = r#"
<h2 class="entry-title"><a href="https://vanilla-rock.com/post-1">Post 1</a></h2>
<h2 class="entry-title"><a href="/post-2">Post 2</a></h2>
<a class="next page-numbers" href="https://vanilla-rock.com/tag/cute/page/2/">Next</a>
"#;
        let (links, next) = parse_tag_page(tag_html);
        assert_eq!(
            links,
            vec![
                "https://vanilla-rock.com/post-1",
                "https://vanilla-rock.com/post-2",
            ]
        );
        assert_eq!(
            next.as_deref(),
            Some("https://vanilla-rock.com/tag/cute/page/2/")
        );
    }
}
