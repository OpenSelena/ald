use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use tokio::sync::mpsc;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://rule34.us";
const PER_PAGE: usize = 42;

enum Mode {
    Post { id: String },
    Tag { tags: String },
}

pub struct Rule34usExtractor;

fn post_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"><a id=['"](\d+)['"]"#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("rule34.us") | Some("www.rule34.us")
    )
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    if url.path() != "/index.php" {
        return None;
    }
    let route = query_param(url, "r")?;
    match route.as_str() {
        "posts/view" => query_param(url, "id")
            .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
            .map(|id| Mode::Post { id }),
        "posts/index" => Some(Mode::Tag {
            tags: query_param(url, "q").unwrap_or_default().replace('+', " "),
        }),
        _ => None,
    }
}

fn normalize_media_url(raw: &str) -> String {
    let fixed = raw.replace("//video-cdn1.", "//video.");
    join_url(ROOT, &fixed)
}

fn parse_post_view(id: &str, html: &str) -> Result<MediaItem> {
    let tags = unescape_html(
        between(html, "name=\"keywords\" content=\"", "\"")
            .trim()
            .trim_end_matches(',')
            .trim(),
    );
    let width = between(html, "Size: ", "w").trim().to_string();
    let height = between(html, " x ", "h").trim().to_string();

    let scope = html
        .find("Size: ")
        .map(|pos| &html[pos..])
        .unwrap_or(html);
    let raw_media = {
        let vid = between(scope, "<source src=\"", "\"");
        if !vid.is_empty() {
            vid
        } else {
            between(scope, "<img src=\"", "\"")
        }
    };
    if raw_media.is_empty() {
        return Err(anyhow!("rule34us post {id}: missing media URL"));
    }

    let media_url = normalize_media_url(raw_media);
    let file_part = media_url.rsplit('/').next().unwrap_or("");
    let md5 = file_part.split('.').next().unwrap_or("").to_string();
    let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "rule34us".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("md5".into(), md5);
    fields.insert("tags".into(), tags);
    fields.insert("width".into(), width);
    fields.insert("height".into(), height);
    fields.insert("filename".into(), format!("rule34us_{id}"));
    fields.insert("extension".into(), ext);

    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}/index.php?r=posts/view&id={id}")),
    })
}

fn parse_tag_post_ids(html: &str) -> Vec<String> {
    post_id_re()
        .captures_iter(html)
        .map(|c| c[1].to_string())
        .collect()
}

#[async_trait]
impl Extractor for Rule34usExtractor {
    fn name(&self) -> &'static str {
        "Rule34.us"
    }

    fn category(&self) -> &'static str {
        "rule34us"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{md5}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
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
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported rule34.us URL"))?;
    match mode {
        Mode::Post { id } => {
            let page_url = format!("{ROOT}/index.php?r=posts/view&id={id}");
            let html = ctx.client.get_text(&page_url, &[]).await?;
            Ok(Extraction {
                items: vec![parse_post_view(&id, &html)?],
                queue: Vec::new(),
            })
        }
        Mode::Tag { tags } => {
            if tx.is_some() {
                let mut items = Vec::new();
                let mut cursor_id: Option<String> = None;
                for _ in 0..100 {
                    let q_val = match cursor_id {
                        Some(ref last) if !tags.is_empty() => format!("{tags} id:<{last}"),
                        Some(ref last) => format!("id:<{last}"),
                        None => tags.clone(),
                    };
                    let enc_q = utf8_percent_encode(&q_val, NON_ALPHANUMERIC).to_string();
                    let api_url = format!("{ROOT}/index.php?r=posts/index&q={enc_q}");
                    let html = ctx.client.get_text(&api_url, &[]).await?;
                    let ids = parse_tag_post_ids(&html);
                    let cnt = ids.len();
                    let last = ids.last().cloned();
                    for pid in ids {
                        let page_url = format!("{ROOT}/index.php?r=posts/view&id={pid}");
                        let post_html = ctx.client.get_text(&page_url, &[]).await?;
                        let item = parse_post_view(&pid, &post_html)?;
                        if !offer_item(tx, item, &mut items) {
                            return Ok(Extraction::default());
                        }
                    }
                    if cnt < PER_PAGE || last.is_none() {
                        break;
                    }
                    cursor_id = last;
                }
                return Ok(Extraction {
                    items,
                    queue: Vec::new(),
                });
            }
            let mut queue = Vec::new();
            let mut cursor_id: Option<String> = None;
            for _ in 0..100 {
                let q_val = match cursor_id {
                    Some(ref last) if !tags.is_empty() => format!("{tags} id:<{last}"),
                    Some(ref last) => format!("id:<{last}"),
                    None => tags.clone(),
                };
                let enc_q = utf8_percent_encode(&q_val, NON_ALPHANUMERIC).to_string();
                let api_url = format!("{ROOT}/index.php?r=posts/index&q={enc_q}");
                let html = ctx.client.get_text(&api_url, &[]).await?;
                let ids = parse_tag_post_ids(&html);
                let cnt = ids.len();
                let last = ids.last().cloned();
                for pid in ids {
                    queue.push(format!("{ROOT}/index.php?r=posts/view&id={pid}"));
                }
                if cnt < PER_PAGE || last.is_none() {
                    break;
                }
                cursor_id = last;
            }
            Ok(Extraction {
                items: Vec::new(),
                queue,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://rule34.us/index.php?r=posts/view&id=12345").unwrap()),
            Some(Mode::Post { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://rule34.us/index.php?r=posts/index&q=knight+armor").unwrap()),
            Some(Mode::Tag { tags }) if tags == "knight armor"
        ));
    }

    #[test]
    fn parses_post_and_index() {
        let post_html = r#"
            <meta name="keywords" content="elf, knight, ">
            <img src="https://rule34.us/logo.png">
            <li>Size: 1080w x 1920h</li>
            <video><source src="https://video-cdn1.rule34.us/data/aa/bb/abcdef.mp4"></video>
        "#;
        let item = parse_post_view("999", post_html).unwrap();
        assert_eq!(item.url, "https://video.rule34.us/data/aa/bb/abcdef.mp4");
        assert_eq!(item.fields["tags"], "elf, knight");
        assert_eq!(item.fields["width"], "1080");
        assert_eq!(item.fields["height"], "1920");

        let index_html = r#"<div class="thumb"><a id="101" href="..."></a></div><div class="thumb"><a id="102" href="..."></a></div>"#;
        assert_eq!(parse_tag_post_ids(index_html), vec!["101", "102"]);
    }
}
