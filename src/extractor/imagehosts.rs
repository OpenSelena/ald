use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extractor, Extraction, MediaItem};

const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "avif", "bmp"];

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    exact: &'static [&'static str],
    suffix: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "imxto", exact: &["imx.to", "img.yt"], suffix: "" },
    Instance { category: "acidimg", exact: &["acidimg.cc"], suffix: "" },
    Instance { category: "imagevenue", exact: &["imagevenue.com"], suffix: ".imagevenue.com" },
    Instance { category: "imagetwist", exact: &["imagetwist.com", "imagehaha.com"], suffix: ".imagetwist.com" },
    Instance { category: "imgadult", exact: &["imgadult.com"], suffix: "" },
    Instance { category: "imgspice", exact: &["imgspice.com"], suffix: "" },
    Instance { category: "pixhost", exact: &["pixhost.to", "pixhost.org"], suffix: "" },
    Instance { category: "postimg", exact: &["postimg.cc", "postimg.org", "postimages.cc", "postimages.org", "pixxxels.cc"], suffix: "" },
    Instance { category: "turboimagehost", exact: &["turboimagehost.com"], suffix: "" },
    Instance { category: "vipr", exact: &["vipr.im"], suffix: "" },
    Instance { category: "imgclick", exact: &["imgclick.net"], suffix: "" },
    Instance { category: "fappic", exact: &["fappic.com"], suffix: ".fappic.com" },
    Instance { category: "picstate", exact: &["picstate.com"], suffix: "" },
    Instance { category: "imgdrive", exact: &["imgdrive.com", "imgdrive.net", "imgtaxi.com", "imgtaxi.net", "imgwallet.com", "imgwallet.net"], suffix: "" },
    Instance { category: "silverpic", exact: &["silverpic.net", "silverpic.com"], suffix: "" },
    Instance { category: "imgpv", exact: &["imgpv.com"], suffix: "" },
];

pub struct ImagehostExtractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    INSTANCES
        .iter()
        .find(|inst| {
            inst.exact.contains(&host.as_str())
                || (!inst.suffix.is_empty() && host.ends_with(inst.suffix))
        })
        .copied()
}

