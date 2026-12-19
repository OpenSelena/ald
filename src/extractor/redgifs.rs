use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const API_ROOT: &str = "https://api.redgifs.com";
const SITE_ROOT: &str = "https://www.redgifs.com";

enum Mode {
    Gif { id: String },
    User { user: String, order: String, kind: Option<String>, page: u32 },
    Collection { user: String, id: String },
    Collections { user: String },
    Niches { niche: String, order: String },
    Search { query: String, is_tag: bool },
}

pub struct RedgifsExtractor;

fn is_host(url: &Url) -> bool {
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    host == "redgifs.com"
        || host.ends_with(".redgifs.com")
        || host == "gfycat.com"
        || host.ends_with(".gfycat.com")
        || host == "gifdeliverynetwork.com"
        || host.ends_with(".gifdeliverynetwork.com")
}

fn qparam(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if host.starts_with("i.") {
        return match segments.as_slice() {
            ["i", id] => Some(Mode::Gif {
                id: id.split('.').next().unwrap_or(id).to_string(),
            }),
            _ => None,
        };
    }
    if host.contains("gifdeliverynetwork") {
        return segments.last().map(|id| Mode::Gif {
            id: (*id).to_string(),
        });
    }
    if host == "gfycat.com" || host.ends_with(".gfycat.com") {
        let raw_id = match segments.as_slice() {
            ["gifs", "detail", id] | [_, id] | [id] => Some(*id),
            _ => None,
        }?;
        let clean_id = raw_id.split('-').next().unwrap_or(raw_id);
        let clean_id = clean_id.split('.').next().unwrap_or(clean_id);
        if clean_id.is_empty() || !clean_id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        return Some(Mode::Gif {
            id: clean_id.to_string(),
        });
    }
    match segments.as_slice() {
        ["watch" | "ifr", id] => Some(Mode::Gif {
            id: (*id).to_string(),
        }),
        ["users", user] => Some(Mode::User {
            user: (*user).to_string(),
            order: qparam(url, "order").unwrap_or_else(|| "new".into()),
            kind: qparam(url, "type").map(|t| t.chars().next().unwrap_or('g').to_ascii_lowercase().to_string()),
            page: qparam(url, "page").and_then(|p| p.parse().ok()).unwrap_or(1),
        }),
        ["users", user, "collections"] => Some(Mode::Collections {
            user: (*user).to_string(),
        }),
        ["users", user, "collections", id] => Some(Mode::Collection {
            user: (*user).to_string(),
            id: (*id).to_string(),
        }),
        ["niches", niche] => Some(Mode::Niches {
            niche: (*niche).to_string(),
            order: qparam(url, "order").unwrap_or_else(|| "new".into()),
        }),
        ["gifs", tag] => Some(Mode::Search {
            query: (*tag).to_string(),
            is_tag: true,
        }),
        ["search"] | ["search", "gifs"] | ["browse"] => {
            let query = qparam(url, "query")
                .or_else(|| qparam(url, "tags"))
                .unwrap_or_default();
            Some(Mode::Search {
                query,
                is_tag: false,
            })
        }
        _ => None,
    }
}

async fn get_temp_token(ctx: &Ctx<'_>) -> Result<String> {
    let data = ctx
        .client
        .get_json(
            &format!("{API_ROOT}/v2/auth/temporary"),
            &[
                ("Accept", "application/json, text/plain, */*"),
                ("Referer", "https://www.redgifs.com/"),
                ("Origin", SITE_ROOT),
            ],
        )
        .await?;
    let tok = data
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("redgifs auth: missing temporary token"))?;
    Ok(format!("Bearer {tok}"))
}

async fn api_get(ctx: &Ctx<'_>, auth: &str, url: &str) -> Result<Value> {
    ctx.client
        .get_json(
            url,
            &[
                ("Accept", "application/json, text/plain, */*"),
                ("Referer", "https://www.redgifs.com/"),
                ("Origin", SITE_ROOT),
                ("Authorization", auth),
            ],
        )
        .await
}

