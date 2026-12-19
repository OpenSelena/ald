use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.steamgriddb.com";

#[derive(Debug, Clone)]
enum Mode {
    Asset {
        asset_type: String,
        id: String,
    },
    Search {
        scope: String,
        id: String,
        asset_type: String,
        sort: String,
        dimensions: String,
        styles: String,
        page: Option<u64>,
    },
}

pub struct SteamgriddbExtractor;

fn singular_asset_type(raw: &str) -> Option<&'static str> {
    match raw {
        "grid" | "grids" => Some("grid"),
        "hero" | "heroes" => Some("hero"),
        "logo" | "logos" => Some("logo"),
        "icon" | "icons" => Some("icon"),
        _ => None,
    }
}

fn query_param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "steamgriddb.com" && host != "www.steamgriddb.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [kind @ ("grid" | "hero" | "logo" | "icon"), id]
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Asset {
                asset_type: (*kind).to_string(),
                id: (*id).to_string(),
            })
        }
        [scope @ ("game" | "collection"), id, kind @ ("grids" | "heroes" | "logos" | "icons")]
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Search {
                scope: (*scope).to_string(),
                id: (*id).to_string(),
                asset_type: singular_asset_type(kind)?.to_string(),
                sort: query_param(url, "sort").unwrap_or_else(|| "score_desc".to_string()),
                dimensions: query_param(url, "dimensions").unwrap_or_else(|| "all".to_string()),
                styles: query_param(url, "styles").unwrap_or_else(|| "all".to_string()),
                page: None,
            })
        }
        [scope @ ("game" | "collection"), id, kind @ ("grids" | "heroes" | "logos" | "icons"), page]
            if !id.is_empty()
                && id.chars().all(|c| c.is_ascii_digit())
                && page.chars().all(|c| c.is_ascii_digit()) =>
        {
            let page_num = page.parse::<u64>().ok().filter(|p| *p > 0);
            Some(Mode::Search {
                scope: (*scope).to_string(),
                id: (*id).to_string(),
                asset_type: singular_asset_type(kind)?.to_string(),
                sort: query_param(url, "sort").unwrap_or_else(|| "score_desc".to_string()),
                dimensions: query_param(url, "dimensions").unwrap_or_else(|| "all".to_string()),
                styles: query_param(url, "styles").unwrap_or_else(|| "all".to_string()),
                page: page_num,
            })
        }
        _ => None,
    }
}

fn bool_opt(ctx: &Ctx<'_>, key: &str, default: bool) -> bool {
    ctx.config
        .extractor_value("steamgriddb", key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

fn asset_to_items(
    asset: &Value,
    asset_type: &str,
    subcategory: &str,
    game_name: Option<&str>,
    game_id: Option<&str>,
    include_fake_png: bool,
) -> Vec<MediaItem> {
    let Some(media_url) = asset
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };

    let id = asset
        .get("id")
        .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        .unwrap_or_default();

    let game_id = game_id
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            asset
                .pointer("/game/id")
                .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
        })
        .unwrap_or_default();
    let game_name_value = game_name.unwrap_or("").to_string();
    let mut base_fields = BTreeMap::new();
    base_fields.insert("category".into(), "steamgriddb".into());
    base_fields.insert("subcategory".into(), subcategory.to_string());
    base_fields.insert("asset_type".into(), asset_type.to_string());
    if !id.is_empty() {
        base_fields.insert("id".into(), id.clone());
    }
    base_fields.insert("game_id".into(), game_id.clone());
    base_fields.insert("game_name".into(), game_name_value.clone());
    base_fields.insert(
        "game".into(),
        serde_json::json!({"id": game_id, "name": game_name_value}).to_string(),
    );
    if let Some(author) = asset
        .pointer("/author/name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        base_fields.insert("author".into(), author.to_string());
    }
    if let Some(style) = asset.get("style").and_then(Value::as_str) {
        base_fields.insert("style".into(), style.to_string());
    }

    let referer = if id.is_empty() {
        Some(format!("{ROOT}/"))
    } else {
        Some(format!("{ROOT}/{asset_type}/{id}"))
    };

    let media_stem = media_url
        .split(['?', '#'])
        .next()
        .unwrap_or(media_url)
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| format!("steamgriddb_{asset_type}_{id}"));
    let fake_png = include_fake_png
        .then(|| asset.get("fake_png").and_then(Value::as_str))
        .flatten()
        .filter(|s| !s.is_empty() && *s != media_url);
    let mut out = Vec::new();
    let mut fields = base_fields.clone();
    fields.insert("filename".into(), media_stem);
    fields.insert("num".into(), "1".into());
    fields.insert(
        "count".into(),
        if fake_png.is_some() { "2" } else { "1" }.into(),
    );
    if let Some(ext) = extension_from_url(media_url) {
        fields.insert("extension".into(), ext);
    }
    out.push(MediaItem {
        url: media_url.to_string(),
        fields,
        referer: referer.clone(),
    });

    if let Some(fake_png) = fake_png {
            let fake_stem = fake_png
                .split(['?', '#'])
                .next()
                .unwrap_or(fake_png)
                .rsplit('/')
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .map(|(stem, _)| stem.to_string())
                .unwrap_or_else(|| format!("steamgriddb_{asset_type}_{id}_fake"));
            let mut fake_fields = base_fields;
            fake_fields.insert("filename".into(), fake_stem);
            fake_fields.insert("num".into(), "2".into());
            fake_fields.insert("count".into(), "2".into());
            fake_fields.insert(
                "extension".into(),
                extension_from_url(fake_png).unwrap_or_else(|| "png".to_string()),
            );
            out.push(MediaItem {
                url: fake_png.to_string(),
                fields: fake_fields,
                referer,
            });
    }

    out
}

