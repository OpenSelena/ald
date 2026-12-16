use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://cfake.com";
const MAX_PAGES: usize = 10_000;

struct Target {
    kind: String,
    type_name_raw: String,
    type_id: String,
    sub_id: Option<String>,
    pnum: usize,
}

pub struct CfakeExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("cfake.com" | "www.cfake.com")
    )
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn parse_page_seg(seg: &str) -> Option<usize> {
    let digits = seg.strip_prefix('p')?;
    if !is_digits(digits) {
        return None;
    }
    digits.parse::<usize>().ok()
}

fn parse_target(url: &Url) -> Option<Target> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let kind_raw = *segments.get(1)?;
    if segments.first().copied() != Some("images") {
        return None;
    }
    let normalize_kind = |k: &str| -> String {
        if let Some(stem) = k.strip_suffix("ies") {
            format!("{stem}y")
        } else {
            k.to_string()
        }
    };
    match (kind_raw, segments.get(2..)) {
        ("celebrity" | "categories", Some([type_name, type_id])) if is_digits(type_id) => {
            Some(Target {
                kind: normalize_kind(kind_raw),
                type_name_raw: (*type_name).to_string(),
                type_id: (*type_id).to_string(),
                sub_id: None,
                pnum: 1,
            })
        }
        ("celebrity" | "categories", Some([type_name, type_id, page_seg]))
            if is_digits(type_id) =>
        {
            let pnum = parse_page_seg(page_seg)?.max(1);
            Some(Target {
                kind: normalize_kind(kind_raw),
                type_name_raw: (*type_name).to_string(),
                type_id: (*type_id).to_string(),
                sub_id: None,
                pnum,
            })
        }
        ("created" | "country", Some([type_name, type_id, sub_id]))
            if is_digits(type_id) && is_digits(sub_id) =>
        {
            Some(Target {
                kind: normalize_kind(kind_raw),
                type_name_raw: (*type_name).to_string(),
                type_id: (*type_id).to_string(),
                sub_id: Some((*sub_id).to_string()),
                pnum: 1,
            })
        }
        ("created" | "country", Some([type_name, type_id, sub_id, page_seg]))
            if is_digits(type_id) && is_digits(sub_id) =>
        {
            let pnum = parse_page_seg(page_seg)?.max(1);
            Some(Target {
                kind: normalize_kind(kind_raw),
                type_name_raw: (*type_name).to_string(),
                type_id: (*type_id).to_string(),
                sub_id: Some((*sub_id).to_string()),
                pnum,
            })
        }
        _ => None,
    }
}

struct ParsedImage {
    url: String,
    id: String,
    name: String,
    date: String,
    rating: String,
}

fn extract_images(page: &str) -> Vec<ParsedImage> {
    let mut out = Vec::new();
    for chunk in page.split("<a href=\"javascript:showimage(").skip(1) {
        let item = chunk.split("</div></div>").next().unwrap_or("");
        let show_param = between(item, "show=", "&");
        if show_param.is_empty() {
            continue;
        }
        let picture_id = between(item, "id_picture=", "&");
        let id = if picture_id.is_empty() {
            "0".to_string()
        } else {
            picture_id.parse::<u64>().unwrap_or(0).to_string()
        };
        let name_param = between(item, "p_name=", "'");
        let name = if name_param.is_empty() {
            String::new()
        } else {
            unescape_html(name_param)
        };
        let date = between(item, "id=\"date_vignette\">", "</div>").to_string();
        let rating_text = between(item, "class=\"current-rating\"", "</li>");
        let rating = between(rating_text, "width:", "px").to_string();
        let image_url = format!("{ROOT}/medias/photos/{show_param}");
        out.push(ParsedImage {
            url: image_url,
            id,
            name,
            date,
            rating,
        });
    }
    out
}

