use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

const ROOT: &str = "https://www.girlswithmuscle.com";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Post { id: String },
    Search { tail: String },
}

pub struct GirlswithmuscleExtractor;

fn page_count_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"Page (\d+) of (\d+)").unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("girlswithmuscle.com") | Some("www.girlswithmuscle.com")
    )
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let path = url.path();
    if let Some(rest) = path.strip_prefix("/images/") {
        let mut tail = rest.to_string();
        if let Some(q) = url.query() {
            tail.push('?');
            tail.push_str(q);
        }
        return Some(Mode::Search { tail });
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        [id, ..] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Post {
            id: (*id).to_string(),
        }),
        _ => None,
    }
}

fn config_str(ctx: &Ctx<'_>, key: &str) -> String {
    ctx.config
        .extractor_value("girlswithmuscle", key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

async fn ensure_login(ctx: &Ctx<'_>) -> Result<()> {
    if ctx.client.cookie_value(ROOT, "sessionid").is_some() {
        return Ok(());
    }
    let username = config_str(ctx, "username");
    if username.is_empty() {
        return Ok(());
    }
    let password = config_str(ctx, "password");
    if password.is_empty() {
        bail!("girlswithmuscle login requires password");
    }

    let login_url = format!("{ROOT}/login/");
    let page = ctx.client.get_text(&login_url, &[]).await?;
    let csrf_token = between(&page, "name=\"csrfmiddlewaretoken\" value=\"", "\"");
    let resp = ctx
        .client
        .post_form(
            &login_url,
            &[
                ("csrfmiddlewaretoken", csrf_token),
                ("username", username.as_str()),
                ("password", password.as_str()),
                ("next", "/"),
            ],
            &[("Origin", ROOT), ("Referer", login_url.as_str())],
        )
        .await?;
    let body = String::from_utf8_lossy(&resp);
    if body.contains(">Wrong username or password")
        || body.contains(">Log in<")
        || ctx.client.cookie_value(ROOT, "sessionid").is_none()
    {
        bail!("girlswithmuscle login failed");
    }
    Ok(())
}

fn split_html(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split('<') {
        let text = match part.split_once('>') {
            Some((_, after)) => after,
            None => part,
        };
        let cleaned = unescape_html(text.trim());
        if !cleaned.is_empty() {
            out.push(cleaned);
        }
    }
    out
}

fn remove_html(raw: &str) -> String {
    split_html(raw).join(" ")
}

fn extract_all<'a>(mut text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    while let Some(start) = text.find(begin).map(|i| i + begin.len()) {
        let after = &text[start..];
        let Some(stop) = after.find(end) else {
            break;
        };
        out.push(&after[..stop]);
        text = &after[stop + end.len()..];
    }
    out
}

fn parse_post_page(id: &str, page: &str) -> Result<MediaItem> {
    if page.trim().is_empty() {
        bail!("girlswithmuscle post {id} not found");
    }

    let (media_type, raw_url) = {
        let img = between(page, "class=\"main-image\" src=\"", "\"");
        if !img.is_empty() {
            ("picture", img)
        } else {
            ("video", between(page, "<source src=\"", "\""))
        }
    };
    if raw_url.is_empty() {
        bail!("girlswithmuscle post {id}: media URL not found");
    }
    let media_url = join_url(ROOT, &unescape_html(raw_url));

    let raw_title = unescape_html(between(page, "<title>", "</title>").trim());
    let model = if raw_title.starts_with("Picture #") || raw_title.is_empty() {
        "unknown".to_string()
    } else {
        raw_title
    };
    let model_list = if model == "unknown" {
        String::new()
    } else {
        model
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    };

    let tags_html = between(page, "id=\"tags-text\">", "</div>");
    let tags = split_html(tags_html)
        .into_iter()
        .skip(1)
        .step_by(2)
        .collect::<Vec<_>>()
        .join(", ");

    let date: String = between(page, "class=\"hover-time\"  title=\"", "\"")
        .chars()
        .take(19)
        .collect();
    let source_filename = remove_html(between(
        page,
        "<div id=\"info-source\" style=\"display: none\">",
        "</div>",
    ));
    let image_info = between(page, "<div class=\"image-info\">", "</div>");
    let uploader = remove_html(between(image_info, "<span class=\"username-html\">", "</a>"));
    let score = remove_html(between(page, "Score: <b>", "</span"))
        .trim()
        .to_string();

    let fav_button = between(page, "id=\"favorite-button\">", "</span>");
    let unfav_button = between(page, "class=\"actionbutton unfavorite-button\">", "</span>");
    let is_favorite = if unfav_button == "Unfavorite" {
        Some("true")
    } else if fav_button == "Favorite" {
        Some("false")
    } else {
        None
    };

    let comments = extract_all(page, "<div class=\"comment-body-inner\">", "</div>")
        .into_iter()
        .map(|c| unescape_html(c.trim()))
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    let ext = extension_from_url(&media_url).unwrap_or_else(|| {
        if media_type == "video" {
            "mp4".to_string()
        } else {
            "jpg".to_string()
        }
    });

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "girlswithmuscle".into());
    fields.insert("id".into(), id.to_string());
    fields.insert("type".into(), media_type.to_string());
    fields.insert("model".into(), model.clone());
    if !model_list.is_empty() {
        fields.insert("model_list".into(), model_list);
    }
    if !tags.is_empty() {
        fields.insert("tags".into(), tags);
    }
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    if let Some(fav) = is_favorite {
        fields.insert("is_favorite".into(), fav.to_string());
    }
    if !source_filename.is_empty() {
        fields.insert("source_filename".into(), source_filename);
    }
    if !uploader.is_empty() {
        fields.insert("uploader".into(), uploader);
    }
    if !score.is_empty() {
        fields.insert("score".into(), score);
    }
    if !comments.is_empty() {
        fields.insert("comments".into(), comments);
    }
    fields.insert("filename".into(), format!("{model}_{id}"));
    fields.insert("extension".into(), ext);

    Ok(MediaItem {
        url: media_url,
        fields,
        referer: Some(format!("{ROOT}/{id}/")),
    })
}

