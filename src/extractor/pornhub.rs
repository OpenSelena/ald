use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.pornhub.com";

pub struct PornhubExtractor;

enum Mode {
    Gallery { id: String },
    Gif { id: String },
    Photos { user: String, path: String },
    Gifs { user: String, path: String },
    User { user: String },
}

fn subdomain_host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([\w-]+\.)?pornhub\.com$").unwrap())
}

fn gallery_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/album/(\d+)").unwrap())
}

fn gif_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/gif/(\d+)").unwrap())
}

fn photos_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^/((?:users|model|pornstar)/[^/?#]+)/(photos(?:/[^/?#]+)?)").unwrap()
    })
}

fn gifs_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^/((?:users|model|pornstar)/[^/?#]+)/(gifs(?:/[^/?#]+)?)").unwrap()
    })
}

fn user_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/((?:users|model|pornstar)/[^/?#]+)/?$").unwrap())
}

fn is_host(url: &Url) -> bool {
    url.host_str()
        .map(|h| h.to_ascii_lowercase())
        .is_some_and(|h| subdomain_host_re().is_match(&h))
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if let Some(caps) = gallery_path_re().captures(path) {
        return Some(Mode::Gallery {
            id: caps[1].to_string(),
        });
    }
    if let Some(caps) = gif_path_re().captures(path) {
        return Some(Mode::Gif {
            id: caps[1].to_string(),
        });
    }
    if let Some(caps) = photos_path_re().captures(path) {
        return Some(Mode::Photos {
            user: caps[1].to_string(),
            path: caps[2].to_string(),
        });
    }
    if let Some(caps) = gifs_path_re().captures(path) {
        return Some(Mode::Gifs {
            user: caps[1].to_string(),
            path: caps[2].to_string(),
        });
    }
    if let Some(caps) = user_path_re().captures(path) {
        return Some(Mode::User {
            user: caps[1].to_string(),
        });
    }
    None
}

struct Cursor<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let rest = &self.text[self.pos..];
        let Some(rel_start) = rest.find(begin) else {
            return "";
        };
        let after_begin_idx = self.pos + rel_start + begin.len();
        let after_begin = &self.text[after_begin_idx..];
        let Some(rel_end) = after_begin.find(end) else {
            return "";
        };
        self.pos = after_begin_idx + rel_end + end.len();
        &after_begin[..rel_end]
    }
}

fn extract_all_between<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    if begin.is_empty() || end.is_empty() {
        return Vec::new();
    }
    let mut results = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after_begin = &text[pos + begin.len()..];
        let Some(stop) = after_begin.find(end) else {
            break;
        };
        results.push(&after_begin[..stop]);
        text = &after_begin[stop + end.len()..];
    }
    results
}

fn split_html(html: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            let text_part = unescape_html(rest[..lt].trim());
            let trimmed = text_part.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            let after_lt = &rest[lt + 1..];
            if let Some(gt) = after_lt.find('>') {
                rest = &after_lt[gt + 1..];
            } else {
                break;
            }
        } else {
            let text_part = unescape_html(rest.trim());
            let trimmed = text_part.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            break;
        }
    }
    parts
}

fn json_scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

struct GalleryMeta {
    user: String,
    title: String,
    token: String,
    score: String,
    views: String,
    tags: String,
    first: String,
}

fn parse_gallery_meta(html: &str) -> GalleryMeta {
    let mut cur = Cursor::new(html);
    let raw_title = cur.extr("<title>", "</title>");
    let token = cur.extr("data-token=\"", "\"").to_string();
    let score_raw = cur.extr("<div id=\"albumGreenBar\" style=\"width:", "\"");
    let views_raw = cur.extr("<div id=\"viewsPhotAlbumCounter\">", "<");
    let tags_raw = cur.extr("<div id=\"photoTagsBox\"", "<script");
    let first = cur.extr("<a href=\"/photo/", "\"").to_string();

    let (title_part, user_part) = raw_title.rsplit_once(" - ").unwrap_or((raw_title, ""));
    let user_chars: Vec<char> = user_part.chars().collect();
    let user_trimmed = if user_chars.len() > 14 {
        user_chars[..user_chars.len() - 14].iter().collect::<String>()
    } else {
        String::new()
    };

    let score = score_raw
        .split('%')
        .next()
        .unwrap_or("")
        .trim()
        .parse::<i64>()
        .map_or_else(|_| "0".to_string(), |n| n.to_string());
    let views = views_raw
        .split_whitespace()
        .next()
        .unwrap_or("")
        .replace(',', "")
        .parse::<i64>()
        .map_or_else(|_| "0".to_string(), |n| n.to_string());
    let tags_inner = tags_raw.split_once('>').map_or(tags_raw, |(_, r)| r);
    let tags = split_html(tags_inner)
        .into_iter()
        .skip(2)
        .collect::<Vec<_>>()
        .join(", ");

    GalleryMeta {
        user: unescape_html(user_trimmed.trim()),
        title: unescape_html(title_part.trim()),
        token,
        score,
        views,
        tags,
        first,
    }
}

