use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://poipiku.com";

enum Mode {
    Post { user_id: String, post_id: String },
    User { user_id: String, start_page: u32 },
}

pub struct PoipikuExtractor;

fn list_href_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="IllustInfo"\s+href="([^"]+)""#).unwrap())
}

fn thumb_img_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="IllustItemThumbImg"\s+src="([^"]+)""#).unwrap())
}

fn detail_src_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"src="([^"]+)""#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("poipiku.com") | Some("www.poipiku.com")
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
        ["IllustListPcV.jsp"] => {
            let mut uid = String::new();
            let mut pg = 0u32;
            for (k, v) in url.query_pairs() {
                if k == "ID" {
                    uid = v.into_owned();
                } else if k == "PG" {
                    pg = v.parse().unwrap_or(0);
                }
            }
            (!uid.is_empty() && uid.chars().all(|c| c.is_ascii_digit())).then_some(Mode::User {
                user_id: uid,
                start_page: pg,
            })
        }
        [user_id, post_raw] if user_id.chars().all(|c| c.is_ascii_digit()) => {
            let post_id = post_raw.strip_suffix(".html").unwrap_or(post_raw);
            (!post_id.is_empty() && post_id.chars().all(|c| c.is_ascii_digit())).then(|| {
                Mode::Post {
                    user_id: (*user_id).to_string(),
                    post_id: post_id.to_string(),
                }
            })
        }
        [user_id] if user_id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::User {
            user_id: (*user_id).to_string(),
            start_page: 0,
        }),
        _ => None,
    }
}

fn base_cookie_header(ctx: &Ctx<'_>) -> String {
    let mut c = String::from("LANG=en; POIPIKU_CONTENTS_VIEW_MODE=1");
    if let Some(lk) = ctx.client.cookie_value(ROOT, "POIPIKU_LK") {
        c.push_str("; POIPIKU_LK=");
        c.push_str(&lk);
    }
    c
}

fn extract_initial_thumb(html: &str) -> String {
    for caps in thumb_img_re().captures_iter(html) {
        let src = &caps[1];
        if src.starts_with("https://cdn.poipiku.com/img/")
            || src.starts_with("https://img.poipiku.com/img/")
            || src.starts_with("//img.poipiku.com/img/")
            || src.starts_with("/img/")
        {
            continue;
        }
        return src.to_string();
    }
    String::new()
}

fn build_post_items(
    user_id: &str,
    post_id: &str,
    user_name: &str,
    desc: &str,
    urls: Vec<String>,
) -> Vec<MediaItem> {
    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, raw) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let media_url = join_url(ROOT, &unescape_html(&raw));
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "poipiku".into());
        fields.insert("id".into(), post_id.to_string());
        fields.insert("post_id".into(), post_id.to_string());
        fields.insert("user_id".into(), user_id.to_string());
        fields.insert("user".into(), user_name.to_string());
        fields.insert("user_name".into(), user_name.to_string());
        fields.insert("description".into(), desc.to_string());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), format!("{post_id}_{num}"));
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/{user_id}/{post_id}.html")),
        });
    }
    items
}

