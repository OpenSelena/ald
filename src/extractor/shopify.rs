use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extraction, Extractor, MediaItem};

const MAX_PAGES: u32 = 1000;

struct BuiltinSite {
    category: &'static str,
    root: &'static str,
    domain: &'static str,
    allow_www: bool,
    allow_any_sub: bool,
}

const SITES: &[BuiltinSite] = &[
    BuiltinSite {
        category: "chelseacrew",
        root: "https://chelseacrew.com",
        domain: "chelseacrew.com",
        allow_www: true,
        allow_any_sub: false,
    },
    BuiltinSite {
        category: "fashionnova",
        root: "https://www.fashionnova.com",
        domain: "fashionnova.com",
        allow_www: true,
        allow_any_sub: false,
    },
    BuiltinSite {
        category: "loungeunderwear",
        root: "https://loungeunderwear.com",
        domain: "loungeunderwear.com",
        allow_www: true,
        allow_any_sub: true,
    },
    BuiltinSite {
        category: "michaelscameras",
        root: "https://michaels.com.au",
        domain: "michaels.com.au",
        allow_www: false,
        allow_any_sub: false,
    },
    BuiltinSite {
        category: "modcloth",
        root: "https://modcloth.com",
        domain: "modcloth.com",
        allow_www: false,
        allow_any_sub: false,
    },
    BuiltinSite {
        category: "ohpolly",
        root: "https://www.ohpolly.com",
        domain: "ohpolly.com",
        allow_www: true,
        allow_any_sub: false,
    },
    BuiltinSite {
        category: "omgmiamiswimwear",
        root: "https://www.omgmiamiswimwear.com",
        domain: "omgmiamiswimwear.com",
        allow_www: true,
        allow_any_sub: false,
    },
    BuiltinSite {
        category: "pinupgirlclothing",
        root: "https://pinupgirlclothing.com",
        domain: "pinupgirlclothing.com",
        allow_www: false,
        allow_any_sub: false,
    },
    BuiltinSite {
        category: "raidlondon",
        root: "https://www.raidlondon.com",
        domain: "raidlondon.com",
        allow_www: true,
        allow_any_sub: false,
    },
    BuiltinSite {
        category: "unique-vintage",
        root: "https://www.unique-vintage.com",
        domain: "unique-vintage.com",
        allow_www: true,
        allow_any_sub: false,
    },
    BuiltinSite {
        category: "windsorstore",
        root: "https://www.windsorstore.com",
        domain: "windsorstore.com",
        allow_www: true,
        allow_any_sub: false,
    },
];

struct Instance {
    category: String,
    root: String,
}

enum Mode {
    Collection { path: String },
    Product { path: String },
}

pub struct ShopifyExtractor;

fn match_builtin(host: &str) -> Option<&'static BuiltinSite> {
    let lower = host.to_ascii_lowercase();
    for site in SITES {
        if lower == site.domain {
            return Some(site);
        }
        if let Some(sub) = lower.strip_suffix(&format!(".{}", site.domain)) {
            if site.allow_any_sub && !sub.is_empty() && sub.chars().all(|c| c.is_ascii_alphabetic())
            {
                return Some(site);
            }
            if site.allow_www && sub == "www" {
                return Some(site);
            }
        }
    }
    None
}

fn resolve_instance(url: &Url) -> Option<(Instance, Url)> {
    if url.scheme() == "shopify" {
        let raw = url.as_str().strip_prefix("shopify:")?;
        let inner = Url::parse(raw).ok()?;
        if !matches!(inner.scheme(), "http" | "https") {
            return None;
        }
        let host = inner.host_str()?.to_string();
        let root = match inner.port() {
            Some(port) => format!("{}://{host}:{port}", inner.scheme()),
            None => format!("{}://{host}", inner.scheme()),
        };
        return Some((
            Instance {
                category: host,
                root,
            },
            inner,
        ));
    }
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let site = match_builtin(host)?;
    Some((
        Instance {
            category: site.category.to_string(),
            root: site.root.to_string(),
        },
        url.clone(),
    ))
}

fn is_locale_segment(seg: &str) -> bool {
    let bytes = seg.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_lowercase() || !bytes[1].is_ascii_lowercase() {
        return false;
    }
    bytes.len() == 2 || bytes[2] == b'-'
}

