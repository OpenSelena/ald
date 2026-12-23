use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const DEFAULT_ROOT: &str = "https://www.pinterest.com";

enum Mode {
    Pin { root: String, id: String },
    RelatedPin { root: String, id: String },
    Board { root: String, user: String, board: String },
    RelatedBoard { root: String, user: String, board: String },
    Section { root: String, user: String, board: String, section: String },
    UserBoards { root: String, user: String },
    UserPins { root: String, user: String, created_only: bool },
    Search { root: String, query: String },
    ShortLink { code: String },
}

pub struct PinterestExtractor;

fn is_pinterest_host(host: &str) -> bool {
    host == "pinterest.com"
        || host.ends_with(".pinterest.com")
        || host.starts_with("pinterest.")
        || host.contains(".pinterest.")
}

fn root_of(url: &Url) -> String {
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("www.pinterest.com");
    format!("{scheme}://{host}")
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();

    if host == "pin.it" {
        return segments.first().map(|code| Mode::ShortLink {
            code: (*code).to_string(),
        });
    }
    if !is_pinterest_host(&host) {
        return None;
    }
    let root = root_of(url);
    let is_related = url.fragment() == Some("related");
    match segments.as_slice() {
        ["pin", id, ..] => {
            if is_related {
                Some(Mode::RelatedPin {
                    root,
                    id: (*id).to_string(),
                })
            } else {
                Some(Mode::Pin {
                    root,
                    id: (*id).to_string(),
                })
            }
        }
        ["search", "pins"] => url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, q)| Mode::Search {
                root,
                query: q.into_owned(),
            }),
        [user] | [user, "_saved"] if !matches!(*user, "pin" | "search" | "ideas" | "today") => {
            Some(Mode::UserBoards {
                root,
                user: (*user).to_string(),
            })
        }
        [user, "pins"] => Some(Mode::UserPins {
            root,
            user: (*user).to_string(),
            created_only: false,
        }),
        [user, "_created"] => Some(Mode::UserPins {
            root,
            user: (*user).to_string(),
            created_only: true,
        }),
        [user, board] if *user != "pin" => {
            if is_related {
                Some(Mode::RelatedBoard {
                    root,
                    user: (*user).to_string(),
                    board: (*board).to_string(),
                })
            } else {
                Some(Mode::Board {
                    root,
                    user: (*user).to_string(),
                    board: (*board).to_string(),
                })
            }
        }
        [user, board, section] if *user != "pin" => Some(Mode::Section {
            root,
            user: (*user).to_string(),
            board: (*board).to_string(),
            section: (*section).to_string(),
        }),
        _ => None,
    }
}

async fn call_resource(ctx: &Ctx<'_>, root: &str, resource: &str, options: &Value) -> Result<Value> {
    let payload = json!({ "options": options }).to_string();
    let mut url = Url::parse(&format!("{root}/resource/{resource}Resource/get/"))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("data", &payload);
        qp.append_pair("source_url", "");
    }
    ctx.client
        .get_json(
            url.as_str(),
            &[
                ("Accept", "application/json, text/javascript, */*, q=0.01"),
                ("X-Requested-With", "XMLHttpRequest"),
                ("X-APP-VERSION", "a89153f"),
                ("X-Pinterest-AppState", "active"),
                ("X-Pinterest-PWS-Handler", "www/[username].js"),
                ("Cookie", "csrftoken=ald0000000000000"),
                ("Sec-Fetch-Dest", "empty"),
                ("Sec-Fetch-Mode", "cors"),
                ("Sec-Fetch-Site", "same-origin"),
            ],
        )
        .await
}

async fn paginate_resource(
    ctx: &Ctx<'_>,
    root: &str,
    resource: &str,
    mut options: Value,
) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for _ in 0..200 {
        let resp = call_resource(ctx, root, resource, &options).await?;
        let data = resp.pointer("/resource_response/data");
        match data {
            Some(Value::Array(arr)) => out.extend(arr.iter().cloned()),
            Some(Value::Object(obj)) => {
                if let Some(arr) = obj.get("results").and_then(Value::as_array) {
                    out.extend(arr.iter().cloned());
                }
            }
            _ => break,
        }
        let bookmark = resp
            .pointer("/resource/options/bookmarks/0")
            .and_then(Value::as_str)
            .unwrap_or("-end-");
        if bookmark.is_empty() || bookmark == "-end-" || bookmark.starts_with("Y2JOb25lO") {
            break;
        }
        if let Some(obj) = options.as_object_mut() {
            obj.insert("bookmarks".into(), json!([bookmark]));
        }
    }
    Ok(out)
}