fn best_gif_url(gif: &Value, formats: &[&str]) -> Option<String> {
    let urls = gif.get("urls")?.as_object()?;
    for fmt in formats {
        if let Some(u) = urls.get(*fmt).and_then(Value::as_str) {
            return Some(u.replacen("//thumbs2.", "//thumbs3.", 1));
        }
    }
    None
}

async fn push_gif_items(
    ctx: &Ctx<'_>,
    auth: &str,
    gif: &Value,
    formats: &[&str],
    user_hint: &str,
    directory_override: Option<&str>,
    out: &mut Vec<MediaItem>,
) {
    let mut sub_gifs: Vec<Value> = Vec::new();
    let gallery_id = gif.get("gallery").and_then(Value::as_str).unwrap_or("");
    if !gallery_id.is_empty() {
        if let Ok(gdata) = api_get(ctx, auth, &format!("{API_ROOT}/v2/gallery/{gallery_id}")).await {
            if let Some(arr) = gdata.get("gifs").and_then(Value::as_array) {
                sub_gifs = arr.clone();
            }
        }
    }
    if sub_gifs.is_empty() {
        sub_gifs.push(gif.clone());
    }
    let count = sub_gifs.len();
    for (idx, item) in sub_gifs.iter().enumerate() {
        let Some(url) = best_gif_url(item, formats) else {
            continue;
        };
        let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let user = item
            .get("userName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(user_hint)
            .to_string();
        let num = if gallery_id.is_empty() { 0 } else { idx + 1 };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "redgifs".into());
        fields.insert("id".into(), id.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("userName".into(), user);
        fields.insert("gallery".into(), gallery_id.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        let stem = if gallery_id.is_empty() {
            format!("redgifs_{id}")
        } else {
            format!("redgifs_{gallery_id}_{num:02}_{id}")
        };
        fields.insert("filename".into(), stem);
        fields.insert(
            "extension".into(),
            extension_from_url(&url).unwrap_or_else(|| "mp4".into()),
        );
        if let Some(fmt) = directory_override {
            fields.insert("_directory_format".into(), fmt.to_string());
        }
        out.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{SITE_ROOT}/")),
        });
    }
}

struct GifOptions<'a> {
    formats: &'a [&'a str],
    user_hint: &'a str,
    directory_override: Option<&'a str>,
}

async fn paginate_gifs(
    ctx: &Ctx<'_>,
    auth: &str,
    base_url: &str,
    start_page: u32,
    extra_params: &[(&str, &str)],
    opts: &GifOptions<'_>,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    for page in (start_page..).take(100) {
        let mut url = Url::parse(base_url)?;
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("page", &page.to_string());
            qp.append_pair("count", "100");
            for (k, v) in extra_params {
                if !v.is_empty() {
                    qp.append_pair(k, v);
                }
            }
        }
        let data = api_get(ctx, auth, url.as_str()).await?;
        if let Some(gifs) = data.get("gifs").and_then(Value::as_array) {
            for gif in gifs {
                push_gif_items(
                    ctx,
                    auth,
                    gif,
                    opts.formats,
                    opts.user_hint,
                    opts.directory_override,
                    &mut items,
                )
                .await;
            }
        }
        let total_pages = data.get("pages").and_then(Value::as_u64).unwrap_or(1) as u32;
        if page >= total_pages {
            break;
        }
    }
    Ok(items)
}