fn parse_search_page_ids(page: &str) -> Vec<String> {
    extract_all(page, "id=\"imgid-", "\"")
        .into_iter()
        .filter(|id| !id.is_empty())
        .map(|id| format!("{ROOT}/{id}/"))
        .collect()
}

fn parse_page_bounds(page: &str) -> (usize, usize) {
    page_count_re()
        .captures(page)
        .and_then(|c| {
            let cur = c[1].parse::<usize>().ok()?;
            let tot = c[2].parse::<usize>().ok()?;
            Some((cur, tot))
        })
        .unwrap_or((1, 1))
}

#[async_trait]
impl Extractor for GirlswithmuscleExtractor {
    fn name(&self) -> &'static str {
        "GirlsWithMuscle"
    }

    fn category(&self) -> &'static str {
        "girlswithmuscle"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{model}"
    }

    fn filename_format(&self) -> &'static str {
        "{model}_{id}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{type}_{model}_{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported girlswithmuscle URL: {url}"))?;
        ensure_login(ctx).await?;

        match mode {
            Mode::Post { id } => {
                let page_url = format!("{ROOT}/{id}/");
                let page = ctx.client.get_text(&page_url, &[]).await?;
                Ok(Extraction {
                    items: vec![parse_post_page(&id, &page)?],
                    queue: Vec::new(),
                })
            }
            Mode::Search { tail } => {
                let first_url = format!("{ROOT}/images/{tail}");
                let (first_page, final_url) = ctx.client.get_text_final(&first_url, &[]).await?;
                if final_url.path().contains("/login") || final_url.as_str() != first_url {
                    bail!("Request was redirected to \"{final_url}\", try logging in");
                }

                let mut queue = Vec::new();
                let mut seen = HashSet::new();
                for link in parse_search_page_ids(&first_page) {
                    if seen.insert(link.clone()) {
                        queue.push(link);
                    }
                }

                let (current, total) = parse_page_bounds(&first_page);
                let max_page = total.min(current.saturating_add(500));
                for pnum in (current + 1)..=max_page {
                    let page_url = format!("{ROOT}/images/{pnum}/{tail}");
                    let page = ctx.client.get_text(&page_url, &[]).await?;
                    let mut added = 0usize;
                    for link in parse_search_page_ids(&page) {
                        if seen.insert(link.clone()) {
                            queue.push(link);
                            added += 1;
                        }
                    }
                    if added == 0 {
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
    fn matches_girlswithmuscle_routes() {
        assert_eq!(
            parse_mode(&Url::parse("https://www.girlswithmuscle.com/12345/").unwrap()),
            Some(Mode::Post { id: "12345".into() })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://www.girlswithmuscle.com/images/?name=MODEL").unwrap()),
            Some(Mode::Search {
                tail: "?name=MODEL".into()
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://girlswithmuscle.com/images/2/?name=MODEL").unwrap()),
            Some(Mode::Search {
                tail: "2/?name=MODEL".into()
            })
        );
        assert!(parse_mode(&Url::parse("https://www.girlswithmuscle.com/login/").unwrap()).is_none());
    }

    #[test]
    fn parses_post_and_search_html() {
        let post_html = r#"
            <title>Jane Doe</title>
            <img class="main-image" src="/images/full/999.jpg">
            <div id="info-source" style="display: none">orig_file.jpg</div>
            <div class="image-info"><span class="username-html"><a href="/u/1">Admin</a></div>
            <div id="tags-text">Tags: <a href="/t/1">biceps</a>, <a href="/t/2">abs</a></div>
            <span>Score: <b>42</span>
            <span class="hover-time"  title="2024-05-01 10:20:30 UTC"></span>
            <span id="favorite-button">Favorite</span>
            <div class="comment-body-inner">Nice!</div>
        "#;
        let item = parse_post_page("999", post_html).unwrap();
        assert_eq!(item.url, "https://www.girlswithmuscle.com/images/full/999.jpg");
        assert_eq!(item.fields["model"], "Jane Doe");
        assert_eq!(item.fields["tags"], "biceps, abs");
        assert_eq!(item.fields["score"], "42");
        assert_eq!(item.fields["uploader"], "Admin");
        assert_eq!(item.fields["is_favorite"], "false");
        assert_eq!(item.fields["date"], "2024-05-01 10:20:30");

        let search_html = r#"
            <span>Page 2 of 5</span>
            <div id="imgid-101"></div>
            <div id="imgid-102"></div>
        "#;
        assert_eq!(parse_page_bounds(search_html), (2, 5));
        assert_eq!(
            parse_search_page_ids(search_html),
            vec![
                "https://www.girlswithmuscle.com/101/",
                "https://www.girlswithmuscle.com/102/",
            ]
        );
    }
}