fn build_album_json_url(gallery_id: &str, token: &str) -> String {
    let mut ser = Serializer::new(String::new());
    ser.append_pair("token", token);
    format!("{ROOT}/api/v1/album/{gallery_id}/show_album_json?{}", ser.finish())
}

fn parse_album_json(gallery_id: &str, meta: &GalleryMeta, data: &Value) -> Result<Vec<MediaItem>> {
    let Some(photos) = data.get("photos").and_then(Value::as_object) else {
        return Err(anyhow!("pornhub album {gallery_id}: authorization required or missing photos"));
    };
    if photos.is_empty() {
        return Err(anyhow!("pornhub album {gallery_id}: empty album"));
    }

    let mut ordered: Vec<&Value> = Vec::with_capacity(photos.len());
    let mut key = meta.first.clone();
    let end = &meta.first;
    let mut visited = HashSet::new();
    let mut fallback = false;

    loop {
        if !visited.insert(key.clone()) {
            fallback = true;
            break;
        }
        let Some(img) = photos.get(&key) else {
            fallback = true;
            break;
        };
        ordered.push(img);
        let Some(next_key) = img.get("next").and_then(json_scalar) else {
            fallback = true;
            break;
        };
        if &next_key == end {
            break;
        }
        key = next_key;
    }

    if fallback {
        eprintln!("warning: pornhub {gallery_id}: unable to ensure correct file order");
        ordered = photos.values().collect();
    }

    let count = ordered.len();
    let page_url = format!("{ROOT}/album/{gallery_id}");
    let folder = format!("{gallery_id} {}", meta.title.replace('/', "_"))
        .trim()
        .to_string();
    let mut items = Vec::with_capacity(count);
    for (idx, img) in ordered.into_iter().enumerate() {
        let num = idx + 1;
        let media_url = img
            .get("img_large")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if media_url.is_empty() {
            continue;
        }
        let img_id = img
            .get("id")
            .and_then(json_scalar)
            .unwrap_or_else(|| num.to_string());
        let caption = unescape_html(img.get("caption").and_then(Value::as_str).unwrap_or(""));
        let views = img
            .get("times_viewed")
            .and_then(json_scalar)
            .unwrap_or_else(|| "0".into());
        let score = img
            .get("vote_percent")
            .and_then(json_scalar)
            .unwrap_or_else(|| "0".into());
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "pornhub".into());
        fields.insert("user".into(), meta.user.clone());
        fields.insert("gallery_id".into(), gallery_id.to_string());
        fields.insert("gallery_title".into(), meta.title.clone());
        fields.insert("gallery_score".into(), meta.score.clone());
        fields.insert("gallery_views".into(), meta.views.clone());
        fields.insert("tags".into(), meta.tags.clone());
        let gallery_tags: Vec<String> = meta
            .tags
            .split(", ")
            .filter(|tag| !tag.is_empty())
            .map(str::to_string)
            .collect();
        fields.insert(
            "gallery".into(),
            serde_json::json!({
                "id": gallery_id,
                "title": &meta.title,
                "score": &meta.score,
                "views": &meta.views,
                "tags": gallery_tags,
            })
            .to_string(),
        );
        fields.insert("folder".into(), folder.clone());
        fields.insert("id".into(), img_id.clone());
        fields.insert("caption".into(), caption);
        fields.insert("views".into(), views);
        fields.insert("score".into(), score);
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("{num:03}_{img_id}"));
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.clone()),
        });
    }
    Ok(items)
}

