use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://desktopography.net";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Site,
    Exhibition { year: String },
    Entry { entry: String },
}

pub struct DesktopographyExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "desktopography.net" | "www.desktopography.net") {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [] => Some(Mode::Site),
        [seg] if seg.starts_with("exhibition-") => {
            let year = seg.strip_prefix("exhibition-").unwrap_or("");
            if year.is_empty() {
                None
            } else {
                Some(Mode::Exhibition {
                    year: year.to_string(),
                })
            }
        }
        ["portfolios", entry, ..]
            if !entry.is_empty()
                && entry
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '-') =>
        {
            Some(Mode::Entry {
                entry: (*entry).to_string(),
            })
        }
        _ => None,
    }
}

fn nameext_from_name(name: &str, url: &str) -> (String, String) {
    let decoded = percent_decode_str(name).decode_utf8_lossy().into_owned();
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return (stem.to_string(), ext.to_ascii_lowercase());
        }
    }
    let ext = extension_from_url(url).unwrap_or_else(|| "jpg".to_string());
    (decoded, ext)
}

fn extract_site_exhibitions(page: &str) -> Vec<String> {
    let prefix = "<a href=\"https://desktopography.net/exhibition-";
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for chunk in page.split(prefix).skip(1) {
        let Some((year, _)) = chunk.split_once("/\">") else {
            continue;
        };
        if !year.is_empty() && !year.contains('"') {
            let url = format!("{ROOT}/exhibition-{year}/");
            if seen.insert(url.clone()) {
                out.push(url);
            }
        }
    }
    out
}

fn extract_exhibition_entries(page: &str) -> Vec<String> {
    let base_entry_url = "https://desktopography.net/portfolios/";
    let prefix = format!("<a class=\"overlay-background\" href=\"{base_entry_url}");
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for chunk in page.split(&prefix).skip(1) {
        let Some((slug, _)) = chunk.split_once("\">") else {
            continue;
        };
        if !slug.is_empty() && !slug.contains('"') {
            let url = format!("{base_entry_url}{slug}");
            if seen.insert(url.clone()) {
                out.push(url);
            }
        }
    }
    out
}

fn extract_entry_items(page: &str, page_url: &str, entry: &str) -> Vec<MediaItem> {
    let prefix = "<a target=\"_blank\" href=\"https://desktopography.net";
    let marker = "\" class=\"wallpaper-button\" download=\"";
    let mut items = Vec::new();
    for chunk in page.split(prefix).skip(1) {
        let Some((image_data, _)) = chunk.split_once("\">") else {
            continue;
        };
        let Some((path, filename_attr)) = image_data.split_once(marker) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let img_url = format!("{ROOT}{path}");
        let (mut stem, ext) = nameext_from_name(filename_attr, &img_url);
        if stem.is_empty() {
            stem = format!("{entry}_{}", items.len() + 1);
        }
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "desktopography".into());
        fields.insert("entry".into(), entry.to_string());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

#[async_trait]
impl Extractor for DesktopographyExtractor {
    fn name(&self) -> &'static str {
        "Desktopography"
    }

    fn category(&self) -> &'static str {
        "desktopography"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported Desktopography URL: {url}"))?;
        match mode {
            Mode::Site => {
                let page = ctx.client.get_text(ROOT, &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: extract_site_exhibitions(&page),
                })
            }
            Mode::Exhibition { year } => {
                let page_url = format!("{ROOT}/exhibition-{year}/");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: extract_exhibition_entries(&page),
                })
            }
            Mode::Entry { entry } => {
                let page_url = format!("{ROOT}/portfolios/{entry}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: extract_entry_items(&page, &page_url, &entry),
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{filename}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktopography_urls() {
        assert_eq!(
            parse_mode(&Url::parse("https://desktopography.net/").unwrap()),
            Some(Mode::Site)
        );
        assert_eq!(
            parse_mode(&Url::parse("https://desktopography.net/exhibition-2020/").unwrap()),
            Some(Mode::Exhibition {
                year: "2020".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://desktopography.net/portfolios/green-wave/").unwrap()),
            Some(Mode::Entry {
                entry: "green-wave".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://example.com/portfolios/x").unwrap()).is_none());
    }

    #[test]
    fn extracts_site_exhibition_entry() {
        let site_html = r#"
<a href="https://desktopography.net/exhibition-2020/">2020</a>
<a href="https://desktopography.net/exhibition-2021/">2021</a>
"#;
        assert_eq!(
            extract_site_exhibitions(site_html),
            vec![
                "https://desktopography.net/exhibition-2020/",
                "https://desktopography.net/exhibition-2021/",
            ]
        );

        let exh_html = r#"
<a class="overlay-background" href="https://desktopography.net/portfolios/aurora/">Aurora</a>
"#;
        assert_eq!(
            extract_exhibition_entries(exh_html),
            vec!["https://desktopography.net/portfolios/aurora/"]
        );

        let entry_html = r#"
<a target="_blank" href="https://desktopography.net/wp-content/uploads/2020/aurora-1920x1080.jpg" class="wallpaper-button" download="aurora-1920x1080.jpg">1920x1080</a>
<a target="_blank" href="https://desktopography.net/wp-content/uploads/2020/aurora-3840x2160.png" class="wallpaper-button" download="aurora-3840x2160.png">4K</a>
"#;
        let items = extract_entry_items(
            entry_html,
            "https://desktopography.net/portfolios/aurora",
            "aurora",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://desktopography.net/wp-content/uploads/2020/aurora-1920x1080.jpg"
        );
        assert_eq!(items[0].fields["entry"], "aurora");
        assert_eq!(items[0].fields["filename"], "aurora-1920x1080");
        assert_eq!(items[0].fields["extension"], "jpg");
        assert_eq!(items[1].fields["extension"], "png");
    }
}
