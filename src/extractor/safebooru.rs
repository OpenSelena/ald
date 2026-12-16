use anyhow::{bail, Result};
use async_trait::async_trait;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extractor, Extraction, MediaItem};

const ROOT: &str = "https://safebooru.org";
const PER_PAGE: usize = 100;

pub struct SafebooruExtractor;

enum Target {
    List { tags: String },
    View { id: String },
}

fn parse_target(url: &Url) -> Option<Target> {
    let host = url.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    if host != "safebooru.org" {
        return None;
    }
    let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let page = params.get("page").map(String::as_str).unwrap_or("");
    if page == "post" {
        match params.get("s").map(String::as_str) {
            Some("list") => Some(Target::List {
                tags: params.get("tags").cloned().unwrap_or_default(),
            }),
            Some("view") => params
                .get("id")
                .filter(|id| !id.is_empty())
                .map(|id| Target::View { id: id.clone() }),
            _ => None,
        }
    } else if page == "dapi"
        && params.get("s").map(String::as_str) == Some("post")
        && params.get("q").map(String::as_str) == Some("index")
    {
        Some(Target::List {
            tags: params.get("tags").cloned().unwrap_or_default(),
        })
    } else {
        None
    }
}

fn api_url(tags: &str, pid: usize) -> String {
    let query = Serializer::new(String::new())
        .append_pair("page", "dapi")
        .append_pair("s", "post")
        .append_pair("q", "index")
        .append_pair("tags", tags)
        .append_pair("pid", &pid.to_string())
        .append_pair("limit", &PER_PAGE.to_string())
        .finish();
    format!("{ROOT}/index.php?{query}")
}

#[async_trait]
impl Extractor for SafebooruExtractor {
    fn name(&self) -> &'static str {
        "Safebooru"
    }

    fn category(&self) -> &'static str {
        "safebooru"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow::anyhow!("unsupported safebooru URL"))?;
        let (tags, single) = match target {
            Target::View { id } => (format!("id:{id}"), true),
            Target::List { tags } => (tags, false),
        };

        let mut items = Vec::new();
        let mut pid = 0usize;
        loop {
            let xml = ctx.client.get_text(&api_url(&tags, pid), &[]).await?;
            if xml.trim().is_empty() {
                break;
            }
            let (total, batch) = parse_posts_xml(&xml)?;
            let batch_len = batch.len();
            items.extend(batch);
            if single || batch_len < PER_PAGE {
                break;
            }
            if total > 0 && items.len() >= total {
                break;
            }
            pid += 1;
            if pid > 100_000 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(Extraction { items })
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}_{md5}.{extension}"
    }
}

fn parse_posts_xml(xml: &str) -> Result<(usize, Vec<MediaItem>)> {
    let doc = roxmltree::Document::parse(xml)?;
    let root = doc.root_element();
    if root.tag_name().name() != "posts" {
        bail!("unexpected XML root <{}>", root.tag_name().name());
    }
    let total = root
        .attribute("count")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let mut items = Vec::new();
    for node in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "post")
    {
        let Some(file_url) = node.attribute("file_url").filter(|s| !s.is_empty()) else {
            continue;
        };
        let id = node.attribute("id").unwrap_or("").to_string();
        let md5 = node.attribute("md5").unwrap_or("").to_string();
        let url = if file_url.starts_with('/') {
            format!("{ROOT}{file_url}")
        } else {
            file_url.to_string()
        };
        let extension = extension_from_url(&url).unwrap_or_else(|| "jpg".to_string());
        let filename = if md5.is_empty() { id.clone() } else { md5.clone() };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "safebooru".into());
        fields.insert("id".into(), id.clone());
        fields.insert("md5".into(), md5);
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), extension);
        fields.insert(
            "tags".into(),
            node.attribute("tags").unwrap_or("").trim().to_string(),
        );
        fields.insert("rating".into(), node.attribute("rating").unwrap_or("").to_string());
        fields.insert("width".into(), node.attribute("width").unwrap_or("").to_string());
        fields.insert("height".into(), node.attribute("height").unwrap_or("").to_string());
        fields.insert(
            "created_at".into(),
            node.attribute("created_at").unwrap_or("").to_string(),
        );
        fields.insert("source".into(), node.attribute("source").unwrap_or("").to_string());

        items.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/index.php?page=post&s=view&id={id}")),
        });
    }
    Ok((total, items))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<posts count="2" offset="0">
<post height="900" file_url="https://safebooru.org/images/1/abc.jpg" tags=" 1girl solo " id="42" width="600" md5="deadbeef" created_at="Wed Dec 16 13:30:25 +0100 2026"/>
<post height="100" file_url="https://safebooru.org/images/1/def.png" tags="landscape" id="43" width="200" md5="" created_at=""/>
</posts>"#;

    #[test]
    fn parses_posts_xml() {
        let (total, items) = parse_posts_xml(SAMPLE).unwrap();
        assert_eq!(total, 2);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://safebooru.org/images/1/abc.jpg");
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("deadbeef"));
        assert_eq!(items[0].fields.get("extension").map(String::as_str), Some("jpg"));
        assert_eq!(items[0].fields.get("tags").map(String::as_str), Some("1girl solo"));
        assert_eq!(items[1].fields.get("filename").map(String::as_str), Some("43"));
        assert_eq!(items[1].fields.get("extension").map(String::as_str), Some("png"));
    }

    #[test]
    fn matches_list_and_view_urls() {
        let list = Url::parse("https://safebooru.org/index.php?page=post&s=list&tags=hololive").unwrap();
        let view = Url::parse("https://safebooru.org/index.php?page=post&s=view&id=42").unwrap();
        let other = Url::parse("https://safebooru.org/index.php?page=pool&s=show&id=1").unwrap();
        assert!(parse_target(&list).is_some());
        assert!(parse_target(&view).is_some());
        assert!(parse_target(&other).is_none());
    }
}