fn parse_gif_html(gif_id: &str, html: &str) -> Result<MediaItem> {
    let page_url = format!("{ROOT}/gif/{gif_id}");
    let mut cur = Cursor::new(html);
    let tags = cur
        .extr("data-context-tag='", "'")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let title = unescape_html(cur.extr("\"name\": \"", "\"").trim());
    let media_url = cur.extr("\"contentUrl\": \"", "\"").to_string();
    let date = cur.extr("\"uploadDate\": \"", "\"").to_string();
    let viewkey = cur
        .extr("From this video: <a href=\"/view_video.php?viewkey=", "\"")
        .to_string();
    let timestamp = cur
        .extr("lass=\"directLink tstamp\" rel=\"nofollow\">", "<")
        .trim()
        .to_string();
    let user = split_html(cur.extr("Created by:", "</div>")).join(" ");

    if media_url.is_empty() {
        return Err(anyhow!("pornhub gif {gif_id}: missing contentUrl"));
    }
    let ext = extension_from_url(&media_url).unwrap_or_else(|| "gif".to_string());
    let safe_title = title.replace('/', "_");
    let filename = if safe_title.is_empty() {
        gif_id.to_string()
    } else {
        format!("{gif_id} {safe_title}")
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "pornhub".into());
    fields.insert("id".into(), gif_id.to_string());
    fields.insert("tags".into(), tags);
    fields.insert("title".into(), title);
    fields.insert("url".into(), media_url.clone());
    fields.insert("date".into(), date);
    fields.insert("viewkey".into(), viewkey);
    fields.insert("timestamp".into(), timestamp);
    fields.insert("user".into(), user);
    fields.insert("folder".into(), "gifs".into());
    fields.insert("filename".into(), filename);
    fields.insert("extension".into(), ext);
    fields.insert("_directory_format".into(), "{category}/{user}/gifs".into());
    fields.insert("_filename_format".into(), "{id} {title}.{extension}".into());

    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(page_url),
    })
}

fn configured_includes(ctx: &Ctx<'_>) -> Vec<String> {
    match ctx.config.extractor_value("pornhub", "include") {
        Some(Value::String(s)) => {
            if s.eq_ignore_ascii_case("all") {
                vec!["photos".into(), "gifs".into()]
            } else {
                s.replace(' ', "")
                    .split(',')
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .collect()
            }
        }
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::Bool(false)) | Some(Value::Null) => Vec::new(),
        _ => vec!["photos".into()],
    }
}

async fn paginate_user_ajax(
    ctx: &Ctx<'_>,
    user: &str,
    path: &str,
    id_marker: &str,
    url_prefix: &str,
) -> Result<Vec<String>> {
    let norm_path = if path.contains('/') {
        path.to_string()
    } else {
        format!("{path}/public")
    };
    let mut base_url = format!("{ROOT}/{user}/{norm_path}/ajax");
    let mut seen_bases = HashSet::new();
    seen_bases.insert(base_url.clone());
    let mut seen_ids = HashSet::new();
    let mut queue = Vec::new();
    let mut page = 1usize;
    let mut redirects = 0usize;

    for _ in 0..500 {
        let referer = base_url.strip_suffix("/ajax").unwrap_or(&base_url).to_string();
        let req_url = format!("{base_url}?page={page}");
        let (status, location, body) = ctx
            .client
            .post_no_redirect(
                &req_url,
                &[
                    ("Referer", referer.as_str()),
                    ("X-Requested-With", "XMLHttpRequest"),
                ],
            )
            .await?;

        if (300..400).contains(&status) {
            redirects += 1;
            if redirects > 10 {
                bail!("pornhub: too many redirects while paginating {user}");
            }
            let Some(loc) = location.filter(|l| !l.is_empty()) else {
                bail!("pornhub: redirect status {status} without Location header");
            };
            let loc_base = if loc.starts_with("http://") || loc.starts_with("https://") {
                loc.trim_end_matches('/').to_string()
            } else {
                let trimmed = loc.trim_matches('/');
                if trimmed.is_empty() {
                    ROOT.to_string()
                } else {
                    format!("{ROOT}/{trimmed}")
                }
            };
            let next_base = format!("{loc_base}/{norm_path}/ajax");
            if !seen_bases.insert(next_base.clone()) {
                break;
            }
            base_url = next_base;
            continue;
        }

        if status >= 400 {
            bail!("POST {req_url} failed with {status}");
        }

        let ids = extract_all_between(&body, id_marker, "\"");
        if ids.is_empty() {
            break;
        }
        let mut any_new = false;
        for gid in ids {
            if !gid.is_empty() && seen_ids.insert(gid.to_string()) {
                queue.push(format!("{ROOT}{url_prefix}{gid}"));
                any_new = true;
            }
        }
        if !any_new {
            break;
        }
        page += 1;
    }

    Ok(queue)
}

