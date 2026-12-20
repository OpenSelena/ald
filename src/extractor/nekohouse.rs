use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://nekohouse.su";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Post {
        service: String,
        user_id: String,
        post_id: String,
    },
    User {
        service: String,
        user_id: String,
    },
}

struct PostMeta {
    username: String,
    title: String,
    date: String,
    content: String,
}

struct RawFile {
    id: String,
    url: String,
    name: String,
    ftype: &'static str,
}

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    fn extr(&mut self, begin: &str, end: &str) -> &'a str {
        let Some(start) = self.rest.find(begin).map(|i| i + begin.len()) else {
            return "";
        };
        let after = &self.rest[start..];
        let Some(stop) = after.find(end) else {
            return "";
        };
        self.rest = &after[stop + end.len()..];
        &after[..stop]
    }
}

pub struct NekohouseExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("nekohouse.su") | Some("www.nekohouse.su")
    )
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
        [service, "user", user_id, "post", post_id, ..]
            if !service.is_empty() && !user_id.is_empty() && !post_id.is_empty() =>
        {
            Some(Mode::Post {
                service: (*service).to_string(),
                user_id: (*user_id).to_string(),
                post_id: (*post_id).to_string(),
            })
        }
        [service, "user", user_id] if !service.is_empty() && !user_id.is_empty() => {
            Some(Mode::User {
                service: (*service).to_string(),
                user_id: (*user_id).to_string(),
            })
        }
        _ => None,
    }
}

fn split_name_ext(name: &str) -> (String, Option<String>) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), Some(ext.to_ascii_lowercase()))
        }
        _ => (name.to_string(), None),
    }
}

fn filename_stem_from_url(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut s| s.next_back())
                .map(str::to_string)
        })
        .map(|seg| split_name_ext(&seg).0)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "file".to_string())
}

fn extract_post_meta(html: &str) -> PostMeta {
    let mut c = Cursor::new(html);
    let raw_user = c.extr("class=\"scrape__user-name", "</");
    let username = unescape_html(
        raw_user
            .rsplit_once('>')
            .map(|(_, s)| s)
            .unwrap_or("")
            .trim(),
    );
    let raw_title = c.extr("class=\"scrape__title", "</");
    let title = unescape_html(raw_title.rsplit_once('>').map(|(_, s)| s).unwrap_or(""));
    let date: String = c.extr("datetime=\"", "\"").chars().take(19).collect();
    let content = unescape_html(c.extr("class=\"scrape__content\">", "</div>").trim());

    PostMeta {
        username,
        title,
        date,
        content,
    }
}

fn extract_files(html: &str) -> Vec<RawFile> {
    let mut files = Vec::new();

    let files_block = between(html, "class=\"scrape__files\"", "<footer");
    let mut c = Cursor::new(files_block);
    loop {
        let file_id = c.extr("<a href=\"/post/", "\"");
        if file_id.is_empty() {
            break;
        }
        let href = c.extr("href=\"", "\"");
        if !href.is_empty() {
            files.push(RawFile {
                id: file_id.to_string(),
                url: join_url(ROOT, &unescape_html(href)),
                name: String::new(),
                ftype: "file",
            });
        }
    }

    let att_block = between(html, "class=\"scrape__attachments\"", "</ul>");
    let mut c = Cursor::new(att_block);
    loop {
        let href = c.extr("href=\"", "\"");
        if href.is_empty() {
            break;
        }
        let name = unescape_html(c.extr("download=\"", "\""));
        files.push(RawFile {
            id: String::new(),
            url: join_url(ROOT, &unescape_html(href)),
            name,
            ftype: "attachment",
        });
    }

    files
}

