use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.wikiart.org";

#[derive(Debug, Clone)]
enum Mode {
    Artist { lang: String, artist: String },
    Image { lang: String, artist: String, title: String },
    Artworks { lang: String, group: String, kind: String },
    Artists { lang: String, group: String, kind: String },
}

pub struct WikiartExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "wikiart.org" && host != "www.wikiart.org" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let lang = segments.first()?;
    if lang.is_empty() || !lang.chars().all(|c| c.is_ascii_lowercase()) {
        return None;
    }

    match segments.as_slice() {
        [lang, seg, kind] if seg.starts_with("paintings-by-") && !kind.is_empty() => {
            Some(Mode::Artworks {
                lang: (*lang).to_string(),
                group: seg.trim_start_matches("paintings-by-").to_string(),
                kind: (*kind).to_string(),
            })
        }
        [lang, seg, kind] if seg.starts_with("artists-by-") && !kind.is_empty() => {
            Some(Mode::Artists {
                lang: (*lang).to_string(),
                group: seg.trim_start_matches("artists-by-").to_string(),
                kind: (*kind).to_string(),
            })
        }
        [lang, artist, title]
            if !artist.is_empty()
                && !title.is_empty()
                && !artist.ends_with("-by-")
                && !artist.starts_with("paintings-by-")
                && !artist.starts_with("artists-by-")
                && *artist != "App" =>
        {
            Some(Mode::Image {
                lang: (*lang).to_string(),
                artist: (*artist).to_string(),
                title: (*title).to_string(),
            })
        }
        [lang, artist]
            if !artist.is_empty() && !artist.contains("-by-") && *artist != "App" =>
        {
            Some(Mode::Artist {
                lang: (*lang).to_string(),
                artist: (*artist).to_string(),
            })
        }
        _ => None,
    }
}

fn painting_to_item(painting: &Value, artist_name: Option<&str>) -> Option<MediaItem> {
    let img_url = painting.get("image").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let id = painting
        .get("id")
        .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))
        .unwrap_or_default();
    let title = painting.get("title").and_then(Value::as_str).unwrap_or("");
    let artist = artist_name
        .or_else(|| painting.get("artistName").and_then(Value::as_str))
        .unwrap_or("");

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "wikiart".into());
    if !id.is_empty() {
        fields.insert("id".into(), id.clone());
    }
    if !title.is_empty() {
        fields.insert("title".into(), title.to_string());
    }
    if !artist.is_empty() {
        fields.insert(
            "artist".into(),
            serde_json::json!({"artistName": artist}).to_string(),
        );
        fields.insert("artist_name".into(), artist.to_string());
    }
    fields.insert(
        "filename".into(),
        match (id.is_empty(), title.is_empty()) {
            (false, false) => format!("{id}_{title}"),
            (false, true) => id,
            (true, false) => title.to_string(),
            (true, true) => "wikiart".to_string(),
        },
    );
    if let Some(ext) = extension_from_url(img_url) {
        fields.insert("extension".into(), ext);
    }

    Some(MediaItem {
        url: img_url.to_string(),
        fields,
        referer: Some(format!("{ROOT}/")),
    })
}

async fn paginate_ajax(
    ctx: &Ctx<'_>,
    base_url: &str,
    extra_query: &str,
    key: &str,
    stop_after_first: bool,
) -> Result<Vec<Value>> {
    let headers = [
        ("X-Requested-With", "XMLHttpRequest"),
        ("Referer", base_url),
    ];
    let mut results = Vec::new();
    for page in 1..=200 {
        let mut api_url = format!("{base_url}?layout=new&page={page}&resultType=masonry");
        if extra_query.contains("json=") {
            api_url.push('&');
            api_url.push_str(extra_query);
        } else {
            api_url.push_str("&json=2");
            if !extra_query.is_empty() {
                api_url.push('&');
                api_url.push_str(extra_query);
            }
        }
        let resp = ctx.client.get_json(&api_url, &headers).await?;
        let Some(arr) = resp.get(key).and_then(Value::as_array) else {
            break;
        };
        if arr.is_empty() {
            break;
        }
        results.extend(arr.iter().cloned());
        if stop_after_first {
            break;
        }
    }
    Ok(results)
}

