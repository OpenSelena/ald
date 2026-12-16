use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.comedywildlifephoto.com";

pub struct ComedywildlifephotoExtractor;

struct Cursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn next(&mut self, begin: &str, end: &str) -> &'a str {
        let rest = &self.src[self.pos..];
        let Some(b) = rest.find(begin) else {
            return "";
        };
        let after_begin = self.pos + b + begin.len();
        let tail = &self.src[after_begin..];
        let Some(e) = tail.find(end) else {
            return "";
        };
        self.pos = after_begin + e + end.len();
        &tail[..e]
    }
}

fn parse_path(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(
        host.as_str(),
        "comedywildlifephoto.com" | "www.comedywildlifephoto.com"
    ) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["gallery", section, page] if !section.is_empty() && page.ends_with(".php") => {
            Some(format!("/gallery/{section}/{page}"))
        }
        _ => None,
    }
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

fn extract_gallery_items(page: &str, page_url: &str) -> Vec<MediaItem> {
    let mut c = Cursor::new(page);
    let section = unescape_html(c.next("<h1>", "<").trim());
    let title = unescape_html(c.next(">", "<"));
    let description = unescape_html(c.next("class=\"c1 np\">", "<div"));

    let mut entries = Vec::new();
    for chunk in page.split("<figure").skip(1) {
        let fig = chunk.split("</figure>").next().unwrap_or("");
        let href = between(fig, "href=\"", "\"");
        if href.is_empty() {
            continue;
        }
        let img_url = join_url(ROOT, href);
        let size = between(fig, "data-size=\"", "\"");
        let (w_str, h_str) = size.split_once('x').unwrap_or(("", ""));
        let width = w_str.trim().parse::<u64>().unwrap_or(0);
        let height = h_str.trim().parse::<u64>().unwrap_or(0);
        let caption = unescape_html(between(fig, "<figcaption>", "<"));
        entries.push((img_url, width, height, caption));
    }

    let count = entries.len();
    entries
        .into_iter()
        .enumerate()
        .map(|(idx, (img_url, width, height, caption))| {
            let num = idx + 1;
            let (mut stem, ext) = nameext_from_url(&img_url);
            if stem.is_empty() {
                stem = format!("{num:03}");
            }
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "comedywildlifephoto".into());
            fields.insert("section".into(), section.clone());
            fields.insert("title".into(), title.clone());
            fields.insert("description".into(), description.clone());
            fields.insert("width".into(), width.to_string());
            fields.insert("height".into(), height.to_string());
            fields.insert("caption".into(), caption);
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

#[async_trait]
impl Extractor for ComedywildlifephotoExtractor {
    fn name(&self) -> &'static str {
        "Comedy Wildlife Photo"
    }

    fn category(&self) -> &'static str {
        "comedywildlifephoto"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_path(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let path = parse_path(&url)
            .ok_or_else(|| anyhow!("unsupported comedywildlifephoto URL: {url}"))?;
        let page_url = format!("{ROOT}{path}");
        let page = ctx.client.get_text(&page_url, &[]).await?;
        Ok(Extraction {
            items: extract_gallery_items(&page, &page_url),
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{section}/{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03} {filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{section}/{title}/{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comedywildlifephoto_urls() {
        assert_eq!(
            parse_path(
                &Url::parse("https://www.comedywildlifephoto.com/gallery/finalists/2024_finalists.php")
                    .unwrap()
            )
            .as_deref(),
            Some("/gallery/finalists/2024_finalists.php")
        );
        assert!(parse_path(&Url::parse("https://www.comedywildlifephoto.com/about/").unwrap()).is_none());
    }

    #[test]
    fn extracts_gallery_items() {
        let html = r#"
<h1>Finalists <span>2024</span></h1>
<p class="c1 np">Top entries &amp; winners<div class="clear"></div>
<figure>
  <a href="/images/gallery/1/frog.jpg" data-size="1200x800"></a>
  <figcaption>Smiling Frog</figcaption>
</figure>
<figure>
  <a href="https://www.comedywildlifephoto.com/images/gallery/2/owl.png" data-size="1600x1066"></a>
  <figcaption>Sleepy Owl</figcaption>
</figure>
"#;
        let items = extract_gallery_items(
            html,
            "https://www.comedywildlifephoto.com/gallery/finalists/2024.php",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://www.comedywildlifephoto.com/images/gallery/1/frog.jpg"
        );
        assert_eq!(items[0].fields["section"], "Finalists");
        assert_eq!(items[0].fields["title"], "2024");
        assert_eq!(items[0].fields["description"], "Top entries & winners");
        assert_eq!(items[0].fields["width"], "1200");
        assert_eq!(items[0].fields["height"], "800");
        assert_eq!(items[0].fields["caption"], "Smiling Frog");
        assert_eq!(items[1].fields["filename"], "owl");
        assert_eq!(items[1].fields["extension"], "png");
    }
}