#[async_trait]
impl Extractor for SteamgriddbExtractor {
    fn name(&self) -> &'static str {
        "SteamGridDB"
    }

    fn category(&self) -> &'static str {
        "steamgriddb"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported SteamGridDB URL"))?;
        let nsfw = bool_opt(ctx, "nsfw", true);
        let include_fake_png = ctx
            .config
            .extractor_value("steamgriddb", "download-fake-png")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let adult_cookie = if nsfw {
            "userprefs=%7B%22adult%22%3Atrue%7D"
        } else {
            "userprefs=%7B%22adult%22%3Afalse%7D"
        };
        ctx.client.set_cookie(ROOT, adult_cookie);

        let headers = [("Referer", "https://www.steamgriddb.com/"), ("Accept", "*/*")];

        let mut items = Vec::new();
        match mode {
            Mode::Asset { asset_type, id } => {
                let api_url = format!("{ROOT}/api/public/asset/{asset_type}/{id}");
                let resp = ctx.client.get_json(&api_url, &headers).await?;
                if resp.get("success").and_then(Value::as_bool) == Some(false) {
                    bail!("steamgriddb asset {asset_type}/{id} request failed");
                }
                let data = resp.get("data").unwrap_or(&resp);
                let game_name = data
                    .pointer("/game/name")
                    .and_then(Value::as_str)
                    .or_else(|| data.pointer("/asset/game/name").and_then(Value::as_str));
                let game_id = data
                    .pointer("/game/id")
                    .or_else(|| data.pointer("/asset/game/id"))
                    .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)));
                let asset = data.get("asset").unwrap_or(data);
                items.extend(asset_to_items(
                    asset,
                    &asset_type,
                    "asset",
                    game_name,
                    game_id.as_deref(),
                    include_fake_png,
                ));
            }
            Mode::Search {
                scope,
                id,
                asset_type,
                sort,
                dimensions,
                styles,
                page,
            } => {
                let sort = ctx
                    .config
                    .extractor_value("steamgriddb", "sort")
                    .and_then(Value::as_str)
                    .unwrap_or(&sort)
                    .to_string();
                let id_num: u64 = id.parse()?;
                let r#static = bool_opt(ctx, "static", true);
                let animated = bool_opt(ctx, "animated", true);
                let humor = bool_opt(ctx, "humor", true);
                let epilepsy = bool_opt(ctx, "epilepsy", true);
                let untagged = bool_opt(ctx, "untagged", true);

                let post_headers = [
                    ("Referer", "https://www.steamgriddb.com/"),
                    ("Origin", ROOT),
                    ("Accept", "*/*"),
                ];
                let dim_list: Vec<&str> = dimensions.split(',').filter(|s| !s.is_empty()).collect();
                let style_list: Vec<&str> = styles.split(',').filter(|s| !s.is_empty()).collect();

                let start_page = page.map(|p| p.saturating_sub(1)).unwrap_or(0);
                for page_idx in (start_page..).take(200) {
                    let mut payload = json!({
                        "static": r#static,
                        "animated": animated,
                        "humor": humor,
                        "nsfw": nsfw,
                        "epilepsy": epilepsy,
                        "untagged": untagged,
                        "asset_type": asset_type,
                        "limit": 48,
                        "order": sort,
                        "dimensions": if dim_list.is_empty() { vec!["all"] } else { dim_list.clone() },
                        "styles": if style_list.is_empty() { vec!["all"] } else { style_list.clone() },
                        "languages": ["all"],
                        "mime": ["all"],
                        "page": page_idx,
                    });
                    if let Some(obj) = payload.as_object_mut() {
                        if scope == "collection" {
                            obj.insert("collection_id".into(), json!(id_num));
                        } else {
                            obj.insert("game_id".into(), json!([id_num]));
                        }
                    }
                    let resp = ctx
                        .client
                        .post_json(&format!("{ROOT}/api/public/search/assets"), &payload, &post_headers)
                        .await?;
                    if resp.get("success").and_then(Value::as_bool) == Some(false) {
                        break;
                    }
                    let assets = resp
                        .pointer("/data/assets")
                        .and_then(Value::as_array)
                        .or_else(|| resp.get("data").and_then(Value::as_array));
                    let Some(arr) = assets else {
                        break;
                    };
                    let game_name = resp.pointer("/data/game/name").and_then(Value::as_str);
                    let game_id_default = if scope == "game" { Some(id.as_str()) } else { None };
                    let subcategory = match asset_type.as_str() {
                        "hero" => "heroes".to_string(),
                        "grid" => "grids".to_string(),
                        "logo" => "logos".to_string(),
                        "icon" => "icons".to_string(),
                        other => format!("{other}s"),
                    };
                    for asset in arr {
                        let game_id = asset
                            .pointer("/game/id")
                            .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)));
                        items.extend(asset_to_items(
                            asset,
                            &asset_type,
                            &subcategory,
                            asset
                                .pointer("/game/name")
                                .and_then(Value::as_str)
                                .or(game_name),
                            game_id.as_deref().or(game_id_default),
                            include_fake_png,
                        ));
                    }
                    if arr.len() < 48 || page.is_some() {
                        break;
                    }
                }
            }
        }

        Ok(Extraction {
            items,
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{subcategory}/{game[id]}"
    }

    fn filename_format(&self) -> &'static str {
        "{game[id]}_{id}_{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{filename}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://www.steamgriddb.com/grid/12345",
            "https://www.steamgriddb.com/hero/999",
            "https://steamgriddb.com/logo/42",
            "https://www.steamgriddb.com/icon/77",
            "https://www.steamgriddb.com/game/1234/grids",
            "https://www.steamgriddb.com/game/1234/heroes/2?sort=score_desc",
            "https://www.steamgriddb.com/collection/55/logos",
        ] {
            let url = Url::parse(raw).unwrap();
            assert!(SteamgriddbExtractor.matches(&url), "failed to match {raw}");
        }
        assert!(!SteamgriddbExtractor.matches(&Url::parse("https://www.steamgriddb.com/game/1234").unwrap()));
    }

    #[test]
    fn parses_asset_item() {
        let asset = json!({
            "id": 3001,
            "url": "https://cdn2.steamgriddb.com/grid/abc.png",
            "fake_png": "https://cdn2.steamgriddb.com/grid/abc_fake.png",
            "style": "alternate",
            "author": { "name": "alice" }
        });
        let items = asset_to_items(&asset, "grid", "asset", Some("Half-Life 2"), Some("123"), true);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://cdn2.steamgriddb.com/grid/abc.png");
        assert_eq!(items[0].fields.get("game_name").map(String::as_str), Some("Half-Life 2"));
        assert!(items[0].fields.get("game").is_some_and(|v| v.contains("Half-Life 2")));
        assert_eq!(items[1].fields.get("extension").map(String::as_str), Some("png"));
    }
}
