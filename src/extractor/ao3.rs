use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{between, extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://archiveofourown.org";

#[derive(Debug, Clone)]
enum Mode {
    Work { id: String },
    UserHome { path_prefix: String },
    WorkList { path_with_query: String, kind: ListKind },
}

#[derive(Debug, Clone, Copy)]
enum ListKind {
    Works,
    Series,
    Bookmarks,
    Subscriptions,
}

pub struct Ao3Extractor;

fn host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:www\.)?a(?:rchiveofourown|o3)\.(?:org|com|net)$").unwrap())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !host_re().is_match(&host) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let pq = match url.query().filter(|q| !q.is_empty()) {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };

    match segments.as_slice() {
        ["works", "search"] if url.query().is_some() => Some(Mode::WorkList {
            path_with_query: pq,
            kind: ListKind::Works,
        }),
        ["works", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Work {
                id: (*id).to_string(),
            })
        }
        ["series", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::WorkList {
                path_with_query: format!("/series/{id}"),
                kind: ListKind::Works,
            })
        }
        ["tags", _, "works"] => Some(Mode::WorkList {
            path_with_query: pq,
            kind: ListKind::Works,
        }),
        ["users", user] | ["users", user, "profile"] if !user.is_empty() => Some(Mode::UserHome {
            path_prefix: format!("/users/{user}"),
        }),
        ["users", user, "pseuds", pseud] | ["users", user, "pseuds", pseud, "profile"]
            if !user.is_empty() && !pseud.is_empty() =>
        {
            Some(Mode::UserHome {
                path_prefix: format!("/users/{user}/pseuds/{pseud}"),
            })
        }
        ["users", _, "works"] | ["users", _, "pseuds", _, "works"] => Some(Mode::WorkList {
            path_with_query: pq,
            kind: ListKind::Works,
        }),
        ["users", _, "series"] | ["users", _, "pseuds", _, "series"] => Some(Mode::WorkList {
            path_with_query: pq,
            kind: ListKind::Series,
        }),
        ["users", _, "bookmarks"] | ["users", _, "pseuds", _, "bookmarks"] => {
            Some(Mode::WorkList {
                path_with_query: pq,
                kind: ListKind::Bookmarks,
            })
        }
        ["users", _, "subscriptions"] => Some(Mode::WorkList {
            path_with_query: pq,
            kind: ListKind::Subscriptions,
        }),
        _ => None,
    }
}

