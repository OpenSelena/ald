use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://www.webtoons.com";
const AGE_GATE_COOKIE: &str =
    "atGDPR=AD_CONSENT; needCCPA=false; needCOPPA=false; needGDPR=false; pagGDPR=true; ageGatePass=true";

enum Mode {
    Episode {
        lang: String,
        genre: String,
        comic: String,
        title_no: String,
        episode_no: String,
        page_url: String,
    },
    Comic {
        base_path: String,
        title_no: String,
        start_page: u32,
    },
    Artist {
        lang: String,
        artist: String,
    },
}

pub struct WebtoonsExtractor;

fn is_host(url: &Url) -> bool {
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("webtoons.com") | Some("www.webtoons.com")
    )
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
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
        [lang, genre, comic, _, "viewer"] => {
            let title_no = query_param(url, "title_no")?;
            let episode_no = query_param(url, "episode_no")?;
            Some(Mode::Episode {
                lang: (*lang).to_string(),
                genre: (*genre).to_string(),
                comic: (*comic).to_string(),
                title_no,
                episode_no,
                page_url: url.to_string(),
            })
        }
        [lang, genre, comic, "list"] => {
            let title_no = query_param(url, "title_no")?;
            let start_page = query_param(url, "page")
                .and_then(|p| p.parse::<u32>().ok())
                .unwrap_or(1);
            Some(Mode::Comic {
                base_path: format!("/{lang}/{genre}/{comic}"),
                title_no,
                start_page,
            })
        }
        ["p", "community", lang, "u", artist] => Some(Mode::Artist {
            lang: (*lang).to_string(),
            artist: (*artist).to_string(),
        }),
        _ => None,
    }
}

fn og_content(html: &str, prop: &str) -> String {
    let needle = format!("property=\"{prop}\" content=\"");
    let Some(start) = html.find(&needle).map(|p| p + needle.len()) else {
        return String::new();
    };
    let rest = &html[start..];
    let Some(end) = rest.find('"') else {
        return String::new();
    };
    rest[..end]
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn parse_episode_images(html: &str, original_quality: bool) -> Vec<String> {
    let marker = "class=\"_images\" data-url=\"";
    let mut urls = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find(marker) {
        let after = &rest[pos + marker.len()..];
        let Some(end) = after.find('"') else { break };
        let raw = after[..end].replace("&amp;", "&");
        let url = if original_quality {
            raw.split('?').next().unwrap_or(&raw).to_string()
        } else {
            raw
        };
        let normalized = if url.starts_with("http") {
            url
        } else if let Some(s) = url.strip_prefix("//") {
            format!("https://{s}")
        } else {
            format!("{ROOT}{url}")
        };
        urls.push(normalized);
        rest = &after[end..];
    }
    urls
}

fn parse_comic_episodes(html: &str) -> Vec<String> {
    let scope = match html.find("id=\"_listUl\"") {
        Some(pos) => html[pos..].split("</ul>").next().unwrap_or(html),
        None => html,
    };
    let mut urls = Vec::new();
    let mut rest = scope;
    while let Some(pos) = rest.find("href=\"") {
        let after = &rest[pos + 6..];
        let Some(end) = after.find('"') else { break };
        let href = after[..end].replace("&amp;", "&");
        if href.contains("/viewer?") && href.contains("episode_no=") {
            let abs = if href.starts_with("http") {
                href
            } else {
                format!("{ROOT}{href}")
            };
            if !urls.contains(&abs) {
                urls.push(abs);
            }
        }
        rest = &after[end..];
    }
    urls
}

fn language_name(lang: &str) -> &'static str {
    match lang.to_ascii_lowercase().as_str() {
        "es" | "spanish" => "SPANISH",
        "fr" | "french" => "FRENCH",
        "de" | "german" => "GERMAN",
        "id" | "indonesian" => "INDONESIAN",
        "th" | "thai" => "THAI",
        "zh-hant" | "zh-hans" | "zh" | "chinese" => "CHINESE",
        "ko" | "korean" => "KOREAN",
        "ja" | "japanese" => "JAPANESE",
        _ => "ENGLISH",
    }
}

