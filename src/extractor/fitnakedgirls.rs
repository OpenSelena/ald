use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://fitnakedgirls.com";
const MAX_PAGES: usize = 10_000;

enum Mode {
    Gallery {
        slug: String,
    },
    Category {
        slug: String,
    },
    Tag {
        slug: String,
    },
    Video {
        year: String,
        month: String,
        slug: String,
    },
    Blog {
        slug: String,
    },
}

pub struct FitnakedgirlsExtractor;

struct HtmlCursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> HtmlCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn next(&mut self, begin: &str, end: &str) -> &'a str {
        let Some(rel_b) = self.src[self.pos..].find(begin) else {
            return "";
        };
        let val_start = self.pos + rel_b + begin.len();
        let Some(rel_e) = self.src[val_start..].find(end) else {
            return "";
        };
        let val_end = val_start + rel_e;
        self.pos = val_end + end.len();
        &self.src[val_start..val_end]
    }
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("fitnakedgirls.com" | "www.fitnakedgirls.com")
    )
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn is_slug(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["photos", "gallery", "category", slug, ..] if is_slug(slug) => Some(Mode::Category {
            slug: (*slug).to_string(),
        }),
        ["photos", "gallery", "tag", slug, ..] if is_slug(slug) => Some(Mode::Tag {
            slug: (*slug).to_string(),
        }),
        ["photos", "gallery", slug]
            if is_slug(slug) && !matches!(*slug, "category" | "tag") =>
        {
            Some(Mode::Gallery {
                slug: (*slug).to_string(),
            })
        }
        ["videos", year, month, slug, ..]
            if is_digits(year) && is_digits(month) && is_slug(slug) =>
        {
            Some(Mode::Video {
                year: (*year).to_string(),
                month: (*month).to_string(),
                slug: (*slug).to_string(),
            })
        }
        ["fitblog", slug, ..] if is_slug(slug) => Some(Mode::Blog {
            slug: (*slug).to_string(),
        }),
        _ => None,
    }
}

fn extract_title(cur: &mut HtmlCursor<'_>, sep: &str) -> String {
    let raw = unescape_html(cur.next("<title>", "<"));
    match raw.rsplit_once(sep) {
        Some((left, _)) => left.trim().to_string(),
        None => raw.trim().to_string(),
    }
}

