use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{between, extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://weibo.com";

#[derive(Debug, Clone)]
enum Mode {
    Status { status_id: String },
    Tab { prefix: String, user: String, tab: String },
}

pub struct WeiboExtractor;

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(
        host.as_str(),
        "weibo.com" | "www.weibo.com" | "m.weibo.com" | "weibo.cn" | "www.weibo.cn" | "m.weibo.cn"
    ) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let tab_param = url
        .query_pairs()
        .find(|(k, _)| k == "tabtype")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| "feed".to_string());

    match segments.as_slice() {
        ["detail" | "status", id] if !id.is_empty() => Some(Mode::Status {
            status_id: (*id).to_string(),
        }),
        [uid, id]
            if !uid.is_empty()
                && uid.chars().all(|c| c.is_ascii_digit())
                && !id.is_empty()
                && id.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            Some(Mode::Status {
                status_id: (*id).to_string(),
            })
        }
        [prefix @ ("u" | "n" | "p" | "profile"), user]
        | [prefix @ ("u" | "n" | "p" | "profile"), user, "home"]
            if !user.is_empty() =>
        {
            Some(Mode::Tab {
                prefix: (*prefix).to_string(),
                user: (*user).to_string(),
                tab: tab_param,
            })
        }
        [user] | [user, "home"] if !user.is_empty() && *user != "ajax" => Some(Mode::Tab {
            prefix: String::new(),
            user: (*user).to_string(),
            tab: tab_param,
        }),
        _ => None,
    }
}

async fn ensure_visitor_cookies(ctx: &Ctx<'_>, referer_url: &str, force: bool) {
    if !force
        && ctx.client.cookie_value(ROOT, "SUB").is_some()
        && ctx.client.cookie_value(ROOT, "SUBP").is_some()
    {
        return;
    }
    let passport_gen = "https://passport.weibo.com/visitor/genvisitor2";
    let Ok(bytes) = ctx
        .client
        .post_form(
            passport_gen,
            &[
                ("cb", "visitor_gray_callback"),
                ("ver", "20250916"),
                ("tid", ""),
                ("from", "weibo"),
                ("webdriver", "false"),
                ("return_url", "https://weibo.com/"),
            ],
            &[("Referer", referer_url)],
        )
        .await
    else {
        return;
    };
    let text = String::from_utf8_lossy(&bytes);
    let inner = between(&text, "(", ");");
    let Ok(parsed) = serde_json::from_str::<Value>(inner) else {
        return;
    };
    let Some(data) = parsed.get("data") else {
        return;
    };
    let tid = data.get("tid").and_then(Value::as_str).unwrap_or("");
    let subp = data.get("subp").and_then(Value::as_str).unwrap_or("");
    let sub = data.get("sub").and_then(Value::as_str).unwrap_or("");
    if sub.is_empty() || subp.is_empty() {
        return;
    }
    let qs = Serializer::new(String::new())
        .append_pair("a", "crossdomain")
        .append_pair("t", tid)
        .append_pair("sp", subp)
        .append_pair("s", sub)
        .append_pair("from", "weibo")
        .append_pair("url", referer_url)
        .finish();
    let _ = ctx
        .client
        .get_text(&format!("https://passport.weibo.com/visitor/visitor?{qs}"), &[])
        .await;
}

async fn status_json(ctx: &Ctx<'_>, url: &str) -> Result<Value> {
    let headers = [("Referer", ROOT)];
    let (status, body) = ctx.client.get_text_status(url, &headers).await?;
    let parsed = if (200..300).contains(&status) {
        serde_json::from_str::<Value>(&body).ok()
    } else {
        None
    };
    if let Some(value) = parsed {
        return Ok(value);
    }
    ensure_visitor_cookies(ctx, ROOT, true).await;
    let (status, body) = ctx.client.get_text_status(url, &headers).await?;
    if !(200..300).contains(&status) {
        bail!("GET {url} failed with status {status}");
    }
    serde_json::from_str(&body).with_context(|| format!("invalid JSON from {url}"))
}

