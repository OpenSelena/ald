use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, join_url, unescape_html, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://thehentaiworld.com";

#[derive(Debug, Clone)]
enum Mode {
    Tag { tag: String },
    Post { path: String },
}

pub struct ThehentaiworldExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "thehentaiworld.com" && host != "www.thehentaiworld.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["tag", tag] => Some(Mode::Tag {
            tag: (*tag).to_string(),
        }),
        [first, slug] if *first == "videos" || first.ends_with("hentai-images") => Some(Mode::Post {
            path: format!("/{first}/{slug}/"),
        }),
        _ => None,
    }
}

fn href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="([^"]+)""#).unwrap())
}

fn strong_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<strong>([^<]+)</strong>").unwrap())
}

fn tag_anchor_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<li><a class="([^"]*)" href="[^"]*">([^<]+)"#).unwrap())
}

fn size_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-220x\d+\.").unwrap())
}

fn border_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="border" src="([^"]+)""#).unwrap())
}

fn leading_int(text: &str) -> String {
    let digits: String = text
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        "0".to_string()
    } else {
        digits
    }
}

fn listing_urls(html: &str) -> Vec<String> {
    let segment = if html.contains("id=\"thumbContainer\"") {
        between(html, "id=\"thumbContainer\"", "<script")
    } else {
        ""
    };
    href_re()
        .captures_iter(segment)
        .map(|cap| join_url(ROOT, &cap[1]))
        .collect()
}

fn nameext(url: &str) -> (String, String) {
    let name = url
        .split('?')
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("");
    let decoded = percent_encoding::percent_decode_str(name)
        .decode_utf8_lossy()
        .into_owned();
    match decoded.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 16 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (decoded, String::new()),
    }
}

#[derive(Debug)]
struct ParsedPost {
    fields: BTreeMap<String, String>,
    file_urls: Vec<String>,
}

fn parse_post_html(html: &str, path: &str) -> ParsedPost {
    let first_segment = path.trim_start_matches('/').split('/').next().unwrap_or("");
    let is_video = first_segment == "videos";

    let title = unescape_html(between(html, "<title>", "<").trim());
    let post_id = leading_int(between(html, " postid-", " "));
    let slug = between(html, " post-", "\"").trim().to_string();
    let date = between(html, "<li>Posted: ", "<").trim().to_string();

    let strong_values: Vec<String> = strong_re()
        .captures_iter(html)
        .map(|cap| cap[1].trim().to_string())
        .collect();
    let votes = between(html, "(<strong>", "</strong>");
    let votes = if votes.is_empty() {
        strong_values.first().cloned().unwrap_or_default()
    } else {
        votes.trim().to_string()
    };
    let score = strong_values
        .iter()
        .find(|value| value.contains('.'))
        .cloned()
        .or_else(|| strong_values.get(1).cloned())
        .unwrap_or_default();

    let tags_segment = between(html, "id=\"tagsHead\">", "</ul>");
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut flat_tags: Vec<String> = Vec::new();
    for cap in tag_anchor_re().captures_iter(tags_segment) {
        let tag_type = cap[1].to_string();
        let tag_name = unescape_html(cap[2].trim());
        if tag_name.is_empty() {
            continue;
        }
        flat_tags.push(tag_name.clone());
        grouped.entry(tag_type).or_default().push(tag_name);
    }

    let size_segment = between(html, "<li>Size: ", "<");
    let (width, height) = match size_segment.split_once('x') {
        Some((width, rest)) => (
            leading_int(width),
            leading_int(rest.split_whitespace().next().unwrap_or("")),
        ),
        None => ("0".to_string(), "0".to_string()),
    };

    let file_urls: Vec<String> = if is_video && html.contains("<source src=\"") {
        vec![between(html, "<source src=\"", "\"").to_string()]
    } else {
        let mut urls = Vec::new();
        if html.contains("<a id=\"prev-page\"") {
            let doujin_segment = between(html, "<a id=\"prev-page\"", "</div></div><");
            for cap in border_re().captures_iter(doujin_segment) {
                urls.push(size_re().replace(&cap[1], ".").into_owned());
            }
        }
        if urls.is_empty() {
            let search_from = html.find("<li>Posted:").unwrap_or(0);
            let file_url = between(&html[search_from..], "a href=\"", "\"");
            if !file_url.is_empty() {
                urls.push(join_url(ROOT, file_url));
            }
        }
        urls
    };

    let post_type = if is_video {
        "video"
    } else if first_segment.starts_with('3') {
        "3d cgi"
    } else if first_segment.starts_with("animated") || first_segment.starts_with("gifs") {
        "animated"
    } else if file_urls.len() > 1 {
        "doujin"
    } else {
        "image"
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "thehentaiworld".into());
    fields.insert("num".into(), "0".into());
    fields.insert("count".into(), file_urls.len().to_string());
    fields.insert("title".into(), title);
    fields.insert("id".into(), post_id);
    fields.insert("slug".into(), slug);
    fields.insert("date".into(), date);
    fields.insert("type".into(), post_type.to_string());
    fields.insert("width".into(), width);
    fields.insert("height".into(), height);
    fields.insert("votes".into(), leading_int(&votes));
    fields.insert("score".into(), score);
    fields.insert("tags".into(), flat_tags.join(" "));
    for (tag_type, values) in grouped {
        let key = if tag_type.is_empty() {
            "tags_general".to_string()
        } else {
            format!("tags_{tag_type}")
        };
        fields.insert(key, values.join(" "));
    }

    ParsedPost { fields, file_urls }
}

