use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "http://blog.livedoor.jp";

#[derive(Debug, Clone)]
enum Mode {
    Blog { user: String },
    Post { user: String, post_id: String },
}

pub struct LivedoorExtractor;

struct PostEntry {
    id: String,
    title: String,
    date: String,
    description: String,
    categories: String,
    body: String,
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "blog.livedoor.jp" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [user] if !user.is_empty() && user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
            Some(Mode::Blog {
                user: (*user).to_string(),
            })
        }
        [user, "archives", file]
            if !user.is_empty() && user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            let digits: String = file.chars().take_while(|c| c.is_ascii_digit()).collect();
            (!digits.is_empty()).then(|| Mode::Post {
                user: (*user).to_string(),
                post_id: digits,
            })
        }
        _ => None,
    }
}

fn normalize_image_url(src: &str) -> String {
    if src.contains("://livedoor.blogimg.jp/") {
        let https = if let Some(rest) = src.strip_prefix("http:") {
            format!("https:{rest}")
        } else {
            src.to_string()
        };
        https.replace("-s.", ".")
    } else {
        join_url(ROOT, src)
    }
}

fn parse_posts_from_html(html: &str) -> (Vec<PostEntry>, Option<String>) {
    let mut posts = Vec::new();
    let mut cursor = html;

    while let Some(start) = cursor.find("<rdf:RDF") {
        let after_start = &cursor[start..];
        let Some(end) = after_start.find("</rdf:RDF>") else {
            break;
        };
        let rdf = &after_start[..end];
        let tail = &after_start[end + "</rdf:RDF>".len()..];

        let about = between(rdf, r#"rdf:about=""#, "\"");
        let id = about
            .rsplit('/')
            .next()
            .unwrap_or("")
            .split('.')
            .next()
            .unwrap_or("")
            .to_string();
        let title = unescape_html(between(rdf, r#"dc:title=""#, "\""));
        let categories = unescape_html(between(rdf, r#"dc:subject=""#, "\""));
        let description = unescape_html(between(rdf, r#"dc:description=""#, "\""));
        let date = between(rdf, r#"dc:date=""#, "\"").to_string();

        let body = {
            let b = between(tail, r#"class="article-body-inner">"#, r#"class="article-footer">"#);
            if !b.is_empty() {
                b
            } else {
                between(tail, r#"class="article-body-inner">"#, "</article>")
            }
        }
        .to_string();

        posts.push(PostEntry {
            id,
            title,
            date,
            description,
            categories,
            body,
        });
        cursor = tail;
    }

    let next_raw = between(cursor, r#"<a rel="next" href=""#, "\"");
    let next = (!next_raw.is_empty()).then(|| join_url(ROOT, &unescape_html(next_raw)));
    (posts, next)
}

fn post_to_items(post: &PostEntry, user: &str) -> Vec<MediaItem> {
    let mut items = Vec::new();
    for chunk in post.body.split("<img ").skip(1) {
        let tag = chunk.split('>').next().unwrap_or("");
        let src = unescape_html(between(tag, r#"src=""#, "\""));
        if src.is_empty() {
            continue;
        }
        let alt = unescape_html(between(tag, r#"alt=""#, "\""));
        let img_url = normalize_image_url(&src);
        let seg = img_url.rsplit('/').next().unwrap_or("");
        let stem = seg.rsplit_once('.').map(|(n, _)| n).unwrap_or(seg);
        let ext = extension_from_url(&img_url).unwrap_or_else(|| "jpg".to_string());
        let num = items.len() + 1;

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "livedoor".into());
        fields.insert("user".into(), user.to_string());
        fields.insert(
            "post".into(),
            serde_json::json!({
                "id": post.id.clone(),
                "title": post.title.clone(),
                "categories": post.categories.clone(),
                "description": post.description.clone(),
                "date": post.date.clone(),
                "user": user,
                "body": "",
            })
            .to_string(),
        );
        if !post.id.is_empty() {
            fields.insert("id".into(), post.id.clone());
        }
        if !post.title.is_empty() {
            fields.insert("title".into(), post.title.clone());
        }
        if !post.date.is_empty() {
            fields.insert("date".into(), post.date.clone());
        }
        if !post.description.is_empty() {
            fields.insert("description".into(), post.description.clone());
        }
        if !post.categories.is_empty() {
            fields.insert("categories".into(), post.categories.clone());
        }
        fields.insert("hash".into(), stem.to_string());
        fields.insert(
            "filename".into(),
            if alt.is_empty() {
                stem.to_string()
            } else {
                alt
            },
        );
        fields.insert("num".into(), num.to_string());
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(format!("{ROOT}/{user}/")),
        });
    }
    items
}

#[async_trait]
impl Extractor for LivedoorExtractor {
    fn name(&self) -> &'static str {
        "Livedoor Blog"
    }

    fn category(&self) -> &'static str {
        "livedoor"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{post[user]}"
    }

    fn filename_format(&self) -> &'static str {
        "{post[id]}_{post[title]}_{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post[id]}_{hash}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_livedoor_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_livedoor_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }
}

async fn extract_livedoor_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode =
        parse_mode(&url).ok_or_else(|| anyhow!("unsupported Livedoor URL: {url}"))?;
    let mut items = Vec::new();

    match mode {
        Mode::Post { user, post_id } => {
            let page_url = format!("{ROOT}/{user}/archives/{post_id}.html");
            let html = ctx.client.get_text(&page_url, &[]).await?;
            let (posts, _) = parse_posts_from_html(&html);
            for post in &posts {
                let batch = post_to_items(post, &user);
                if let Some(sender) = tx {
                    for item in batch {
                        if sender.send(item).is_err() {
                            return Ok(Extraction::default());
                        }
                    }
                } else {
                    items.extend(batch);
                }
            }
        }
        Mode::Blog { user } => {
            let mut next_url = Some(format!("{ROOT}/{user}"));
            let mut seen = HashSet::new();
            while let Some(page_url) = next_url {
                if !seen.insert(page_url.clone()) {
                    break;
                }
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let (posts, next) = parse_posts_from_html(&html);
                for post in &posts {
                    let batch = post_to_items(post, &user);
                    if let Some(sender) = tx {
                        for item in batch {
                            if sender.send(item).is_err() {
                                return Ok(Extraction::default());
                            }
                        }
                    } else {
                        items.extend(batch);
                    }
                }
                next_url = next;
            }
        }
    }

    Ok(Extraction {
        items,
        queue: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_livedoor_routes() {
        assert!(matches!(
            parse_mode(&Url::parse("http://blog.livedoor.jp/sample_user/").unwrap()),
            Some(Mode::Blog { user }) if user == "sample_user"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://blog.livedoor.jp/sample_user/archives/54321.html").unwrap()),
            Some(Mode::Post { user, post_id }) if user == "sample_user" && post_id == "54321"
        ));
    }

    #[test]
    fn parses_rdf_posts_and_upgrades_thumbnails() {
        let html = r#"
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="http://blog.livedoor.jp/demo/archives/9988.html" dc:title="First &amp; Best" dc:subject="Art" dc:description="Desc" dc:date="2024-06-01T10:00:00+09:00" />
</rdf:RDF>
<div class="article-body-inner">
  <img src="http://livedoor.blogimg.jp/demo/imgs/a/b/abcd1234-s.jpg" alt="sketch">
  <img src="/local/pic.png">
</div>
<div class="article-footer"></div>
<a rel="next" href="http://blog.livedoor.jp/demo/?p=2">Next</a>
"#;
        let (posts, next) = parse_posts_from_html(html);
        assert_eq!(posts.len(), 1);
        assert_eq!(next.as_deref(), Some("http://blog.livedoor.jp/demo/?p=2"));
        let items = post_to_items(&posts[0], "demo");
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://livedoor.blogimg.jp/demo/imgs/a/b/abcd1234.jpg"
        );
        assert_eq!(items[0].fields["id"], "9988");
        assert_eq!(items[0].fields["title"], "First & Best");
        assert_eq!(items[0].fields["filename"], "sketch");
        assert_eq!(items[1].url, "http://blog.livedoor.jp/local/pic.png");
    }
}
