use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, range_cap, unescape_html, Ctx, Extraction, Extractor,
    MediaItem,
};

const SITE_HOST: &str = "https://www.bellazon.com";
const ROOT: &str = "https://www.bellazon.com/main";

#[derive(Debug, Clone)]
enum Mode {
    Post { path: String, post_id: String },
    Thread { base: String, page: Option<u32> },
    Forum { base: String, page: Option<u32> },
}

pub struct BellazonExtractor;

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(s: &'a str) -> Self {
        Self { rest: s }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let start = if begin.is_empty() {
            0
        } else if let Some(pos) = self.rest.find(begin) {
            pos + begin.len()
        } else {
            return "";
        };
        let after = &self.rest[start..];
        if end.is_empty() {
            self.rest = after;
            return "";
        }
        if let Some(stop) = after.find(end) {
            self.rest = &after[stop + end.len()..];
            &after[..stop]
        } else {
            ""
        }
    }
}

fn extract_iter<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    while let Some(pos) = text.find(begin) {
        let after = &text[pos + begin.len()..];
        let Some(stop) = after.find(end) else {
            break;
        };
        out.push(&after[..stop]);
        text = &after[stop + end.len()..];
    }
    out
}

fn post_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(/topic/\d+-[^/?#]+(?:/page/\d+)?)/?$").unwrap())
}

fn comment_frag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:findC|c)omment-(\d+)$").unwrap())
}

fn thread_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(/topic/\d+-[^/?#]+)(?:/page/(\d+))?/?$").unwrap())
}

fn forum_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(/forum/\d+-[^/?#]+)(?:/page/(\d+))?/?$").unwrap())
}

fn media_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?s)<((?:video [^>]*?<source [^>]*?src="([^"]+).*?</(?:video|a)>|a [^>]*?href="([^"]+).*?</a>)|img [^>]*?src="([^"]+)"[^>]*>)"#,
        )
        .unwrap()
    })
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "bellazon.com" && host != "www.bellazon.com" {
        return None;
    }
    let subpath = url.path().strip_prefix("/main")?;
    if let Some(frag) = url.fragment() {
        if let (Some(pc), Some(fc)) = (
            post_path_re().captures(subpath),
            comment_frag_re().captures(frag),
        ) {
            return Some(Mode::Post {
                path: pc[1].to_string(),
                post_id: fc[1].to_string(),
            });
        }
    }
    if let Some(tc) = thread_path_re().captures(subpath) {
        return Some(Mode::Thread {
            base: tc[1].to_string(),
            page: tc.get(2).and_then(|m| m.as_str().parse().ok()),
        });
    }
    if let Some(fc) = forum_path_re().captures(subpath) {
        return Some(Mode::Forum {
            base: fc[1].to_string(),
            page: fc.get(2).and_then(|m| m.as_str().parse().ok()),
        });
    }
    None
}

fn split_html_text(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut inside = false;
    for ch in input.chars() {
        match ch {
            '<' => {
                let trimmed = unescape_html(cur.trim());
                if !trimmed.is_empty() {
                    out.push(trimmed);
                }
                cur.clear();
                inside = true;
            }
            '>' => {
                inside = false;
            }
            _ if !inside => cur.push(ch),
            _ => {}
        }
    }
    let trimmed = unescape_html(cur.trim());
    if !trimmed.is_empty() {
        out.push(trimmed);
    }
    out
}

#[derive(Debug, Clone)]
struct ThreadMeta {
    id: String,
    slug: String,
    url: String,
    title: String,
    path: Vec<String>,
    section: String,
    views: String,
    posts: String,
    date: String,
    date_updated: String,
    description: String,
    author: String,
    author_url: String,
    author_id: String,
    author_slug: String,
}

#[derive(Debug, Clone)]
struct PostData {
    id: String,
    author_url: String,
    author_id: String,
    author_slug: String,
    date: String,
    content: String,
}

