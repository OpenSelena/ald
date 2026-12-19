use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{join_url, Ctx, Extractor, Extraction, MediaItem};

#[derive(Clone, Copy)]
struct Instance {
    category: &'static str,
    root: &'static str,
    host: &'static str,
    prefix: &'static str,
}

const INSTANCES: &[Instance] = &[
    Instance { category: "simpcity", root: "https://simpcity.cr", host: "simpcity.cr", prefix: "" },
    Instance { category: "simpcity", root: "https://simpcity.su", host: "simpcity.su", prefix: "" },
    Instance { category: "nudostarforum", root: "https://nudostar.com/forum", host: "nudostar.com", prefix: "/forum" },
    Instance { category: "atfforum", root: "https://allthefallen.moe/forum", host: "allthefallen.moe", prefix: "/forum" },
    Instance { category: "celebforum", root: "https://celebforum.to", host: "celebforum.to", prefix: "" },
    Instance { category: "titsintops", root: "https://titsintops.com/phpBB2", host: "titsintops.com", prefix: "/phpBB2" },
    Instance { category: "titsintops", root: "https://titsintops.com/phpBB2", host: "www.titsintops.com", prefix: "/phpBB2" },
    Instance { category: "socialmediagirlsforum", root: "https://forums.socialmediagirls.com", host: "forums.socialmediagirls.com", prefix: "" },
    Instance { category: "blacktowhite", root: "https://www.blacktowhite.net", host: "blacktowhite.net", prefix: "" },
    Instance { category: "blacktowhite", root: "https://www.blacktowhite.net", host: "www.blacktowhite.net", prefix: "" },
];

const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "avif", "bmp", "mp4", "webm", "mov",
];

enum Mode {
    Thread { path: String, slug: String },
    Forum { path: String },
    Single { path: String, slug: String },
    MediaItem { path: String, slug: String },
    MediaCollection { path: String, slug: String },
    Scrape { path: String, slug: String },
}

pub struct XenforoExtractor;

fn resolve(url: &Url) -> Option<Instance> {
    let host = url
        .host_str()?
        .trim_start_matches("www.")
        .to_ascii_lowercase();
    let inst = INSTANCES
        .iter()
        .find(|i| i.host.trim_start_matches("www.") == host)
        .copied()?;
    if !inst.prefix.is_empty() {
        let path = url.path();
        if path != inst.prefix && !path.starts_with(&format!("{}/", inst.prefix)) {
            return None;
        }
    }
    Some(inst)
}

fn segments_after(url: &Url, inst: &Instance) -> Vec<String> {
    let path = url.path();
    let relative = path.strip_prefix(inst.prefix).unwrap_or(path);
    relative
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
        .collect()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let inst = resolve(url)?;
    let mut segments = segments_after(url, &inst);
    if segments.as_slice() == ["index.php"] || segments.is_empty() {
        if let Some(query) = url.query().filter(|q| !q.is_empty() && !q.contains('=')) {
            let route: Vec<String> = query
                .trim_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
                .collect();
            if !route.is_empty() {
                segments = route;
            }
        }
    }
    let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
    match refs.as_slice() {
        ["threads", slug, ..] => Some(Mode::Thread {
            path: format!("{}/threads/{slug}", inst.root),
            slug: slug.to_string(),
        }),
        ["forums", slug, ..] => Some(Mode::Forum {
            path: format!("{}/forums/{slug}", inst.root),
        }),
        ["posts", id] => Some(Mode::Single {
            path: format!("{}/posts/{id}", inst.root),
            slug: id.to_string(),
        }),
        ["media", "users", user, ..] => Some(Mode::MediaCollection {
            path: format!("{}/media/users/{user}", inst.root),
            slug: (*user).to_string(),
        }),
        ["media", "albums", album, ..] => Some(Mode::MediaCollection {
            path: format!("{}/media/albums/{album}", inst.root),
            slug: (*album).to_string(),
        }),
        ["media", "categories", cat, ..] => Some(Mode::MediaCollection {
            path: format!("{}/media/categories/{cat}", inst.root),
            slug: (*cat).to_string(),
        }),
        ["media", item] if item.contains('.') => Some(Mode::MediaItem {
            path: format!("{}/media/{item}", inst.root),
            slug: (*item).to_string(),
        }),
        ["media", ..] | ["members", ..] => Some(Mode::Scrape {
            path: format!("{}{}", inst.root, url.path().strip_prefix(inst.prefix).unwrap_or(url.path())),
            slug: segments.iter().last().cloned().unwrap_or_default(),
        }),
        ["threads", ..] => None,
        _ => None,
    }
}

fn attr_value_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new("(?:src|data-src|href)\\s*=\\s*\"([^\"]+)\"").unwrap())
}

fn host_root(inst: &Instance) -> String {
    let parsed = Url::parse(inst.root);
    match parsed {
        Ok(url) => format!(
            "{}://{}",
            url.scheme(),
            url.host_str().unwrap_or(inst.host)
        ),
        Err(_) => format!("https://{}", inst.host),
    }
}