#[async_trait]
impl Extractor for WikiartExtractor {
    fn name(&self) -> &'static str {
        "WikiArt"
    }

    fn category(&self) -> &'static str {
        "wikiart"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{id}_{title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported WikiArt URL"))?;
        match mode {
            Mode::Artist { lang, artist } => {
                let info_url = format!("{ROOT}/{lang}/{artist}?json=2");
                let info = ctx.client.get_json(&info_url, &[]).await?;
                let artist_name = info.get("artistName").and_then(Value::as_str);
                let list_url = format!("{ROOT}/{lang}/{artist}/mode/all-paintings");
                let paintings = paginate_ajax(ctx, &list_url, "", "Paintings", false).await?;
                let mut items: Vec<MediaItem> = paintings
                    .iter()
                    .filter_map(|p| painting_to_item(p, artist_name))
                    .collect();
                for item in &mut items {
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/{artist[artistName]}".into(),
                    );
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Image {
                lang,
                artist,
                title,
            } => {
                let info_url = format!("{ROOT}/{lang}/{artist}?json=2");
                let info = ctx.client.get_json(&info_url, &[]).await?;
                let artist_name = info
                    .get("artistName")
                    .and_then(Value::as_str)
                    .unwrap_or(&artist);
                let clean_title = match title.rsplit_once('-') {
                    Some((stem, yr)) if !yr.is_empty() && yr.chars().all(|c| c.is_ascii_digit()) => {
                        stem
                    }
                    _ => title.as_str(),
                };
                let query_seg = utf8_percent_encode(
                    &format!("{artist_name} {clean_title}"),
                    NON_ALPHANUMERIC,
                )
                .to_string();
                let search_url = format!("{ROOT}/{lang}/Search/{query_seg}");
                let paintings = paginate_ajax(ctx, &search_url, "", "Paintings", true).await?;
                let mut items: Vec<MediaItem> = paintings
                    .iter()
                    .filter_map(|p| painting_to_item(p, Some(artist_name)))
                    .collect();
                for item in &mut items {
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/{artist[artistName]}".into(),
                    );
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Artworks { lang, group, kind } => {
                let list_url = format!("{ROOT}/{lang}/paintings-by-{group}/{kind}");
                let paintings = paginate_ajax(ctx, &list_url, "", "Paintings", false).await?;
                let mut items: Vec<MediaItem> = paintings
                    .iter()
                    .filter_map(|p| painting_to_item(p, None))
                    .collect();
                for item in &mut items {
                    item.fields.insert("group".into(), group.clone());
                    item.fields.insert("type".into(), kind.clone());
                    item.fields.insert(
                        "_directory_format".into(),
                        "{category}/Artworks by {group!c}/{type}".into(),
                    );
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Artists { lang, group, kind } => {
                let list_url = format!("{ROOT}/{lang}/App/Search/Artists-by-{group}");
                let enc = utf8_percent_encode(&kind, NON_ALPHANUMERIC).to_string();
                let artists = paginate_ajax(
                    ctx,
                    &list_url,
                    &format!("json=3&searchterm={enc}"),
                    "Artists",
                    false,
                )
                .await?;
                let queue = artists
                    .iter()
                    .filter_map(|a| a.get("artistUrl").and_then(Value::as_str))
                    .map(|p| format!("{ROOT}{p}"))
                    .collect();
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        for raw in [
            "https://www.wikiart.org/en/claude-monet",
            "https://www.wikiart.org/en/claude-monet/impression-sunrise-1872",
            "https://www.wikiart.org/en/paintings-by-style/impressionism",
            "https://www.wikiart.org/en/artists-by-nation/french",
        ] {
            assert!(WikiartExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_painting_item() {
        let painting = json!({
            "id": "p123",
            "title": "Water Lilies",
            "image": "https://uploads0.wikiart.org/images/claude-monet/water-lilies.jpg"
        });
        let item = painting_to_item(&painting, Some("Claude Monet")).unwrap();
        assert_eq!(item.url, "https://uploads0.wikiart.org/images/claude-monet/water-lilies.jpg");
        assert_eq!(item.fields.get("artist").map(String::as_str), Some(r#"{"artistName":"Claude Monet"}"#));
    }
}