#[async_trait]
impl Extractor for PoipikuExtractor {
    fn name(&self) -> &'static str {
        "Poipiku"
    }

    fn category(&self) -> &'static str {
        "poipiku"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported poipiku URL"))?;
        let cookie_hdr = base_cookie_header(ctx);
        let password = ctx
            .config
            .extractor_value("poipiku", "password")
            .and_then(Value::as_str)
            .unwrap_or("");

        match mode {
            Mode::Post { user_id, post_id } => {
                let page_url = format!("{ROOT}/{user_id}/{post_id}.html");
                let html = ctx
                    .client
                    .get_text(&page_url, &[("Cookie", &cookie_hdr)])
                    .await?;
                let raw_uname = between(&html, "<h2 class=\"UserInfoUserName\">", "</");
                let user_name = unescape_html(
                    raw_uname
                        .rsplit_once('>')
                        .map(|(_, n)| n)
                        .unwrap_or(raw_uname)
                        .trim(),
                );
                let desc = unescape_html(between(&html, "class=\"IllustItemDesc\" >", "</h1>").trim());
                let thumb = extract_initial_thumb(&html);

                let logged_in = ctx.client.cookie_value(ROOT, "POIPIKU_LK").is_some();
                let mut urls = Vec::new();
                if logged_in {
                    let raw = ctx
                        .client
                        .post_form(
                            &format!("{ROOT}/f/ShowIllustDetailF.jsp"),
                            &[
                                ("ID", &user_id),
                                ("TD", &post_id),
                                ("AD", "-1"),
                                ("PAS", password),
                            ],
                            &[
                                ("Cookie", &cookie_hdr),
                                ("Referer", &page_url),
                                ("Origin", ROOT),
                                ("X-Requested-With", "XMLHttpRequest"),
                            ],
                        )
                        .await?;
                    let data: Value = serde_json::from_slice(&raw)?;
                    if data.get("error_code").is_none() {
                        let snippet = data.get("html").and_then(Value::as_str).unwrap_or("");
                        for caps in detail_src_re().captures_iter(snippet) {
                            urls.push(caps[1].to_string());
                        }
                    }
                }

                if urls.is_empty() {
                    if !thumb.is_empty() {
                        urls.push(thumb);
                    }
                    if html.contains("ShowAppendFile") {
                        let raw = ctx
                            .client
                            .post_form(
                                &format!("{ROOT}/f/ShowAppendFileF.jsp"),
                                &[
                                    ("UID", &user_id),
                                    ("IID", &post_id),
                                    ("PAS", password),
                                    ("MD", "0"),
                                    ("TWF", "-1"),
                                ],
                                &[
                                    ("Cookie", &cookie_hdr),
                                    ("Referer", &page_url),
                                    ("Origin", ROOT),
                                    ("X-Requested-With", "XMLHttpRequest"),
                                ],
                            )
                            .await?;
                        if let Ok(data) = serde_json::from_slice::<Value>(&raw) {
                            let snippet = data.get("html").and_then(Value::as_str).unwrap_or("");
                            for caps in thumb_img_re().captures_iter(snippet) {
                                urls.push(caps[1].to_string());
                            }
                        }
                    }
                }

                Ok(Extraction {
                    items: build_post_items(&user_id, &post_id, &user_name, &desc, urls),
                    queue: Vec::new(),
                })
            }
            Mode::User {
                user_id,
                start_page,
            } => {
                let mut queue = Vec::new();
                for page in start_page..(start_page + 100) {
                    let list_url = format!("{ROOT}/IllustListPcV.jsp?PG={page}&ID={user_id}&KWD=");
                    let html = ctx
                        .client
                        .get_text(&list_url, &[("Cookie", &cookie_hdr)])
                        .await?;
                    let mut batch = 0usize;
                    for caps in list_href_re().captures_iter(&html) {
                        queue.push(join_url(ROOT, &caps[1]));
                        batch += 1;
                    }
                    if batch < 48 {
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


    fn directory_format(&self) -> &'static str {
        "{category}/{user_id} {user_name}"
    }

    fn filename_format(&self) -> &'static str {
        "{post_id}_{num}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{post_id}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_thumb_parsing() {
        for raw in [
            "https://poipiku.com/12345/",
            "https://poipiku.com/12345/987654.html",
            "https://poipiku.com/IllustListPcV.jsp?PG=2&ID=12345",
        ] {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }

        let html = r#"<img class="IllustItemThumbImg" src="https://cdn.poipiku.com/img/warning.png"><img class="IllustItemThumbImg" src="https://img-org.poipiku.com/user_img01/12345/001.png">"#;
        let thumb = extract_initial_thumb(html);
        assert_eq!(thumb, "https://img-org.poipiku.com/user_img01/12345/001.png");

        let items = build_post_items("12345", "987654", "Alice", "Sketch", vec![thumb]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].fields["extension"], "png");
    }
}
