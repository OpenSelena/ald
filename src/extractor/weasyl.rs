use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{extension_from_url, join_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.weasyl.com";

enum Mode {
    Submission { id: String },
    Journal { id: String },
    Folder { user: String, folder_id: String },
    User { user: String },
    Favorites { target: FavoritesTarget },
}

enum FavoritesTarget {
    UserId(String),
    User(String),
}

pub struct WeasylExtractor;

fn fav_sub_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"/submissions/(\d+)"#).unwrap())
}

fn nextid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"\?[^\s"']*nextid=(\d+)"#).unwrap())
}

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("weasyl.com") | Some("www.weasyl.com")
    )
}

fn strip_tilde(user: &str) -> String {
    user.strip_prefix('~').unwrap_or(user).to_string()
}

fn query_param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty())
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
        ["submissions", id, ..] | ["submission", id, ..] | ["view", id, ..]
            if id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Submission {
                id: (*id).to_string(),
            })
        }
        [user, "submissions", id, ..]
            if user.starts_with('~') && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Submission {
                id: (*id).to_string(),
            })
        }
        ["journal", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => Some(Mode::Journal {
            id: (*id).to_string(),
        }),
        ["journals", user, ..] if !user.is_empty() => Some(Mode::Journal {
            id: strip_tilde(user),
        }),
        [user, "journals", id, ..]
            if user.starts_with('~') && id.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Journal {
                id: (*id).to_string(),
            })
        }
        ["favorites"] => query_param(url, "userid").map(|uid| Mode::Favorites {
            target: FavoritesTarget::UserId(uid),
        }),
        ["favorites", user] => Some(Mode::Favorites {
            target: FavoritesTarget::User(strip_tilde(user)),
        }),
        [user, "favorites"] if user.starts_with('~') => Some(Mode::Favorites {
            target: FavoritesTarget::User(strip_tilde(user)),
        }),
        ["submissions", user] | [user, "submissions"] => {
            let clean = strip_tilde(user);
            if let Some(folder_id) = query_param(url, "folderid") {
                Some(Mode::Folder {
                    user: clean,
                    folder_id,
                })
            } else {
                Some(Mode::User { user: clean })
            }
        }
        ["profile", user] => Some(Mode::User {
            user: strip_tilde(user),
        }),
        [user] if user.starts_with('~') && user.len() > 1 => Some(Mode::User {
            user: strip_tilde(user),
        }),
        _ => None,
    }
}

fn api_headers(ctx: &Ctx<'_>) -> Vec<(&'static str, String)> {
    let mut headers = vec![(
        "User-Agent",
        concat!("ald/", env!("CARGO_PKG_VERSION")).to_string(),
    )];
    if let Some(key) = ctx
        .config
        .extractor_value("weasyl", "api-key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        headers.push(("X-Weasyl-API-Key", key.to_string()));
    }
    headers
}

fn parse_submission_items(sub: &Value, id_hint: &str) -> Vec<MediaItem> {
    let id = sub
        .get("submitid")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| id_hint.to_string());
    let title = sub
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = sub
        .get("owner_login")
        .or_else(|| sub.get("owner"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let date = sub
        .get("posted_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut urls = Vec::new();
    for ptr in ["/media/submission", "/media/cover"] {
        if let Some(arr) = sub.pointer(ptr).and_then(Value::as_array) {
            for entry in arr {
                if let Some(u) = entry.get("url").and_then(Value::as_str) {
                    if !u.is_empty() {
                        urls.push(join_url(ROOT, u));
                    }
                }
            }
        }
        if !urls.is_empty() {
            break;
        }
    }

    let count = urls.len();
    let mut items = Vec::with_capacity(count);
    for (idx, media_url) in urls.into_iter().enumerate() {
        let num = idx + 1;
        let ext = extension_from_url(&media_url).unwrap_or_else(|| "jpg".to_string());
        let filename = if count == 1 {
            format!("weasyl_{id}")
        } else {
            format!("weasyl_{id}_{num:02}")
        };
        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "weasyl".into());
        fields.insert("id".into(), id.clone());
        fields.insert("submitid".into(), id.clone());
        fields.insert("owner_login".into(), user.clone());
        fields.insert("title".into(), title.clone());
        fields.insert("user".into(), user.clone());
        fields.insert("date".into(), date.clone());
        fields.insert("num".into(), num.to_string());
        fields.insert("count".into(), count.to_string());
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), ext);
        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(format!("{ROOT}/submissions/{id}")),
        });
    }
    items
}

