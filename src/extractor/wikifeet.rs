use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
struct Route {
    category: &'static str,
    site_type: &'static str,
    root: String,
    celeb: String,
}

pub struct WikifeetExtractor;

fn parse_route(url: &Url) -> Option<Route> {
    let host = url.host_str()?.to_ascii_lowercase();
    let (category, site_type) = match host.as_str() {
        "wikifeet.com" | "www.wikifeet.com" => ("wikifeet", "women"),
        "wikifeetx.com" | "www.wikifeetx.com" => ("wikifeetx", "women"),
        "men.wikifeet.com" => ("wikifeet", "men"),
        _ => return None,
    };
    let celeb = url
        .path_segments()?
        .find(|s| !s.is_empty())?;
    let scheme = if url.scheme() == "http" { "http" } else { "https" };
    Some(Route {
        category,
        site_type,
        root: format!("{scheme}://{host}"),
        celeb: celeb.to_string(),
    })
}

fn expand_tag(code: &str) -> Option<&'static str> {
    match code {
        "C" => Some("Close-up"),
        "T" => Some("Toenails"),
        "N" => Some("Nylons"),
        "A" => Some("Arches"),
        "S" => Some("Soles"),
        "B" => Some("Barefoot"),
        _ => None,
    }
}

fn extract_balanced_array(text: &str, marker: &str) -> Option<String> {
    let start = text.find(marker)? + marker.len() - 1;
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(text[start..=start + offset].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn parse_gallery_items(html: &str, route: &Route) -> Result<Vec<MediaItem>> {
    let birthplace = unescape_html(between(html, "\"bplace\":\"", "\""));
    let raw_bdate = unescape_html(between(html, "\"bdate\":\"", "\""));
    let birthday: String = raw_bdate.chars().take(10).collect();
    let shoesize = unescape_html(
        between(html, "\"ssize\":", ",")
            .trim()
            .trim_matches('"'),
    );
    let rating = between(html, "\"score\":", ",").trim().to_string();
    let raw_cname = unescape_html(between(html, "\"cname\":\"", "\""));
    let celebrity = if raw_cname.is_empty() {
        route.celeb.clone()
    } else {
        raw_cname
    };

    let array_json = extract_balanced_array(html, "\"gallery\":[")
        .ok_or_else(|| anyhow!("wikifeet {}: gallery data not found", route.celeb))?;
    let entries: Vec<Value> = serde_json::from_str(&array_json)?;
    let page_url = format!("{}/{}", route.root, route.celeb);

    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let pid = entry.get("pid").map(value_to_string).unwrap_or_default();
        if pid.is_empty() {
            continue;
        }
        let width = entry.get("pw").map(value_to_string).unwrap_or_default();
        let height = entry.get("ph").map(value_to_string).unwrap_or_default();

        let mut tags = Vec::new();
        match entry.get("tags") {
            Some(Value::String(s)) => {
                for ch in s.chars() {
                    let mut buf = [0u8; 4];
                    if let Some(name) = expand_tag(ch.encode_utf8(&mut buf)) {
                        tags.push(name);
                    }
                }
            }
            Some(Value::Array(arr)) => {
                for val in arr {
                    if let Some(name) = val.as_str().and_then(expand_tag) {
                        tags.push(name);
                    }
                }
            }
            _ => {}
        }

        let url = format!("https://pics.wikifeet.com/{}-Feet-{pid}.jpg", route.celeb);
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), route.category.to_string());
        fields.insert("celeb".into(), route.celeb.clone());
        fields.insert("type".into(), route.site_type.to_string());
        fields.insert("birthplace".into(), birthplace.clone());
        fields.insert("birthday".into(), birthday.clone());
        fields.insert("shoesize".into(), shoesize.clone());
        fields.insert("rating".into(), rating.clone());
        fields.insert("celebrity".into(), celebrity.clone());
        fields.insert("pid".into(), pid.clone());
        fields.insert("width".into(), width);
        fields.insert("height".into(), height);
        fields.insert("tags".into(), tags.join(", "));
        fields.insert(
            "filename".into(),
            format!("{}_{}_{pid}", route.category, route.celeb),
        );
        fields.insert("extension".into(), "jpg".into());

        items.push(MediaItem {
            url,
            fields,
            referer: Some(page_url.clone()),
        });
    }

    Ok(items)
}

#[async_trait]
impl Extractor for WikifeetExtractor {
    fn name(&self) -> &'static str {
        "wikiFeet"
    }

    fn category(&self) -> &'static str {
        "wikifeet"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_route(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let route = parse_route(&url).ok_or_else(|| anyhow!("unsupported wikifeet URL"))?;
        let page_url = format!("{}/{}", route.root, route.celeb);
        let html = ctx.client.get_text(&page_url, &[]).await?;
        let items = parse_gallery_items(&html, &route)?;
        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{celebrity}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{celeb}_{pid}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{type}_{celeb}_{pid}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        let r1 = parse_route(&Url::parse("https://www.wikifeet.com/CELEB").unwrap()).unwrap();
        assert_eq!(r1.category, "wikifeet");
        assert_eq!(r1.site_type, "women");
        assert_eq!(r1.celeb, "CELEB");

        let r2 = parse_route(&Url::parse("https://wikifeetx.com/Model_Name").unwrap()).unwrap();
        assert_eq!(r2.category, "wikifeetx");
        assert_eq!(r2.site_type, "women");

        let r3 = parse_route(&Url::parse("https://men.wikifeet.com/Actor").unwrap()).unwrap();
        assert_eq!(r3.category, "wikifeet");
        assert_eq!(r3.site_type, "men");

        assert!(parse_route(&Url::parse("https://www.wikifeet.com/").unwrap()).is_none());
        assert!(parse_route(&Url::parse("https://men.wikifeetx.com/Actor").unwrap()).is_none());
    }

    #[test]
    fn parses_metadata_and_gallery_json() {
        let route = parse_route(&Url::parse("https://www.wikifeet.com/CELEB").unwrap()).unwrap();
        let html = r#"
            <script>
            var data = {"bplace":"Austin, TX","bdate":"1995-03-14T00:00:00","ssize":"7.5","score":4.8,"cname":"Jane Doe","gallery":[{"pid":1001,"pw":800,"ph":1200,"tags":"CTB"},{"pid":"1002","pw":640,"ph":480,"tags":["S","A"]}]};
            </script>
        "#;
        let items = parse_gallery_items(html, &route).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://pics.wikifeet.com/CELEB-Feet-1001.jpg");
        assert_eq!(items[0].fields["celebrity"], "Jane Doe");
        assert_eq!(items[0].fields["birthday"], "1995-03-14");
        assert_eq!(items[0].fields["tags"], "Close-up, Toenails, Barefoot");
        assert_eq!(items[1].fields["tags"], "Soles, Arches");
    }
}