fn check_pagination(page: &str) -> Option<usize> {
    let current_section = between(page, "id=\"num_page_current\"", "</div>");
    if current_section.is_empty() {
        return None;
    }
    let current_str = between(current_section, "\">", "</a>");
    let current_page = current_str.trim().parse::<usize>().ok()?;
    if current_page == 0 {
        return None;
    }
    let next_page = current_page + 1;
    let quote_pat = format!("/p{next_page}\"");
    let space_pat = format!("/p{next_page} ");
    if page.contains(&quote_pat) || page.contains(&space_pat) {
        Some(next_page)
    } else {
        None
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

#[async_trait]
impl Extractor for CfakeExtractor {
    fn name(&self) -> &'static str {
        "Cfake"
    }

    fn category(&self) -> &'static str {
        "cfake"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported cfake URL"))?;
        let type_name = percent_decode_str(&target.type_name_raw)
            .decode_utf8_lossy()
            .replace('_', " ");

        let mut base = format!(
            "{ROOT}/images/{}/{}/{}",
            target.kind, target.type_name_raw, target.type_id
        );
        if let Some(sub) = &target.sub_id {
            base.push('/');
            base.push_str(sub);
        }

        let mut pnum = target.pnum;
        let mut seen_pages = HashSet::new();
        let mut items = Vec::new();

        for _ in 0..MAX_PAGES {
            if !seen_pages.insert(pnum) {
                break;
            }
            let page_url = if pnum < 2 {
                base.clone()
            } else {
                format!("{base}/p{pnum}")
            };
            let page = ctx.client.get_text(&page_url, &[]).await?;
            let images = extract_images(&page);
            if images.is_empty() {
                break;
            }

            for (idx, img) in images.into_iter().enumerate() {
                let num = idx + 1 + (pnum - 1) * 50;
                let (stem, ext) = nameext_from_url(&img.url);
                let ext = if ext.is_empty() {
                    extension_from_url(&img.url).unwrap_or_else(|| "jpg".to_string())
                } else {
                    ext
                };
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "cfake".into());
                fields.insert("type".into(), target.kind.clone());
                fields.insert("type_id".into(), target.type_id.clone());
                fields.insert("type_name".into(), type_name.clone());
                if let Some(sub) = &target.sub_id {
                    fields.insert("sub_id".into(), sub.clone());
                }
                fields.insert("page".into(), pnum.to_string());
                fields.insert("num".into(), num.to_string());
                fields.insert("id".into(), img.id);
                fields.insert("name".into(), img.name);
                fields.insert("date".into(), img.date);
                fields.insert("rating".into(), img.rating);
                fields.insert("filename".into(), stem);
                fields.insert("extension".into(), ext);
                items.push(MediaItem {
                    url: img.url,
                    fields,
                    referer: Some(page_url.clone()),
                });
            }

            let Some(next) = check_pagination(&page) else {
                break;
            };
            pnum = next;
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{type}/{type_name} ({type_id})"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{type_name}_{id}.{extension}"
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
        for raw in [
            "https://cfake.com/images/celebrity/Jane_Doe/123",
            "https://www.cfake.com/images/categories/Movies/45/p2",
            "https://cfake.com/images/created/Artist/99/12",
            "https://cfake.com/images/country/France/7/3/p4",
        ] {
            assert!(CfakeExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
        assert!(!CfakeExtractor.matches(&Url::parse("https://cfake.com/images/celebrity/Jane").unwrap()));
        assert!(!CfakeExtractor.matches(&Url::parse("https://example.com/images/celebrity/Jane/1").unwrap()));
    }

    #[test]
    fn parses_images_and_pagination() {
        let html = r#"
            <a href="javascript:showimage('big.php?show=2025/pic1.jpg&id_picture=777&p_name=Pic%201')">
            <div id="date_vignette">2025-01-02</div>
            <li class="current-rating" style="width:65px"></li>
            </div></div>
            <div id="num_page_current"><a href="/images/celebrity/Jane/123/p1">1</a></div>
            <a href="/images/celebrity/Jane/123/p2">2</a>
        "#;
        let imgs = extract_images(html);
        assert_eq!(imgs.len(), 1);
        assert_eq!(imgs[0].url, "https://cfake.com/medias/photos/2025/pic1.jpg");
        assert_eq!(imgs[0].id, "777");
        assert_eq!(imgs[0].date, "2025-01-02");
        assert_eq!(imgs[0].rating, "65");
        assert_eq!(check_pagination(html), Some(2));
    }
}
