use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://architizer.com";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Project { slug: String },
    Firm { firm: String },
}

pub struct ArchitizerExtractor;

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
        if end.is_empty() {
            self.pos = after_begin;
            return "";
        }
        let tail = &self.src[after_begin..];
        let Some(e) = tail.find(end) else {
            return "";
        };
        self.pos = after_begin + e + end.len();
        &tail[..e]
    }
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "architizer.com" | "www.architizer.com") {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["projects", slug, ..] if !slug.is_empty() && *slug != "q" => Some(Mode::Project {
            slug: (*slug).to_string(),
        }),
        ["firms", firm, ..] if !firm.is_empty() => Some(Mode::Firm {
            firm: (*firm).to_string(),
        }),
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

fn extract_project_items(page: &str, page_url: &str) -> Vec<MediaItem> {
    let mut c = Cursor::new(page);
    c.next("id=\"Pages\"", "");

    let title = unescape_html(c.next("data-name='", "'"));
    let slug = unescape_html(c.next("data-slug='", "'"));
    let gid_raw = c.next("data-gid='", "'");
    let gid = gid_raw
        .rsplit_once('.')
        .map_or(gid_raw, |(_, right)| right)
        .to_string();
    let firm = unescape_html(c.next("data-firm-leaders-str='", "'"));
    let location = unescape_html(c.next("<h2>", "<").trim());
    let project_type = unescape_html(&strip_html_tags(
        c.next("<div class=\"title\">Type</div>", "<br"),
    ));
    let status = strip_html_tags(c.next("<div class=\"title\">STATUS</div>", "</"));
    let year = strip_html_tags(c.next("<div class=\"title\">YEAR</div>", "</"));
    let size = strip_html_tags(c.next("<div class=\"title\">SIZE</div>", "</"));
    let description = unescape_html(
        &c.next("<span class=\"copy js-copy\">", "</span></div>")
            .replace("<br />", "\n"),
    );

    let mut urls = Vec::new();
    for chunk in page.split("property=\"og:image:secure_url\" content=\"").skip(1) {
        let raw = chunk.split('"').next().unwrap_or("");
        let base = raw.split('?').next().unwrap_or("").trim();
        if !base.is_empty() {
            urls.push(base.to_string());
        }
    }

    let count = urls.len();
    urls.into_iter()
        .enumerate()
        .map(|(idx, img_url)| {
            let num = idx + 1;
            let (mut stem, ext) = nameext_from_url(&img_url);
            if stem.is_empty() {
                stem = format!("{num}");
            }
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "architizer".into());
            fields.insert("title".into(), title.clone());
            fields.insert("slug".into(), slug.clone());
            fields.insert("gid".into(), gid.clone());
            fields.insert("firm".into(), firm.clone());
            fields.insert("location".into(), location.clone());
            fields.insert("type".into(), project_type.clone());
            fields.insert("status".into(), status.clone());
            fields.insert("year".into(), year.clone());
            fields.insert("size".into(), size.clone());
            fields.insert("description".into(), description.clone());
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

fn extract_firm_projects(page: &str) -> Vec<String> {
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for chunk in page.split("<a href=\"/projects/").skip(1) {
        let project = between(chunk, "", "\"");
        if project.is_empty() || project.starts_with("q/") {
            continue;
        }
        let full = format!("{ROOT}/projects/{project}");
        if seen.insert(full.clone()) {
            queue.push(full);
        }
    }
    queue
}

#[async_trait]
impl Extractor for ArchitizerExtractor {
    fn name(&self) -> &'static str {
        "Architizer"
    }

    fn category(&self) -> &'static str {
        "architizer"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Architizer URL: {url}"))?;
        match mode {
            Mode::Project { slug } => {
                let page_url = format!("{ROOT}/projects/{slug}/");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: extract_project_items(&page, &page_url),
                    queue: Vec::new(),
                })
            }
            Mode::Firm { firm } => {
                let firm_url = format!("{ROOT}/firms/{firm}/?requesting_merlin=pages");
                let page = ctx.client.get_text(&firm_url, &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: extract_firm_projects(&page),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{firm}/{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{gid}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_architizer_urls() {
        assert_eq!(
            parse_mode(&Url::parse("https://architizer.com/projects/modern-house/").unwrap()),
            Some(Mode::Project {
                slug: "modern-house".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://architizer.com/firms/acme-studio/").unwrap()),
            Some(Mode::Firm {
                firm: "acme-studio".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://architizer.com/projects/q/page:2/").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.com/projects/x/").unwrap()).is_none());
    }

    #[test]
    fn extracts_project_metadata_and_images() {
        let html = r#"
<meta property="og:image:secure_url" content="https://architizer-prod.imgix.net/media/1/photo_a.jpg?q=60&auto=format">
<meta property="og:image:secure_url" content="https://architizer-prod.imgix.net/media/2/photo_b.png?w=800">
<div id="Pages" data-name='Glass &amp; Timber' data-slug='glass-timber' data-gid='Project.98765' data-firm-leaders-str='Studio North'>
  <h2>Zurich, Switzerland </h2>
  <div class="title">Type</div><a href="/x">Residential</a><br>
  <div class="title">STATUS</div><span>Built</span></p>
  <div class="title">YEAR</div><span>2024</span></p>
  <div class="title">SIZE</div><span>4500 sqft</span></p>
  <span class="copy js-copy">Line 1<br />Line 2</span></div>
</div>
"#;
        let items = extract_project_items(html, "https://architizer.com/projects/glass-timber/");
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://architizer-prod.imgix.net/media/1/photo_a.jpg"
        );
        assert_eq!(items[0].fields["title"], "Glass & Timber");
        assert_eq!(items[0].fields["gid"], "98765");
        assert_eq!(items[0].fields["firm"], "Studio North");
        assert_eq!(items[0].fields["location"], "Zurich, Switzerland");
        assert_eq!(items[0].fields["type"], "Residential");
        assert_eq!(items[0].fields["status"], "Built");
        assert_eq!(items[0].fields["year"], "2024");
        assert_eq!(items[0].fields["size"], "4500 sqft");
        assert_eq!(items[0].fields["description"], "Line 1\nLine 2");
        assert_eq!(items[1].fields["filename"], "photo_b");
        assert_eq!(items[1].fields["extension"], "png");
    }

    #[test]
    fn extracts_firm_projects() {
        let html = r#"
<a href="/projects/q/filter">Filter</a>
<a href="/projects/alpha-tower/">Alpha</a>
<a href="/projects/alpha-tower/">Alpha Dup</a>
<a href="/projects/beta-pavilion/">Beta</a>
"#;
        assert_eq!(
            extract_firm_projects(html),
            vec![
                "https://architizer.com/projects/alpha-tower/",
                "https://architizer.com/projects/beta-pavilion/",
            ]
        );
    }
}