fn is_slug(seg: &str) -> bool {
    !seg.is_empty() && seg.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn parse_target(url: &Url) -> Option<(Instance, Mode)> {
    let (inst, inner) = resolve_instance(url)?;
    let segments: Vec<&str> = inner.path_segments()?.filter(|s| !s.is_empty()).collect();
    let rest = match segments.first() {
        Some(first) if is_locale_segment(first) => &segments[1..],
        _ => segments.as_slice(),
    };
    let mode = match rest {
        ["collections", col] if is_slug(col) => Mode::Collection {
            path: format!("/collections/{col}"),
        },
        ["collections", col, "products", prod, ..] if is_slug(col) && is_slug(prod) => {
            Mode::Product {
                path: format!("/collections/{col}/products/{prod}"),
            }
        }
        ["products", prod, ..] if is_slug(prod) => Mode::Product {
            path: format!("/products/{prod}"),
        },
        _ => return None,
    };
    Some((inst, mode))
}

fn json_id(value: Option<&Value>) -> String {
    value
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_i64().map(|n| n.to_string()))
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default()
}

fn stem_from_url(raw_url: &str) -> String {
    let Ok(parsed) = Url::parse(raw_url) else {
        return String::new();
    };
    let Some(seg) = parsed.path_segments().and_then(|mut s| s.next_back()) else {
        return String::new();
    };
    let decoded = percent_decode_str(seg).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, _)) => stem.to_string(),
        None => decoded.into_owned(),
    }
}

fn build_page_url(base: &str, page: u32) -> Result<String> {
    let mut url = Url::parse(base)?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("page", &page.to_string());
    }
    Ok(url.into())
}

fn product_to_items(
    product: &Value,
    inst: &Instance,
    collection_meta: Option<(&str, &str)>,
    referer: &str,
) -> Vec<MediaItem> {
    let Some(images) = product.get("images").and_then(Value::as_array) else {
        return Vec::new();
    };
    let product_id = json_id(product.get("id"));
    let product_title = product
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let product_handle = product
        .get("handle")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let vendor = product
        .get("vendor")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let product_type = product
        .get("product_type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let (folder, collection_id, collection_title) = match collection_meta {
        Some((cid, ctitle)) => (
            if ctitle.is_empty() {
                "Collection".to_string()
            } else {
                ctitle.to_string()
            },
            cid.to_string(),
            ctitle.to_string(),
        ),
        None => ("Products".to_string(), String::new(), String::new()),
    };

    let mut items = Vec::with_capacity(images.len());
    for (idx, image) in images.iter().enumerate() {
        let Some(raw_src) = image
            .get("src")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let num = idx + 1;
        let media_url = join_url(&inst.root, raw_src);
        let image_id = json_id(image.get("id"));
        let id_part = if image_id.is_empty() {
            stem_from_url(&media_url)
        } else {
            image_id.clone()
        };
        let filename = if product_title.is_empty() {
            format!("{num:02}_{id_part}")
        } else {
            format!("{product_title}_{num:02}_{id_part}")
        };
        let extension = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), inst.category.clone());
        fields.insert("id".into(), id_part);
        fields.insert("product_id".into(), product_id.clone());
        fields.insert("product_title".into(), product_title.clone());
        fields.insert(
            "product".into(),
            serde_json::json!({"title": product_title.clone()}).to_string(),
        );
        fields.insert("title".into(), product_title.clone());
        if !product_handle.is_empty() {
            fields.insert("handle".into(), product_handle.clone());
        }
        if !vendor.is_empty() {
            fields.insert("vendor".into(), vendor.clone());
        }
        if !product_type.is_empty() {
            fields.insert("product_type".into(), product_type.clone());
        }
        if !collection_id.is_empty() {
            fields.insert("collection_id".into(), collection_id.clone());
        }
        if !collection_title.is_empty() {
            fields.insert("collection_title".into(), collection_title.clone());
        }
        fields.insert(
            "collection".into(),
            serde_json::json!({"id": collection_id.clone(), "title": collection_title.clone()})
                .to_string(),
        );
        if !collection_id.is_empty() {
            fields.insert(
                "_directory_format".into(),
                "{category}/{collection[title]}".into(),
            );
        } else {
            fields.insert(
                "_directory_format".into(),
                "{category}/Products".into(),
            );
        }
        fields.insert("folder".into(), folder.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), extension);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(referer.to_string()),
        });
    }
    items
}

