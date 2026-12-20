use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://pholder.com";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    path: String,
    query: Option<String>,
}

pub struct PholderExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("pholder.com") | Some("www.pholder.com")
    )
}

fn parse_target(url: &Url) -> Option<Target> {
    if !is_host(url) {
        return None;
    }
    let path = if url.path().is_empty() {
        "/".to_string()
    } else {
        url.path().to_string()
    };
    let query = url.query().filter(|q| !q.is_empty()).map(str::to_string);
    Some(Target { path, query })
}

fn build_page_url(target: &Target, page: usize) -> String {
    let mut ser = Serializer::new(String::new());
    if let Some(q) = &target.query {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            if k != "page" {
                ser.append_pair(&k, &v);
            }
        }
    }
    ser.append_pair("page", &page.to_string());
    let query = ser.finish();
    format!("{ROOT}{}?{query}", target.path)
}

fn parse_int_auto(raw: &str) -> Result<u32> {
    let s = raw.trim();
    if s.is_empty() {
        bail!("empty challenge integer");
    }
    let (neg, digits) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest.trim())
    } else {
        (false, s)
    };
    let val = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)?
    } else if let Some(bin) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        u64::from_str_radix(bin, 2)?
    } else if let Some(oct) = digits
        .strip_prefix("0o")
        .or_else(|| digits.strip_prefix("0O"))
    {
        u64::from_str_radix(oct, 8)?
    } else {
        digits.parse::<u64>()?
    };
    let masked = (val & 0xFFFF_FFFF) as u32;
    Ok(if neg { masked.wrapping_neg() } else { masked })
}

fn b36encode(mut val: u32) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if val == 0 {
        return "0".to_string();
    }
    let mut out = Vec::new();
    while val > 0 {
        out.push(DIGITS[(val % 36) as usize] as char);
        val /= 36;
    }
    out.into_iter().rev().collect()
}

fn solve_challenge(html: &str) -> Result<String> {
    let ts = parse_int_auto(between(html, "_t=", ","))?;
    let ip = parse_int_auto(between(html, "_b=", ";"))?;
    let vl = parse_int_auto(between(html, ",c=", ";"))?;

    let mut n = ts ^ ip ^ vl;
    n ^= n >> 16;
    n ^= n << 7;
    n ^= n >> 3;
    n ^= n << 17;
    n ^= n >> 11;

    let ot = b36encode(ts ^ ip);
    Ok(format!("{ot}.{}", b36encode(n)))
}

fn extract_script_bodies(html: &str) -> Vec<&str> {
    let mut bodies = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<script") {
        let after_tag = &rest[pos..];
        let Some(open_end) = after_tag.find('>') else {
            break;
        };
        let content_start = &after_tag[open_end + 1..];
        let Some(close) = content_start.find("</script>") else {
            break;
        };
        bodies.push(content_start[..close].trim());
        rest = &content_start[close + "</script>".len()..];
    }
    bodies
}

fn split_html_text(fragment: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = fragment;
    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            let chunk = rest[..lt].trim();
            if !chunk.is_empty() {
                parts.push(chunk);
            }
            let after_lt = &rest[lt + 1..];
            match after_lt.find('>') {
                Some(gt) => rest = &after_lt[gt + 1..],
                None => break,
            }
        } else {
            let chunk = rest.trim();
            if !chunk.is_empty() {
                parts.push(chunk);
            }
            break;
        }
    }
    parts
}

fn parse_window_data(html: &str) -> Result<Value> {
    const PREFIX: &str = "window.data = ";
    for chunks in [extract_script_bodies(html), split_html_text(html)] {
        let mut split_data = false;
        let mut acc = String::new();
        for chunk in chunks {
            if let Some(json_part) = chunk.strip_prefix(PREFIX) {
                let clean = json_part.trim().trim_end_matches(';').trim();
                if let Ok(val) = serde_json::from_str::<Value>(clean) {
                    return Ok(val);
                }
                split_data = true;
                acc.clear();
                acc.push_str(chunk);
                continue;
            }
            if split_data {
                acc.push_str(chunk);
                if let Some(json_part) = acc.strip_prefix(PREFIX) {
                    let clean = json_part.trim().trim_end_matches(';').trim();
                    if let Ok(val) = serde_json::from_str::<Value>(clean) {
                        return Ok(val);
                    }
                }
            }
        }
    }
    bail!("Could not locate window.data JSON.")
}

fn epoch_to_iso(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn thumb_resolution(thumb: &Value) -> u64 {
    let parse_dim = |key: &str| -> Option<u64> {
        let v = thumb.get(key)?;
        v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok())
    };
    parse_dim("width")
        .and_then(|w| parse_dim("height").map(|h| w.saturating_mul(h)))
        .unwrap_or(0)
}

fn strip_twitter_size_suffix(url: &str) -> String {
    if let (Some(first), Some(last)) = (url.find(':'), url.rfind(':')) {
        if last > first {
            return url[..last].to_string();
        }
    }
    url.to_string()
}

fn stem_from_url(url: &str) -> String {
    let seg = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("");
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    decoded
        .rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| decoded.into_owned())
}