fn value_str(value: Option<&Value>) -> String {
    value
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_default()
}

fn parse_id_slug(url_str: &str) -> (String, String) {
    let seg = url_str
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("");
    let (id, raw_slug) = seg.split_once('-').unwrap_or((seg, ""));
    let slug = percent_decode_str(raw_slug).decode_utf8_lossy().into_owned();
    (id.to_string(), slug)
}

fn parse_thread_meta(html: &str) -> ThreadMeta {
    let raw_jsonld = {
        let double = between(html, r#"<script type="application/ld+json">"#, "</script>");
        if !double.is_empty() {
            double
        } else {
            between(html, "<script type='application/ld+json'>", "</script>")
        }
    };
    let parsed: Value = serde_json::from_str(raw_jsonld.trim()).unwrap_or(Value::Null);
    let schema = match &parsed {
        Value::Array(arr) => arr.first().unwrap_or(&Value::Null),
        other => other,
    };

    let url_t = schema
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let title = unescape_html(
        schema
            .get("headline")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let author_obj = schema.get("author");
    let author = author_obj
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let author_url = author_obj
        .and_then(|a| a.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let stats = schema.get("interactionStatistic").and_then(Value::as_array);
    let views = value_str(stats.and_then(|s| s.first()).and_then(|v| v.get("userInteractionCount")));
    let posts = value_str(stats.and_then(|s| s.get(1)).and_then(|v| v.get("userInteractionCount")));
    let date = schema
        .get("datePublished")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date_updated = schema
        .get("dateModified")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let description = unescape_html(
        schema
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim(),
    );

    let breadcrumb_raw = between(html, r#"<nav class="ipsBreadcrumb"#, "</nav>");
    let breadcrumb = breadcrumb_raw
        .split_once('>')
        .map_or(breadcrumb_raw, |(_, r)| r);
    let path_parts = split_html_text(breadcrumb);
    let thread_path = if path_parts.len() > 3 {
        path_parts[2..path_parts.len() - 1].to_vec()
    } else {
        Vec::new()
    };
    let section = if !thread_path.is_empty() {
        if thread_path.len() >= 2 {
            thread_path[thread_path.len() - 2].clone()
        } else {
            thread_path.first().cloned().unwrap_or_default()
        }
    } else {
        String::new()
    };

    let (id, slug) = parse_id_slug(&url_t);
    let (author_id, author_slug) = if author_url.is_empty() {
        (String::new(), String::new())
    } else {
        parse_id_slug(&author_url)
    };

    ThreadMeta {
        id,
        slug,
        url: url_t,
        title,
        path: thread_path,
        section,
        views,
        posts,
        date,
        date_updated,
        description,
        author,
        author_url,
        author_id,
        author_slug,
    }
}

fn parse_post_html(html: &str) -> PostData {
    let mut cur = Cursor::new(html);
    let id = cur.extr(r#"id="elComment_"#, "\"").to_string();
    let author_url = cur.extr(" href='", "'").to_string();
    let date = cur.extr("datetime='", "'").to_string();
    let raw_content = cur.extr("<!-- Post content -->", "<menu data-ips-hook=");

    let after_gt = raw_content
        .split_once('>')
        .map_or(raw_content, |(_, r)| r);
    let sig_pos = after_gt.rfind(r#"<div data-role="memberSignature""#);
    let search_slice = match sig_pos {
        Some(pos) => &after_gt[..pos + 1],
        None => after_gt,
    };
    let end = search_slice
        .rfind("\n\t\t</div>")
        .map(|p| p + 1)
        .or(sig_pos)
        .unwrap_or(after_gt.len());
    let content = after_gt[..end.min(after_gt.len())].trim().to_string();

    let (author_id, author_slug) = if author_url.is_empty() {
        (String::new(), String::new())
    } else {
        parse_id_slug(&author_url)
    };

    PostData {
        id,
        author_url,
        author_id,
        author_slug,
        date,
        content,
    }
}

fn remove_quotes(input: &str) -> String {
    let mut content = input.to_string();
    while let Some(beg) = content.find("<blockquote") {
        let Some(rel_end) = content[beg..].find("</blockquote") else {
            break;
        };
        let mut end = beg + rel_end;
        let mut search_from = beg + 11;
        loop {
            let inner_count = if search_from <= end {
                content[search_from..end].matches("<blockquote").count()
            } else {
                0
            };
            if inner_count == 0 {
                break;
            }
            let mut next_end = end;
            let mut ok = true;
            for _ in 0..inner_count {
                let skip = (next_end + 12).min(content.len());
                if let Some(rel) = content[skip..].find("</blockquote") {
                    next_end = skip + rel;
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                return content;
            }
            search_from = end + 13;
            end = next_end;
        }
        let after = end + "</blockquote".len();
        let close_gt = content[after..]
            .find('>')
            .map(|p| after + p + 1)
            .unwrap_or(after);
        content = format!("{}{}", &content[..beg], &content[close_gt..]);
    }
    content
}

fn is_excluded_native(url: &str) -> bool {
    url.contains("/main/style_emoticons/")
        || url.contains("/uploads/emoticons/")
        || url.contains("/public/style_")
        || url.contains("/profile/")
        || url.contains("/topic/")
}

fn extract_post_media(
    thread: &ThreadMeta,
    post: &PostData,
    quotes: bool,
    items: &mut Vec<MediaItem>,
    queue: &mut Vec<String>,
) {
    let body = if quotes {
        post.content.clone()
    } else {
        remove_quotes(&post.content)
    };

    let mut matches = Vec::new();
    for cap in media_re().captures_iter(&body) {
        let info = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let url_vid = cap.get(2).map(|m| m.as_str()).unwrap_or("");
        let url_a = cap.get(3).map(|m| m.as_str()).unwrap_or("");
        let url_img = cap.get(4).map(|m| m.as_str()).unwrap_or("");
        matches.push((info, url_vid, url_a, url_img));
    }
    let total = matches.len();
    let mut num = 0usize;

    for (info, url_vid, url_a, url_img) in matches {
        let mut raw_url = if !url_img.is_empty() {
            let full = between(info, r#"data-full-image=""#, "\"");
            unescape_html(if !full.is_empty() { full } else { url_img })
        } else if !url_vid.is_empty() {
            unescape_html(url_vid)
        } else {
            unescape_html(url_a)
        };

        if raw_url.is_empty() {
            continue;
        }

        let is_native = raw_url.starts_with("https://www.bellazon.com/main/")
            || raw_url.starts_with("//www.bellazon.com/main/");
        if is_native {
            if is_excluded_native(&raw_url) {
                continue;
            }
            num += 1;

            if raw_url.starts_with("//") {
                raw_url = format!("https:{raw_url}");
            }

            let alt = between(info, r#" alt=""#, "\"");
            let mut file_id = between(info, r#"data-fileid=""#, "\"").to_string();
            let data_ext = between(info, r#"data-fileext=""#, "\"");

            let (mut stem, mut ext) =
                if alt.is_empty() || (alt.starts_with("post-") && alt.contains("_thumb.")) {
                    let seg = raw_url
                        .split(['?', '#'])
                        .next()
                        .unwrap_or(&raw_url)
                        .rsplit('/')
                        .next()
                        .unwrap_or("");
                    let s = seg.rsplit_once('.').map(|(a, _)| a).unwrap_or(seg);
                    (
                        s.to_string(),
                        extension_from_url(&raw_url).unwrap_or_default(),
                    )
                } else {
                    let decoded_alt = unescape_html(alt);
                    let (s, e) = decoded_alt
                        .split_once('.')
                        .unwrap_or((decoded_alt.as_str(), ""));
                    (s.to_string(), e.to_ascii_lowercase())
                };

            if !data_ext.is_empty() {
                ext = data_ext.to_ascii_lowercase();
            } else if raw_url.contains("/core/interface/file/attachment.php")
                || raw_url.contains("/main/index.php?")
            {
                if file_id.is_empty() {
                    if let Ok(parsed) = Url::parse(&raw_url) {
                        file_id = parsed
                            .query_pairs()
                            .find(|(k, _)| k == "id" || k == "attach_id")
                            .map(|(_, v)| v.into_owned())
                            .unwrap_or_default();
                    }
                }
                let anchor_name = between(info, ">", "<").trim();
                if !anchor_name.is_empty() {
                    let decoded = unescape_html(anchor_name);
                    let (s, e) = decoded.rsplit_once('.').unwrap_or((decoded.as_str(), ""));
                    if !s.is_empty() {
                        stem = s.to_string();
                    }
                    if !e.is_empty() {
                        ext = e.to_ascii_lowercase();
                    }
                }
            } else if let Some(u_ext) = extension_from_url(&raw_url) {
                ext = u_ext;
            }

            let mut fields = BTreeMap::new();
            fields.insert("category".into(), "bellazon".into());
            fields.insert("thread_id".into(), thread.id.clone());
            fields.insert("thread_slug".into(), thread.slug.clone());
            fields.insert("thread_url".into(), thread.url.clone());
            fields.insert("thread_title".into(), thread.title.clone());
            fields.insert("thread_section".into(), thread.section.clone());
            if !thread.views.is_empty() {
                fields.insert("thread_views".into(), thread.views.clone());
            }
            if !thread.posts.is_empty() {
                fields.insert("thread_posts".into(), thread.posts.clone());
            }
            if !thread.date.is_empty() {
                fields.insert("thread_date".into(), thread.date.clone());
            }
            if !thread.date_updated.is_empty() {
                fields.insert("thread_date_updated".into(), thread.date_updated.clone());
            }
            if !thread.description.is_empty() {
                fields.insert("thread_description".into(), thread.description.clone());
            }
            if !thread.author.is_empty() {
                fields.insert("thread_author".into(), thread.author.clone());
            }
            if !thread.author_url.is_empty() {
                fields.insert("thread_author_url".into(), thread.author_url.clone());
            }
            if !thread.author_id.is_empty() {
                fields.insert("thread_author_id".into(), thread.author_id.clone());
            }
            if !thread.author_slug.is_empty() {
                fields.insert("thread_author_slug".into(), thread.author_slug.clone());
            }
            fields.insert("post_id".into(), post.id.clone());
            if !post.author_url.is_empty() {
                fields.insert("post_author_url".into(), post.author_url.clone());
            }
            if !post.author_id.is_empty() {
                fields.insert("post_author_id".into(), post.author_id.clone());
            }
            if !post.author_slug.is_empty() {
                fields.insert("post_author_slug".into(), post.author_slug.clone());
            }
            if !post.date.is_empty() {
                fields.insert("date".into(), post.date.clone());
            }
            fields.insert("count".into(), total.to_string());
            fields.insert("num".into(), num.to_string());
            fields.insert("id".into(), file_id);
            fields.insert(
                "filename".into(),
                if stem.is_empty() {
                    format!("{}_{}", post.id, num)
                } else {
                    stem
                },
            );
            if !ext.is_empty() {
                fields.insert("extension".into(), ext);
            }
            fields.insert(
                "thread".into(),
                serde_json::json!({
                    "id": &thread.id,
                    "slug": &thread.slug,
                    "url": &thread.url,
                    "title": &thread.title,
                    "path": &thread.path,
                    "section": &thread.section,
                    "views": &thread.views,
                    "posts": &thread.posts,
                    "date": &thread.date,
                    "date_updated": &thread.date_updated,
                    "description": &thread.description,
                    "author": &thread.author,
                    "author_url": &thread.author_url,
                    "author_id": &thread.author_id,
                    "author_slug": &thread.author_slug,
                })
                .to_string(),
            );
            fields.insert(
                "post".into(),
                serde_json::json!({
                    "id": &post.id,
                    "author_url": &post.author_url,
                    "author_id": &post.author_id,
                    "author_slug": &post.author_slug,
                    "date": &post.date,
                    "content": &post.content,
                })
                .to_string(),
            );

            items.push(MediaItem {
                url: raw_url,
                fields,
                referer: Some(if thread.url.is_empty() {
                    format!("{ROOT}/")
                } else {
                    thread.url.clone()
                }),
            });
        } else {
            let queued = if raw_url.starts_with("//") {
                format!("https:{raw_url}")
            } else {
                raw_url
            };
            if queued.starts_with("http://") || queued.starts_with("https://") {
                queue.push(queued);
            }
        }
    }
}

fn parse_final_page_num(url: &Url) -> u32 {
    let segs: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    if segs.len() >= 2 && segs[segs.len() - 2] == "page" {
        if let Ok(n) = segs[segs.len() - 1].parse::<u32>() {
            return n.max(1);
        }
    }
    1
}

fn parse_forum_threads(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    for row in extract_iter(html, r#"<li data-ips-hook="topicRow""#, "</") {
        let href = unescape_html(between(row, r#"href=""#, "\""));
        if !href.is_empty() {
            out.push(join_url(SITE_HOST, &href));
        }
    }
    out
}

#[async_trait]
impl Extractor for BellazonExtractor {
    fn name(&self) -> &'static str {
        "Bellazon"
    }

    fn category(&self) -> &'static str {
        "bellazon"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{thread[section]}/{thread[title]} ({thread[id]})"
    }

    fn filename_format(&self) -> &'static str {
        "{post[id]}_{num:>02}_{id}_{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post[id]}/{id}_{filename}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Bellazon URL: {url}"))?;
        let quoted = ctx
            .config
            .extractor_value("bellazon", "quoted")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        match mode {
            Mode::Post { path, post_id } => {
                let page_url = format!("{ROOT}{path}");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                let marker = format!("id=\"elComment_{post_id}\"");
                let pos = page
                    .find(&marker)
                    .ok_or_else(|| anyhow!("bellazon post {post_id} not found"))?;
                let start = page[..pos]
                    .rfind("<article ")
                    .ok_or_else(|| anyhow!("bellazon post {post_id} article not found"))?;
                let end = page[start..]
                    .find("</article>")
                    .map(|e| start + e)
                    .unwrap_or(page.len());
                let post_html = &page[start..end];

                let thread = parse_thread_meta(&page);
                let post = parse_post_html(post_html);
                let mut items = Vec::new();
                let mut queue = Vec::new();
                extract_post_media(&thread, &post, quoted, &mut items, &mut queue);
                Ok(Extraction { items, queue })
            }
            Mode::Thread { base, page } => {
                let order = ctx
                    .config
                    .extractor_value("bellazon", "order-posts")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let reverse =
                    order.is_empty() || matches!(order.chars().next(), Some('d' | 'r'));
                let cap = range_cap(ctx);

                let mut thread_meta: Option<ThreadMeta> = None;
                let mut items = Vec::new();
                let mut queue = Vec::new();
                let mut absorb = |html: &str, items: &mut Vec<MediaItem>, queue: &mut Vec<String>| {
                    let meta = thread_meta.get_or_insert_with(|| parse_thread_meta(html));
                    let mut article_blocks = extract_iter(html, "<article ", "</article>");
                    if reverse {
                        article_blocks.reverse();
                    }
                    for post_html in article_blocks {
                        let post = parse_post_html(post_html);
                        if post.id.is_empty() && post.content.is_empty() {
                            continue;
                        }
                        extract_post_media(meta, &post, quoted, items, queue);
                        if cap.is_some_and(|cap| items.len() >= cap) {
                            // gallery-dl ends the job once the file range is
                            // full, so later links in the same thread are
                            // never queued.
                            break;
                        }
                    }
                };
                // Stop on the page that fills the requested range. A long
                // thread has 100+ pages and walking all of them delays the
                // first download by minutes, while gallery-dl ends the job
                // once the range is satisfied.
                let filled = |items: &Vec<MediaItem>| cap.is_some_and(|cap| items.len() >= cap);

                if reverse {
                    let start_url = format!("{ROOT}{base}/page/{}/", page.unwrap_or(9999));
                    let (first_page, final_url) = ctx.client.get_text_final(&start_url, &[]).await?;
                    let mut pnum = parse_final_page_num(&final_url).min(10_000);
                    absorb(&first_page, &mut items, &mut queue);
                    while pnum > 1 && !filled(&items) {
                        pnum -= 1;
                        let url = if pnum > 1 {
                            format!("{ROOT}{base}/page/{pnum}/")
                        } else {
                            format!("{ROOT}{base}/")
                        };
                        let html = ctx.client.get_text(&url, &[]).await?;
                        absorb(&html, &mut items, &mut queue);
                    }
                } else {
                    let mut pnum = page.unwrap_or(1);
                    let mut seen_next = HashSet::new();
                    loop {
                        let url = if pnum == 1 {
                            format!("{ROOT}{base}/")
                        } else {
                            format!("{ROOT}{base}/page/{pnum}/")
                        };
                        let html = ctx.client.get_text(&url, &[]).await?;
                        absorb(&html, &mut items, &mut queue);
                        if filled(&items) || page.is_some() {
                            break;
                        }
                        let has_next = html.contains(r#" rel="next" "#);
                        let next_data_page = {
                            let single = between(&html, " rel=\"next\" data-page='", "'");
                            if !single.is_empty() {
                                single
                            } else {
                                between(&html, " rel=\"next\" data-page=\"", "\"")
                            }
                        };
                        let stop = !has_next
                            || next_data_page == pnum.to_string()
                            || (!next_data_page.is_empty()
                                && !seen_next.insert(next_data_page.to_string()));
                        if stop {
                            break;
                        }
                        pnum += 1;
                    }
                }

                Ok(Extraction { items, queue })
            }
            Mode::Forum { base, page } => {
                let cap = crate::extractor::queue_cap(ctx);
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                if let Some(pnum) = page {
                    let html = ctx
                        .client
                        .get_text(&format!("{ROOT}{base}/page/{pnum}/"), &[])
                        .await?;
                    for thread_url in parse_forum_threads(&html) {
                        if seen.insert(thread_url.clone()) {
                            queue.push(thread_url);
                        }
                    }
                    return Ok(Extraction {
                        items: Vec::new(),
                        queue,
                    });
                }
                let mut seen_next = HashSet::new();
                for pnum in 1..=1000u32 {
                    let url = if pnum == 1 {
                        format!("{ROOT}{base}/")
                    } else {
                        format!("{ROOT}{base}/page/{pnum}/")
                    };
                    let html = ctx.client.get_text(&url, &[]).await?;
                    for thread_url in parse_forum_threads(&html) {
                        if seen.insert(thread_url.clone()) {
                            queue.push(thread_url);
                        }
                    }
                    if cap.is_some_and(|cap| queue.len() >= cap) {
                        break;
                    }
                    let has_next = html.contains(r#" rel="next" "#);
                    let next_data_page = {
                        let single = between(&html, " rel=\"next\" data-page='", "'");
                        if !single.is_empty() {
                            single
                        } else {
                            between(&html, " rel=\"next\" data-page=\"", "\"")
                        }
                    };
                    let stop = !has_next
                        || next_data_page == pnum.to_string()
                        || (!next_data_page.is_empty()
                            && !seen_next.insert(next_data_page.to_string()));
                    if stop {
                        break;
                    }
                }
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

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(
                &Url::parse("https://www.bellazon.com/main/topic/123-slug/#findComment-12345")
                    .unwrap()
            ),
            Some(Mode::Post { path, post_id })
            if path == "/topic/123-slug" && post_id == "12345"
        ));
        assert!(matches!(
            parse_mode(
                &Url::parse("https://bellazon.com/main/topic/123-slug/page/2/#comment-99").unwrap()
            ),
            Some(Mode::Post { path, post_id })
            if path == "/topic/123-slug/page/2" && post_id == "99"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.bellazon.com/main/topic/123-slug/").unwrap()),
            Some(Mode::Thread { base, page: None }) if base == "/topic/123-slug"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.bellazon.com/main/forum/45-models/page/3").unwrap()),
            Some(Mode::Forum { base, page: Some(3) }) if base == "/forum/45-models"
        ));
        assert!(parse_mode(&Url::parse("https://www.bellazon.com/").unwrap()).is_none());
    }

    #[test]
    fn parses_thread_post_quotes_and_forum_html() {
        let html = r#"
            <html><head>
            <script type="application/ld+json">{
                "url": "https://www.bellazon.com/main/topic/123-jane-doe/",
                "headline": "Jane Doe",
                "datePublished": "2024-01-01T00:00:00Z",
                "dateModified": "2024-01-02T00:00:00Z",
                "text": "Bio",
                "author": { "name": "Admin", "url": "https://www.bellazon.com/main/profile/7-admin/" },
                "interactionStatistic": [
                    { "userInteractionCount": 1000 },
                    { "userInteractionCount": 50 }
                ]
            }</script>
            </head><body>
            <nav class="ipsBreadcrumb">
                <a>Home</a><a>Forums</a><a>Female Models</a><a>Jane Doe</a>
            </nav>
            <article id="elComment_777">
                <a href='https://www.bellazon.com/main/profile/42-poster/'>poster</a>
                <time datetime='2024-02-01T12:00:00Z'></time>
                <!-- Post content -->
                <div class="ipsType_normal">
                    <blockquote><blockquote>Nested quote <img src="https://www.bellazon.com/main/uploads/q.jpg" alt="q.jpg"></blockquote></blockquote>
                    <img src="https://www.bellazon.com/main/uploads/thumb.jpg" data-full-image="https://www.bellazon.com/main/uploads/full.jpg" data-fileid="555" alt="post-1_thumb.jpg">
                    <img src="https://www.bellazon.com/main/uploads/emoticons/smile.png" alt="smile">
                    <a href="https://imgur.com/abc">ext</a>
                </div>
                <div data-role="memberSignature">sig</div>
                <menu data-ips-hook="commentMenu"></menu>
            </article>
            </body></html>
        "#;
        let meta = parse_thread_meta(html);
        assert_eq!(meta.id, "123");
        assert_eq!(meta.slug, "jane-doe");
        assert_eq!(meta.section, "Female Models");
        assert_eq!(meta.author_id, "7");

        let article = extract_iter(html, "<article ", "</article>")[0];
        let post = parse_post_html(article);
        assert_eq!(post.id, "777");
        assert_eq!(post.author_id, "42");

        let mut items = Vec::new();
        let mut queue = Vec::new();
        extract_post_media(&meta, &post, false, &mut items, &mut queue);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://www.bellazon.com/main/uploads/full.jpg");
        assert_eq!(items[0].fields.get("id").map(String::as_str), Some("555"));
        assert_eq!(items[0].fields.get("filename").map(String::as_str), Some("full"));
        assert_eq!(queue, vec!["https://imgur.com/abc"]);

        let forum_html = r#"<li data-ips-hook="topicRow"><a href="https://www.bellazon.com/main/topic/123-jane-doe/">Jane</a></li>"#;
        assert_eq!(
            parse_forum_threads(forum_html),
            vec!["https://www.bellazon.com/main/topic/123-jane-doe/"]
        );
    }
}