fn best_video_url(media_info: &Value) -> String {
    if media_info.get("live_status").and_then(Value::as_u64) == Some(1) {
        return String::new();
    }
    if let Some(list) = media_info.get("playback_list").and_then(Value::as_array) {
        let best = list.iter().max_by_key(|m| {
            m.pointer("/meta/quality_index")
                .and_then(Value::as_u64)
                .unwrap_or(0)
        });
        if let Some(u) = best
            .and_then(|m| m.pointer("/play_info/url"))
            .and_then(Value::as_str)
        {
            return u.to_string();
        }
    }
    for key in ["replay_hd", "stream_url_hd", "stream_url"] {
        if let Some(u) = media_info.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return u.to_string();
        }
    }
    String::new()
}

#[derive(Clone, Copy)]
struct WeiboOpts {
    retweets: bool,
    videos: bool,
    movies: bool,
    gifs: bool,
    gifs_video: bool,
    livephoto: bool,
}

fn collect_status_urls(status: &Value, opts: WeiboOpts, out: &mut Vec<String>) {
    if let Some(mix_items) = status.pointer("/mix_media_info/items").and_then(Value::as_array) {
        for item in mix_items {
            match item.get("type").and_then(Value::as_str) {
                Some("video") if opts.videos => {
                    if let Some(info) = item.pointer("/data/media_info") {
                        out.push(best_video_url(info));
                    }
                }
                Some("pic") => {
                    if let Some(u) = item.pointer("/data/largest/url").and_then(Value::as_str) {
                        out.push(u.to_string());
                    }
                }
                _ => {}
            }
        }
        return;
    }

    if let (Some(pic_ids), Some(pic_infos)) = (
        status.get("pic_ids").and_then(Value::as_array),
        status.get("pic_infos").and_then(Value::as_object),
    ) {
        for pid_val in pic_ids {
            let Some(pid) = pid_val.as_str() else {
                continue;
            };
            let Some(pic) = pic_infos.get(pid) else {
                continue;
            };
            match pic.get("type").and_then(Value::as_str) {
                Some("gif") if opts.gifs => {
                    if opts.gifs_video {
                        if let Some(u) = pic.get("video").and_then(Value::as_str) {
                            out.push(u.to_string());
                        }
                    } else if let Some(u) = pic.pointer("/largest/url").and_then(Value::as_str) {
                        out.push(u.to_string());
                    }
                }
                Some("livephoto") if opts.livephoto => {
                    if let Some(u) = pic.pointer("/largest/url").and_then(Value::as_str) {
                        out.push(u.to_string());
                    }
                    if let Some(u) = pic.get("video").and_then(Value::as_str) {
                        out.push(u.to_string());
                    }
                }
                _ => {
                    if let Some(u) = pic.pointer("/largest/url").and_then(Value::as_str) {
                        out.push(u.to_string());
                    }
                }
            }
        }
    }

    if let Some(page_info) = status.get("page_info") {
        if opts.videos {
            if let Some(media_info) = page_info.get("media_info") {
                if page_info.get("type").and_then(Value::as_str) != Some("5") || opts.movies {
                    out.push(best_video_url(media_info));
                }
            }
        }
    }
}

