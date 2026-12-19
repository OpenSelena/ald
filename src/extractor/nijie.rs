use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone, Copy)]
struct Site {
    category: &'static str,
    root: &'static str,
    cookie_name: &'static str,
}

const NIJIE: Site = Site {
    category: "nijie",
    root: "https://nijie.info",
    cookie_name: "nijie_tok",
};

const HORNE: Site = Site {
    category: "horne",
    root: "https://horne.red",
    cookie_name: "horne_tok",
};

#[derive(Debug, Clone, Copy)]
enum ListingKind {
    Illustration,
    Doujin,
    Favorite,
    Nuita,
    Feed,
}

impl ListingKind {
    fn php_path(self) -> &'static str {
        match self {
            Self::Illustration => "members_illust",
            Self::Doujin => "members_dojin",
            Self::Favorite => "user_like_illust_view",
            Self::Nuita => "history_nuita",
            Self::Feed => "like_user_view",
        }
    }
}

#[derive(Debug, Clone)]
enum Mode {
    User { site: Site, user_id: String },
    Listing { site: Site, kind: ListingKind, user_id: Option<String> },
    Followed { site: Site },
    Image { site: Site, image_id: String },
}

pub struct NijieExtractor;

fn site_for_host(host: &str) -> Option<Site> {
    match host {
        "nijie.info" | "www.nijie.info" => Some(NIJIE),
        "horne.red" | "www.horne.red" => Some(HORNE),
        _ => None,
    }
}

fn query_digits(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let site = site_for_host(&host)?;
    match url.path() {
        "/members.php" => Some(Mode::User {
            site,
            user_id: query_digits(url, "id")?,
        }),
        "/members_illust.php" => Some(Mode::Listing {
            site,
            kind: ListingKind::Illustration,
            user_id: Some(query_digits(url, "id")?),
        }),
        "/members_dojin.php" => Some(Mode::Listing {
            site,
            kind: ListingKind::Doujin,
            user_id: Some(query_digits(url, "id")?),
        }),
        "/user_like_illust_view.php" => Some(Mode::Listing {
            site,
            kind: ListingKind::Favorite,
            user_id: Some(query_digits(url, "id")?),
        }),
        "/history_nuita.php" => Some(Mode::Listing {
            site,
            kind: ListingKind::Nuita,
            user_id: Some(query_digits(url, "id")?),
        }),
        "/like_user_view.php" => Some(Mode::Listing {
            site,
            kind: ListingKind::Feed,
            user_id: None,
        }),
        "/like_my.php" => Some(Mode::Followed { site }),
        "/view.php" | "/view_popup.php" => Some(Mode::Image {
            site,
            image_id: query_digits(url, "id")?,
        }),
        _ => None,
    }
}

fn config_str(ctx: &Ctx<'_>, site: Site, key: &str) -> String {
    ctx.config
        .extractor_value(site.category, key)
        .or_else(|| ctx.config.extractor_value("nijie", key))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

async fn ensure_login(ctx: &Ctx<'_>, site: Site) -> Result<()> {
    if ctx.client.cookie_value(site.root, site.cookie_name).is_some() {
        return Ok(());
    }
    let username = config_str(ctx, site, "username");
    let password = config_str(ctx, site, "password");
    if username.is_empty() || password.is_empty() {
        bail!(
            "{} requires login (set extractor.{}.username / password or supply cookies)",
            site.category,
            site.category
        );
    }

    let login_url = format!("{}/login_int.php", site.root);
    let resp = ctx
        .client
        .post_form(
            &login_url,
            &[("email", username.as_str()), ("password", password.as_str()), ("save", "on")],
            &[("Referer", site.root)],
        )
        .await?;
    let body = String::from_utf8_lossy(&resp);
    if body.contains("/login.php") || ctx.client.cookie_value(site.root, site.cookie_name).is_none() {
        bail!("{} login failed", site.category);
    }
    Ok(())
}

fn configured_user_includes(ctx: &Ctx<'_>, site: Site) -> Vec<ListingKind> {
    let val = ctx
        .config
        .extractor_value(site.category, "include")
        .or_else(|| ctx.config.extractor_value("nijie", "include"));
    let names: Vec<String> = match val {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.to_ascii_lowercase())
            .collect(),
        Some(Value::String(s)) => s
            .split(',')
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => vec!["illustration".to_string(), "doujin".to_string()],
    };
    let mut out = Vec::new();
    for name in names {
        match name.as_str() {
            "illustration" | "illustrations" => out.push(ListingKind::Illustration),
            "doujin" | "dojin" => out.push(ListingKind::Doujin),
            "favorite" | "favorites" => out.push(ListingKind::Favorite),
            "nuita" => out.push(ListingKind::Nuita),
            _ => {}
        }
    }
    if out.is_empty() {
        out.push(ListingKind::Illustration);
        out.push(ListingKind::Doujin);
    }
    out
}

