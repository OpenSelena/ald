use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::BTreeMap;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
enum Mode {
    Post {
        site: &'static str,
        root: &'static str,
        default_filter: &'static str,
        id: String,
    },
    Search {
        site: &'static str,
        root: &'static str,
        default_filter: &'static str,
        params: Vec<(String, String)>,
    },
    Gallery {
        site: &'static str,
        root: &'static str,
        default_filter: &'static str,
        id: String,
    },
}

pub struct PhilomenaExtractor;

fn match_site(url: &Url) -> Option<(&'static str, &'static str, &'static str)> {
    match url.host_str()?.to_ascii_lowercase().as_str() {
        "derpibooru.org" | "www.derpibooru.org" => {
            Some(("derpibooru", "https://derpibooru.org", "56027"))
        }
        "ponybooru.org" | "www.ponybooru.org" => Some(("ponybooru", "https://ponybooru.org", "3")),
        "furbooru.org" => Some(("furbooru", "https://furbooru.org", "2")),
        _ => None,
    }
}

fn decode_tag_slug(raw: &str) -> String {
    let mut s = raw.replace('+', " ");
    for (old, new) in [
        ("-colon-", ":"),
        ("-dash-", "-"),
        ("-dot-", "."),
        ("-plus-", "+"),
        ("-fwslash-", "/"),
        ("-bwslash-", "\\"),
    ] {
        if s.contains(old) {
            s = s.replace(old, new);
        }
    }
    let once = percent_decode_str(&s).decode_utf8_lossy().into_owned();
    percent_decode_str(&once).decode_utf8_lossy().into_owned()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (site, root, default_filter) = match_site(url)?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["images", id] | [id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Post {
                site,
                root,
                default_filter,
                id: (*id).to_string(),
            })
        }
        ["galleries", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Gallery {
                site,
                root,
                default_filter,
                id: (*id).to_string(),
            })
        }
        ["search"] => {
            let params: Vec<(String, String)> = url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            if params.is_empty() {
                return None;
            }
            Some(Mode::Search {
                site,
                root,
                default_filter,
                params,
            })
        }
        ["tags", tag] if !tag.is_empty() => Some(Mode::Search {
            site,
            root,
            default_filter,
            params: vec![("q".into(), decode_tag_slug(tag))],
        }),
        _ => None,
    }
}

fn opt_str(ctx: &Ctx<'_>, site: &str, key: &str) -> Option<String> {
    ctx.config
        .extractor_value(site, key)
        .or_else(|| ctx.config.extractor_value("philomena", key))
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .filter(|s| !s.is_empty())
}

fn post_to_item(
    post: &Value,
    site: &str,
    root: &str,
    prefer_svg: bool,
    search_tags: Option<&str>,
) -> Option<MediaItem> {
    let id = post.get("id").and_then(Value::as_u64)?;
    let mut url = post
        .pointer("/representations/full")
        .and_then(Value::as_str)
        .or_else(|| post.get("view_url").and_then(Value::as_str))?
        .to_string();
    let format = post.get("format").and_then(Value::as_str).unwrap_or("");
    if prefer_svg && format == "svg" {
        if let Some((stem, _)) = url.rsplit_once('.') {
            url = format!("{stem}.svg");
        }
    }

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), site.to_string());
    fields.insert("id".into(), id.to_string());
    if let Some(tags) = search_tags.filter(|s| !s.is_empty()) {
        fields.insert("search_tags".into(), tags.to_string());
    }
    if let Some(arr) = post.get("tags").and_then(Value::as_array) {
        let joined: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
        if !joined.is_empty() {
            fields.insert("tags".into(), joined.join(", "));
        }
    }
    fields.insert("filename".into(), format!("{site}_{id}"));
    if let Some(ext) = extension_from_url(&url).or_else(|| (!format.is_empty()).then(|| format.to_string())) {
        fields.insert("extension".into(), ext);
    }

    Some(MediaItem {
        url,
        fields,
        referer: Some(format!("{root}/images/{id}")),
    })
}

fn encode_search_params(
    base: &[(String, String)],
    api_key: Option<&str>,
    filter_id: Option<&str>,
    page: u32,
) -> String {
    let mut ser = Serializer::new(String::new());
    for (k, v) in base {
        if k != "page" && k != "per_page" && k != "key" && k != "filter_id" {
            ser.append_pair(k, v);
        }
    }
    if let Some(k) = api_key {
        ser.append_pair("key", k);
    }
    if let Some(f) = filter_id {
        ser.append_pair("filter_id", f);
    }
    ser.append_pair("per_page", "50");
    ser.append_pair("page", &page.to_string());
    ser.finish()
}