async fn try_login(ctx: &Ctx<'_>) -> Result<()> {
    ctx.client
        .set_cookie(ROOT, "view_adult=true; Domain=.archiveofourown.org; Path=/");

    if ctx.client.cookie_value(ROOT, "remember_user_token").is_some() {
        return Ok(());
    }
    let username = ctx
        .config
        .extractor_value("ao3", "username")
        .and_then(Value::as_str)
        .unwrap_or("");
    let password = ctx
        .config
        .extractor_value("ao3", "password")
        .and_then(Value::as_str)
        .unwrap_or("");
    if username.is_empty() || password.is_empty() {
        return Ok(());
    }
    let login_url = format!("{ROOT}/users/login");
    let page = ctx.client.get_text(&login_url, &[]).await?;
    let form_slice = page
        .split_once(r#"id="loginform""#)
        .map(|(_, r)| r)
        .unwrap_or(&page);
    let token = unescape_html(between(
        form_slice,
        r#" name="authenticity_token" value=""#,
        "\"",
    ));
    if token.is_empty() {
        bail!("ao3 authenticity_token not found");
    }
    ctx.client
        .post_form(
            &login_url,
            &[
                ("authenticity_token", token.as_str()),
                ("user[login]", username),
                ("user[password]", password),
                ("user[remember_me]", "1"),
                ("commit", "Log In"),
            ],
            &[],
        )
        .await?;
    Ok(())
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    unescape_html(out.trim())
}

fn parse_work_items(html: &str, work_id: &str, wanted_formats: &[String]) -> Result<Vec<MediaItem>> {
    if html.len() < 20_000 && html.contains(r#"<h2 class="landmark heading">Adult Content Warning</"#) {
        bail!("ao3 work {work_id} gated behind Adult Content warning");
    }
    let dl_block = between(html, r#" class="download""#, "</ul>");
    let mut fmts: BTreeMap<String, String> = BTreeMap::new();
    for chunk in dl_block.split(r#" href=""#).skip(1) {
        let inside = chunk.split("</").next().unwrap_or("");
        if let Some((path, kind)) = inside.rsplit_once(r#"">"#) {
            fmts.insert(kind.trim().to_ascii_lowercase(), unescape_html(path));
        }
    }

    let title = strip_html_tags(between(html, r#" class="title heading">"#, "</h2>"));
    let author = strip_html_tags(between(html, r#" class="byline heading">"#, "</h3>"));

    let mut items = Vec::new();
    for fmt in wanted_formats {
        let Some(rel) = fmts.get(fmt) else {
            continue;
        };
        let dl_url = join_url(ROOT, rel);
        let ext = extension_from_url(&dl_url).unwrap_or_else(|| fmt.clone());
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "ao3".into());
        fields.insert("id".into(), work_id.to_string());
        if !title.is_empty() {
            fields.insert("title".into(), title.clone());
        }
        if !author.is_empty() {
            fields.insert("author".into(), author.clone());
        }
        fields.insert(
            "filename".into(),
            if title.is_empty() {
                work_id.to_string()
            } else {
                format!("{work_id} {title}")
            },
        );
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: dl_url,
            fields,
            referer: Some(format!("{ROOT}/works/{work_id}")),
        });
    }
    Ok(items)
}

fn extract_listing_urls(html: &str, kind: ListKind) -> (Vec<String>, Option<String>) {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let needle = match kind {
        ListKind::Works => r#"<li id="work_"#,
        ListKind::Series => r#"<li id="series_"#,
        ListKind::Bookmarks => r#"<span class="count"><a href="/"#,
        ListKind::Subscriptions => "<dt>\n<a href=\"/",
    };

    for chunk in html.split(needle).skip(1) {
        let val = chunk.split('"').next().unwrap_or("");
        if val.is_empty() {
            continue;
        }
        let target = match kind {
            ListKind::Works => format!("{ROOT}/works/{val}"),
            ListKind::Series => format!("{ROOT}/series/{val}"),
            ListKind::Bookmarks => {
                let trimmed = val.rsplit_once('/').map(|(l, _)| l).unwrap_or(val);
                if trimmed.starts_with("works/") || trimmed.starts_with("series/") || trimmed.starts_with("users/") {
                    format!("{ROOT}/{trimmed}")
                } else {
                    continue;
                }
            }
            ListKind::Subscriptions => {
                if val.starts_with("works/") || val.starts_with("series/") || val.starts_with("users/") {
                    format!("{ROOT}/{val}")
                } else {
                    continue;
                }
            }
        };
        if seen.insert(target.clone()) {
            urls.push(target);
        }
    }

    let next_raw = {
        let r = between(html, r#"<a rel="next" href=""#, "\"");
        if !r.is_empty() {
            r
        } else {
            between(html, r#"<li class="next"><a href=""#, "\"")
        }
    };
    let next = (!next_raw.is_empty()).then(|| unescape_html(next_raw));
    (urls, next)
}

#[async_trait]
impl Extractor for Ao3Extractor {
    fn name(&self) -> &'static str {
        "Archive of Our Own"
    }

    fn category(&self) -> &'static str {
        "ao3"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported AO3 URL"))?;
        try_login(ctx).await?;

        let formats: Vec<String> = ctx
            .config
            .extractor_value("ao3", "formats")
            .and_then(|v| {
                v.as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.to_ascii_lowercase())
                            .collect()
                    })
                    .or_else(|| {
                        v.as_str().map(|s| {
                            s.to_ascii_lowercase()
                                .replace(' ', "")
                                .split(',')
                                .filter(|p| !p.is_empty())
                                .map(str::to_string)
                                .collect()
                        })
                    })
            })
            .unwrap_or_else(|| vec!["pdf".to_string()]);

        match mode {
            Mode::Work { id } => {
                let work_url = format!("{ROOT}/works/{id}");
                let (html, final_url) = ctx.client.get_text_final(&work_url, &[]).await?;
                if final_url.as_str().ends_with("/users/login?restricted=true") {
                    bail!("ao3 work {id} requires login to access member-only works");
                }
                Ok(Extraction {
                    items: parse_work_items(&html, &id, &formats)?,
                    queue: Vec::new(),
                })
            }
            Mode::UserHome { path_prefix } => Ok(Extraction {
                items: Vec::new(),
                queue: vec![
                    format!("{ROOT}{path_prefix}/works"),
                    format!("{ROOT}{path_prefix}/series"),
                ],
            }),
            Mode::WorkList {
                path_with_query,
                kind,
            } => {
                let mut curr = Some(path_with_query);
                let mut visited = HashSet::new();
                let mut queue = Vec::new();
                let mut seen_urls = HashSet::new();
                while let Some(rel_path) = curr {
                    let full = join_url(ROOT, &rel_path);
                    if !visited.insert(full.clone()) || visited.len() > 200 {
                        break;
                    }
                    let html = ctx.client.get_text(&full, &[]).await?;
                    let (links, next) = extract_listing_urls(&html, kind);
                    for link in links {
                        if seen_urls.insert(link.clone()) {
                            queue.push(link);
                        }
                    }
                    curr = next;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }


    fn directory_format(&self) -> &'static str {
        "{category}/{author}"
    }

    fn filename_format(&self) -> &'static str {
        "{id} {title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}.{extension}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://archiveofourown.org/works/12345",
            "https://archiveofourown.org/series/999",
            "https://archiveofourown.org/tags/Sample/works",
            "https://archiveofourown.org/users/alice/bookmarks",
            "https://archiveofourown.org/users/alice/subscriptions",
            "https://ao3.org/works/search?work_search[query]=test",
        ] {
            assert!(Ao3Extractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_work_downloads_and_works_list() {
        let html = r#"
            <h2 class="title heading">Test Story</h2>
            <h3 class="byline heading"><a>Alice</a></h3>
            <ul class="download">
                <li><a href="/downloads/123/Story.pdf?updated_at=100">PDF</a></li>
                <li><a href="/downloads/123/Story.epub?updated_at=100">EPUB</a></li>
            </ul>
        "#;
        let items = parse_work_items(html, "123", &["pdf".into(), "epub".into()]).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://archiveofourown.org/downloads/123/Story.pdf?updated_at=100");
        assert_eq!(items[1].fields.get("extension").map(String::as_str), Some("epub"));

        let list_html = r#"<ol><li id="work_111">a</li><li id="work_222">b</li></ol><a rel="next" href="/series/99?page=2">Next</a>"#;
        let (links, next) = extract_listing_urls(list_html, ListKind::Works);
        assert_eq!(
            links,
            vec![
                "https://archiveofourown.org/works/111",
                "https://archiveofourown.org/works/222",
            ]
        );
        assert_eq!(next.as_deref(), Some("/series/99?page=2"));

        let sub_html = "<dl><dt>\n<a href=\"/works/555\">My Sub</a></dt></dl>";
        let (sub_links, _) = extract_listing_urls(sub_html, ListKind::Subscriptions);
        assert_eq!(sub_links, vec!["https://archiveofourown.org/works/555"]);
    }
}