fn parse_journal_items(journal: &Value, id: &str) -> Vec<MediaItem> {
    let title = journal
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let user = journal
        .get("owner_login")
        .or_else(|| journal.get("owner"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let display = journal
        .get("owner")
        .and_then(Value::as_str)
        .unwrap_or(user.as_str())
        .to_string();
    let content = journal
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let date = journal
        .get("posted_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    // gallery-dl saves the journal body itself (`Message.Url` + `html`), so a
    // journal without images is still one file.
    let mut fields = BTreeMap::new();
    fields.insert("category".into(), "weasyl".into());
    fields.insert("id".into(), format!("journal_{id}"));
    fields.insert("journalid".into(), id.to_string());
    fields.insert("owner_login".into(), user.clone());
    fields.insert("_filename_format".into(), "{journalid} {title}.{extension}".into());
    fields.insert("_archive_format".into(), "{journalid}".into());
    fields.insert("title".into(), title.clone());
    fields.insert("user".into(), display);
    if !date.is_empty() {
        fields.insert("date".into(), date);
    }
    fields.insert("num".into(), "1".into());
    fields.insert("count".into(), "1".into());
    fields.insert("extension".into(), "html".into());
    fields.insert("filename".into(), format!("weasyl_journal_{id}"));
    vec![MediaItem {
        url: format!("text:{content}"),
        fields,
        referer: Some(format!("{ROOT}/journal/{id}")),
    }]
}

fn scrape_submission_links(html: &str, seen: &mut HashSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    for caps in fav_sub_re().captures_iter(html) {
        let sid = &caps[1];
        if seen.insert(sid.to_string()) {
            out.push(format!("{ROOT}/submissions/{sid}"));
        }
    }
    out
}

#[async_trait]
impl Extractor for WeasylExtractor {
    fn name(&self) -> &'static str {
        "Weasyl"
    }

    fn category(&self) -> &'static str {
        "weasyl"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported weasyl URL"))?;
        let hdr_owned = api_headers(ctx);
        let hdr_refs: Vec<(&str, &str)> =
            hdr_owned.iter().map(|(k, v)| (*k, v.as_str())).collect();

        match mode {
            Mode::Submission { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{ROOT}/api/submissions/{id}/view"), &hdr_refs)
                    .await?;
                Ok(Extraction {
                    items: parse_submission_items(&data, &id),
                    queue: Vec::new(),
                })
            }
            Mode::Journal { id } => {
                let data = ctx
                    .client
                    .get_json(&format!("{ROOT}/api/journals/{id}/view"), &hdr_refs)
                    .await?;
                Ok(Extraction {
                    items: parse_journal_items(&data, &id),
                    queue: Vec::new(),
                })
            }
            Mode::User { user } | Mode::Folder { user, .. } => {
                let folder_id = match parse_mode(&url) {
                    Some(Mode::Folder { folder_id, .. }) => Some(folder_id),
                    _ => None,
                };
                let enc_user = utf8_percent_encode(&user, NON_ALPHANUMERIC).to_string();
                let mut nextid = String::new();
                let mut queue = Vec::new();

                for _ in 0..200 {
                    let mut api_url = format!("{ROOT}/api/users/{enc_user}/gallery");
                    let mut sep = '?';
                    if !nextid.is_empty() {
                        api_url.push(sep);
                        api_url.push_str("nextid=");
                        api_url.push_str(&nextid);
                        sep = '&';
                    }
                    if let Some(ref fid) = folder_id {
                        api_url.push(sep);
                        api_url.push_str("folderid=");
                        api_url.push_str(fid);
                    }
                    let resp = ctx.client.get_json(&api_url, &hdr_refs).await?;
                    let subs = resp
                        .get("submissions")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if subs.is_empty() {
                        break;
                    }
                    for s in subs {
                        if let Some(sid) = s.get("submitid").and_then(|v| {
                            v.as_u64()
                                .map(|n| n.to_string())
                                .or_else(|| v.as_str().map(str::to_string))
                        }) {
                            queue.push(format!("{ROOT}/submissions/{sid}"));
                        }
                    }
                    let next = resp
                        .get("nextid")
                        .and_then(|v| {
                            v.as_u64()
                                .map(|n| n.to_string())
                                .or_else(|| v.as_str().map(str::to_string))
                        })
                        .unwrap_or_default();
                    if next.is_empty() || next == nextid {
                        break;
                    }
                    nextid = next;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Favorites { target } => {
                let base_url = match target {
                    FavoritesTarget::UserId(uid) => format!("{ROOT}/favorites?userid={uid}"),
                    FavoritesTarget::User(user) => {
                        let enc = utf8_percent_encode(&user, NON_ALPHANUMERIC).to_string();
                        format!("{ROOT}/favorites/{enc}")
                    }
                };
                let mut nextid = String::new();
                let mut seen = HashSet::new();
                let mut queue = Vec::new();
                for _ in 0..100 {
                    let page_url = if nextid.is_empty() {
                        base_url.clone()
                    } else if base_url.contains('?') {
                        format!("{base_url}&nextid={nextid}")
                    } else {
                        format!("{base_url}?nextid={nextid}")
                    };
                    let html = ctx.client.get_text(&page_url, &hdr_refs).await?;
                    let found = scrape_submission_links(&html, &mut seen);
                    if found.is_empty() {
                        break;
                    }
                    queue.extend(found);
                    let next = nextid_re()
                        .captures(&html)
                        .map(|c| c[1].to_string())
                        .unwrap_or_default();
                    if next.is_empty() || next == nextid {
                        break;
                    }
                    nextid = next;
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }
    fn directory_format(&self) -> &'static str {
        "{category}/{owner_login}"
    }

    fn filename_format(&self) -> &'static str {
        "{submitid} {title}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{submitid}"
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn journal_saves_content_as_html() {
        let journal = json!({
            "journalid": 12345,
            "title": "Last Call",
            "owner": "Silvixen",
            "owner_login": "silvixen",
            "content": "<p>hello</p>",
            "posted_at": "2019-02-15T00:00:42Z"
        });
        let items = parse_journal_items(&journal, "12345");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "text:<p>hello</p>");
        assert_eq!(items[0].fields["owner_login"], "silvixen");
        assert_eq!(items[0].fields["extension"], "html");
        assert_eq!(items[0].fields["user"], "Silvixen");
    }

    #[test]
    fn route_matching() {
        let cases = [
            "https://www.weasyl.com/submissions/123456/artwork",
            "https://www.weasyl.com/~alice/submissions/123456/artwork",
            "https://www.weasyl.com/view/123456/artwork",
            "https://www.weasyl.com/journal/7777/notes",
            "https://www.weasyl.com/~alice/journals/7777",
            "https://www.weasyl.com/~alice",
            "https://www.weasyl.com/submissions/alice?folderid=42",
            "https://www.weasyl.com/favorites?userid=99",
            "https://www.weasyl.com/favorites/alice",
        ];
        for raw in cases {
            assert!(parse_mode(&Url::parse(raw).unwrap()).is_some(), "{raw}");
        }
    }

    #[test]
    fn submission_and_favorites_parsing() {
        let sub = json!({
            "submitid": 5555,
            "title": "Forest Dragon",
            "owner": "alice",
            "posted_at": "2024-05-01T00:00:00Z",
            "media": {
                "submission": [{ "url": "https://cdn.weasyl.com/~alice/submissions/5555/img.png" }]
            }
        });
        let items = parse_submission_items(&sub, "5555");
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].url,
            "https://cdn.weasyl.com/~alice/submissions/5555/img.png"
        );
        assert_eq!(items[0].fields["filename"], "weasyl_5555");
        assert_eq!(items[0].fields["extension"], "png");

        let html = r#"<a href="/~alice/submissions/101/one">1</a><a href="/submissions/202/two">2</a>"#;
        let mut seen = HashSet::new();
        let links = scrape_submission_links(html, &mut seen);
        assert_eq!(
            links,
            vec![
                "https://www.weasyl.com/submissions/101",
                "https://www.weasyl.com/submissions/202",
            ]
        );
    }
}
