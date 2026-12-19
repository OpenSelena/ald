use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://inkbunny.net";

enum Mode {
    Post { id: String },
    User { user: String, scraps: Option<&'static str> },
    Pool { id: String, orderby: String },
    Favorite { user_id: String, orderby: String },
    Following { url: String },
    Search { params: Vec<(String, String)> },
}

pub struct InkbunnyExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("inkbunny.net") | Some("www.inkbunny.net")
    )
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
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["s", id] => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        ["poolview_process.php"] => qparam(url, "pool_id").map(|id| Mode::Pool {
            id,
            orderby: "pool_order".into(),
        }),
        ["userfavorites_process.php"] => qparam(url, "favs_user_id").map(|user_id| Mode::Favorite {
            user_id,
            orderby: "fav_datetime".into(),
        }),
        ["watchlist_process.php"] if qparam(url, "mode").as_deref() == Some("watching") => {
            qparam(url, "user_id").map(|user_id| Mode::Following {
                url: format!("{ROOT}/watchlist_process.php?mode=watching&user_id={user_id}"),
            })
        }
        ["usersviewall.php"] if qparam(url, "mode").as_deref() == Some("watching") => {
            Some(Mode::Following {
                url: url.to_string(),
            })
        }
        ["submissionsviewall.php"] => match qparam(url, "mode").as_deref() {
            Some("pool") => qparam(url, "pool_id").map(|id| Mode::Pool {
                id,
                orderby: qparam(url, "orderby").unwrap_or_else(|| "pool_order".into()),
            }),
            Some("userfavs") => qparam(url, "user_id").map(|user_id| Mode::Favorite {
                user_id,
                orderby: qparam(url, "orderby").unwrap_or_else(|| "fav_datetime".into()),
            }),
            Some("search") => Some(Mode::Search {
                params: url
                    .query_pairs()
                    .filter(|(k, _)| k != "rid" && k != "mode")
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect(),
            }),
            Some("unreadsubs") => Some(Mode::Search {
                params: vec![("unread_submissions".into(), "yes".into())],
            }),
            _ => None,
        },
        ["gallery", user] => Some(Mode::User {
            user: (*user).to_string(),
            scraps: Some("no"),
        }),
        ["scraps", user] => Some(Mode::User {
            user: (*user).to_string(),
            scraps: Some("only"),
        }),
        [user]
            if !user.contains('.')
                && !matches!(*user, "s" | "gallery" | "scraps" | "login" | "register") =>
        {
            Some(Mode::User {
                user: (*user).to_string(),
                scraps: None,
            })
        }
        _ => None,
    }
}

async fn login_sid(ctx: &Ctx<'_>) -> Result<String> {
    let user = ctx
        .config
        .extractor_value("inkbunny", "username")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("guest");
    let pass = ctx
        .config
        .extractor_value("inkbunny", "password")
        .and_then(Value::as_str)
        .unwrap_or("");
    let raw = ctx
        .client
        .post_form(&format!("{ROOT}/api_login.php"), &[("username", user), ("password", pass)], &[])
        .await?;
    let data: Value = serde_json::from_slice(&raw)?;
    let sid = data
        .get("sid")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("inkbunny login failed"))?
        .to_string();
    if user == "guest" {
        let mut rurl = Url::parse(&format!("{ROOT}/api_userrating.php"))?;
        rurl.query_pairs_mut()
            .append_pair("sid", &sid)
            .append_pair("tag[2]", "yes")
            .append_pair("tag[3]", "yes")
            .append_pair("tag[4]", "yes")
            .append_pair("tag[5]", "yes");
        let _ = ctx.client.get_json(rurl.as_str(), &[]).await;
    }
    Ok(sid)
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn submission_to_items(
    sub: &Value,
    sid: &str,
    extra: &BTreeMap<String, String>,
    out: &mut Vec<MediaItem>,
) {
    let sub_id = str_val(sub.get("submission_id"));
    let username = str_val(sub.get("username"));
    let title = str_val(sub.get("title"));
    let Some(files) = sub.get("files").and_then(Value::as_array) else {
        return;
    };
    let count = files.len();
    for (idx, file) in files.iter().enumerate() {
        let Some(raw_url) = file.get("file_url_full").and_then(Value::as_str) else {
            continue;
        };
        let url = if raw_url.contains("/private_files/") {
            format!("{raw_url}?sid={sid}")
        } else {
            raw_url.to_string()
        };
        let fid = str_val(file.get("file_id"));
        let fname = file.get("file_name").and_then(Value::as_str).unwrap_or("");
        let ext = extension_from_url(fname)
            .or_else(|| extension_from_url(&url))
            .unwrap_or_else(|| "jpg".into());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "inkbunny".into());
        fields.insert("id".into(), fid.clone());
        fields.insert("file_id".into(), fid.clone());
        fields.insert("submission_id".into(), sub_id.clone());
        fields.insert("username".into(), username.clone());
        fields.insert("user".into(), username.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("num".into(), (idx + 1).to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("{sub_id} {fid} {title}"));
        fields.insert("extension".into(), ext);
        for (key, value) in extra {
            fields.insert(key.clone(), value.clone());
        }
        out.push(MediaItem {
            url,
            fields,
            referer: Some(format!("{ROOT}/s/{sub_id}")),
        });
    }
}