#[async_trait]
impl Extractor for ShopifyExtractor {
    fn name(&self) -> &'static str {
        "Shopify"
    }

    fn category(&self) -> &'static str {
        "shopify"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_target(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{product[title]}_{num:>02}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let (inst, mode) =
            parse_target(&url).ok_or_else(|| anyhow!("unsupported shopify URL: {url}"))?;
        let mut items = Vec::new();

        match mode {
            Mode::Collection { path } => {
                let meta_url = format!("{}{path}.json", inst.root);
                let meta_json = ctx.client.get_json(&meta_url, &[]).await?;
                let col_id = json_id(meta_json.pointer("/collection/id"));
                let col_title = meta_json
                    .pointer("/collection/title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let referer = format!("{}{path}", inst.root);
                let products_base = format!("{}{path}/products.json", inst.root);
                let mut seen_products = HashSet::new();

                for page in 1..=MAX_PAGES {
                    let api_url = build_page_url(&products_base, page)?;
                    let resp = ctx.client.get_json(&api_url, &[]).await?;
                    let Some(products) = resp.get("products").and_then(Value::as_array) else {
                        break;
                    };
                    if products.is_empty() {
                        break;
                    }
                    let mut added = false;
                    for product in products {
                        let pid = json_id(product.get("id"));
                        if !pid.is_empty() && !seen_products.insert(pid) {
                            continue;
                        }
                        added = true;
                        items.extend(product_to_items(
                            product,
                            &inst,
                            Some((&col_id, &col_title)),
                            &referer,
                        ));
                    }
                    if !added {
                        break;
                    }
                }
            }
            Mode::Product { path } => {
                let api_url = format!("{}{path}.json", inst.root);
                let resp = ctx.client.get_json(&api_url, &[]).await?;
                let product = resp
                    .get("product")
                    .ok_or_else(|| anyhow!("shopify missing product in response"))?;
                let referer = format!("{}{path}", inst.root);
                items.extend(product_to_items(product, &inst, None, &referer));
            }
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
    use serde_json::json;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_target(&Url::parse("https://www.fashionnova.com/collections/dresses").unwrap()),
            Some((inst, Mode::Collection { path }))
                if inst.category == "fashionnova" && path == "/collections/dresses"
        ));
        assert!(matches!(
            parse_target(
                &Url::parse(
                    "https://www.ohpolly.com/en-gb/collections/new/products/summer-dress"
                )
                .unwrap()
            ),
            Some((inst, Mode::Product { path }))
                if inst.category == "ohpolly" && path == "/collections/new/products/summer-dress"
        ));
        assert!(matches!(
            parse_target(&Url::parse("https://uk.loungeunderwear.com/products/bra-set").unwrap()),
            Some((inst, Mode::Product { path }))
                if inst.category == "loungeunderwear" && path == "/products/bra-set"
        ));
        assert!(matches!(
            parse_target(
                &Url::parse("shopify:https://store.example.com/collections/all").unwrap()
            ),
            Some((inst, Mode::Collection { path }))
                if inst.category == "store.example.com" && path == "/collections/all"
        ));
        assert!(
            parse_target(&Url::parse("https://www.fashionnova.com/pages/about").unwrap())
                .is_none()
        );
    }

    #[test]
    fn parses_product_images() {
        let inst = Instance {
            category: "fashionnova".into(),
            root: "https://www.fashionnova.com".into(),
        };
        let product = json!({
            "id": 999,
            "title": "Blue Dress",
            "handle": "blue-dress",
            "images": [
                { "id": 1001, "src": "https://cdn.shopify.com/1.jpg?v=1" },
                { "id": 1002, "src": "//cdn.shopify.com/2.png" }
            ]
        });
        let items = product_to_items(
            &product,
            &inst,
            Some(("55", "Dresses")),
            "https://www.fashionnova.com/collections/dresses",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["filename"], "Blue Dress_01_1001");
        assert_eq!(items[0].fields["folder"], "Dresses");
        assert_eq!(items[1].url, "https://cdn.shopify.com/2.png");
        assert_eq!(items[1].fields["extension"], "png");
    }
}
