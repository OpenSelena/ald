use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use tokio::sync::mpsc;

use crate::extractor::{extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.listal.com";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Image { id: String },
    People { name: String },
}

pub struct ListalExtractor;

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

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "listal.com" | "www.listal.com") {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["viewimage", raw_id] => {
            let digits: String = raw_id.chars().take_while(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                None
            } else {
                Some(Mode::Image { id: digits })
            }
        }
        [name, "pictures", ..] if !name.is_empty() => Some(Mode::People {
            name: (*name).to_string(),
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

fn parse_listal_date(raw: &str) -> String {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() != 4 {
        return raw.trim().to_string();
    }
    let Ok(day) = parts[0].parse::<u32>() else {
        return raw.trim().to_string();
    };
    let month = match parts[1].to_ascii_lowercase().as_str() {
        "january" => 1,
        "february" => 2,
        "march" => 3,
        "april" => 4,
        "may" => 5,
        "june" => 6,
        "july" => 7,
        "august" => 8,
        "september" => 9,
        "october" => 10,
        "november" => 11,
        "december" => 12,
        _ => return raw.trim().to_string(),
    };
    let Ok(year) = parts[2].parse::<u32>() else {
        return raw.trim().to_string();
    };
    let Some((h_str, m_str)) = parts[3].split_once(':') else {
        return raw.trim().to_string();
    };
    let (Ok(hour), Ok(min)) = (h_str.parse::<u32>(), m_str.parse::<u32>()) else {
        return raw.trim().to_string();
    };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:00")
}

fn extract_image_item(page: &str, image_id: &str, page_url: &str) -> Option<MediaItem> {
    let mut c = Cursor::new(page);
    let url = c.next("<div><center><img src='", "'").trim().to_string();
    if url.is_empty() {
        return None;
    }
    let title = unescape_html(c.next("title=\"", "\""));
    let width = c.next("width='", "'").trim().parse::<u64>().unwrap_or(0);
    let height = c.next("height='", "'").trim().parse::<u64>().unwrap_or(0);
    let author_url = c.next("Added by <a href='", "'").to_string();
    let author = unescape_html(c.next(">", "<"));
    let date = parse_listal_date(c.next(" ago on ", "<"));

    let (mut stem, ext) = nameext_from_url(&url);
    if stem.is_empty() {
        stem = image_id.to_string();
    }

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "listal".into());
    fields.insert("id".into(), image_id.to_string());
    fields.insert("title".into(), title);
    fields.insert("width".into(), width.to_string());
    fields.insert("height".into(), height.to_string());
    fields.insert("author_url".into(), author_url);
    fields.insert("author".into(), author);
    fields.insert("date".into(), date);
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);

    Some(MediaItem {
        url,
        fields,
        referer: Some(page_url.to_string()),
    })
}

fn extract_people_image_ids(page: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for chunk in page.split("listal.com/viewimage/").skip(1) {
        let raw = chunk.split('\'').next().unwrap_or("");
        let digits: String = raw.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            ids.push(digits);
        }
    }
    ids
}

#[async_trait]
impl Extractor for ListalExtractor {
    fn name(&self) -> &'static str {
        "Listal"
    }

    fn category(&self) -> &'static str {
        "listal"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{title}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}/{filename}"
    }
}

fn offer_item(
    tx: Option<&mpsc::UnboundedSender<MediaItem>>,
    item: MediaItem,
    acc: &mut Vec<MediaItem>,
) -> bool {
    match tx {
        Some(tx) => tx.send(item).is_ok(),
        None => {
            acc.push(item);
            true
        }
    }
}

async fn extract_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Listal URL: {url}"))?;
    match mode {
        Mode::Image { id } => {
            let page_url = format!("{ROOT}/viewimage/{id}h");
            let page = ctx.client.get_text(&page_url, &[]).await?;
            let item = extract_image_item(&page, &id, &page_url)
                .ok_or_else(|| anyhow!("listal {id}: image URL not found"))?;
            Ok(Extraction {
                items: vec![item],
                queue: Vec::new(),
            })
        }
        Mode::People { name } => {
            let base_url = format!("{ROOT}/{name}/pictures");
            let mut items = Vec::new();
            let mut seen_ids = HashSet::new();
            let mut seen_pages = HashSet::new();
            let mut pnum = 1u64;
            let mut req_url = base_url.clone();

            while seen_pages.insert(req_url.clone()) {
                let page = ctx.client.get_text(&req_url, &[]).await?;
                let mut added = 0usize;
                for id in extract_people_image_ids(&page) {
                    if !seen_ids.insert(id.clone()) {
                        continue;
                    }
                    added += 1;
                    let page_url = format!("{ROOT}/viewimage/{id}h");
                    let detail = ctx.client.get_text(&page_url, &[]).await?;
                    if let Some(item) = extract_image_item(&detail, &id, &page_url) {
                        if !offer_item(tx, item, &mut items) {
                            return Ok(Extraction::default());
                        }
                    }
                }
                if page.contains("<span class='nextprev'>Next") || added == 0 {
                    break;
                }
                pnum += 1;
                req_url = format!("{base_url}/{pnum}");
            }

            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_listal_urls() {
        assert_eq!(
            parse_mode(&Url::parse("https://www.listal.com/viewimage/12345678").unwrap()),
            Some(Mode::Image {
                id: "12345678".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://listal.com/jane-doe/pictures").unwrap()),
            Some(Mode::People {
                name: "jane-doe".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://www.listal.com/movies").unwrap()).is_none());
    }

    #[test]
    fn extracts_image_and_people_ids() {
        let view_html = r#"
<div><center><img src='https://ilarge.lisimg.com/image/12345678/800full-jane-doe.jpg' title="Jane &amp; Friends" width='800' height='1200'>
Added by <a href='https://www.listal.com/user/bob'>bob_user</a> 5 days ago on 14 May 2023 09:45</span>
"#;
        let item = extract_image_item(
            view_html,
            "12345678",
            "https://www.listal.com/viewimage/12345678h",
        )
        .unwrap();
        assert_eq!(
            item.url,
            "https://ilarge.lisimg.com/image/12345678/800full-jane-doe.jpg"
        );
        assert_eq!(item.fields["title"], "Jane & Friends");
        assert_eq!(item.fields["width"], "800");
        assert_eq!(item.fields["height"], "1200");
        assert_eq!(item.fields["author"], "bob_user");
        assert_eq!(item.fields["date"], "2023-05-14T09:45:00");
        assert_eq!(item.fields["filename"], "800full-jane-doe");

        let list_html = r#"
<a href='https://www.listal.com/viewimage/111'>1</a>
<a href='https://www.listal.com/viewimage/222h'>2</a>
"#;
        assert_eq!(extract_people_image_ids(list_html), vec!["111", "222"]);
    }
}