fn parse_post_items(
    service: &str,
    user_id: &str,
    post_id: &str,
    html: &str,
    page_url: &str,
) -> Vec<MediaItem> {
    let post = extract_post_meta(html);
    let files = extract_files(html);
    let count = files.len();
    let mut items = Vec::with_capacity(count);

    for (idx, file) in files.into_iter().enumerate() {
        let num = idx + 1;
        let hash = filename_stem_from_url(&file.url);
        let url_ext = extension_from_url(&file.url);
        let (stem, ext) = if !file.name.is_empty() {
            let (s, e) = split_name_ext(&file.name);
            (s, e.or(url_ext).unwrap_or_else(|| "bin".to_string()))
        } else {
            (hash.clone(), url_ext.unwrap_or_else(|| "bin".to_string()))
        };
        let display_id = if !file.id.is_empty() {
            file.id.as_str()
        } else {
            stem.as_str()
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "nekohouse".into());
        fields.insert("service".into(), service.to_string());
        fields.insert("user_id".into(), user_id.to_string());
        fields.insert("post_id".into(), post_id.to_string());
        fields.insert("username".into(), post.username.clone());
        fields.insert("title".into(), post.title.clone());
        fields.insert("date".into(), post.date.clone());
        fields.insert("content".into(), post.content.clone());
        fields.insert("count".into(), count.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("id".into(), file.id.clone());
        fields.insert("hash".into(), hash);
        fields.insert("type".into(), file.ftype.to_string());
        fields.insert("filename".into(), display_id.to_string());
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: file.url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

fn parse_user_articles(html: &str) -> (usize, Vec<String>) {
    let mut count = 0usize;
    let mut links = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("<article").map(|i| i + "<article".len()) {
        let after = &rest[start..];
        let Some(end) = after.find("</article>") else {
            break;
        };
        count += 1;
        let block = &after[..end];
        let href = between(block, "<a href=\"", "\"");
        if !href.is_empty() {
            links.push(join_url(ROOT, &unescape_html(href)));
        }
        rest = &after[end + "</article>".len()..];
    }
    (count, links)
}

#[async_trait]
impl Extractor for NekohouseExtractor {
    fn name(&self) -> &'static str {
        "NekoHouse"
    }

    fn category(&self) -> &'static str {
        "nekohouse"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{service}/{username} ({user_id})/{post_id} {date} {title}"
    }

    fn archive_format(&self) -> &'static str {
        "{service}_{user_id}_{post_id}_{hash}"
    }

        fn filename_format(&self) -> &'static str {
        "{num:>02} {id|filename}.{extension}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported nekohouse URL: {url}"))?;
        match mode {
            Mode::Post {
                service,
                user_id,
                post_id,
            } => {
                let page_url = format!("{ROOT}/{service}/user/{user_id}/post/{post_id}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: parse_post_items(&service, &user_id, &post_id, &html, &page_url),
                    queue: Vec::new(),
                })
            }
            Mode::User { service, user_id } => {
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                let mut offset = 0usize;

                for page_idx in 0usize..2000 {
                    let page_url = format!("{ROOT}/{service}/user/{user_id}?o={offset}");
                    let html = ctx.client.get_text(&page_url, &[]).await?;
                    let (article_count, links) = parse_user_articles(&html);
                    let mut added = 0usize;
                    for link in links {
                        if seen.insert(link.clone()) {
                            queue.push(link);
                            added += 1;
                        }
                    }
                    if article_count < 50 || (page_idx > 0 && added == 0) {
                        break;
                    }
                    offset += 50;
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
    fn matches_nekohouse_routes() {
        assert_eq!(
            parse_mode(&Url::parse("https://nekohouse.su/fanbox/user/12345/post/999").unwrap()),
            Some(Mode::Post {
                service: "fanbox".into(),
                user_id: "12345".into(),
                post_id: "999".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://nekohouse.su/patreon/user/12345?o=50").unwrap()),
            Some(Mode::User {
                service: "patreon".into(),
                user_id: "12345".into(),
            })
        );
        assert!(parse_mode(&Url::parse("https://nekohouse.su/posts").unwrap()).is_none());
    }

    #[test]
    fn parses_post_and_user_html() {
        let post_html = r##"
            <a class="scrape__user-name" href="#"> Alice &amp; Co </a>
            <h1 class="scrape__title">Post &amp; Title</h1>
            <time datetime="2025-01-10T12:34:56+00:00"></time>
            <div class="scrape__content">Hello world</div>
            <div class="scrape__files">
                <a href="/post/f1"></a><a href="/data/aa/bb/abcdef01.jpg"></a>
            </div>
            <ul class="scrape__attachments">
                <li><a href="/data/cc/dd/12345678.bin" download="bonus_pack.zip">dl</a></li>
            </ul>
            <footer></footer>
        "##;
        let items = parse_post_items(
            "fanbox",
            "10",
            "20",
            post_html,
            "https://nekohouse.su/fanbox/user/10/post/20",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://nekohouse.su/data/aa/bb/abcdef01.jpg");
        assert_eq!(items[0].fields["username"], "Alice & Co");
        assert_eq!(items[0].fields["date"], "2025-01-10T12:34:56");
        assert_eq!(items[0].fields["filename"], "01 f1");
        assert_eq!(items[0].fields["extension"], "jpg");
        assert_eq!(items[1].fields["type"], "attachment");
        assert_eq!(items[1].fields["filename"], "02 bonus_pack");
        assert_eq!(items[1].fields["extension"], "zip");
        assert_eq!(items[1].fields["hash"], "12345678");

        let user_html = r#"
            <article class="post-card"><a href="/fanbox/user/10/post/20">p20</a></article>
            <article class="post-card"><a href="/fanbox/user/10/post/21">p21</a></article>
        "#;
        let (cnt, links) = parse_user_articles(user_html);
        assert_eq!(cnt, 2);
        assert_eq!(
            links,
            vec![
                "https://nekohouse.su/fanbox/user/10/post/20",
                "https://nekohouse.su/fanbox/user/10/post/21",
            ]
        );
    }
}
