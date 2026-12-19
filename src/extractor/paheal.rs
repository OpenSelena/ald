use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const COOKIE_HDR: &str = "ui-tnc-agreed=true";

enum Mode {
    Post { id: String },
    Tag { tags: String, page_start: u32 },
}

pub struct PahealExtractor;

fn thumb_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"<img id=['"]thumb_(\d+)['"][^>]*title=['"]([^'"]*)['"][\s\S]*?<a href=['"]([^'"]+)['"][^>]*>[^<]*Only</a>"#,
        )
        .unwrap()
    })
}

fn site_root(url: &Url) -> Option<&'static str> {
    match url.host_str().map(|h| h.to_ascii_lowercase()).as_deref() {
        Some("rule34.paheal.net") => Some("https://rule34.paheal.net"),
        Some("rule63.paheal.net") => Some("https://rule63.paheal.net"),
        Some("cosplay.paheal.net") => Some("https://cosplay.paheal.net"),
        _ => None,
    }
}

fn parse_mode(url: &Url) -> Option<Mode> {
    site_root(url)?;
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["post", "view", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        ["post", "list", tags] => Some(Mode::Tag {
            tags: percent_decode_str(tags).decode_utf8_lossy().into_owned(),
            page_start: 1,
        }),
        ["post", "list", tags, page, ..] if page.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Tag {
                tags: percent_decode_str(tags).decode_utf8_lossy().into_owned(),
                page_start: page.parse().unwrap_or(1).max(1),
            })
        }
        _ => None,
    }
}

fn main_img_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)<img\b[^>]*\bid=['"]main_image['"][^>]*>"#).unwrap()
    })
}

fn attr_src_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?is)\bsrc=['"]([^'"]+)['"]"#).unwrap())
}

fn parse_post_view(root: &str, id: &str, html: &str) -> Result<MediaItem> {
    let title = between(html, "<title>", "</title>");
    let tags = title
        .split_once(": ")
        .map(|(_, t)| unescape_html(t.trim()))
        .unwrap_or_default();

    let main_tag_src = main_img_tag_re()
        .find(html)
        .and_then(|tag| attr_src_re().captures(tag.as_str()))
        .map(|cap| cap.get(1).map(|m| m.as_str()).unwrap_or(""))
        .unwrap_or("");

    let raw_url = [
        main_tag_src,
        between(html, "id='main_image' src='", "'"),
        between(html, "id=\"main_image\" src=\"", "\""),
        between(html, "<source src='", "'"),
        between(html, "<source src=\"", "\""),
        between(html, "property='og:image' content='", "'"),
        between(html, "property=\"og:image\" content=\"", "\""),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .ok_or_else(|| anyhow!("paheal post {id}: missing media URL"))?;

    let media_url = join_url(root, raw_url);
    let md5 = media_url.rsplit('/').next().unwrap_or("").to_string();
    let info = between(html, "Info</th><td>", "<");
    let mut parts = info.split(" // ");
    let dims = parts.next().unwrap_or("");
    let _size = parts.next().unwrap_or("");
    let ext_info = parts.next().unwrap_or("").trim();
    let ext = if !ext_info.is_empty() {
        ext_info.to_ascii_lowercase()
    } else {
        extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
    };
    let (width, height) = dims.split_once('x').unwrap_or(("", ""));
    let height = height.split(',').next().unwrap_or(height).trim();

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "paheal".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("md5".into(), md5);
    fields.insert("tags".into(), tags);
    fields.insert("width".into(), width.trim().to_string());
    fields.insert("height".into(), height.to_string());
    fields.insert("filename".into(), format!("paheal_{id}"));
    fields.insert("extension".into(), ext);

    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{root}/post/view/{id}")),
    })
}