fn is_media_candidate(value: &str) -> bool {
    if value.starts_with("data:") || value.starts_with("javascript:") {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if lower.contains("smilie") || lower.contains("emoticon") || lower.contains("/emoji") {
        return false;
    }
    let clean = lower.split(['?', '#']).next().unwrap_or(&lower);
    if let Some((_, ext)) = clean.rsplit_once('.') {
        if IMAGE_EXTS.contains(&ext) {
            return true;
        }
    }
    clean.contains("/attachments/")
}

fn extract_images(html: &str, inst: &Instance) -> Vec<String> {
    let base = host_root(inst);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for cap in attr_value_re().captures_iter(html) {
        let raw = &cap[1];
        if is_media_candidate(raw) {
            let absolute = join_url(&base, raw);
            if seen.insert(absolute.clone()) {
                out.push(absolute);
            }
        }
    }
    out
}

fn extract_thread_links(html: &str, inst: &Instance) -> Vec<String> {
    let base = host_root(inst);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for cap in attr_value_re().captures_iter(html) {
        let raw = &cap[1];
        let clean = raw.split(['?', '#']).next().unwrap_or(raw);
        if clean.contains("/threads/") || clean.starts_with("threads/") {
            let absolute = if clean.starts_with("threads/") {
                format!("{}/{}", inst.root.trim_end_matches('/'), clean)
            } else {
                join_url(&base, clean)
            };
            if seen.insert(absolute.clone()) {
                out.push(absolute);
            }
        }
    }
    out
}

fn fields_for(inst: &Instance, slug: &str, url: &str, index: usize) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let last_segment = url.rsplit('/').next().unwrap_or("");
    let (stem, ext) = last_segment
        .split(['?', '#'])
        .next()
        .unwrap_or(last_segment)
        .rsplit_once('.')
        .map(|(s, e)| (s.to_string(), e.to_ascii_lowercase()))
        .unwrap_or_else(|| (last_segment.to_string(), "bin".into()));
    let id = slug
        .rsplit_once('.')
        .and_then(|(_, tail)| {
            if tail.chars().all(|c| c.is_ascii_digit()) && !tail.is_empty() {
                Some(tail.to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| slug.to_string());
    let (thread_title, thread_id) = slug
        .rsplit_once('.')
        .filter(|(_, tail)| !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()))
        .map(|(title, tail)| (title.replace('-', " "), tail.to_string()))
        .unwrap_or_else(|| (slug.replace('-', " "), id.clone()));
    let post_id = thread_id.clone();
    fields.insert("category".into(), inst.category.to_string());
    fields.insert("id".into(), id);
    fields.insert("slug".into(), slug.to_string());
    fields.insert("filename".into(), stem);
    fields.insert("extension".into(), ext);
    fields.insert("num".into(), index.to_string());
    fields.insert("type".into(), "inline".into());
    fields.insert("post_id".into(), post_id.clone());
    fields.insert(
        "post".into(),
        serde_json::json!({"id": post_id}).to_string(),
    );
    fields.insert(
        "thread".into(),
        serde_json::json!({
            "id": thread_id,
            "title": thread_title,
            "section": "",
        })
        .to_string(),
    );
    fields
}

async fn scrape_pages(
    ctx: &Ctx<'_>,
    inst: &Instance,
    base_path: &str,
    slug: &str,
    paginate: bool,
) -> Result<Vec<MediaItem>> {
    let mut items = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut page = 1usize;
    loop {
        let page_url = if paginate && page > 1 {
            format!("{base_path}/page-{page}")
        } else if paginate {
            format!("{base_path}/")
        } else {
            base_path.to_string()
        };
        let html = match ctx.client.get_text(&page_url, &[]).await {
            Ok(html) => html,
            Err(_) => break,
        };
        let images = extract_images(&html, inst);
        let mut fresh = 0usize;
        for image in images {
            if seen_urls.insert(image.clone()) {
                fresh += 1;
                items.push(MediaItem {
                    url: image.clone(),
                    fields: fields_for(inst, slug, &image, items.len() + 1),
                    referer: Some(page_url.clone()),
                });
            }
        }
        if !paginate || fresh == 0 || page > 1000 {
            break;
        }
        page += 1;
    }
    Ok(items)
}

#[async_trait]
impl Extractor for XenforoExtractor {
    fn name(&self) -> &'static str {
        "XenForo forums"
    }

    fn category(&self) -> &'static str {
        "xenforo"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let inst = resolve(&url).ok_or_else(|| anyhow::anyhow!("unsupported xenforo host"))?;
        let mode = parse_mode(&url).ok_or_else(|| anyhow::anyhow!("unsupported xenforo URL"))?;
        match mode {
            Mode::Thread { path, slug } => {
                let items = scrape_pages(ctx, &inst, &path, &slug, true).await?;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Single { path, slug } => {
                let items = scrape_pages(ctx, &inst, &path, &slug, false).await?;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::MediaItem { path, slug } => {
                let full_url = format!("{}/full", path.trim_end_matches('/'));
                let mut fields = fields_for(&inst, &slug, &full_url, 1);
                if let Some((name, _)) = slug.rsplit_once('.') {
                    if let Some((fname, fext)) = name.rsplit_once('-') {
                        fields.insert("filename".into(), fname.to_string());
                        fields.insert("extension".into(), fext.to_string());
                    }
                }
                Ok(Extraction {
                    items: vec![MediaItem {
                        url: full_url,
                        fields,
                        referer: Some(format!("{}/", path.trim_end_matches('/'))),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::MediaCollection { path, slug } => {
                let mut queue = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                let mut page = 1usize;
                let base = host_root(&inst);
                loop {
                    let page_url = if page > 1 {
                        format!("{path}/page-{page}")
                    } else {
                        format!("{path}/")
                    };
                    let html = match ctx.client.get_text(&page_url, &[]).await {
                        Ok(h) => h,
                        Err(_) => break,
                    };
                    let mut fresh = 0usize;
                    for cap in attr_value_re().captures_iter(&html) {
                        let raw = cap[1].split(['?', '#']).next().unwrap_or(&cap[1]);
                        if raw.contains("/media/")
                            && !raw.contains("/media/albums/")
                            && !raw.contains("/media/categories/")
                            && !raw.contains("/media/users/")
                        {
                            let abs = join_url(&base, raw);
                            if seen.insert(abs.clone()) {
                                queue.push(abs);
                                fresh += 1;
                            }
                        }
                    }
                    if fresh == 0 || page > 500 {
                        break;
                    }
                    page += 1;
                }
                if queue.is_empty() {
                    let items = scrape_pages(ctx, &inst, &path, &slug, true).await?;
                    return Ok(Extraction { items, queue: Vec::new() });
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
            Mode::Scrape { path, slug } => {
                let items = scrape_pages(ctx, &inst, &path, &slug, true).await?;
                Ok(Extraction { items, queue: Vec::new() })
            }
            Mode::Forum { path } => {
                let mut queue = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                let mut page = 1usize;
                loop {
                    let page_url = if page > 1 {
                        format!("{path}/page-{page}")
                    } else {
                        format!("{path}/")
                    };
                    let html = match ctx.client.get_text(&page_url, &[]).await {
                        Ok(html) => html,
                        Err(_) => break,
                    };
                    let links = extract_thread_links(&html, &inst);
                    let mut fresh = 0usize;
                    for link in links {
                        if seen.insert(link.clone()) {
                            // strip any page-N suffix: keep canonical thread URL
                            let canonical = strip_thread_page(&link);
                            if seen.insert(format!("canon:{canonical}")) {
                                fresh += 1;
                                queue.push(canonical);
                            }
                        }
                    }
                    if fresh == 0 || page > 1000 {
                        break;
                    }
                    page += 1;
                }
                Ok(Extraction { items: Vec::new(), queue })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{thread[section]}/{thread[title]} ({thread[id]})"
    }

    fn filename_format(&self) -> &'static str {
        "{post[id]}_{num:>02}{id:?_//}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post[id]}/{type[0]}{id}_{filename}"
    }
}

fn strip_thread_page(url: &str) -> String {
    if let Some(pos) = url.find("/page-") {
        let after = &url[pos + 6..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return format!("{}/", &url[..pos]);
        }
    }
    url.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_forum_thread_and_media_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://simpcity.cr/threads/example-title.12345/").unwrap()),
            Some(Mode::Thread { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://simpcity.su/forums/main-forum.12/").unwrap()),
            Some(Mode::Forum { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://nudostar.com/forum/threads/topic.99/").unwrap()),
            Some(Mode::Thread { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://titsintops.com/phpBB2/threads/topic.99/").unwrap()),
            Some(Mode::Thread { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://simpcity.cr/media/albums/demo.42/").unwrap()),
            Some(Mode::MediaCollection { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://simpcity.cr/media/pic-jpg.123/").unwrap()),
            Some(Mode::MediaItem { .. })
        ));
        assert!(parse_mode(&Url::parse("https://example.org/threads/x.1").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://nudostar.com/other/threads/x.1").unwrap()).is_none());
    }

    #[test]
    fn extracts_images_and_skips_smileys() {
        let inst = INSTANCES[0];
        let html = r#"<img src="/attachments/pic-thumb.jpg" data-src="https://cdn.example/full.jpg">
        <img src="https://cdn.example/smilies/wink.png">
        <a href="/attachments/file-123.pdf">x</a>
        <img data-src="data:image/png;base64,abc">"#;
        let images = extract_images(html, &inst);
        assert!(images.contains(&"https://cdn.example/full.jpg".to_string()));
        assert!(!images.iter().any(|u| u.contains("smilies")));
        assert!(!images.iter().any(|u| u.starts_with("data:")));
    }

    #[test]
    fn canonicalizes_thread_page_urls() {
        assert_eq!(
            strip_thread_page("https://simpcity.cr/threads/t.1/page-3"),
            "https://simpcity.cr/threads/t.1/"
        );
        assert_eq!(
            strip_thread_page("https://simpcity.cr/threads/t.1/"),
            "https://simpcity.cr/threads/t.1/"
        );
    }
}
