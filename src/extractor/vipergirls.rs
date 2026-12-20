use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::Value;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor};

const DEFAULT_ROOT: &str = "https://viper.click";

#[derive(Debug, Clone)]
enum Mode {
    Thread {
        thread_id: String,
        page: Option<usize>,
    },
    Post {
        post_id: String,
    },
}

struct PostEntry {
    id: String,
    urls: Vec<String>,
}

pub struct VipergirlsExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("vipergirls.to" | "www.vipergirls.to" | "viper.click" | "www.viper.click")
    )
}

fn leading_digits(s: &str) -> &str {
    let end = s
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(s.len());
    &s[..end]
}

fn parse_thread_id(seg: &str) -> Option<String> {
    let id = leading_digits(seg);
    if id.is_empty() {
        return None;
    }
    let rest = &seg[id.len()..];
    if rest.is_empty() || rest.starts_with('-') {
        Some(id.to_string())
    } else {
        None
    }
}

fn parse_page_segment(seg: &str) -> Option<usize> {
    let digits = seg.strip_prefix("page")?;
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse::<usize>().ok()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segments.first() != Some(&"threads") || segments.len() < 2 || segments.len() > 3 {
        return None;
    }
    let thread_id = parse_thread_id(segments[1])?;
    let query = url.query().unwrap_or("");

    if let Some(after_p) = query.strip_prefix("p=") {
        if segments.len() != 2 {
            return None;
        }
        let p_val = after_p.split('&').next().unwrap_or("");
        if p_val.is_empty() || !p_val.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let frag = url.fragment()?;
        let after_post = frag.strip_prefix("post")?;
        let post_id = leading_digits(after_post);
        if post_id.is_empty() {
            return None;
        }
        return Some(Mode::Post {
            post_id: post_id.to_string(),
        });
    }

    if segments.len() == 3 {
        let page = parse_page_segment(segments[2])?;
        return Some(Mode::Thread {
            thread_id,
            page: Some(page),
        });
    }

    Some(Mode::Thread {
        thread_id,
        page: None,
    })
}

fn resolve_root(ctx: &Ctx<'_>) -> String {
    match ctx
        .config
        .extractor_value("vipergirls", "domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(domain) if domain.contains("://") => domain.trim_end_matches('/').to_string(),
        Some(domain) => format!("https://{}", domain.trim_matches('/')),
        None => DEFAULT_ROOT.to_string(),
    }
}

async fn ensure_login(ctx: &Ctx<'_>, root: &str) -> Result<()> {
    let has_cookies = ctx.client.cookie_value(root, "vg_userid").is_some()
        && ctx.client.cookie_value(root, "vg_password").is_some();
    if has_cookies {
        return Ok(());
    }

    let username = ctx
        .config
        .extractor_value("vipergirls", "username")
        .and_then(Value::as_str)
        .unwrap_or("");
    let password = ctx
        .config
        .extractor_value("vipergirls", "password")
        .and_then(Value::as_str)
        .unwrap_or("");
    if username.is_empty() {
        return Ok(());
    }

    let login_url = format!("{root}/login.php?do=login");
    ctx.client
        .post_form(
            &login_url,
            &[
                ("vb_login_username", username),
                ("vb_login_password", password),
                ("do", "login"),
                ("cookieuser", "1"),
            ],
            &[],
        )
        .await?;

    if ctx.client.cookie_value(root, "vg_password").is_none() {
        bail!("vipergirls login failed (missing vg_password cookie)");
    }
    Ok(())
}

fn build_like_url(root: &str, post_id: &str, security_token: &str) -> Result<String> {
    let mut parsed = Url::parse(&format!("{root}/post_thanks.php"))?;
    parsed
        .query_pairs_mut()
        .append_pair("do", "post_thanks_add")
        .append_pair("p", post_id)
        .append_pair("securitytoken", security_token);
    Ok(parsed.into())
}