fn extract_listing_ids(html: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for chunk in html.split(r#"illust_id=""#).skip(1) {
        let id = chunk.split('"').next().unwrap_or("");
        if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && seen.insert(id.to_string()) {
            ids.push(id.to_string());
        }
    }
    ids
}

fn extract_followed_user_ids(html: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for chunk in html.split(r#""><a href="/members.php?id="#).skip(1) {
        let id = chunk.split('"').next().unwrap_or("");
        if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && seen.insert(id.to_string()) {
            ids.push(id.to_string());
        }
    }
    ids
}

fn extract_user_name(html: &str, kind: ListingKind) -> String {
    match kind {
        ListingKind::Nuita => unescape_html(between(html, "<title>", "さんの抜いた")).trim().to_string(),
        ListingKind::Feed => String::new(),
        _ => unescape_html(between(html, "<br />", "<")).trim().to_string(),
    }
}

struct WorkMeta {
    title: String,
    description: String,
    artist_id: String,
    artist_name: String,
    tags: String,
    date: String,
}

fn parse_work_meta(html: &str, site: Site) -> WorkMeta {
    let keywords_raw = unescape_html(between(html, r#"name="keywords" content=""#, "\" />"));
    let parts: Vec<&str> = keywords_raw.split(',').collect();
    let title = parts.first().copied().unwrap_or("").trim().to_string();
    let artist_name = parts.get(1).copied().unwrap_or("").trim().to_string();
    let tags = if parts.len() > 3 {
        parts[2..parts.len() - 1]
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        String::new()
    };

    let (description, date) = if site.category == "horne" {
        let desc = unescape_html(between(html, r#"property="og:description" content=""#, "\""));
        let raw_date = between(html, "itemprop='datePublished' content=", "<");
        let date_val = raw_date.rsplit('>').next().unwrap_or("").trim().to_string();
        (desc, date_val)
    } else {
        let desc = unescape_html(between(html, r#""description": ""#, "\"")).replace("&amp;", "&");
        let date_val = between(html, r#""datePublished": ""#, "\"").to_string();
        (desc, date_val)
    };

    let artist_id = between(html, "/members.php?id=", "\"")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();

    WorkMeta {
        title,
        description,
        artist_id,
        artist_name,
        tags,
        date,
    }
}

fn parse_single_image_url(html: &str, site: Site) -> Option<String> {
    let (_, after_center) = html.split_once(r#"id="view-center""#)?;
    let raw = between(after_center, r#"itemprop="image" src=""#, "\"");
    (!raw.is_empty()).then(|| join_url(site.root, &unescape_html(raw)))
}

fn parse_popup_image_urls(html: &str, site: Site) -> Vec<String> {
    let mut urls = Vec::new();
    for chunk in html.split(r#"href="javascript:void(0);"><"#).skip(1) {
        let elem = chunk.split('>').next().unwrap_or("");
        let src = between(elem, r#" src=""#, "\"");
        if !src.is_empty() {
            urls.push(join_url(site.root, &unescape_html(src)));
        }
    }
    urls
}

async fn fetch_work_items(
    ctx: &Ctx<'_>,
    site: Site,
    image_id: &str,
    user_override: Option<&str>,
    user_name_override: Option<&str>,
) -> Result<Vec<MediaItem>> {
    let view_url = format!("{}/view.php?id={image_id}", site.root);
    let html = ctx.client.get_text(&view_url, &[]).await?;
    let meta = parse_work_meta(&html, site);
    let img_urls = if html.contains("&#diff_1\" ") {
        let popup_url = format!("{}/view_popup.php?id={image_id}", site.root);
        let popup_html = ctx
            .client
            .get_text(&popup_url, &[("Referer", &view_url)])
            .await?;
        parse_popup_image_urls(&popup_html, site)
    } else {
        parse_single_image_url(&html, site).into_iter().collect()
    };

    let eff_uid = user_override
        .filter(|s| !s.is_empty())
        .unwrap_or(&meta.artist_id);
    let eff_uname = user_name_override
        .filter(|s| !s.is_empty())
        .unwrap_or(&meta.artist_name);

    let mut items = Vec::with_capacity(img_urls.len());
    for (num, img_url) in img_urls.into_iter().enumerate() {
        let ext = extension_from_url(&img_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), site.category.into());
        fields.insert("image_id".into(), image_id.to_string());
        fields.insert("id".into(), image_id.to_string());
        if !eff_uid.is_empty() {
            fields.insert("user_id".into(), eff_uid.to_string());
        }
        if !eff_uname.is_empty() {
            fields.insert("user_name".into(), eff_uname.to_string());
        }
        if !meta.artist_id.is_empty() {
            fields.insert("artist_id".into(), meta.artist_id.clone());
        }
        if !meta.artist_name.is_empty() {
            fields.insert("artist_name".into(), meta.artist_name.clone());
        }
        if !meta.title.is_empty() {
            fields.insert("title".into(), meta.title.clone());
        }
        if !meta.description.is_empty() {
            fields.insert("description".into(), meta.description.clone());
        }
        if !meta.tags.is_empty() {
            fields.insert("tags".into(), meta.tags.clone());
        }
        if !meta.date.is_empty() {
            fields.insert("date".into(), meta.date.clone());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{image_id}_p{num}"));
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(view_url.clone()),
        });
    }
    Ok(items)
}

#[async_trait]
impl Extractor for NijieExtractor {
    fn name(&self) -> &'static str {
        "Nijie"
    }

    fn category(&self) -> &'static str {
        "nijie"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user_id}"
    }

    fn filename_format(&self) -> &'static str {
        "{image_id}_p{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{image_id}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Nijie URL: {url}"))?;

        match mode {
            Mode::User { site, user_id } => {
                let mut queue = Vec::new();
                for kind in configured_user_includes(ctx, site) {
                    queue.push(format!("{}/{}.php?id={user_id}", site.root, kind.php_path()));
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Followed { site } => {
                ensure_login(ctx, site).await?;
                let mut queue = Vec::new();
                let mut seen_users = HashSet::new();
                let mut page = 1u32;
                loop {
                    let list_url = format!("{}/like_my.php?p={page}", site.root);
                    let html = ctx.client.get_text(&list_url, &[]).await?;
                    for uid in extract_followed_user_ids(&html) {
                        if seen_users.insert(uid.clone()) {
                            queue.push(format!("{}/members.php?id={uid}", site.root));
                        }
                    }
                    if !html.contains(r#"<a rel="next""#) || page >= 500 {
                        break;
                    }
                    page += 1;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Listing { site, kind, user_id } => {
                ensure_login(ctx, site).await?;
                let mut image_ids = Vec::new();
                let mut seen_ids = HashSet::new();
                let mut page = 1u32;
                let mut page_user_name = None;

                loop {
                    let list_url = match &user_id {
                        Some(uid) => format!("{}/{}.php?id={uid}&p={page}", site.root, kind.php_path()),
                        None => format!("{}/{}.php?p={page}", site.root, kind.php_path()),
                    };
                    let html = ctx.client.get_text(&list_url, &[]).await?;
                    if page_user_name.is_none() {
                        page_user_name = Some(extract_user_name(&html, kind));
                    }
                    for id in extract_listing_ids(&html) {
                        if seen_ids.insert(id.clone()) {
                            image_ids.push(id);
                        }
                    }
                    if !html.contains(r#"<a rel="next""#) || page >= 500 {
                        break;
                    }
                    page += 1;
                }

                let mut items = Vec::new();
                for image_id in image_ids {
                    let uid_override = match (&kind, &user_id) {
                        (ListingKind::Favorite | ListingKind::Nuita, Some(uid)) => Some(uid.as_str()),
                        _ => None,
                    };
                    if let Ok(mut work_items) = fetch_work_items(
                        ctx,
                        site,
                        &image_id,
                        uid_override,
                        page_user_name.as_deref(),
                    )
                    .await
                    {
                        if let Some(uid) = user_id.as_deref() {
                            match kind {
                                ListingKind::Favorite => {
                                    for item in &mut work_items {
                                        item.fields.insert(
                                            "_directory_format".into(),
                                            "{category}/bookmarks/{user_id}".into(),
                                        );
                                        item.fields.insert(
                                            "_archive_format".into(),
                                            "f_{user_id}_{image_id}_{num}".into(),
                                        );
                                    }
                                }
                                ListingKind::Nuita => {
                                    for item in &mut work_items {
                                        item.fields.insert(
                                            "_directory_format".into(),
                                            "{category}/nuita/{user_id}".into(),
                                        );
                                        item.fields.insert(
                                            "_archive_format".into(),
                                            "n_{user_id}_{image_id}_{num}".into(),
                                        );
                                    }
                                }
                                _ => {}
                            }
                            let _ = uid;
                        }
                        items.append(&mut work_items);
                    }
                }

                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Image { site, image_id } => {
                ensure_login(ctx, site).await?;
                let items = fetch_work_items(ctx, site, &image_id, None, None).await?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nijie_and_horne_routes() {
        assert!(matches!(
            parse_mode(&Url::parse("https://nijie.info/members.php?id=12345").unwrap()),
            Some(Mode::User { site, user_id }) if site.category == "nijie" && user_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://nijie.info/view.php?id=999").unwrap()),
            Some(Mode::Image { site, image_id }) if site.category == "nijie" && image_id == "999"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://horne.red/members_illust.php?id=42").unwrap()),
            Some(Mode::Listing { site, kind: ListingKind::Illustration, user_id: Some(u) })
                if site.category == "horne" && u == "42"
        ));
    }

    #[test]
    fn extracts_work_metadata_and_popup_images() {
        let html = r#"
<meta name="keywords" content="Sample Title,ArtistName,tag1,tag2,nijie" />
<script>{"description": "Hello &amp; world", "datePublished": "Sat Jun 01 12:00:00 2024"}</script>
<a href="/members.php?id=777">Artist</a>
<div id="view-center"><img itemprop="image" src="//pic.nijie.net/01/nijie/main.jpg"></div>
"#;
        let meta = parse_work_meta(html, NIJIE);
        assert_eq!(meta.title, "Sample Title");
        assert_eq!(meta.artist_name, "ArtistName");
        assert_eq!(meta.artist_id, "777");
        assert_eq!(meta.tags, "tag1, tag2");
        assert_eq!(
            parse_single_image_url(html, NIJIE).as_deref(),
            Some("https://pic.nijie.net/01/nijie/main.jpg")
        );

        let popup = r#"
<a href="javascript:void(0);"><img src="//pic.nijie.net/01/p0.jpg"></a>
<a href="javascript:void(0);"><img src="//pic.nijie.net/01/p1.png"></a>
"#;
        assert_eq!(
            parse_popup_image_urls(popup, NIJIE),
            vec![
                "https://pic.nijie.net/01/p0.jpg",
                "https://pic.nijie.net/01/p1.png",
            ]
        );
    }
}