fn article_content(page: &str) -> &str {
    let body = between(page, "itemprop=\"articleBody\"", "<!-- .entry-content -->");
    if body.is_empty() {
        page
    } else {
        body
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

fn parse_gallery_html(page: &str, slug: &str, page_url: &str, page_reverse: bool) -> Vec<MediaItem> {
    let mut cur = HtmlCursor::new(page);
    let mut title = extract_title(&mut cur, " - ");
    for pat in [" Nudes", " Nude", " nudes", " nude"] {
        if let Some((left, _)) = title.split_once(pat) {
            title = left.to_string();
            break;
        }
    }
    let gallery_id = cur
        .next("data-post-id=\"", "\"")
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        .to_string();
    let date = cur
        .next("article:published_time\" content=\"", "\"")
        .trim()
        .to_string();

    let content = article_content(page);
    let mut urls = Vec::new();

    for chunk in content.split("<figure class=\"wp-block-video\">").skip(1) {
        let figure = chunk.split("</figure>").next().unwrap_or("");
        let src = between(figure, "src=\"", "\"");
        if src.contains("/wp-content/uploads/") {
            urls.push(join_url(ROOT, &unescape_html(src)));
        }
    }

    for chunk in content.split("<figure class=\"wp-block-image").skip(1) {
        let figure = chunk.split("</figure>").next().unwrap_or("");
        let src = between(figure, "data-src=\"", "\"");
        if src.contains("/wp-content/uploads/") {
            urls.push(join_url(ROOT, &unescape_html(src)));
        }
    }

    if urls.is_empty() {
        for chunk in content.split("<img ").skip(1) {
            let tag = chunk.split('>').next().unwrap_or("");
            if tag.contains("size-large") {
                let src = between(tag, "data-src=\"", "\"");
                if src.contains("/wp-content/uploads/") {
                    urls.push(join_url(ROOT, &unescape_html(src)));
                }
            }
        }
    }

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let (stem, ext) = nameext_from_url(&media_url);
        let ext = if ext.is_empty() {
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
        } else {
            ext
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "fitnakedgirls".into());
        fields.insert("gallery_id".into(), gallery_id.clone());
        fields.insert("id".into(), gallery_id.clone());
        fields.insert("gallery_slug".into(), slug.to_string());
        fields.insert("model".into(), title.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("date".into(), date.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    if page_reverse {
        items.reverse();
    }
    items
}

fn parse_video_html(page: &str, slug: &str, page_url: &str) -> Vec<MediaItem> {
    let mut cur = HtmlCursor::new(page);
    let title = extract_title(&mut cur, " | ");
    let video_id = cur
        .next("data-post-id=\"", "\"")
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        .to_string();
    let date = cur
        .next("article:published_time\" content=\"", "\"")
        .trim()
        .to_string();

    let content = article_content(page);
    let mut items = Vec::new();
    for chunk in content.split("<video ").skip(1) {
        let video = chunk.split("</video>").next().unwrap_or("");
        let src = between(video, "src=\"", "\"");
        if !src.contains("/wp-content/uploads/") {
            continue;
        }
        let media_url = join_url(ROOT, &unescape_html(src));
        let (stem, ext) = nameext_from_url(&media_url);
        let ext = if ext.is_empty() {
            extension_from_url(&media_url).unwrap_or_else(|| "mp4".to_string())
        } else {
            ext
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "fitnakedgirls".into());
        fields.insert("slug".into(), slug.to_string());
        fields.insert("title".into(), title.clone());
        fields.insert("video_id".into(), video_id.clone());
        fields.insert("id".into(), video_id.clone());
        fields.insert("date".into(), date.clone());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        fields.insert("_archive_format".into(), "{video_id}_{filename}".into());
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

fn parse_blog_html(page: &str, slug: &str, page_url: &str) -> Vec<MediaItem> {
    let mut cur = HtmlCursor::new(page);
    let title = extract_title(&mut cur, " - ");
    let post_id = cur
        .next("data-post-id=\"", "\"")
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        .to_string();
    let date = cur
        .next("article:published_time\" content=\"", "\"")
        .trim()
        .to_string();

    let content = article_content(page);
    let mut urls = Vec::new();
    for chunk in content.split("<figure class=\"wp-block-image").skip(1) {
        let figure = chunk.split("</figure>").next().unwrap_or("");
        let srcset = between(figure, "srcset=\"", "\"");
        if !srcset.is_empty() {
            if let Some(last_entry) = srcset.rsplit(", ").next() {
                let src = last_entry.split(' ').next().unwrap_or("");
                if src.contains("/wp-content/uploads/") {
                    urls.push(join_url(ROOT, &unescape_html(src)));
                    continue;
                }
            }
        }
        let src = between(figure, "src=\"", "\"");
        if src.contains("/wp-content/uploads/") {
            urls.push(join_url(ROOT, &unescape_html(src)));
        }
    }

    urls.into_iter()
        .map(|media_url| {
            let (stem, ext) = nameext_from_url(&media_url);
            let ext = if ext.is_empty() {
                extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
            } else {
                ext
            };
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "fitnakedgirls".into());
            fields.insert("slug".into(), slug.to_string());
            fields.insert("title".into(), title.clone());
            fields.insert("post_id".into(), post_id.clone());
            fields.insert("id".into(), post_id.clone());
            fields.insert("date".into(), date.clone());
            fields.insert("filename".into(), stem);
            fields.insert("extension".into(), ext);
            fields.insert("_archive_format".into(), "{post_id}_{filename}".into());
            MediaItem {
                url: media_url,
                fields,
                referer: Some(page_url.to_string()),
            }
        })
        .collect()
}

fn parse_listing_galleries(page: &str) -> Vec<String> {
    page.split("class=\"entry-body")
        .skip(1)
        .filter_map(|chunk| chunk.split("</a>").next())
        .map(|post| between(post, "href=\"", "\""))
        .filter(|href| !href.is_empty())
        .map(|href| join_url(ROOT, &unescape_html(href)))
        .collect()
}

async fn paginate_galleries(ctx: &Ctx<'_>, base: &str) -> Result<Vec<String>> {
    let mut queue = Vec::new();
    let mut seen_galleries = HashSet::new();
    let mut seen_pages = HashSet::new();
    let mut page_url = base.to_string();

    for pnum in 1..=MAX_PAGES {
        if !seen_pages.insert(page_url.clone()) {
            break;
        }
        let page = ctx.client.get_text(&page_url, &[]).await?;
        let mut added = 0usize;
        for gal in parse_listing_galleries(&page) {
            if seen_galleries.insert(gal.clone()) {
                queue.push(gal);
                added += 1;
            }
        }
        let next_url = format!("{base}page/{}/", pnum + 1);
        let next_marker = format!("href=\"{next_url}\"");
        if added == 0 || !page.contains(&next_marker) {
            break;
        }
        page_url = next_url;
    }

    Ok(queue)
}

#[async_trait]
impl Extractor for FitnakedgirlsExtractor {
    fn name(&self) -> &'static str {
        "FitNakedGirls"
    }

    fn category(&self) -> &'static str {
        "fitnakedgirls"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported fitnakedgirls URL"))?;
        match mode {
            Mode::Gallery { slug } => {
                let page_reverse = ctx
                    .config
                    .extractor_value("fitnakedgirls", "page-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let page_url = format!("{ROOT}/photos/gallery/{slug}/");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_gallery_html(&page, &slug, &page_url, page_reverse),
                    queue: Vec::new(),
                })
            }
            Mode::Category { slug } => {
                let base = format!("{ROOT}/photos/gallery/category/{slug}/");
                Ok(Extraction {
                    items: Vec::new(),
                    queue: paginate_galleries(ctx, &base).await?,
                })
            }
            Mode::Tag { slug } => {
                let base = format!("{ROOT}/photos/gallery/tag/{slug}/");
                Ok(Extraction {
                    items: Vec::new(),
                    queue: paginate_galleries(ctx, &base).await?,
                })
            }
            Mode::Video { year, month, slug } => {
                let page_url = format!("{ROOT}/videos/{year}/{month}/{slug}/");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_video_html(&page, &slug, &page_url),
                    queue: Vec::new(),
                })
            }
            Mode::Blog { slug } => {
                let page_url = format!("{ROOT}/fitblog/{slug}/");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_blog_html(&page, &slug, &page_url),
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gallery_id}_{filename}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://fitnakedgirls.com/photos/gallery/jane-doe-nude/",
            "https://fitnakedgirls.com/photos/gallery/category/fitness/",
            "https://fitnakedgirls.com/photos/gallery/tag/abs/",
            "https://fitnakedgirls.com/videos/2025/08/my-video/",
            "https://www.fitnakedgirls.com/fitblog/jane-doe/",
        ] {
            assert!(
                parse_mode(&Url::parse(raw).unwrap()).is_some(),
                "failed {raw}"
            );
        }
        assert!(parse_mode(&Url::parse("https://fitnakedgirls.com/about/").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.com/fitblog/jane/").unwrap()).is_none());
    }

    #[test]
    fn parses_gallery_video_and_blog_html() {
        let gal_html = r#"
            <title>Jane Doe Nude - FitNakedGirls</title>
            <div data-post-id="42"></div>
            <meta property="article:published_time" content="2025-02-01T10:00:00Z">
            <div itemprop="articleBody">
                <figure class="wp-block-video"><video src="https://fitnakedgirls.com/wp-content/uploads/v.mp4"></video></figure>
                <figure class="wp-block-image"><img data-src="https://fitnakedgirls.com/wp-content/uploads/01.jpg"></figure>
            </div><!-- .entry-content -->
        "#;
        let items = parse_gallery_html(
            gal_html,
            "jane-doe-nude",
            "https://fitnakedgirls.com/photos/gallery/jane-doe-nude/",
            false,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["title"], "Jane Doe");
        assert_eq!(items[0].fields["gallery_id"], "42");
        assert_eq!(items[0].url, "https://fitnakedgirls.com/wp-content/uploads/v.mp4");
        assert_eq!(items[1].url, "https://fitnakedgirls.com/wp-content/uploads/01.jpg");

        let vid_html = r#"
            <title>Workout Clip | FitNakedGirls</title>
            <div data-post-id="99"></div>
            <meta property="article:published_time" content="2025-08-01T10:00:00Z">
            <div itemprop="articleBody"><video src="https://fitnakedgirls.com/wp-content/uploads/clip.mp4"></video></div><!-- .entry-content -->
        "#;
        let vitems = parse_video_html(
            vid_html,
            "workout-clip",
            "https://fitnakedgirls.com/videos/2025/08/workout-clip/",
        );
        assert_eq!(vitems.len(), 1);
        assert_eq!(vitems[0].fields["video_id"], "99");
        assert_eq!(vitems[0].fields["title"], "Workout Clip");

        let blog_html = r#"
            <title>Jane Blog - FitNakedGirls</title>
            <div data-post-id="55"></div>
            <meta property="article:published_time" content="2025-03-01T10:00:00Z">
            <div itemprop="articleBody">
                <figure class="wp-block-image"><img srcset="https://fitnakedgirls.com/wp-content/uploads/small.jpg 300w, https://fitnakedgirls.com/wp-content/uploads/large.jpg 1200w" src="https://fitnakedgirls.com/wp-content/uploads/fallback.jpg"></figure>
            </div><!-- .entry-content -->
        "#;
        let bitems = parse_blog_html(
            blog_html,
            "jane-blog",
            "https://fitnakedgirls.com/fitblog/jane-blog/",
        );
        assert_eq!(bitems.len(), 1);
        assert_eq!(bitems[0].url, "https://fitnakedgirls.com/wp-content/uploads/large.jpg");
        assert_eq!(bitems[0].fields["post_id"], "55");
    }
}