fn status_to_items(raw_status: &Value, opts: WeiboOpts) -> Vec<MediaItem> {
    if raw_status.get("ori_mid").is_some() && !opts.retweets {
        return Vec::new();
    }
    let mut urls = Vec::new();
    if let Some(rt) = raw_status.get("retweeted_status") {
        if !opts.retweets {
            return Vec::new();
        }
        collect_status_urls(raw_status, opts, &mut urls);
        collect_status_urls(rt, opts, &mut urls);
    } else {
        collect_status_urls(raw_status, opts, &mut urls);
    }

    let sid = raw_status
        .get("idstr")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| raw_status.get("id").and_then(Value::as_u64).map(|n| n.to_string()))
        .unwrap_or_default();
    let user = raw_status
        .pointer("/user/screen_name")
        .and_then(Value::as_str)
        .unwrap_or("");

    let mut items = Vec::new();
    for raw_url in urls {
        if raw_url.is_empty() {
            continue;
        }
        let https_url = if let Some(rest) = raw_url.strip_prefix("http:") {
            format!("https:{rest}")
        } else {
            raw_url
        };
        let ext = extension_from_url(&https_url).unwrap_or_else(|| "jpg".to_string());
        let (final_url, final_ext) = if ext == "m3u8" {
            (format!("ytdl:{https_url}"), "mp4".to_string())
        } else if ext == "json" {
            (https_url, "mp4".to_string())
        } else {
            (https_url, ext)
        };
        let num = items.len() + 1;
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "weibo".into());
        if !sid.is_empty() {
            fields.insert("id".into(), sid.clone());
        }
        let user_json = raw_status
            .get("user")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| {
                if user.is_empty() {
                    Value::Null
                } else {
                    serde_json::json!({"screen_name": user})
                }
            });
        if !user_json.is_null() {
            fields.insert("user".into(), user_json.to_string());
        }
        let mut status_json = raw_status.clone();
        if status_json.get("id").is_none() && !sid.is_empty() {
            status_json["id"] = Value::String(sid.clone());
        }
        fields.insert("status".into(), status_json.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{sid}_{num:02}"));
        fields.insert("extension".into(), final_ext);
        items.push(MediaItem {
            url: final_url,
            fields,
            referer: Some(format!("{ROOT}/")),
        });
    }
    items
}

async fn resolve_uid(ctx: &Ctx<'_>, prefix: &str, user: &str) -> Result<String> {
    if user.len() >= 10 && user.chars().all(|c| c.is_ascii_digit()) {
        return Ok(user[user.len() - 10..].to_string());
    }
    let key = if prefix == "n" { "screen_name" } else { "custom" };
    let resp = ctx
        .client
        .get_json(&format!("{ROOT}/ajax/profile/info?{key}={user}"), &[])
        .await?;
    resp.pointer("/data/user/idstr")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| anyhow!("weibo user id not found for {user}"))
}