#[async_trait]
impl Extractor for PornhubExtractor {
    fn name(&self) -> &'static str {
        "Pornhub"
    }

    fn category(&self) -> &'static str {
        "pornhub"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{user}/{gallery[id]} {gallery[title]}"
    }

    fn filename_format(&self) -> &'static str {
        "{num:>03}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported pornhub URL: {url}"))?;
        ctx.client
            .set_cookie(ROOT, "accessAgeDisclaimerPH=1; Domain=.pornhub.com; Path=/");

        match mode {
            Mode::Gallery { id } => {
                let page_url = format!("{ROOT}/album/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let meta = parse_gallery_meta(&html);
                let api_url = build_album_json_url(&id, &meta.token);
                let data = ctx.client.get_json(&api_url, &[]).await?;
                let items = parse_album_json(&id, &meta, &data)?;
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Gif { id } => {
                let page_url = format!("{ROOT}/gif/{id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let item = parse_gif_html(&id, &html)?;
                Ok(Extraction {
                    items: vec![item],
                    queue: Vec::new(),
                })
            }
            Mode::User { user } => {
                let mut queue = Vec::new();
                for sub in configured_includes(ctx) {
                    match sub.as_str() {
                        "photos" | "gifs" => queue.push(format!("{ROOT}/{user}/{sub}")),
                        other => eprintln!("warning: pornhub: invalid include '{other}'"),
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Photos { user, path } => {
                let queue =
                    paginate_user_ajax(ctx, &user, &path, "id=\"albumphoto", "/album/").await?;
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Gifs { user, path } => {
                let queue = paginate_user_ajax(ctx, &user, &path, "id=\"gif", "/gif/").await?;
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
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornhub.com/album/12345").unwrap()),
            Some(Mode::Gallery { id }) if id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://de.pornhub.com/gif/67890").unwrap()),
            Some(Mode::Gif { id }) if id == "67890"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornhub.com/model/USER").unwrap()),
            Some(Mode::User { user }) if user == "model/USER"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornhub.com/pornstar/USER/photos/favorites").unwrap()),
            Some(Mode::Photos { user, path }) if user == "pornstar/USER" && path == "photos/favorites"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.pornhub.com/users/USER/gifs").unwrap()),
            Some(Mode::Gifs { user, path }) if user == "users/USER" && path == "gifs"
        ));
    }

    #[test]
    fn parses_gallery_and_gif_html() {
        let html = r#"
            <title>Cool Album - Alice | Pornhub.com</title>
            <div data-token="tok123"></div>
            <div id="albumGreenBar" style="width:92%"></div>
            <div id="viewsPhotAlbumCounter">1,234 Views</div>
            <div id="photoTagsBox"><span>Tags</span><span>Suggest</span><a>solo</a><a>art</a><script>
            <a href="/photo/10"></a>
        "#;
        let meta = parse_gallery_meta(html);
        assert_eq!(meta.title, "Cool Album");
        assert_eq!(meta.user, "Alice");
        assert_eq!(meta.token, "tok123");
        assert_eq!(meta.score, "92");
        assert_eq!(meta.views, "1234");
        assert_eq!(meta.tags, "solo, art");
        assert_eq!(meta.first, "10");

        let json = json!({
            "photos": {
                "10": {
                    "id": 10,
                    "img_large": "https://ei.phncdn.com/10.jpg",
                    "caption": "First",
                    "times_viewed": 50,
                    "vote_percent": 90,
                    "next": 20
                },
                "20": {
                    "id": 20,
                    "img_large": "https://ei.phncdn.com/20.png",
                    "caption": "Second",
                    "times_viewed": 30,
                    "vote_percent": 80,
                    "next": 10
                }
            }
        });
        let items = parse_album_json("12345", &meta, &json).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].fields["id"], "10");
        assert_eq!(items[1].fields["id"], "20");
        assert_eq!(items[1].fields["extension"], "png");

        let gif_html = r#"
            <div data-context-tag='tag1,tag2'></div>
            <script type="application/ld+json">{"name": "Demo &amp; Gif", "contentUrl": "https://el.phncdn.com/1.webm", "uploadDate": "2024-01-01T00:00:00Z"}</script>
            From this video: <a href="/view_video.php?viewkey=ph123">v</a>
            <span class="directLink tstamp" rel="nofollow">0:15</span>
            <div>Created by:<a href="/model/alice">Alice</a></div>
        "#;
        let gif = parse_gif_html("67890", gif_html).unwrap();
        assert_eq!(gif.url, "https://el.phncdn.com/1.webm");
        assert_eq!(gif.fields["title"], "Demo & Gif");
        assert_eq!(gif.fields["user"], "Alice");
        assert_eq!(gif.fields["viewkey"], "ph123");
        assert_eq!(gif.fields["folder"], "gifs");
    }
}