#[async_trait]
impl Extractor for RedgifsExtractor {
    fn name(&self) -> &'static str {
        "RedGIFs"
    }

    fn category(&self) -> &'static str {
        "redgifs"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported redgifs URL"))?;
        let auth = get_temp_token(ctx).await?;
        let custom_fmt = ctx
            .config
            .extractor_value("redgifs", "format")
            .and_then(Value::as_str)
            .map(str::to_string);
        let formats: Vec<&str> = match custom_fmt.as_deref() {
            Some(f) => vec![f, "hd", "sd", "gif"],
            None => vec!["hd", "sd", "gif"],
        };

        match mode {
            Mode::Gif { id } => {
                let data = api_get(
                    ctx,
                    &auth,
                    &format!("{API_ROOT}/v2/gifs/{}", id.to_ascii_lowercase()),
                )
                .await?;
                let gif = data
                    .get("gif")
                    .ok_or_else(|| anyhow!("redgifs {id}: missing gif payload"))?;
                let mut items = Vec::new();
                push_gif_items(ctx, &auth, gif, &formats, "", None, &mut items).await;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::User {
                user,
                order,
                kind,
                page,
            } => {
                let mut params = vec![("order", order.as_str())];
                if let Some(ref t) = kind {
                    params.push(("type", t.as_str()));
                }
                let items = paginate_gifs(
                    ctx,
                    &auth,
                    &format!("{API_ROOT}/v2/users/{}/search", user.to_ascii_lowercase()),
                    page,
                    &params,
                    &GifOptions {
                        formats: &formats,
                        user_hint: &user,
                        directory_override: Some("{category}/{userName}"),
                    },
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Collection { user, id } => {
                let items = paginate_gifs(
                    ctx,
                    &auth,
                    &format!("{API_ROOT}/v2/users/{user}/collections/{id}/gifs"),
                    1,
                    &[],
                    &GifOptions {
                        formats: &formats,
                        user_hint: &user,
                        directory_override: None,
                    },
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Collections { user } => {
                let mut queue = Vec::new();
                for page in 1..=50u32 {
                    let data = api_get(
                        ctx,
                        &auth,
                        &format!("{API_ROOT}/v2/users/{user}/collections?page={page}&count=100"),
                    )
                    .await?;
                    if let Some(colls) = data.get("collections").and_then(Value::as_array) {
                        for c in colls {
                            if let Some(fid) = c.get("folderId").and_then(Value::as_str) {
                                queue.push(format!("{SITE_ROOT}/users/{user}/collections/{fid}"));
                            }
                        }
                    }
                    let total_pages = data.get("pages").and_then(Value::as_u64).unwrap_or(1) as u32;
                    if page >= total_pages {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Niches { niche, order } => {
                let items = paginate_gifs(
                    ctx,
                    &auth,
                    &format!("{API_ROOT}/v2/niches/{niche}/gifs"),
                    1,
                    &[("order", order.as_str())],
                    &GifOptions {
                        formats: &formats,
                        user_hint: "",
                        directory_override: None,
                    },
                )
                .await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Search { query, is_tag } => {
                let (endpoint, key) = if is_tag {
                    (format!("{API_ROOT}/v2/gifs/search"), "search_text")
                } else {
                    (format!("{API_ROOT}/v2/search/gifs"), "query")
                };
                let search_label = if query.is_empty() {
                    "trending".to_string()
                } else {
                    query.clone()
                };
                let mut items = paginate_gifs(
                    ctx,
                    &auth,
                    &endpoint,
                    1,
                    &[(key, query.as_str())],
                    &GifOptions {
                        formats: &formats,
                        user_hint: "",
                        directory_override: Some("{category}/Search/{search}"),
                    },
                )
                .await?;
                for item in &mut items {
                    item.fields.insert("search".into(), search_label.clone());
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{gallery:?//[:11]}{num:?_/_/>02}{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_redgifs_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.redgifs.com/watch/coolgifid").unwrap()),
            Some(Mode::Gif { id }) if id == "coolgifid"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.redgifs.com/users/alice?order=top").unwrap()),
            Some(Mode::User { user, order, .. }) if user == "alice" && order == "top"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://i.redgifs.com/i/test123.mp4").unwrap()),
            Some(Mode::Gif { id }) if id == "test123"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://gfycat.com/CoolGifId").unwrap()),
            Some(Mode::Gif { id }) if id == "CoolGifId"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.gfycat.com/gifs/detail/DetailId42").unwrap()),
            Some(Mode::Gif { id }) if id == "DetailId42"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://fr.gfycat.com/lang/SlugId-some-words").unwrap()),
            Some(Mode::Gif { id }) if id == "SlugId"
        ));
    }

    #[test]
    fn picks_hd_and_rewrites_thumbs2() {
        let gif = json!({
            "urls": {
                "hd": "https://thumbs2.redgifs.com/Test.mp4",
                "sd": "https://thumbs2.redgifs.com/Test-mobile.mp4"
            }
        });
        let u = best_gif_url(&gif, &["hd", "sd"]).unwrap();
        assert_eq!(u, "https://thumbs3.redgifs.com/Test.mp4");
    }
}