async fn fetch_details_stream(
    ctx: &Ctx<'_>,
    sid: &str,
    ids: &[String],
    extra: &BTreeMap<String, String>,
    items_out: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<bool> {
    for chunk in ids.chunks(50) {
        let joined = chunk.join(",");
        let mut url = Url::parse(&format!("{ROOT}/api_submissions.php"))?;
        url.query_pairs_mut()
            .append_pair("sid", sid)
            .append_pair("submission_ids", &joined)
            .append_pair("show_description", "yes")
            .append_pair("show_pools", "yes");
        let data = ctx.client.get_json(url.as_str(), &[]).await?;
        if let Some(subs) = data.get("submissions").and_then(Value::as_array) {
            let mut batch = Vec::new();
            for sub in subs {
                submission_to_items(sub, sid, extra, &mut batch);
            }
            if let Some(sender) = tx {
                for item in batch {
                    if sender.send(item).is_err() {
                        return Ok(true);
                    }
                }
            } else {
                items_out.extend(batch);
            }
        }
    }
    Ok(false)
}

async fn search_all(
    ctx: &Ctx<'_>,
    sid: &str,
    params: &[(String, String)],
    extra: &BTreeMap<String, String>,
    items_out: &mut Vec<MediaItem>,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<()> {
    let mut rid: Option<String> = None;
    for page in 1..=100u64 {
        let mut url = Url::parse(&format!("{ROOT}/api_search.php"))?;
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("sid", sid);
            qp.append_pair("page", &page.to_string());
            qp.append_pair("submission_ids_only", "yes");
            if let Some(ref r) = rid {
                qp.append_pair("rid", r);
            } else {
                qp.append_pair("get_rid", "yes");
            }
            for (k, v) in params {
                qp.append_pair(k, v);
            }
        }
        let data = ctx.client.get_json(url.as_str(), &[]).await?;
        let Some(subs) = data.get("submissions").and_then(Value::as_array) else {
            break;
        };
        if subs.is_empty() {
            break;
        }
        let mut page_ids = Vec::with_capacity(subs.len());
        for s in subs {
            let sid_str = str_val(s.get("submission_id"));
            if !sid_str.is_empty() {
                page_ids.push(sid_str);
            }
        }
        if fetch_details_stream(ctx, sid, &page_ids, extra, items_out, tx).await? {
            break;
        }
        if rid.is_none() {
            rid = data.get("rid").and_then(Value::as_str).map(str::to_string);
        }
        let total_pages = data.get("pages_count").and_then(Value::as_u64).unwrap_or(page);
        if page >= total_pages {
            break;
        }
    }
    Ok(())
}

fn extract_following_users(page: &str) -> Vec<String> {
    let cutoff = page.find("id=\"changethumboriginal_form\"").unwrap_or(page.len());
    let mut rest = &page[..cutoff];
    let marker = "<a class=\"widget_userNameSmall\" href=\"";
    let mut users = Vec::new();
    while let Some(pos) = rest.find(marker) {
        let after = &rest[pos + marker.len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        let href = &after[..end];
        if !href.is_empty() {
            let full = if href.starts_with("http") {
                href.to_string()
            } else {
                format!("{ROOT}{href}")
            };
            if !users.contains(&full) {
                users.push(full);
            }
        }
        rest = &after[end..];
    }
    users
}

fn build_following_page_url(final_url: &Url, page_num: usize) -> String {
    let mut next = final_url.clone();
    let pairs: Vec<(String, String)> = final_url
        .query_pairs()
        .filter(|(k, _)| k != "page")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut qp = next.query_pairs_mut();
        qp.clear();
        for (k, v) in &pairs {
            qp.append_pair(k, v);
        }
        qp.append_pair("page", &page_num.to_string());
    }
    next.to_string()
}

#[async_trait]
impl Extractor for InkbunnyExtractor {
    fn name(&self) -> &'static str {
        "Inkbunny"
    }

    fn category(&self) -> &'static str {
        "inkbunny"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_inkbunny_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_inkbunny_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{username!l}"
    }

    fn filename_format(&self) -> &'static str {
        "{submission_id} {file_id} {title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{file_id}"
    }
}