#[async_trait]
impl Extractor for ThehentaiworldExtractor {
    fn name(&self) -> &'static str {
        "TheHentaiWorld"
    }

    fn category(&self) -> &'static str {
        "thehentaiworld"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported thehentaiworld URL"))?;
        match mode {
            Mode::Tag { tag } => {
                let mut queue = Vec::new();
                let mut page_num = 1u64;
                loop {
                    let page_url = if page_num < 2 {
                        format!("{ROOT}/tag/{tag}/")
                    } else {
                        format!("{ROOT}/tag/{tag}/page/{page_num}/")
                    };
                    let page = ctx.client.get_text(&page_url, &[]).await?;
                    queue.extend(listing_urls(&page));
                    if !page.contains("class=\"next\"") {
                        break;
                    }
                    page_num += 1;
                    if page_num > 10_000 {
                        break;
                    }
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Post { path } => {
                let page_url = format!("{ROOT}{path}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let parsed = parse_post_html(&html, &path);
                let count = parsed.file_urls.len();
                let mut items = Vec::with_capacity(count);
                for (idx, media_url) in parsed.file_urls.into_iter().enumerate() {
                    let num = idx + 1;
                    let (filename, extension) = nameext(&media_url);
                    let mut fields = parsed.fields.clone();
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("filename".into(), filename);
                    fields.insert("extension".into(), extension);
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
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{title} ({id}{num:?-//}).{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_urls() {
        assert!(parse_mode(&Url::parse("https://thehentaiworld.com/tag/test-tag/").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://thehentaiworld.com/hentai-images/some-post/").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://thehentaiworld.com/videos/some-video/").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://thehentaiworld.com/3d-hentai-images/some-post/").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://example.com/tag/x/").unwrap()).is_none());
    }

    #[test]
    fn parses_listing_urls() {
        let html = r#"<div id="thumbContainer"><a href="/hentai-images/a/">x</a><a href="https://thehentaiworld.com/videos/b/">y</a></div><script>var x=1;</script>"#;
        assert_eq!(
            listing_urls(html),
            vec![
                "https://thehentaiworld.com/hentai-images/a/".to_string(),
                "https://thehentaiworld.com/videos/b/".to_string(),
            ]
        );
    }

    #[test]
    fn parses_image_post() {
        let html = concat!(
            "<title>Some Title</title>",
            "<body class=\" postid-123 post-456 \">",
            "<ul id=\"tagsHead\"><li><a class=\"\" href=\"/tag/a/\">alpha</a></li>",
            "<li><a class=\"artist\" href=\"/tag/b/\">bob</a></li></ul>",
            "<li>Posted: 2024-01-02</li><li>Size: 800x 600</li>",
            "<strong>4.5</strong> (<strong>87</strong> votes)",
            "<a href=\"https://cdn.example/full.jpg\">Download</a>"
        );
        let parsed = parse_post_html(html, "/hentai-images/some-post/");
        assert_eq!(parsed.fields["id"], "123");
        assert_eq!(parsed.fields["slug"], "456");
        assert_eq!(parsed.fields["width"], "800");
        assert_eq!(parsed.fields["height"], "600");
        assert_eq!(parsed.fields["votes"], "87");
        assert_eq!(parsed.fields["score"], "4.5");
        assert_eq!(parsed.fields["tags"], "alpha bob");
        assert_eq!(parsed.fields["tags_general"], "alpha");
        assert_eq!(parsed.fields["tags_artist"], "bob");
        assert_eq!(parsed.file_urls, vec!["https://cdn.example/full.jpg".to_string()]);
    }

    #[test]
    fn parses_doujin_and_video_posts() {
        let doujin_html = concat!(
            "<title>Doujin</title><li>Posted: 2024-01-02</li>",
            "<a id=\"prev-page\" href=\"#\"></a><img class=\"border\" src=\"https://cdn.example/p1-220x300.jpg\">",
            "<img class=\"border\" src=\"https://cdn.example/p2-220x300.jpg\"></div></div><p>tail</p>"
        );
        let parsed = parse_post_html(doujin_html, "/hentai-images/doujin/");
        assert_eq!(
            parsed.file_urls,
            vec![
                "https://cdn.example/p1.jpg".to_string(),
                "https://cdn.example/p2.jpg".to_string(),
            ]
        );

        let video_html = "<title>Vid</title><source src=\"https://cdn.example/v.mp4\">";
        let parsed = parse_post_html(video_html, "/videos/vid/");
        assert_eq!(parsed.fields["type"], "video");
        assert_eq!(parsed.file_urls, vec!["https://cdn.example/v.mp4".to_string()]);
    }
}