fn parse_tag_items(root: &str, html: &str, search_tags: &str) -> Vec<MediaItem> {
    let body = match html
        .find("id='image-list'")
        .or_else(|| html.find("id=\"image-list\""))
    {
        Some(pos) => &html[pos..],
        None => html,
    };
    let mut items = Vec::new();
    for caps in thumb_re().captures_iter(body) {
        let pid = &caps[1];
        let title_attr = unescape_html(&caps[2]);
        let media_url = join_url(root, &caps[3]);
        let md5 = media_url.rsplit('/').next().unwrap_or("").to_string();

        let mut lines = title_attr.split('\n');
        let tags = lines.next().unwrap_or("").trim().to_string();
        let meta = lines.next().unwrap_or("");
        let mut parts = meta.split(" // ");
        let dims = parts.next().unwrap_or("");
        let _size = parts.next().unwrap_or("");
        let ext_meta = parts.next().unwrap_or("").trim();
        let ext = if !ext_meta.is_empty() {
            ext_meta.to_ascii_lowercase()
        } else {
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string())
        };
        let (width, height) = dims.split_once('x').unwrap_or(("", ""));
        let height = height.split(',').next().unwrap_or(height).trim();

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "paheal".into());
        fields.insert("id".into(), pid.to_string());
        fields.insert("md5".into(), md5);
        fields.insert("tags".into(), tags);
        fields.insert("search_tags".into(), search_tags.to_string());
        fields.insert("width".into(), width.trim().to_string());
        fields.insert("height".into(), height.to_string());
        fields.insert("filename".into(), format!("paheal_{pid}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{root}/post/view/{pid}")),
        });
    }
    items
}

#[async_trait]
impl Extractor for PahealExtractor {
    fn name(&self) -> &'static str {
        "Paheal"
    }

    fn category(&self) -> &'static str {
        "paheal"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let root = site_root(&url).ok_or_else(|| anyhow!("unsupported paheal host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported paheal URL"))?;
        let mut items = Vec::new();

        match mode {
            Mode::Post { id } => {
                let html = ctx
                    .client
                    .get_text(&format!("{root}/post/view/{id}"), &[("Cookie", COOKIE_HDR)])
                    .await?;
                items.push(parse_post_view(root, &id, &html)?);
            }
            Mode::Tag { tags, page_start } => {
                let enc = utf8_percent_encode(&tags, NON_ALPHANUMERIC).to_string();
                for page in page_start..(page_start + 100) {
                    let page_url = format!("{root}/post/list/{enc}/{page}");
                    let (html, final_url) = ctx
                        .client
                        .get_text_final(&page_url, &[("Cookie", COOKIE_HDR)])
                        .await?;
                    if let Some(pid) = final_url.path().strip_prefix("/post/view/") {
                        let clean_pid = pid.trim_end_matches('/');
                        items.push(parse_post_view(root, clean_pid, &html)?);
                        break;
                    }
                    let found = parse_tag_items(root, &html, &tags);
                    if found.is_empty() {
                        break;
                    }
                    items.extend(found);
                    if !html.contains(">Next<") {
                        break;
                    }
                }
            }
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{search_tags}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{md5}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(parse_mode(&Url::parse("https://rule34.paheal.net/post/view/12345").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://cosplay.paheal.net/post/list/witch/1").unwrap()).is_some());
        assert!(parse_mode(&Url::parse("https://rule63.paheal.net/post/list/knight").unwrap()).is_some());
    }

    #[test]
    fn parses_post_and_tag_listing() {
        let post_html = r#"
            <title>Image 555: knight armor</title>
            <img id='main_image' src='https://lotus.paheal.net/_images/abc/555.jpg'>
            <tr><th>Info</th><td>1200x1600 // 512KB // jpg</td></tr>
        "#;
        let item = parse_post_view("https://rule34.paheal.net", "555", post_html).unwrap();
        assert_eq!(item.url, "https://lotus.paheal.net/_images/abc/555.jpg");
        assert_eq!(item.fields["tags"], "knight armor");
        assert_eq!(item.fields["width"], "1200");

        let list_html = "<div id='image-list'><div class='shm-thumb'><img id='thumb_777' title='tag_a tag_b\n800x600 // 200KB // png\nJuly 1, 2024; 12:00' src='t.jpg'><a href='https://lotus.paheal.net/_images/xyz/777.png'>Image Only</a></div></div>";
        let items = parse_tag_items("https://rule34.paheal.net", list_html, "tag_a");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://lotus.paheal.net/_images/xyz/777.png");
        assert_eq!(items[0].fields["extension"], "png");
    }
}