fn str_val(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn pick_video_url(videos: &Value) -> Option<String> {
    let vlist = videos.get("video_list")?.as_object()?;
    if let Some(mp4) = vlist.get("V_720P").and_then(|v| v.get("url")).and_then(Value::as_str) {
        return Some(mp4.to_string());
    }
    for key in ["V_HLSV4", "V_HLSV3_WEB", "V_HLSV3_MOBILE"] {
        if let Some(hls) = vlist.get(key).and_then(|v| v.get("url")).and_then(Value::as_str) {
            return Some(format!("ytdl:{hls}"));
        }
    }
    vlist
        .values()
        .max_by_key(|v| v.get("width").and_then(Value::as_u64).unwrap_or(0))
        .and_then(|v| v.get("url"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn pinimg_fallbacks(url: &str) -> Vec<String> {
    let Some(rest) = url.strip_prefix("https://i.pinimg.com/originals/") else {
        return Vec::new();
    };
    let Some((stem, ext)) = rest.rsplit_once('.') else {
        return Vec::new();
    };
    if ext.eq_ignore_ascii_case("gif") || ext.eq_ignore_ascii_case("mp4") {
        return Vec::new();
    }
    let base = format!("https://i.pinimg.com/originals/{stem}.");
    let tries: [&str; 3] = if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        ["png", "webp", "jpg"]
    } else {
        ["jpg", "png", "webp"]
    };
    let mut out: Vec<String> = Vec::new();
    for candidate in tries {
        let full = format!("{base}{candidate}");
        if full != url && !out.contains(&full) {
            out.push(full);
        }
    }
    out
}

fn video_fallback(pin_video: &Value, chosen: &str) -> Vec<String> {
    pin_video
        .pointer("/video_list/V_720P/url")
        .and_then(Value::as_str)
        .filter(|mp4| !chosen.ends_with(mp4))
        .map(|mp4| vec![mp4.to_string()])
        .unwrap_or_default()
}

fn extract_pin_items(
    pin: &Value,
    extra_fields: &BTreeMap<String, String>,
    out: &mut Vec<MediaItem>,
) {
    let pin_id = str_val(pin.get("id"));
    if pin_id.is_empty() {
        return;
    }
    let title = str_val(pin.get("title"));
    let mut urls: Vec<(String, String, String, Vec<String>)> = Vec::new();

    if let Some(slots) = pin.pointer("/carousel_data/carousel_slots").and_then(Value::as_array) {
        for slot in slots {
            let sid = str_val(slot.get("id"));
            if let Some(imgs) = slot.get("images").and_then(Value::as_object) {
                if let Some((size, img_obj)) = imgs.iter().next() {
                    if let Some(u) = img_obj.get("url").and_then(Value::as_str) {
                        let orig = u.replacen(&format!("/{size}/"), "/originals/", 1);
                        let fallbacks = pinimg_fallbacks(&orig);
                        urls.push((orig, sid.clone(), String::new(), fallbacks));
                    }
                }
            }
        }
    } else if let Some(pages) = pin.pointer("/story_pin_data/pages").and_then(Value::as_array) {
        for page in pages {
            let pid = str_val(page.get("id"));
            let page_sig = page
                .get("image_signature")
                .and_then(Value::as_str)
                .filter(|s| s.len() >= 6);
            if let Some(blocks) = page.get("blocks").and_then(Value::as_array) {
                for block in blocks {
                    let sig = block
                        .get("image_signature")
                        .and_then(Value::as_str)
                        .filter(|s| s.len() >= 6)
                        .or(page_sig);
                    if let Some(v) = block.get("video") {
                        let vid = str_val(v.get("id"));
                        if let Some(vu) = pick_video_url(v) {
                            let fallbacks = video_fallback(v, &vu);
                            urls.push((vu, vid, pid.clone(), fallbacks));
                        }
                    } else if let Some(u) = block.pointer("/image/images/originals/url").and_then(Value::as_str) {
                        let mid = sig
                            .map(str::to_string)
                            .unwrap_or_else(|| str_val(block.get("id")));
                        let fallbacks = pinimg_fallbacks(u);
                        urls.push((u.to_string(), mid, pid.clone(), fallbacks));
                    } else if let Some(sig) = sig {
                        let built = format!(
                            "https://i.pinimg.com/originals/{}/{}/{}/{sig}.jpg",
                            &sig[0..2],
                            &sig[2..4],
                            &sig[4..6]
                        );
                        let fallbacks = pinimg_fallbacks(&built);
                        urls.push((built, sig.to_string(), pid.clone(), fallbacks));
                    }
                }
            }
        }
    }

    if urls.is_empty() {
        if let Some(videos) = pin.get("videos") {
            if let Some(vu) = pick_video_url(videos) {
                let fallbacks = video_fallback(videos, &vu);
                urls.push((vu, String::new(), String::new(), fallbacks));
            }
        }
    }
    if urls.is_empty() {
        if let Some(orig) = pin.pointer("/images/orig/url").and_then(Value::as_str) {
            let fallbacks = pinimg_fallbacks(orig);
            urls.push((orig.to_string(), String::new(), String::new(), fallbacks));
        }
    }

    let count = urls.len();
    for (idx, (media_url, media_id, page_id, fallbacks)) in urls.into_iter().enumerate() {
        let is_hls = media_url.starts_with("ytdl:");
        let ext = if is_hls {
            "mp4".to_string()
        } else {
            extension_from_url(&media_url).unwrap_or_else(|| "jpg".into())
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "pinterest".into());
        fields.insert("id".into(), pin_id.clone());
        fields.insert("media_id".into(), media_id);
        fields.insert("page_id".into(), page_id);
        fields.insert("title".into(), title.clone());
        fields.insert("num".into(), (idx + 1).to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("extension".into(), ext);
        if is_hls {
            fields.insert("_ytdl_manifest".into(), "hls".into());
        }
        if !fallbacks.is_empty() {
            if let Ok(raw) = serde_json::to_string(&fallbacks) {
                fields.insert("_fallback".into(), raw);
            }
        }
        for (key, value) in extra_fields {
            fields.insert(key.clone(), value.clone());
        }
        out.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{DEFAULT_ROOT}/")),
        });
    }
}

#[async_trait]
impl Extractor for PinterestExtractor {
    fn name(&self) -> &'static str {
        "Pinterest"
    }

    fn category(&self) -> &'static str {
        "pinterest"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported pinterest URL"))?;
        match mode {
            Mode::ShortLink { code } => {
                let (_, final_url) = ctx
                    .client
                    .get_text_final(
                        &format!("https://api.pinterest.com/url_shortener/{code}/redirect/"),
                        &[],
                    )
                    .await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue: vec![final_url.to_string()],
                })
            }
            Mode::Pin { root, id } => {
                let resp = call_resource(
                    ctx,
                    &root,
                    "Pin",
                    &json!({ "id": id, "field_set_key": "detailed" }),
                )
                .await?;
                let pin = resp
                    .pointer("/resource_response/data")
                    .ok_or_else(|| anyhow!("pinterest pin {id}: missing data"))?;
                let mut items = Vec::new();
                extract_pin_items(pin, &BTreeMap::new(), &mut items);
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::RelatedPin { root, id } => {
                let orig_resp = call_resource(
                    ctx,
                    &root,
                    "Pin",
                    &json!({ "id": id, "field_set_key": "detailed" }),
                )
                .await?;
                let orig_pin = orig_resp
                    .pointer("/resource_response/data")
                    .cloned()
                    .unwrap_or_else(|| json!({ "id": id }));
                let mut extra = BTreeMap::new();
                extra.insert("original_pin".into(), orig_pin.to_string());
                extra.insert(
                    "_directory_format".into(),
                    "{category}/related {original_pin[id]}".into(),
                );
                let pins = paginate_resource(
                    ctx,
                    &root,
                    "RelatedPinFeed",
                    json!({ "pin": id, "add_vase": true, "pins_only": true }),
                )
                .await?;
                let mut items = Vec::new();
                for pin in &pins {
                    extract_pin_items(pin, &extra, &mut items);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::RelatedBoard { root, user, board } => {
                let binfo = call_resource(
                    ctx,
                    &root,
                    "Board",
                    &json!({ "slug": board, "username": user, "field_set_key": "detailed" }),
                )
                .await?;
                let board_data = binfo
                    .pointer("/resource_response/data")
                    .ok_or_else(|| anyhow!("pinterest board {user}/{board} not found"))?;
                let board_id = str_val(board_data.get("id"));
                let mut extra = BTreeMap::new();
                extra.insert("board".into(), board_data.to_string());
                extra.insert(
                    "_directory_format".into(),
                    "{category}/{board[owner][username]}/{board[name]}/related".into(),
                );
                extra.insert("_archive_format".into(), "{board[id]}_{id}".into());
                let pins = paginate_resource(
                    ctx,
                    &root,
                    "BoardContentRecommendation",
                    json!({ "id": board_id, "type": "board", "add_vase": true }),
                )
                .await?;
                let mut items = Vec::new();
                for pin in &pins {
                    extract_pin_items(pin, &extra, &mut items);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::UserBoards { root, user } => {
                let boards = paginate_resource(
                    ctx,
                    &root,
                    "Boards",
                    json!({
                        "sort": "last_pinned_to",
                        "field_set_key": "profile_grid_item",
                        "filter_stories": false,
                        "username": user,
                        "page_size": 25,
                        "include_archived": true,
                    }),
                )
                .await?;
                let mut queue = Vec::new();
                for b in boards {
                    if let Some(u) = b.get("url").and_then(Value::as_str) {
                        queue.push(format!("{root}{u}"));
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::UserPins {
                root,
                user,
                created_only,
            } => {
                let (resource, opts) = if created_only {
                    (
                        "UserActivityPins",
                        json!({
                            "exclude_add_pin_rep": true,
                            "field_set_key": "grid_item",
                            "is_own_profile_pins": false,
                            "username": user,
                        }),
                    )
                } else {
                    (
                        "UserPins",
                        json!({
                            "is_own_profile_pins": false,
                            "username": user,
                            "field_set_key": "grid_item",
                            "pin_filter": Value::Null,
                        }),
                    )
                };
                let pins = paginate_resource(ctx, &root, resource, opts).await?;
                let mut extra = BTreeMap::new();
                extra.insert("user".into(), user);
                extra.insert("_directory_format".into(), "{category}/{user}".into());
                let mut items = Vec::new();
                for pin in &pins {
                    extract_pin_items(pin, &extra, &mut items);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Board { root, user, board } => {
                let binfo = call_resource(
                    ctx,
                    &root,
                    "Board",
                    &json!({ "slug": board, "username": user, "field_set_key": "detailed" }),
                )
                .await?;
                let board_data = binfo
                    .pointer("/resource_response/data")
                    .ok_or_else(|| anyhow!("pinterest board {user}/{board} not found"))?;
                let board_id = str_val(board_data.get("id"));
                let mut extra = BTreeMap::new();
                extra.insert("board".into(), board_data.to_string());
                extra.insert(
                    "_directory_format".into(),
                    "{category}/{board[owner][username]}/{board[name]}".into(),
                );
                extra.insert("_archive_format".into(), "{board[id]}_{id}".into());
                let pins = paginate_resource(
                    ctx,
                    &root,
                    "BoardFeed",
                    json!({
                        "board_id": board_id,
                        "field_set_key": "react_grid_pin",
                        "prepend": false,
                        "bookmarks": Value::Null,
                    }),
                )
                .await?;
                let mut items = Vec::new();
                for pin in &pins {
                    extract_pin_items(pin, &extra, &mut items);
                }

                let mut queue = Vec::new();
                let sec_count = board_data
                    .get("section_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if sec_count > 0
                    && ctx
                        .config
                        .extractor_value("pinterest", "sections")
                        .and_then(Value::as_bool)
                        .unwrap_or(true)
                {
                    let b_url = board_data
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Ok(sections) = paginate_resource(
                        ctx,
                        &root,
                        "BoardSections",
                        json!({ "board_id": board_id }),
                    )
                    .await
                    {
                        for sec in sections {
                            let sid = str_val(sec.get("id"));
                            if !sid.is_empty() && !b_url.is_empty() {
                                queue.push(format!("{root}{b_url}id:{sid}"));
                            }
                        }
                    }
                }
                Ok(Extraction { items, queue })
            }
            Mode::Section {
                root,
                user,
                board,
                section,
            } => {
                let sec_opts = if let Some(sid) = section.strip_prefix("id:") {
                    json!({ "section_id": sid })
                } else {
                    json!({ "board_slug": board, "section_slug": section, "username": user })
                };
                let sec_resp = call_resource(ctx, &root, "BoardSection", &sec_opts).await?;
                let sec_data = sec_resp
                    .pointer("/resource_response/data")
                    .cloned()
                    .unwrap_or(Value::Null);
                let mut section_map = sec_data.as_object().cloned().unwrap_or_default();
                let board_val = section_map.remove("board");
                let section_value = Value::Object(section_map);
                let sec_id = str_val(section_value.get("id"));
                let board_data = match board_val {
                    Some(value) => value,
                    None => {
                        let binfo = call_resource(
                            ctx,
                            &root,
                            "Board",
                            &json!({ "slug": board, "username": user, "field_set_key": "detailed" }),
                        )
                        .await?;
                        binfo.pointer("/resource_response/data").cloned().unwrap_or(Value::Null)
                    }
                };
                let mut extra = BTreeMap::new();
                extra.insert("board".into(), board_data.to_string());
                extra.insert("section".into(), section_value.to_string());
                extra.insert(
                    "_directory_format".into(),
                    "{category}/{board[owner][username]}/{board[name]}/{section[title]}".into(),
                );
                extra.insert("_archive_format".into(), "{board[id]}_{id}".into());
                let pins = paginate_resource(
                    ctx,
                    &root,
                    "BoardSectionPins",
                    json!({ "section_id": sec_id }),
                )
                .await?;
                let mut items = Vec::new();
                for pin in &pins {
                    extract_pin_items(pin, &extra, &mut items);
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Search { root, query } => {
                let mut extra = BTreeMap::new();
                extra.insert("search".into(), query.clone());
                extra.insert(
                    "_directory_format".into(),
                    "{category}/Search/{search}".into(),
                );
                let pins = paginate_resource(
                    ctx,
                    &root,
                    "BaseSearch",
                    json!({ "query": &query, "scope": "pins", "rs": "typed" }),
                )
                .await?;
                let mut items = Vec::new();
                for pin in &pins {
                    extract_pin_items(pin, &extra, &mut items);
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
        "{category}_{id}{media_id|page_id:?_//}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}{media_id|page_id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_pinimg_fallback_chain() {
        let jpg = "https://i.pinimg.com/originals/bf/ee/47/bfee47.jpg";
        assert_eq!(
            pinimg_fallbacks(jpg),
            vec![
                "https://i.pinimg.com/originals/bf/ee/47/bfee47.png".to_string(),
                "https://i.pinimg.com/originals/bf/ee/47/bfee47.webp".to_string(),
            ]
        );
        let png = "https://i.pinimg.com/originals/bf/ee/47/bfee47.png";
        assert_eq!(
            pinimg_fallbacks(png),
            vec![
                "https://i.pinimg.com/originals/bf/ee/47/bfee47.jpg".to_string(),
                "https://i.pinimg.com/originals/bf/ee/47/bfee47.webp".to_string(),
            ]
        );
        assert!(pinimg_fallbacks("https://example.com/a.jpg").is_empty());
        assert!(pinimg_fallbacks("https://i.pinimg.com/originals/bf/ee/47/x.gif").is_empty());
    }

    #[test]
    fn pin_items_carry_fallbacks() {
        let pin = json!({
            "id": "1",
            "images": { "orig": { "url": "https://i.pinimg.com/originals/ab/cd/ef/pic.jpg" } }
        });
        let mut out = Vec::new();
        extract_pin_items(&pin, &BTreeMap::new(), &mut out);
        let raw = out[0].fields.get("_fallback").expect("fallback recorded");
        let list: Vec<String> = serde_json::from_str(raw).unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].ends_with("pic.png"));
    }

    #[test]
    fn matches_pinterest_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pinterest.com/pin/123456789/").unwrap()),
            Some(Mode::Pin { id, .. }) if id == "123456789"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pinterest.com/alice/my-board/").unwrap()),
            Some(Mode::Board { user, board, .. }) if user == "alice" && board == "my-board"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://pin.it/AbCdE").unwrap()),
            Some(Mode::ShortLink { code }) if code == "AbCdE"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pinterest.com/pin/123456789/#related").unwrap()),
            Some(Mode::RelatedPin { id, .. }) if id == "123456789"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pinterest.com/alice/my-board/#related").unwrap()),
            Some(Mode::RelatedBoard { user, board, .. }) if user == "alice" && board == "my-board"
        ));
    }

    #[test]
    fn extracts_pin_image_and_carousel() {
        let pin = json!({
            "id": "987",
            "title": "Idea",
            "images": { "orig": { "url": "https://i.pinimg.com/originals/ab/cd/ef/pic.png" } }
        });
        let mut items = Vec::new();
        extract_pin_items(&pin, &BTreeMap::new(), &mut items);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://i.pinimg.com/originals/ab/cd/ef/pic.png");
    }
}
