use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://seiga.nicovideo.jp";
const LOGIN_URL: &str = "https://account.nicovideo.jp/login?site=seiga";

#[derive(Debug, Clone)]
enum Mode {
    Image { id: String },
    User { id: String, sort: Option<String> },
}

pub struct SeigaExtractor;

fn lohas_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/(?:thumb|(?:priv|o)/[^/]+/\d+)/(\d+)").unwrap())
}

fn user_illust_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"href="/seiga/im(\d+)""#).unwrap())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();

    match host.as_str() {
        "seiga.nicovideo.jp" => match segments.as_slice() {
            ["user", "illust", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
                let sort = url
                    .query_pairs()
                    .find(|(k, _)| k == "sort")
                    .map(|(_, v)| v.into_owned())
                    .filter(|s| !s.is_empty());
                Some(Mode::User {
                    id: (*id).to_string(),
                    sort,
                })
            }
            ["seiga", im_id] => im_id
                .strip_prefix("im")
                .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
                .map(|id| Mode::Image { id: id.to_string() }),
            ["image", "source", id]
                if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) =>
            {
                Some(Mode::Image {
                    id: (*id).to_string(),
                })
            }
            _ => None,
        },
        "sp.seiga.nicovideo.jp" => {
            if let ["user", "illust", id] = segments.as_slice() {
                if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                    let sort = url
                        .query_pairs()
                        .find(|(k, _)| k == "sort")
                        .map(|(_, v)| v.into_owned())
                        .filter(|s| !s.is_empty());
                    return Some(Mode::User {
                        id: (*id).to_string(),
                        sort,
                    });
                }
            }
            let frag = url.fragment()?;
            let im = frag.trim_start_matches("#!").trim_start_matches('/').trim_start_matches("!/");
            let id = im.strip_prefix("im")?;
            (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then(|| Mode::Image {
                id: id.to_string(),
            })
        }
        "lohas.nicoseiga.jp" => lohas_re()
            .captures(url.path())
            .and_then(|c| c.get(1))
            .map(|m| Mode::Image {
                id: m.as_str().to_string(),
            }),
        _ => None,
    }
}

async fn try_login(ctx: &Ctx<'_>) -> Result<()> {
    ctx.client
        .set_cookie(ROOT, "skip_fetish_warning=1; Domain=.nicovideo.jp; Path=/");

    if ctx.client.cookie_value(ROOT, "user_session").is_some() {
        return Ok(());
    }

    let username = ctx
        .config
        .extractor_value("seiga", "username")
        .and_then(Value::as_str)
        .unwrap_or("");
    let password = ctx
        .config
        .extractor_value("seiga", "password")
        .and_then(Value::as_str)
        .unwrap_or("");

    if !username.is_empty() && !password.is_empty() {
        ctx.client
            .post_form(
                LOGIN_URL,
                &[("mail_tel", username), ("password", password)],
                &[("Referer", LOGIN_URL)],
            )
            .await?;
        if ctx.client.cookie_value(ROOT, "user_session").is_none() {
            bail!("seiga login failed (MFA may be enabled — provide nicovideo cookies via --cookies-from-browser or --cookies)");
        }
    }
    Ok(())
}

fn rewrite_seiga_location(location: &str) -> Result<String> {
    if location.contains("nicovideo.jp/login") {
        bail!("seiga login session expired or invalid");
    }
    Ok(location.replacen("/o/", "/priv/", 1))
}

fn extract_user_page_illust_urls(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(pos) = rest.find(r#"<li class="list_item"#) {
        rest = &rest[pos + 1..];
        let block = match rest.find("</li>") {
            Some(end) => &rest[..end],
            None => rest,
        };
        if let Some(id) = user_illust_href_re().captures(block).and_then(|c| c.get(1)) {
            let link = format!("{ROOT}/seiga/im{}", id.as_str());
            if seen.insert(link.clone()) {
                urls.push(link);
            }
        }
    }
    urls
}

#[async_trait]
impl Extractor for SeigaExtractor {
    fn name(&self) -> &'static str {
        "Niconico Seiga"
    }

    fn category(&self) -> &'static str {
        "seiga"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{image_id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{image_id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Niconico Seiga URL"))?;
        try_login(ctx).await?;

        match mode {
            Mode::Image { id } => {
                let page_url = format!("{ROOT}/seiga/im{id}");
                let source_url = format!("{ROOT}/image/source/{id}");
                let (_, location) = ctx
                    .client
                    .redirect_location(&source_url, &[("Referer", page_url.as_str())])
                    .await?;
                let raw_loc = location
                    .ok_or_else(|| anyhow!("seiga image im{id} did not return a source URL"))?;
                let media_url = rewrite_seiga_location(&raw_loc)?;

                let title = match ctx.client.get_text(&page_url, &[]).await {
                    Ok(html) => {
                        let after_h1 = between(&html, r#"class="title""#, "</h1>");
                        let h1 = unescape_html(
                            after_h1.split_once('>').map(|(_, r)| r).unwrap_or(after_h1),
                        )
                        .trim()
                        .to_string();
                        if !h1.is_empty() {
                            h1
                        } else {
                            unescape_html(between(&html, r#"property="og:title" content=""#, "\""))
                                .trim()
                                .to_string()
                        }
                    }
                    Err(_) => String::new(),
                };

                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "seiga".into());
                fields.insert("id".into(), id.clone());
                fields.insert("image_id".into(), id.clone());
                if !title.is_empty() {
                    fields.insert("title".into(), title);
                }
                fields.insert("filename".into(), format!("seiga_im{id}"));
                fields.insert("extension".into(), "jpg".into());

                Ok(Extraction {
                    items: vec![MediaItem {
                        url: media_url,
                        fields,
                        referer: Some(page_url),
                    }],
                    queue: Vec::new(),
                })
            }
            Mode::User { id, sort } => {
                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for page in 1..=200 {
                    let mut list_url =
                        format!("{ROOT}/user/illust/{id}?page={page}&target=illust_all");
                    if let Some(ref s) = sort {
                        list_url.push_str("&sort=");
                        list_url.push_str(s);
                    }
                    let html = ctx.client.get_text(&list_url, &[]).await?;
                    let page_urls = extract_user_page_illust_urls(&html);
                    let count = page_urls.len();
                    for u in page_urls {
                        if seen.insert(u.clone()) {
                            queue.push(u);
                        }
                    }
                    if count < 40 {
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
        for raw in [
            "https://seiga.nicovideo.jp/seiga/im123456",
            "https://seiga.nicovideo.jp/image/source/123456",
            "https://seiga.nicovideo.jp/user/illust/999?sort=image_created",
            "https://sp.seiga.nicovideo.jp/seiga/#!/im123456",
            "https://lohas.nicoseiga.jp/thumb/123456i",
        ] {
            let url = Url::parse(raw).unwrap();
            assert!(SeigaExtractor.matches(&url), "failed {raw}");
        }
    }

    #[test]
    fn rewrites_o_to_priv_and_parses_user_list() {
        assert_eq!(
            rewrite_seiga_location("https://lohas.nicoseiga.jp/o/abc123/1700000000/123456").unwrap(),
            "https://lohas.nicoseiga.jp/priv/abc123/1700000000/123456"
        );
        let html = r#"<li class="list_item"><a href="/seiga/im101">a</a></li><li class="list_item"><a href="/seiga/im102">b</a></li>"#;
        assert_eq!(
            extract_user_page_illust_urls(html),
            vec![
                "https://seiga.nicovideo.jp/seiga/im101",
                "https://seiga.nicovideo.jp/seiga/im102",
            ]
        );
    }
}