async fn resolve_favs_username(ctx: &Ctx<'_>, user_id: &str) -> String {
    let url = format!("{ROOT}/userfavorites_process.php?favs_user_id={user_id}");
    if let Ok(html) = ctx.client.get_text(&url, &[]).await {
        let link = between(&html, "<a rel=\"author\"", "</a>");
        let name = between(link, "href=\"/", "\"");
        if !name.is_empty() {
            return name.to_string();
        }
    }
    user_id.to_string()
}

async fn extract_inkbunny_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported inkbunny URL"))?;
    if let Mode::Following { url: start_url } = mode {
        let (mut page, final_url) = ctx.client.get_text_final(&start_url, &[]).await?;
        let start_page = qparam(&final_url, "page")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(1);
        let mut queue = Vec::new();
        for offset in 0..100usize {
            for u in extract_following_users(&page) {
                if !queue.contains(&u) {
                    queue.push(u);
                }
            }
            if !page.contains("<a title='next page' ") {
                break;
            }
            let next_url = build_following_page_url(&final_url, start_page + offset + 1);
            page = ctx.client.get_text(&next_url, &[]).await?;
        }
        return Ok(Extraction {
            items: Vec::new(),
            queue,
        });
    }
    let sid = login_sid(ctx).await?;
    let mut items = Vec::new();
    match mode {
        Mode::Post { id } => {
            let extra = BTreeMap::new();
            fetch_details_stream(ctx, &sid, &[id], &extra, &mut items, tx).await?;
        }
        Mode::User { user, scraps } => {
            let mut params = vec![("username".into(), user)];
            if let Some(s) = scraps {
                params.push(("scraps".into(), s.into()));
            }
            search_all(ctx, &sid, &params, &BTreeMap::new(), &mut items, tx).await?;
        }
        Mode::Pool { id, orderby } => {
            search_all(
                ctx,
                &sid,
                &[("pool_id".into(), id), ("orderby".into(), orderby)],
                &BTreeMap::new(),
                &mut items,
                tx,
            )
            .await?;
        }
        Mode::Favorite { user_id, orderby } => {
            let favs_username = resolve_favs_username(ctx, &user_id).await;
            let mut extra = BTreeMap::new();
            extra.insert("favs_user_id".into(), user_id.clone());
            extra.insert("favs_username".into(), favs_username);
            extra.insert("_directory_format".into(), "{category}/{favs_username!l}/Favorites".into());
            search_all(
                ctx,
                &sid,
                &[("favs_user_id".into(), user_id), ("orderby".into(), orderby)],
                &extra,
                &mut items,
                tx,
            )
            .await?;
        }
        Mode::Search { mut params } => {
            for (k, _) in &mut params {
                if k == "stringtype" {
                    *k = "string_join_type".into();
                } else if k == "days" {
                    *k = "dayslimit".into();
                } else if k == "artist" {
                    *k = "username".into();
                }
            }
            search_all(ctx, &sid, &params, &BTreeMap::new(), &mut items, tx).await?;
        }
        Mode::Following { .. } => unreachable!(),
    }
    Ok(Extraction {
        items,
        queue: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_inkbunny_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://inkbunny.net/s/123456").unwrap()),
            Some(Mode::Post { id }) if id == "123456"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://inkbunny.net/gallery/alice").unwrap()),
            Some(Mode::User { user, scraps: Some("no") }) if user == "alice"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://inkbunny.net/poolview_process.php?pool_id=77").unwrap()),
            Some(Mode::Pool { id, .. }) if id == "77"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://inkbunny.net/watchlist_process.php?mode=watching&user_id=12345").unwrap()),
            Some(Mode::Following { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://inkbunny.net/usersviewall.php?mode=watching&user_id=12345").unwrap()),
            Some(Mode::Following { .. })
        ));
    }

    #[test]
    fn extracts_following_widget_users() {
        let html = r#"<a class="widget_userNameSmall" href="/alice">a</a><a class="widget_userNameSmall" href="/bob">b</a><form id="changethumboriginal_form"><a class="widget_userNameSmall" href="/ignored">x</a></form>"#;
        assert_eq!(
            extract_following_users(html),
            vec![
                "https://inkbunny.net/alice".to_string(),
                "https://inkbunny.net/bob".to_string(),
            ]
        );
    }

    #[test]
    fn appends_sid_to_private_files() {
        let sub = json!({
            "submission_id": "10",
            "username": "alice",
            "title": "Art",
            "files": [{ "file_id": "20", "file_name": "a.png", "file_url_full": "https://inkbunny.net/private_files/a.png" }]
        });
        let mut items = Vec::new();
        submission_to_items(&sub, "mysid", &BTreeMap::new(), &mut items);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://inkbunny.net/private_files/a.png?sid=mysid");
    }
}
