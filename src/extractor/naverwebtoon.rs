use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

use crate::extractor::{between, extension_from_url, unescape_html, Ctx, Extraction, Extractor, MediaItem};

const ROOT: &str = "https://comic.naver.com";

#[derive(Debug, Clone)]
enum Mode {
    Episode {
        section: String,
        title_id: String,
        episode: String,
    },
    Comic {
        title_id: String,
        start_page: u32,
        sort: String,
        fallback_section: String,
    },
}

pub struct NaverWebtoonExtractor;

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.is_empty())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "comic.naver.com" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let [section @ ("webtoon" | "challenge" | "bestChallenge"), page_kind] = segments.as_slice()
    else {
        return None;
    };
    let title_id = query_param(url, "titleId")?;

    match *page_kind {
        "detail" | "detail.nhn" => {
            let episode = query_param(url, "no")?;
            Some(Mode::Episode {
                section: (*section).to_string(),
                title_id,
                episode,
            })
        }
        "list" | "list.nhn" => {
            let start_page = query_param(url, "page")
                .and_then(|p| p.parse::<u32>().ok())
                .unwrap_or(1)
                .max(1);
            let sort = query_param(url, "sort").unwrap_or_else(|| "ASC".to_string());
            Some(Mode::Comic {
                title_id,
                start_page,
                sort,
                fallback_section: (*section).to_string(),
            })
        }
        _ => None,
    }
}

fn extract_episode_items(
    html: &str,
    title_id: &str,
    episode: &str,
    page_url: &str,
) -> Vec<MediaItem> {
    let mut comic = unescape_html(between(html, r#"titleName: ""#, "\""));
    if comic.is_empty() {
        comic = unescape_html(between(html, r#"property="og:title" content=""#, "\""));
    }
    let title = unescape_html(between(html, r#""subtitle":""#, "\""));

    let view_area = between(html, r#"id="comic_view_area""#, "</div>");
    let mut items = Vec::new();
    for chunk in view_area.split("<img ").skip(1) {
        let tag = chunk.split('>').next().unwrap_or("");
        let img_url = unescape_html(between(tag, r#"src=""#, "\""));
        if img_url.is_empty() || img_url.contains("/static/") {
            continue;
        }
        let num = items.len() + 1;
        let ext = extension_from_url(&img_url).unwrap_or_else(|| "jpg".to_string());
        let ep_padded = match episode.parse::<u32>() {
            Ok(n) => format!("{n:03}"),
            Err(_) => episode.to_string(),
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "naver-webtoon".into());
        fields.insert("title_id".into(), title_id.to_string());
        fields.insert("episode".into(), episode.to_string());
        if !comic.is_empty() {
            fields.insert("comic".into(), comic.clone());
        }
        if !title.is_empty() {
            fields.insert("title".into(), title.clone());
        }
        fields.insert("num".into(), num.to_string());
        fields.insert("filename".into(), format!("{ep_padded}-{num:02}"));
        fields.insert("extension".into(), ext);

        items.push(MediaItem {
            url: img_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    items
}

fn level_code_to_section(code: &str, fallback: &str) -> String {
    if code.is_empty() {
        return fallback.to_string();
    }
    code.to_ascii_lowercase().replacen("_c", "C", 1)
}

#[async_trait]
impl Extractor for NaverWebtoonExtractor {
    fn name(&self) -> &'static str {
        "Naver Webtoon"
    }

    fn category(&self) -> &'static str {
        "naver-webtoon"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{comic}"
    }

    fn filename_format(&self) -> &'static str {
        "{episode:>03}-{num:>02}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{title_id}_{episode}_{num}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode =
            parse_mode(&url).ok_or_else(|| anyhow!("unsupported Naver Webtoon URL: {url}"))?;

        match mode {
            Mode::Episode {
                section,
                title_id,
                episode,
            } => {
                let page_url = format!("{ROOT}/{section}/detail?titleId={title_id}&no={episode}");
                let html = ctx.client.get_text(&page_url, &[]).await?;
                let items = extract_episode_items(&html, &title_id, &episode, &page_url);
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
            Mode::Comic {
                title_id,
                start_page,
                sort,
                fallback_section,
            } => {
                let mut page = start_page;
                let mut seen_pages = HashSet::new();
                let mut queue = Vec::new();
                loop {
                    if !seen_pages.insert(page) {
                        break;
                    }
                    let api_url = format!(
                        "{ROOT}/api/article/list?titleId={title_id}&page={page}&sort={sort}"
                    );
                    let data = ctx
                        .client
                        .get_json(
                            &api_url,
                            &[("Accept", "application/json, text/plain, */*")],
                        )
                        .await?;
                    let level = data
                        .get("webtoonLevelCode")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let section = level_code_to_section(level, &fallback_section);
                    let tid = data
                        .get("titleId")
                        .and_then(|v| {
                            v.as_u64()
                                .map(|n| n.to_string())
                                .or_else(|| v.as_str().map(str::to_string))
                        })
                        .unwrap_or_else(|| title_id.clone());

                    if let Some(articles) = data.get("articleList").and_then(Value::as_array) {
                        for art in articles {
                            if let Some(no) = art.get("no").and_then(Value::as_u64) {
                                queue.push(format!("{ROOT}/{section}/detail?titleId={tid}&no={no}"));
                            }
                        }
                    }

                    let Some(next) = data
                        .pointer("/pageInfo/nextPage")
                        .and_then(Value::as_u64)
                        .filter(|&n| n > 0)
                    else {
                        break;
                    };
                    page = next as u32;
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
    fn parses_naver_webtoon_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://comic.naver.com/webtoon/detail?titleId=12345&no=7").unwrap()),
            Some(Mode::Episode { section, title_id, episode })
                if section == "webtoon" && title_id == "12345" && episode == "7"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://comic.naver.com/bestChallenge/list?titleId=99&page=2").unwrap()),
            Some(Mode::Comic { title_id, start_page: 2, .. }) if title_id == "99"
        ));
    }

    #[test]
    fn extracts_episode_images_and_skips_static() {
        let html = r#"
titleName: "Tower of Rust",
"subtitle":"Ep. 7"
<div id="comic_view_area">
  <img src="https://image-comic.pstatic.net/static/loading.png">
  <img src="https://image-comic.pstatic.net/webtoon/12345/7/page_01.jpg">
  <img src="https://image-comic.pstatic.net/webtoon/12345/7/page_02.jpg">
</div>
"#;
        let items = extract_episode_items(
            html,
            "12345",
            "7",
            "https://comic.naver.com/webtoon/detail?titleId=12345&no=7",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://image-comic.pstatic.net/webtoon/12345/7/page_01.jpg"
        );
        assert_eq!(items[0].fields["comic"], "Tower of Rust");
        assert_eq!(items[0].fields["title"], "Ep. 7");
        assert_eq!(items[1].fields["filename"], "007-02");
    }

    #[test]
    fn converts_level_codes() {
        assert_eq!(level_code_to_section("WEBTOON", "webtoon"), "webtoon");
        assert_eq!(
            level_code_to_section("BEST_CHALLENGE", "webtoon"),
            "bestChallenge"
        );
    }
}