fn attr_re(name: &str) -> Regex {
    Regex::new(&format!(r#"{name}\s*=\s*"([^"]+)""#)).unwrap()
}

fn collect_attr(html: &str, name: &str) -> Vec<String> {
    static HREF: OnceLock<Regex> = OnceLock::new();
    static SRC: OnceLock<Regex> = OnceLock::new();
    let re = match name {
        "href" => HREF.get_or_init(|| attr_re("href")),
        _ => SRC.get_or_init(|| attr_re("(?:src|data-src)")),
    };
    re.captures_iter(html).map(|cap| cap[1].to_string()).collect()
}

fn og_image(html: &str) -> Option<String> {
    for marker in ["og:image", "twitter:image"] {
        if let Some(pos) = html.find(marker) {
            let rest = &html[pos..];
            if let Some(content_pos) = rest.find("content=") {
                let after = &rest[content_pos + 8..];
                let after = after.strip_prefix('"').or_else(|| after.strip_prefix('\''))?;
                if let Some(end) = after.find('"').or_else(|| after.find('\'')) {
                    return Some(unescape(&after[..end]));
                }
            }
        }
    }
    None
}

fn unescape(value: &str) -> String {
    value.replace("&amp;", "&").replace("&quot;", "\"")
}

fn is_image_candidate(value: &str) -> bool {
    let clean = value.split(['?', '#']).next().unwrap_or(value);
    match extension_from_url(value) {
        Some(ext) => IMAGE_EXTS.contains(&ext.as_str()),
        None => clean
            .rsplit_once('.')
            .map(|(_, ext)| IMAGE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
            .unwrap_or(false),
    }
}

fn is_gallery_url(url: &Url) -> bool {
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.collect())
        .unwrap_or_default();
    matches!(segments.first(), Some(&"g") | Some(&"gallery") | Some(&"album"))
        || url.path().contains("/gallery/")
        || url.path().contains("/album/")
}

fn token_of(url: &Url) -> String {
    let segment = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("");
    let decoded = percent_decode_str(segment).decode_utf8_lossy();
    decoded
        .rsplit_once('.')
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| decoded.into_owned())
}

#[async_trait]
impl Extractor for ImagehostExtractor {
    fn name(&self) -> &'static str {
        "Image hosts (Postimg, Pixhost, Imagetwist, TurboImageHost, ...)"
    }

    fn category(&self) -> &'static str {
        "imagehost"
    }

    fn matches(&self, url: &Url) -> bool {
        resolve(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported image host"))?;
        let page_url = url.to_string();
        let host_root = format!(
            "{}://{}",
            url.scheme(),
            url.host_str().unwrap_or(inst.exact.first().unwrap_or(&""))
        );
        let html = ctx.client.get_text(&page_url, &[]).await?;

        let mut urls: Vec<String> = Vec::new();
        let gallery = is_gallery_url(&url);
        if !gallery {
            if let Some(og) = og_image(&html) {
                urls.push(join_url(&host_root, &og));
            }
        }
        if urls.is_empty() {
            let mut seen = HashSet::new();
            let hrefs = collect_attr(&html, "href");
            for href in hrefs.iter().filter(|h| is_image_candidate(h)) {
                let absolute = join_url(&host_root, href);
                if seen.insert(absolute.clone()) {
                    urls.push(absolute);
                }
            }
            if urls.is_empty() {
                for src in collect_attr(&html, "src").iter().filter(|s| is_image_candidate(s)) {
                    let absolute = join_url(&host_root, src);
                    if seen.insert(absolute.clone()) {
                        urls.push(absolute);
                    }
                }
            }
            if !gallery && urls.len() > 1 {
                urls.truncate(1);
            }
        }

        let token = token_of(&url);
        let mut items = Vec::new();
        for (index, image_url) in urls.into_iter().take(1000).enumerate() {
            let stem = image_url
                .rsplit('/')
                .next()
                .and_then(|name| {
                    name.split(['?', '#'])
                        .next()
                        .and_then(|clean| clean.rsplit_once('.'))
                })
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| token.clone());
            let mut fields = BTreeMap::new();
            fields.insert("category".into(), inst.category.to_string());
            fields.insert("domain".into(), url.host_str().unwrap_or("").to_string());
            fields.insert("token".into(), token.clone());
            fields.insert("id".into(), token.clone());
            fields.insert("filename".into(), stem);
            fields.insert(
                "extension".into(),
                extension_from_url(&image_url).unwrap_or_else(|| "jpg".into()),
            );
            fields.insert("num".into(), (index + 1).to_string());
            fields.insert("post_url".into(), page_url.clone());
            items.push(MediaItem {
                url: image_url,
                fields,
                referer: Some(page_url.clone()),
            });
        }
        Ok(Extraction { items, queue: Vec::new() })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{token}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{token}_{filename}.{extension}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_known_hosts() {
        assert!(resolve(&Url::parse("https://postimg.cc/abc123").unwrap()).is_some());
        assert!(resolve(&Url::parse("https://i.imgur.com/x.jpg").unwrap()).is_none());
        assert!(resolve(&Url::parse("https://img12.imagevenue.com/ABC").unwrap()).is_some());
        assert_eq!(
            resolve(&Url::parse("https://pixhost.to/show/1/x.jpg").unwrap()).map(|i| i.category),
            Some("pixhost")
        );
    }

    #[test]
    fn gallery_detection() {
        assert!(is_gallery_url(&Url::parse("https://imx.to/g/ABC").unwrap()));
        assert!(is_gallery_url(&Url::parse("https://pixhost.to/gallery/123").unwrap()));
        assert!(!is_gallery_url(&Url::parse("https://postimg.cc/abc").unwrap()));
    }

    #[test]
    fn finds_og_image_and_candidates() {
        let html = r#"<meta property="og:image" content="https://i.postimg.cc/full.jpg">
        <a href="https://i.postimg.cc/full.jpg"><img src="https://i.postimg.cc/thumb.jpg"></a>"#;
        assert_eq!(og_image(html).as_deref(), Some("https://i.postimg.cc/full.jpg"));
        assert!(is_image_candidate("https://x.org/a/b.PNG?width=1"));
        assert!(!is_image_candidate("https://x.org/page.html"));
    }
}