fn parse_creator_id(html: &str) -> Option<String> {
    for marker in ["\\\"creatorId\\\":\\\"", "\"creatorId\":\""] {
        if let Some(pos) = html.find(marker) {
            let rest = &html[pos + marker.len()..];
            let end = rest.find(['\\', '"']).unwrap_or(rest.len());
            let val = &rest[..end];
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn parse_creator_titles(data: &Value) -> Vec<String> {
    let mut queue = Vec::new();
    if let Some(titles) = data.pointer("/result/titles").and_then(Value::as_array) {
        for item in titles {
            if let Some(path) = item.pointer("/extra/episodeListPath").and_then(Value::as_str) {
                let abs = if path.starts_with("http://") || path.starts_with("https://") {
                    path.to_string()
                } else {
                    format!("{ROOT}{path}")
                };
                if !queue.contains(&abs) {
                    queue.push(abs);
                }
            }
        }
    }
    queue
}

#[async_trait]
impl Extractor for WebtoonsExtractor {
    fn name(&self) -> &'static str {
        "Webtoons"
    }

    fn category(&self) -> &'static str {
        "webtoons"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported webtoons URL"))?;
        match mode {
            Mode::Comic {
                base_path,
                title_no,
                start_page,
            } => {
                let mut queue = Vec::new();
                for page_no in (start_page..).take(200) {
                    let path = format!("{base_path}/list?title_no={title_no}&page={page_no}");
                    let html = ctx
                        .client
                        .get_text(&format!("{ROOT}{path}"), &[("Cookie", AGE_GATE_COOKIE)])
                        .await?;
                    let eps = parse_comic_episodes(&html);
                    if eps.is_empty() {
                        break;
                    }
                    for ep in eps {
                        if !queue.contains(&ep) {
                            queue.push(ep);
                        }
                    }
                    let next_path = format!("title_no={title_no}&page={}", page_no + 1);
                    if !html.contains(&next_path) {
                        break;
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Episode {
                lang,
                genre,
                comic,
                title_no,
                episode_no,
                page_url,
            } => {
                let html = ctx
                    .client
                    .get_text(&page_url, &[("Cookie", AGE_GATE_COOKIE)])
                    .await?;
                let original = ctx
                    .config
                    .extractor_value("webtoons", "quality")
                    .and_then(|v| v.as_str())
                    .map(|q| q == "original")
                    .unwrap_or(true);
                let title = og_content(&html, "og:title");
                let imgs = parse_episode_images(&html, original);
                let total = imgs.len();
                let mut items = Vec::with_capacity(total);
                for (idx, img_url) in imgs.into_iter().enumerate() {
                    let num = idx + 1;
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "webtoons".into());
                    fields.insert("lang".into(), lang.clone());
                    fields.insert("genre".into(), genre.clone());
                    fields.insert("comic".into(), comic.clone());
                    fields.insert("title_no".into(), title_no.clone());
                    fields.insert("episode_no".into(), episode_no.clone());
                    fields.insert("title".into(), title.clone());
                    fields.insert("id".into(), format!("{title_no}_{episode_no}_{num}"));
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), total.to_string());
                    fields.insert("filename".into(), format!("{episode_no}-{num:02}"));
                    fields.insert(
                        "extension".into(),
                        extension_from_url(&img_url).unwrap_or_else(|| "jpg".into()),
                    );
                    items.push(MediaItem {
                        url: img_url,
                        fields,
                        referer: Some(format!("{ROOT}/")),
                    });
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Artist { lang, artist } => {
                let language = language_name(&lang);
                let html = ctx
                    .client
                    .get_text(
                        &format!("{ROOT}/p/community/{lang}/u/{artist}"),
                        &[("Cookie", AGE_GATE_COOKIE)],
                    )
                    .await?;
                let creator_id = parse_creator_id(&html)
                    .ok_or_else(|| anyhow!("webtoons creatorId not found for {artist}"))?;
                let api_url = format!(
                    "{ROOT}/p/community/api/v1/creator/{creator_id}/titles?language={language}&nextSize=50"
                );
                let data = ctx
                    .client
                    .get_json(&api_url, &[("Accept", "application/json"), ("language", language)])
                    .await?;
                let queue = parse_creator_titles(&data);
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{comic}"
    }

    fn filename_format(&self) -> &'static str {
        "{episode_no}-{num:>02}{type:?-//}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{title_no}_{episode_no}_{num}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_webtoons_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://www.webtoons.com/en/action/solo/ep-1/viewer?title_no=10&episode_no=1").unwrap()),
            Some(Mode::Episode { title_no, episode_no, .. }) if title_no == "10" && episode_no == "1"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.webtoons.com/en/action/solo/list?title_no=10").unwrap()),
            Some(Mode::Comic { title_no, start_page: 1, .. }) if title_no == "10"
        ));
        assert!(!matches!(
            parse_mode(&Url::parse("https://www.webtoons.com/en/p/community/es/u/artistname").unwrap()),
            Some(Mode::Artist { .. })
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://www.webtoons.com/p/community/es/u/artistname").unwrap()),
            Some(Mode::Artist { lang, artist }) if lang == "es" && artist == "artistname"
        ));
    }

    #[test]
    fn parses_creator_id_and_titles() {
        let html = r#"<script>self.__next_f.push("{\"creatorId\":\"cr_123\"}")</script>"#;
        assert_eq!(parse_creator_id(html).as_deref(), Some("cr_123"));
        let data = serde_json::json!({
            "result": {
                "titles": [
                    {"extra": {"episodeListPath": "/en/comedy/demo/list?title_no=99"}}
                ]
            }
        });
        assert_eq!(
            parse_creator_titles(&data),
            vec!["https://www.webtoons.com/en/comedy/demo/list?title_no=99"]
        );
    }

    #[test]
    fn parses_episode_and_comic_html() {
        let ep_html = r#"<img class="_images" data-url="https://webtoon-phinf.pstatic.net/a.jpg?type=q90" />"#;
        let imgs = parse_episode_images(ep_html, true);
        assert_eq!(imgs, vec!["https://webtoon-phinf.pstatic.net/a.jpg"]);

        let list_html = r#"<ul id="_listUl"><li><a href="https://www.webtoons.com/en/a/b/ep1/viewer?title_no=1&amp;episode_no=1">Ep 1</a></li></ul>"#;
        let eps = parse_comic_episodes(list_html);
        assert_eq!(eps, vec!["https://www.webtoons.com/en/a/b/ep1/viewer?title_no=1&episode_no=1"]);
    }
}