#[async_trait]
impl Extractor for WeiboExtractor {
    fn name(&self) -> &'static str {
        "Weibo"
    }

    fn category(&self) -> &'static str {
        "weibo"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user[screen_name]}"
    }

    fn filename_format(&self) -> &'static str {
        "{status[id]}_{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{status[id]}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Weibo URL"))?;
        ensure_visitor_cookies(ctx, url.as_str(), false).await;

        let videos = ctx
            .config
            .extractor_value("weibo", "videos")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let movies = ctx
            .config
            .extractor_value("weibo", "movies")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let retweets = ctx
            .config
            .extractor_value("weibo", "retweets")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let livephoto = ctx
            .config
            .extractor_value("weibo", "livephoto")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let (gifs, gifs_video) = match ctx.config.extractor_value("weibo", "gifs") {
            Some(Value::String(s)) if s == "video" => (true, true),
            Some(Value::Bool(b)) => (*b, false),
            _ => (true, false),
        };

        let opts = WeiboOpts {
            retweets,
            videos,
            movies,
            gifs,
            gifs_video,
            livephoto,
        };

        let mut items = Vec::new();
        match mode {
            Mode::Status { status_id } => {
                let url =
                    format!("{ROOT}/ajax/statuses/show?id={status_id}&isGetLongText=true");
                let status = status_json(ctx, &url).await?;
                if status.get("ok").and_then(Value::as_i64) != Some(1) {
                    bail!("weibo status {status_id} not found");
                }
                items.extend(status_to_items(&status, opts));
            }
            Mode::Tab { prefix, user, tab } => {
                let uid = resolve_uid(ctx, &prefix, &user).await?;
                let referer = format!("{ROOT}/u/{uid}");
                let xsrf = ctx.client.cookie_value(ROOT, "XSRF-TOKEN").unwrap_or_default();
                let mut seen_ids = HashSet::new();

                if tab == "album" || tab.starts_with("album:") || tab.starts_with("album_") || tab.starts_with("album-") {
                    let subalbum = tab
                        .strip_prefix("album")
                        .and_then(|s| s.strip_prefix(':').or_else(|| s.strip_prefix('_')).or_else(|| s.strip_prefix('-')))
                        .filter(|s| !s.is_empty());
                    let use_subalbums = subalbum.is_some()
                        || ctx
                            .config
                            .extractor_value("weibo", "subalbums")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    if use_subalbums {
                        let first = ctx
                            .client
                            .get_json(
                                &format!("{ROOT}/ajax/profile/getImageWall?uid={uid}&sinceid=0&has_album=true"),
                                &[
                                    ("Accept", "application/json, text/plain, */*"),
                                    ("X-Requested-With", "XMLHttpRequest"),
                                    ("Referer", referer.as_str()),
                                    ("X-XSRF-TOKEN", xsrf.as_str()),
                                ],
                            )
                            .await?;
                        let subalbums = first
                            .pointer("/data/album_list")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let targets: Vec<Value> = match subalbum {
                            Some("all") | Some("only") | None => subalbums,
                            Some(sel) if sel.chars().all(|c| c.is_ascii_digit()) => {
                                let idx = sel.parse::<usize>().unwrap_or(0);
                                if idx == 0 {
                                    Vec::new()
                                } else {
                                    subalbums.get(idx - 1).cloned().into_iter().collect()
                                }
                            }
                            Some(title) => subalbums
                                .into_iter()
                                .filter(|a| a.get("pic_title").and_then(Value::as_str) == Some(title))
                                .collect(),
                        };
                        for alb in &targets {
                            let Some(cid) = alb.get("containerid").and_then(Value::as_str) else {
                                continue;
                            };
                            let mut since_id = String::new();
                            for _ in 0..100 {
                                let qs = {
                                    let mut ser = Serializer::new(String::new());
                                    ser.append_pair("uid", &uid);
                                    ser.append_pair("containerid", cid);
                                    if !since_id.is_empty() {
                                        ser.append_pair("since_id", &since_id);
                                    }
                                    ser.finish()
                                };
                                let resp = ctx
                                    .client
                                    .get_json(
                                        &format!("{ROOT}/ajax/profile/getAlbumDetail?{qs}"),
                                        &[
                                            ("Accept", "application/json, text/plain, */*"),
                                            ("X-Requested-With", "XMLHttpRequest"),
                                            ("Referer", referer.as_str()),
                                            ("X-XSRF-TOKEN", xsrf.as_str()),
                                        ],
                                    )
                                    .await?;
                                let list = resp.pointer("/data/list").and_then(Value::as_array).cloned().unwrap_or_default();
                                if list.is_empty() {
                                    break;
                                }
                                for entry in &list {
                                    if let Some(pid) = entry.get("pid").and_then(Value::as_str) {
                                        let mut fields = BTreeMap::new();
                                        fields.insert("category".into(), "weibo".into());
                                        fields.insert("id".into(), pid.to_string());
                                        fields.insert("pid".into(), pid.to_string());
                                        fields.insert(
                                            "user".into(),
                                            serde_json::json!({"screen_name": user}).to_string(),
                                        );
                                        let pic_title = alb
                                            .get("pic_title")
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        fields.insert(
                                            "subalbum".into(),
                                            serde_json::json!({"pic_title": pic_title}).to_string(),
                                        );
                                        fields.insert(
                                            "_directory_format".into(),
                                            "{category}/{user[screen_name]}/Album/{subalbum[pic_title]|''}".into(),
                                        );
                                        fields.insert(
                                            "_filename_format".into(),
                                            "{filename}.{extension}".into(),
                                        );
                                        fields.insert(
                                            "_archive_format".into(),
                                            "{subalbum[pic_title]}_{pid}".into(),
                                        );
                                        fields.insert("filename".into(), pid.to_string());
                                        fields.insert("extension".into(), "jpg".into());
                                        items.push(MediaItem {
                                            url: format!("{ROOT}/ajax/common/download?pid={pid}"),
                                            fields,
                                            referer: Some(referer.clone()),
                                        });
                                    } else if let Some(mid) = entry.get("mid").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string()))) {
                                        if let Ok(st) = ctx
                                            .client
                                            .get_json(
                                                &format!("{ROOT}/ajax/statuses/show?id={mid}&isGetLongText=true"),
                                                &[("Referer", referer.as_str())],
                                            )
                                            .await
                                        {
                                            if st.get("ok").and_then(Value::as_i64) == Some(1) {
                                                items.extend(status_to_items(&st, opts));
                                            }
                                        }
                                    }
                                }
                                let next = resp
                                    .pointer("/data/since_id")
                                    .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))
                                    .filter(|s| !s.is_empty() && s != "0");
                                match next {
                                    Some(n) if n != since_id => since_id = n,
                                    _ => break,
                                }
                            }
                        }
                    } else {
                        let mut since_id = String::new();
                        for _ in 0..100 {
                            let qs = {
                                let mut ser = Serializer::new(String::new());
                                ser.append_pair("uid", &uid);
                                if !since_id.is_empty() {
                                    ser.append_pair("since_id", &since_id);
                                }
                                ser.finish()
                            };
                            let resp = ctx
                                .client
                                .get_json(
                                    &format!("{ROOT}/ajax/profile/getImageWall?{qs}"),
                                    &[
                                        ("Accept", "application/json, text/plain, */*"),
                                        ("X-Requested-With", "XMLHttpRequest"),
                                        ("Referer", referer.as_str()),
                                        ("X-XSRF-TOKEN", xsrf.as_str()),
                                    ],
                                )
                                .await?;
                            let list = resp.pointer("/data/list").and_then(Value::as_array).cloned().unwrap_or_default();
                            if list.is_empty() {
                                break;
                            }
                            for entry in &list {
                                let mid = entry.get("mid").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string()))).unwrap_or_default();
                                if mid.is_empty() {
                                    continue;
                                }
                                let numeric_id = mid.parse::<u64>().unwrap_or(0);
                                if numeric_id != 0 && !seen_ids.insert(numeric_id) {
                                    continue;
                                }
                                if let Ok(st) = ctx
                                    .client
                                    .get_json(
                                        &format!("{ROOT}/ajax/statuses/show?id={mid}&isGetLongText=true"),
                                        &[("Referer", referer.as_str())],
                                    )
                                    .await
                                {
                                    if st.get("ok").and_then(Value::as_i64) == Some(1) {
                                        items.extend(status_to_items(&st, opts));
                                    }
                                }
                            }
                            let next = resp
                                .pointer("/data/since_id")
                                .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))
                                .filter(|s| !s.is_empty() && s != "0");
                            match next {
                                Some(n) if n != since_id => since_id = n,
                                _ => break,
                            }
                        }
                    }
                    return Ok(Extraction {
                        items,
                        queue: Vec::new(),
                    });
                }

                let (endpoint, base_params): (&str, Vec<(&str, &str)>) = match tab.as_str() {
                    "home" => ("/profile/myhot", vec![("uid", &uid), ("feature", "2")]),
                    "video" => ("/profile/getprofilevideolist", vec![("uid", &uid)]),
                    "newVideo" => ("/profile/getWaterFallContent", vec![("uid", &uid)]),
                    "article" => ("/statuses/mymblog", vec![("uid", &uid), ("feature", "10")]),
                    _ => ("/statuses/mymblog", vec![("uid", &uid), ("feature", "0")]),
                };
                let mut page = if matches!(tab.as_str(), "home" | "article") {
                    Some(1u64)
                } else {
                    None
                };
                let mut since_id = String::new();
                let mut cursor = String::new();

                for _ in 0..100 {
                    let qs = {
                        let mut ser = Serializer::new(String::new());
                        for (k, v) in &base_params {
                            ser.append_pair(k, v);
                        }
                        if let Some(p) = page {
                            ser.append_pair("page", &p.to_string());
                        }
                        if !since_id.is_empty() {
                            ser.append_pair("since_id", &since_id);
                        }
                        if !cursor.is_empty() {
                            ser.append_pair("cursor", &cursor);
                        }
                        ser.finish()
                    };
                    let api_url = format!("{ROOT}/ajax{endpoint}?{qs}");
                    let xsrf = ctx.client.cookie_value(ROOT, "XSRF-TOKEN").unwrap_or_default();
                    let resp = ctx
                        .client
                        .get_json(
                            &api_url,
                            &[
                                ("Accept", "application/json, text/plain, */*"),
                                ("X-Requested-With", "XMLHttpRequest"),
                                ("Referer", referer.as_str()),
                                ("X-XSRF-TOKEN", xsrf.as_str()),
                            ],
                        )
                        .await?;
                    if resp.get("ok").and_then(Value::as_i64).unwrap_or(0) <= 0 {
                        break;
                    }
                    let Some(statuses) = resp.pointer("/data/list").and_then(Value::as_array) else {
                        break;
                    };
                    if statuses.is_empty() {
                        break;
                    }
                    for st in statuses {
                        let status = if tab == "video" {
                            st.get("video_detail_vo").unwrap_or(st)
                        } else {
                            st
                        };
                        let id = status.get("id").and_then(Value::as_u64).unwrap_or(0);
                        if id == 0 || seen_ids.insert(id) {
                            items.extend(status_to_items(status, opts));
                        }
                    }

                    if let Some(next_cursor) = resp
                        .pointer("/data/next_cursor")
                        .and_then(|v| v.as_i64().filter(|&n| n != -1).map(|n| n.to_string()))
                    {
                        cursor = next_cursor;
                    } else if let Some(sid) = resp
                        .pointer("/data/since_id")
                        .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))
                        .filter(|s| !s.is_empty() && s != "0")
                    {
                        since_id = sid;
                        if let Some(p) = &mut page {
                            *p += 1;
                        }
                    } else if let Some(p) = &mut page {
                        *p += 1;
                    } else if let Some(last_id) = statuses.last().and_then(|s| s.get("id")).and_then(Value::as_u64) {
                        since_id = last_id.saturating_sub(1).to_string();
                    } else {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matching() {
        for raw in [
            "https://weibo.com/detail/4900000000000001",
            "https://weibo.com/1234567890/Nabc123",
            "https://weibo.com/u/1234567890?tabtype=feed",
            "https://weibo.com/u/1234567890?tabtype=home",
            "https://weibo.com/u/1234567890?tabtype=video",
            "https://weibo.com/u/1234567890?tabtype=album",
            "https://weibo.com/n/alice",
        ] {
            assert!(WeiboExtractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn extracts_pics_and_livephotos() {
        let st = json!({
            "id": 999,
            "idstr": "999",
            "user": { "screen_name": "alice" },
            "pic_ids": ["p1"],
            "pic_infos": {
                "p1": {
                    "type": "livephoto",
                    "largest": { "url": "http://wx1.sinaimg.cn/large/p1.jpg" },
                    "video": "http://f.video.weibocdn.com/p1.mov"
                }
            }
        });
        let items = status_to_items(
            &st,
            WeiboOpts {
                retweets: false,
                videos: true,
                movies: false,
                gifs: true,
                gifs_video: false,
                livephoto: true,
            },
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://wx1.sinaimg.cn/large/p1.jpg");
        assert_eq!(items[1].url, "https://f.video.weibocdn.com/p1.mov");
    }
}
