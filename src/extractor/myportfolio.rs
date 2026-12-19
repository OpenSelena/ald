use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    domain: String,
    path: String,
    prefix: &'static str,
}

pub struct MyportfolioExtractor;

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

fn parse_target(url: &Url) -> Option<Target> {
    if url.scheme().eq_ignore_ascii_case("myportfolio") {
        if let Some(host) = url.host_str().filter(|h| !h.is_empty()) {
            let first_seg = url
                .path_segments()
                .and_then(|mut s| s.find(|p| !p.is_empty()))
                .map(|s| format!("/{s}"))
                .unwrap_or_default();
            return Some(Target {
                domain: host.to_string(),
                path: first_seg,
                prefix: "myportfolio:",
            });
        }
        let raw = url.path();
        let stripped = raw
            .strip_prefix("https://")
            .or_else(|| raw.strip_prefix("http://"))
            .unwrap_or(raw);
        let (domain, rest) = match stripped.split_once('/') {
            Some((d, r)) => (d, r),
            None => (stripped, ""),
        };
        if domain.is_empty() {
            return None;
        }
        let first_seg = rest
            .split('/')
            .find(|s| !s.is_empty())
            .map(|s| format!("/{s}"))
            .unwrap_or_default();
        return Some(Target {
            domain: domain.to_string(),
            path: first_seg,
            prefix: "myportfolio:",
        });
    }

    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let sub = host.strip_suffix(".myportfolio.com")?;
    if sub.is_empty()
        || !sub
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    let first_seg = url
        .path_segments()?
        .find(|s| !s.is_empty())
        .map(|s| format!("/{s}"))
        .unwrap_or_default();
    Some(Target {
        domain: host,
        path: first_seg,
        prefix: "",
    })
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

fn extract_metadata(page: &str) -> Result<(String, String, String)> {
    let mut c = Cursor::new(page);
    let user = {
        let q = c.next("property=\"og:title\" content=\"", "\"");
        if q.is_empty() {
            c.next("property=og:title content=\"", "\"")
        } else {
            q
        }
    };
    let descr = {
        let q = c.next("property=\"og:description\" content=\"", "\"");
        if q.is_empty() {
            c.next("property=og:description content=\"", "\"")
        } else {
            q
        }
    };
    let title_block = c.next("<h1 ", "</h1>");

    let (user_raw, title_raw) = if !title_block.is_empty() {
        let title_part = title_block
            .split_once('>')
            .map_or("", |(_, right)| right);
        let title_chars = title_part.chars().count();
        let user_chars = user.chars().count();
        let trimmed_user = if user_chars > title_chars + 3 {
            user.chars()
                .take(user_chars - title_chars - 3)
                .collect::<String>()
        } else {
            user.to_string()
        };
        (trimmed_user, title_part.to_string())
    } else if !user.is_empty() {
        let (u, t) = user.split_once(" - ").unwrap_or((user, ""));
        (u.to_string(), t.to_string())
    } else {
        bail!("404 Not Found");
    };

    Ok((
        unescape_html(&user_raw),
        unescape_html(&title_raw),
        unescape_html(descr),
    ))
}

fn extract_image_urls(page: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for chunk in page.split("js-lightbox\" data-src=\"").skip(1) {
        let u = chunk.split('"').next().unwrap_or("");
        if !u.is_empty() {
            urls.push(unescape_html(u));
        }
    }
    if !urls.is_empty() {
        return urls;
    }
    for chunk in page.split("data-src=\"").skip(1) {
        let u = chunk.split('"').next().unwrap_or("");
        if !u.is_empty() {
            urls.push(unescape_html(u));
        }
    }
    urls
}

fn extract_projects(projects_html: &str, prefix: &str, domain: &str) -> Vec<String> {
    let base = format!("{prefix}https://{domain}");
    let mut queue = Vec::new();
    let mut seen = HashSet::new();
    for chunk in projects_html.split(" href=\"").skip(1) {
        let path = chunk.split('"').next().unwrap_or("");
        if path.is_empty() {
            continue;
        }
        let full = format!("{base}{path}");
        if seen.insert(full.clone()) {
            queue.push(full);
        }
    }
    queue
}

#[async_trait]
impl Extractor for MyportfolioExtractor {
    fn name(&self) -> &'static str {
        "MyPortfolio"
    }

    fn category(&self) -> &'static str {
        "myportfolio"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target =
            parse_target(&url).ok_or_else(|| anyhow!("unsupported MyPortfolio URL: {url}"))?;
        let req_url = format!("https://{}{}", target.domain, target.path);
        let (page, final_url) = ctx.client.get_text_final(&req_url, &[]).await?;
        let redirected_missing = final_url.as_str() != req_url
            && final_url
                .host_str()
                .is_some_and(|h| h.ends_with(".adobe.com"))
            && final_url.path() == "/missing";
        if redirected_missing {
            bail!("404 Not Found: {req_url}");
        }

        let projects = between(&page, "<section class=\"project-covers", "</section>");
        if !projects.is_empty() {
            return Ok(Extraction {
                items: Vec::new(),
                queue: extract_projects(projects, target.prefix, &target.domain),
            });
        }

        let (user, title, description) = extract_metadata(&page)?;
        let imgs = extract_image_urls(&page);
        let count = imgs.len();
        let items = imgs
            .into_iter()
            .enumerate()
            .map(|(idx, img_url)| {
                let num = idx + 1;
                let (mut stem, ext) = nameext_from_url(&img_url);
                if stem.is_empty() {
                    stem = format!("{num:02}");
                }
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "myportfolio".into());
                fields.insert("user".into(), user.clone());
                fields.insert("title".into(), title.clone());
                fields.insert("description".into(), description.clone());
                fields.insert("num".into(), num.to_string());
                fields.insert("count".into(), count.to_string());
                fields.insert("filename".into(), stem);
                fields.insert("extension".into(), ext);
                MediaItem {
                    url: img_url,
                    fields,
                    referer: Some(req_url.clone()),
                }
            })
            .collect();

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}/{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{user}_{filename}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_myportfolio_urls() {
        assert_eq!(
            parse_target(&Url::parse("https://alice.myportfolio.com/work").unwrap()),
            Some(Target {
                domain: "alice.myportfolio.com".into(),
                path: "/work".into(),
                prefix: ""
            })
        );
        assert_eq!(
            parse_target(&Url::parse("myportfolio:https://custom.org/album").unwrap()),
            Some(Target {
                domain: "custom.org".into(),
                path: "/album".into(),
                prefix: "myportfolio:"
            })
        );
        assert_eq!(
            parse_target(&Url::parse("myportfolio:custom.org").unwrap()),
            Some(Target {
                domain: "custom.org".into(),
                path: "".into(),
                prefix: "myportfolio:"
            })
        );
        assert!(matches!(
            parse_target(&Url::parse("https://cdn.myportfolio.com/x.jpg").unwrap()),
            Some(Target { domain, .. }) if domain == "cdn.myportfolio.com"
        ));
    }

    #[test]
    fn extracts_gallery_and_projects() {
        let gallery_html = r#"
<meta property="og:title" content="Alice Artist - Summer - 2025">
<meta property="og:description" content="My gallery &amp; notes">
<h1 class="title">Summer - 2025</h1>
<div class="js-lightbox" data-src="https://cdn.myportfolio.com/1/pic1.jpg"></div>
<div class="js-lightbox" data-src="https://cdn.myportfolio.com/1/pic2.png"></div>
"#;
        let (user, title, descr) = extract_metadata(gallery_html).unwrap();
        assert_eq!(user, "Alice Artist");
        assert_eq!(title, "Summer - 2025");
        assert_eq!(descr, "My gallery & notes");
        assert_eq!(
            extract_image_urls(gallery_html),
            vec![
                "https://cdn.myportfolio.com/1/pic1.jpg",
                "https://cdn.myportfolio.com/1/pic2.png",
            ]
        );

        let portfolio_html = r#"
<section class="project-covers">
  <a class="cover" href="/proj-a">A</a>
  <a class="cover" href="/proj-b">B</a>
</section>
"#;
        let projects = between(portfolio_html, "<section class=\"project-covers", "</section>");
        assert_eq!(
            extract_projects(projects, "myportfolio:", "custom.org"),
            vec![
                "myportfolio:https://custom.org/proj-a",
                "myportfolio:https://custom.org/proj-b",
            ]
        );
    }
}