async fn paginate_images(
    ctx: &Ctx<'_>,
    site: &str,
    root: &str,
    default_filter: &str,
    params: &[(String, String)],
    prefer_svg: bool,
    search_tags: Option<&str>,
) -> Result<Vec<MediaItem>> {
    let api_key = opt_str(ctx, site, "api-key");
    let explicit_filter = opt_str(ctx, site, "filter");
    let effective_filter = explicit_filter.as_deref().or_else(|| {
        if api_key.is_none() {
            Some(default_filter)
        } else {
            None
        }
    });

    let mut items = Vec::new();
    for page in 1..=200 {
        let qs = encode_search_params(params, api_key.as_deref(), effective_filter, page);
        let api_url = format!("{root}/api/v1/json/search/images?{qs}");
        let resp = ctx.client.get_json(&api_url, &[]).await?;
        let Some(images) = resp.get("images").and_then(Value::as_array) else {
            break;
        };
        for post in images {
            if let Some(item) = post_to_item(post, site, root, prefer_svg, search_tags) {
                items.push(item);
            }
        }
        if images.len() < 50 {
            break;
        }
    }
    Ok(items)
}

#[async_trait]
impl Extractor for PhilomenaExtractor {
    fn name(&self) -> &'static str {
        "Philomena"
    }

    fn category(&self) -> &'static str {
        "philomena"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Philomena URL"))?;
        let prefer_svg = ctx
            .config
            .extractor_value("philomena", "svg")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let items = match mode {
            Mode::Post {
                site,
                root,
                default_filter: _,
                id,
            } => {
                let api_key = opt_str(ctx, site, "api-key");
                let api_url = match api_key {
                    Some(k) => format!("{root}/api/v1/json/images/{id}?key={k}"),
                    None => format!("{root}/api/v1/json/images/{id}"),
                };
                let resp = ctx.client.get_json(&api_url, &[]).await?;
                let image = resp
                    .get("image")
                    .ok_or_else(|| anyhow!("philomena image {id} missing from API response"))?;
                post_to_item(image, site, root, prefer_svg, None)
                    .into_iter()
                    .collect()
            }
            Mode::Search {
                site,
                root,
                default_filter,
                params,
            } => {
                let search_tags = params
                    .iter()
                    .find(|(k, _)| k == "q")
                    .map(|(_, v)| v.clone());
                paginate_images(
                    ctx,
                    site,
                    root,
                    default_filter,
                    &params,
                    prefer_svg,
                    search_tags.as_deref(),
                )
                .await?
            }
            Mode::Gallery {
                site,
                root,
                default_filter,
                id,
            } => {
                let g_url = format!("{root}/api/v1/json/search/galleries?q=id:{id}");
                let g_resp = ctx.client.get_json(&g_url, &[]).await?;
                let hint = g_resp
                    .pointer("/galleries/0/title")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| anyhow!("philomena gallery {id} not found"))?;
                let gid = format!("gallery_id:{id}");
                let params = vec![
                    ("sd".into(), "desc".into()),
                    ("sf".into(), gid.clone()),
                    ("q".into(), gid),
                ];
                paginate_images(
                    ctx,
                    site,
                    root,
                    default_filter,
                    &params,
                    prefer_svg,
                    Some(&hint),
                )
                .await?
            }
        };

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching_and_tag_decoding() {
        for raw in [
            "https://derpibooru.org/images/12345",
            "https://derpibooru.org/search?q=safe",
            "https://derpibooru.org/tags/oc-colon-alice+solo",
            "https://ponybooru.org/galleries/99",
            "https://furbooru.org/555",
        ] {
            assert!(PhilomenaExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
        assert_eq!(decode_tag_slug("oc-colon-alice+safe"), "oc:alice safe");
    }

    #[test]
    fn upgrades_svg_when_enabled() {
        let post = json!({
            "id": 77,
            "format": "svg",
            "representations": { "full": "https://derpicdn.net/img/view/2026/1/1/77.png" }
        });
        let item = post_to_item(&post, "derpibooru", "https://derpibooru.org", true, None).unwrap();
        assert_eq!(item.url, "https://derpicdn.net/img/view/2026/1/1/77.svg");
        assert_eq!(item.fields.get("extension").map(String::as_str), Some("svg"));
    }
}