fn value_as_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn parse_media_items(
    window_data: &Value,
    seen_ids: &mut HashSet<String>,
) -> (Vec<MediaItem>, usize, bool) {
    let Some(media) = window_data.get("media").and_then(Value::as_array) else {
        return (Vec::new(), 0, false);
    };
    let count = media.len();
    let mut items = Vec::new();
    let mut added_any = false;

    for item in media {
        let raw_id = item
            .get("_id")
            .and_then(value_as_string)
            .unwrap_or_default();
        if raw_id.is_empty() || !seen_ids.insert(raw_id.clone()) {
            continue;
        }
        added_any = true;

        let Some(source) = item.get("_source") else {
            continue;
        };

        let mut fields = BTreeMap::new();
        if let Some(obj) = source.as_object() {
            for (k, v) in obj {
                if k == "sub" {
                    continue;
                }
                if let Some(s) = value_as_string(v) {
                    fields.insert(k.clone(), s);
                }
            }
        }

        let (id, gallery_id) = match raw_id.split_once(':') {
            Some((a, b)) => (a.to_string(), b.to_string()),
            None => (raw_id, String::new()),
        };
        let subreddit = source
            .get("sub")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let date = source
            .get("submitted_utc")
            .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
            .map(epoch_to_iso)
            .unwrap_or_default();
        let title = source
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let best_thumb = source
            .get("thumbnails")
            .and_then(Value::as_array)
            .and_then(|thumbs| {
                thumbs
                    .iter()
                    .filter(|t| {
                        t.get("url")
                            .and_then(Value::as_str)
                            .map(|u| !u.is_empty())
                            .unwrap_or(false)
                    })
                    .max_by_key(|t| thumb_resolution(t))
            })
            .and_then(|t| t.get("url").and_then(Value::as_str))
            .map(strip_twitter_size_suffix);

        let raw_url = best_thumb
            .or_else(|| {
                source
                    .get("origin")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if raw_url.is_empty() {
            continue;
        }
        let media_url = join_url(ROOT, &raw_url);

        let title_trunc: String = title.chars().take(225).collect();
        let mut name = id.clone();
        if !gallery_id.is_empty() {
            name.push(' ');
            name.push_str(&gallery_id);
            name.push(' ');
        }
        if !title_trunc.is_empty() {
            name.push(' ');
            name.push_str(&title_trunc);
        }

        let orig_filename = stem_from_url(&media_url);
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());

        fields.insert("category".into(), "pholder".into());
        fields.insert("id".into(), id);
        fields.insert("gallery_id".into(), gallery_id);
        fields.insert("subredditTitle".into(), subreddit);
        fields.insert("date".into(), date);
        fields.insert("title".into(), title);
        fields.insert("name".into(), name);
        fields.insert("filename".into(), orig_filename);
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: None,
        });
    }

    (items, count, added_any)
}

#[async_trait]
impl Extractor for PholderExtractor {
    fn name(&self) -> &'static str {
        "Pholder"
    }

    fn category(&self) -> &'static str {
        "pholder"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{subredditTitle}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}{gallery_id:? / /}{title:? //[:225]}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}_{filename}_{gallery_id:? / /}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = parse_target(&url).ok_or_else(|| anyhow!("unsupported Pholder URL"))?;
        let mut items = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut page = 1usize;
        let mut challenge_tries = 0usize;

        loop {
            let page_url = build_page_url(&target, page);
            let html = ctx.client.get_text(&page_url, &[]).await?;

            if html.len() < 4096 && !html.contains("window.data = ") {
                if challenge_tries >= 3 {
                    bail!("pholder challenge failed after {challenge_tries} attempts");
                }
                challenge_tries += 1;
                let bcc = solve_challenge(&html)?;
                ctx.client
                    .set_cookie(ROOT, &format!("_bcc={bcc}; Domain=pholder.com; Path=/"));
                continue;
            }
            challenge_tries = 0;

            let window_data = parse_window_data(&html)?;
            let (page_items, count, added_any) = parse_media_items(&window_data, &mut seen_ids);
            items.extend(page_items);

            if count < 150 || !added_any || page >= 10_000 {
                break;
            }
            page += 1;
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert_eq!(
            parse_target(&Url::parse("https://pholder.com/r/pics").unwrap()),
            Some(Target {
                path: "/r/pics".into(),
                query: None,
            })
        );
        assert_eq!(
            parse_target(&Url::parse("https://www.pholder.com/u/alice?sort=new").unwrap()),
            Some(Target {
                path: "/u/alice".into(),
                query: Some("sort=new".into()),
            })
        );
        assert_eq!(
            parse_target(&Url::parse("https://www.pholder.com/cats").unwrap()),
            Some(Target {
                path: "/cats".into(),
                query: None,
            })
        );
    }

    #[test]
    fn challenge_and_split_window_data() {
        let chal_html = "<script>_t=0x1234,_b=0x5678;a=1,c=99;</script>";
        let token = solve_challenge(chal_html).unwrap();
        assert!(token.contains('.'));

        let html = r#"
            <script>window.data = {"media":[{"_id":"abc123:gal1","_source":{"sub":"pics","title":"My Pic","submitted_utc":1700000000,"origin":"https://origin.example/orig.png","thumbnails":[{"url":"https://pbs.twimg.com/media/small.jpg:small","width":200,"height":200},{"url":"https://pbs.twimg.com/media/big.jpg:large","width":1200,"height":900}]</script>
            <script>}}]};</script>
        "#;
        let data = parse_window_data(html).unwrap();
        let mut seen = HashSet::new();
        let (items, count, added) = parse_media_items(&data, &mut seen);
        assert_eq!(count, 1);
        assert!(added);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://pbs.twimg.com/media/big.jpg");
        assert_eq!(items[0].fields["id"], "abc123");
        assert_eq!(items[0].fields["gallery_id"], "gal1");
        assert_eq!(items[0].fields["subredditTitle"], "pics");
        assert_eq!(items[0].fields["name"], "abc123 gal1  My Pic");
        assert_eq!(items[0].fields["filename"], "big");
    }
}