fn parse_posts_xml(
    xml: &str,
    page: Option<usize>,
    order_posts: Option<&str>,
) -> Result<(String, Vec<PostEntry>)> {
    let doc = roxmltree::Document::parse(xml)?;
    let root = doc.root_element();
    let user_hash = root
        .children()
        .find(|n| n.is_element())
        .and_then(|n| n.attribute("hash"))
        .unwrap_or("")
        .to_string();

    let mut posts: Vec<PostEntry> = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "post")
        .map(|post| {
            let id = post.attribute("id").unwrap_or("").to_string();
            let urls = post
                .children()
                .filter(|n| n.is_element())
                .filter_map(|img| img.attribute("main_url"))
                .filter(|u| !u.is_empty())
                .map(str::to_string)
                .collect();
            PostEntry { id, urls }
        })
        .collect();

    let ascending = order_posts
        .and_then(|s| s.chars().next())
        .is_some_and(|ch| !matches!(ch, 'd' | 'D' | 'r' | 'R'));

    if ascending {
        if let Some(p) = page {
            let skip = p.saturating_sub(1).saturating_mul(15);
            if skip < posts.len() {
                posts.drain(..skip);
            } else {
                posts.clear();
            }
        }
    } else {
        if let Some(p) = page {
            posts.truncate(p.saturating_mul(15));
        }
        posts.reverse();
    }

    Ok((user_hash, posts))
}

#[async_trait]
impl Extractor for VipergirlsExtractor {
    fn name(&self) -> &'static str {
        "ViperGirls"
    }

    fn category(&self) -> &'static str {
        "vipergirls"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn archive_format(&self) -> &'static str {
        ""
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported vipergirls URL"))?;
        let root = resolve_root(ctx);
        ensure_login(ctx, &root).await?;

        let (xml_url, page) = match mode {
            Mode::Thread { thread_id, page } => {
                (format!("{root}/vr.php?t={thread_id}"), page)
            }
            Mode::Post { post_id } => (format!("{root}/vr.php?p={post_id}"), None),
        };

        let xml = ctx.client.get_text(&xml_url, &[]).await?;
        let order_posts = ctx
            .config
            .extractor_value("vipergirls", "order-posts")
            .and_then(Value::as_str);
        let (user_hash, posts) = parse_posts_xml(&xml, page, order_posts)?;

        let like_enabled = ctx
            .config
            .extractor_value("vipergirls", "like")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && user_hash.len() >= 16;

        let mut queue = Vec::new();
        for post in posts {
            if post.urls.is_empty() {
                continue;
            }
            queue.extend(post.urls);
            if like_enabled && !post.id.is_empty() {
                if let Ok(like_url) = build_like_url(&root, &post.id, &user_hash) {
                    let _ = ctx.client.redirect_location(&like_url, &[]).await;
                }
            }
        }

        Ok(Extraction {
            items: Vec::new(),
            queue,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        assert!(matches!(
            parse_mode(&Url::parse("https://vipergirls.to/threads/12345-TITLE").unwrap()),
            Some(Mode::Thread { ref thread_id, page: None }) if thread_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.vipergirls.to/threads/12345-TITLE/page3").unwrap()),
            Some(Mode::Thread { ref thread_id, page: Some(3) }) if thread_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://vipergirls.to/threads/12345-TITLE?p=23456#post23456").unwrap()),
            Some(Mode::Post { ref post_id }) if post_id == "23456"
        ));
        assert!(parse_mode(&Url::parse("https://vipergirls.to/threads/12345-TITLE?p=23456").unwrap()).is_none());
        assert!(parse_mode(&Url::parse("https://example.com/threads/12345").unwrap()).is_none());
    }

    #[test]
    fn parses_posts_xml_and_order() {
        let xml = r#"<root>
            <user hash="0123456789abcdef"/>
            <forum title="Main Forum"/>
            <thread title="Gallery Thread"/>
            <posts>
                <post id="101" number="1" title="First" imagecount="2">
                    <image main_url="https://imx.to/i/a"/>
                    <image main_url="https://imx.to/i/b"/>
                </post>
                <post id="102" number="2" title="Second" imagecount="1">
                    <image main_url="https://pixhost.to/show/1/c"/>
                </post>
            </posts>
        </root>"#;

        let (hash, rev) = parse_posts_xml(xml, None, None).unwrap();
        assert_eq!(hash, "0123456789abcdef");
        assert_eq!(rev.len(), 2);
        assert_eq!(rev[0].id, "102");
        assert_eq!(rev[1].urls, vec!["https://imx.to/i/a", "https://imx.to/i/b"]);

        let (_, asc) = parse_posts_xml(xml, None, Some("asc")).unwrap();
        assert_eq!(asc[0].id, "101");
        assert_eq!(asc[1].id, "102");
    }
}
