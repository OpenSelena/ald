use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    extension_from_url, timestamp_to_iso, Ctx, Extraction, Extractor, MediaItem,
};

const HOSTS: &[&str] = &[
    "mangapark.com",
    "mangapark.net",
    "mangapark.org",
    "mangapark.me",
    "mangapark.io",
    "mangapark.to",
    "comicpark.com",
    "comicpark.net",
    "comicpark.org",
    "comicpark.me",
    "comicpark.io",
    "comicpark.to",
    "readpark.com",
    "readpark.net",
    "readpark.org",
    "readpark.me",
    "readpark.io",
    "readpark.to",
    "parkmanga.com",
    "parkmanga.net",
    "parkmanga.org",
    "mpark.to",
];

const QUERY_COMIC_NODE: &str = r###"
query Get_comicNode($getComicNodeId: ID!) {
    get_comicNode(id: $getComicNodeId) {
        data {
            id
            name
            artists
            authors
            genres
        }
    }
}
"###;
const QUERY_CHAPTER_NODE: &str = r###"
query Get_chapterNode($getChapterNodeId: ID!) {
    get_chapterNode(id: $getChapterNodeId) {
        data {
            id
            dname
            lang
            sourceId
            srcTitle
            dateCreate
            comicNode{
                id
            }
            imageFile {
                urlList
            }
        }
    }
}
"###;
const QUERY_CHAPTER_LIST: &str = r###"
query Get_comicChapterList($comicId: ID!) {
    get_comicChapterList(comicId: $comicId) {
        data {
            id
            dname
            title
            lang
            urlPath
            srcTitle
            sourceId
            dateCreate
        }
    }
}
"###;
const QUERY_COMIC_SOURCES: &str = r###"
  query get_content_comic_sources($comicId: Int!, $dbStatuss: [String] = [], $userId: Int, $haveChapter: Boolean, $sortFor: String) {
    get_content_comic_sources(
      comicId: $comicId
      dbStatuss: $dbStatuss
      userId: $userId
      haveChapter: $haveChapter
      sortFor: $sortFor
    ) {

id
data{

  id

  dbStatus
  isNormal
  isHidden
  isDeleted

  lang name altNames authors artists

  release
  genres summary{code} extraInfo{code}

  urlCover600
  urlCover300
  urlCoverOri

  srcTitle srcColor

  chapterCount
  chapterNode_last {
    id
    data {
      dateCreate datePublic dateModify
      volume serial
      dname title
      urlPath
      userNode {
        id data {uniq name}
      }
    }
  }
}

    }
  }
"###;
const QUERY_SOURCE_CHAPTERS: &str = r###"
  query get_content_source_chapterList($sourceId: Int!) {
    get_content_source_chapterList(
      sourceId: $sourceId
    ) {

  id
  data {


  id
  sourceId

  dbStatus
  isNormal
  isHidden
  isDeleted
  isFinal

  dateCreate
  datePublic
  dateModify
  lang
  volume
  serial
  dname
  title
  urlPath

  srcTitle srcColor

  count_images

  stat_count_post_child
  stat_count_post_reply
  stat_count_views_login
  stat_count_views_guest

  userId
  userNode {

  id
  data {

id
name
uniq
avatarUrl
urlPath

verified
deleted
banned

dateCreate
dateOnline

stat_count_chapters_normal
stat_count_chapters_others

is_adm is_mod is_vip is_upr

  }

  }

  disqusId


  }

    }
  }
"###;

enum Mode {
    Chapter { root: String, chapter_id: String },
    Manga { root: String, manga_id: String },
}

pub struct MangaparkExtractor;

fn is_host(url: &Url) -> bool {
    let Some(host) = url.host_str().map(|h| h.trim_start_matches("www.").to_ascii_lowercase()) else {
        return false;
    };
    HOSTS.contains(&host.as_str())
}

fn root_from_url(url: &Url) -> String {
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("mangapark.net");
    format!("{scheme}://{host}")
}

fn parse_mode(url: &Url) -> Option<Mode> {
    if !is_host(url) {
        return None;
    }
    let root = root_from_url(url);
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        // /title/<slug>/<chapter_id>-...
        ["title", _, chap] => {
            let digits: String = chap.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                Some(Mode::Chapter {
                    root,
                    chapter_id: digits,
                })
            } else {
                None
            }
        }
        // /comic/<manga_id>/<slug>/<chap>-i<chapter_id>
        ["comic", _, _, chap] => {
            if let Some((_, id_part)) = chap.rsplit_once("-i") {
                let digits: String = id_part.chars().take_while(|c| c.is_ascii_digit()).collect();
                if !digits.is_empty() {
                    return Some(Mode::Chapter {
                        root,
                        chapter_id: digits,
                    });
                }
            }
            None
        }
        // /title/<manga_id>-... or /comic/<manga_id>[/slug]
        ["title" | "comic", slug, ..] => {
            let digits: String = slug.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                Some(Mode::Manga {
                    root,
                    manga_id: digits,
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

fn chapter_title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:vol(?:\.|ume)?\s*(\d+)\s*)?ch(?:\.|apter)?\s*(\d+)([^\s:]*)(?:\s*:\s*(.*))?$").unwrap()
    })
}

fn parse_chapter_title(dname: &str) -> (String, String, String, String) {
    if let Some(cap) = chapter_title_re().captures(dname.trim()) {
        (
            cap.get(1).map(|m| m.as_str()).unwrap_or("0").to_string(),
            cap.get(2).map(|m| m.as_str()).unwrap_or("0").to_string(),
            cap.get(3).map(|m| m.as_str()).unwrap_or("").to_string(),
            cap.get(4).map(|m| m.as_str()).unwrap_or("").to_string(),
        )
    } else {
        ("0".into(), "0".into(), String::new(), String::new())
    }
}

async fn graphql(ctx: &Ctx<'_>, root: &str, op: &str, query: &str, variables: Value) -> Result<Value> {
    let endpoint = format!("{root}/apo/");
    let payload = json!({
        "query": query,
        "variables": variables,
        "operationName": op,
    });
    let resp = ctx
        .client
        .post_json(&endpoint, &payload, &[("Referer", root)])
        .await?;
    let data = resp
        .get("data")
        .and_then(Value::as_object)
        .and_then(|map| map.values().next())
        .cloned()
        .ok_or_else(|| anyhow!("mangapark graphql {op}: missing data"))?;
    Ok(data)
}

fn join_strings(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

fn str_or_num(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

#[async_trait]
impl Extractor for MangaparkExtractor {
    fn name(&self) -> &'static str {
        "MangaPark"
    }

    fn category(&self) -> &'static str {
        "mangapark"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported mangapark URL"))?;
        match mode {
            Mode::Manga { root, manga_id } => {
                let source_cfg = ctx
                    .config
                    .extractor_value("mangapark", "source")
                    .and_then(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .or_else(|| v.as_i64().map(|n| n.to_string()))
                    });
                let mut chapters = if let Some(source) = source_cfg {
                    let source_id: i64 = if let Ok(id) = source.parse::<i64>() {
                        id
                    } else {
                        let (group, lang) = match source.split_once(':') {
                            Some((g, l)) => (g.to_ascii_lowercase(), l),
                            None => (source.to_ascii_lowercase(), ""),
                        };
                        let comic_num: i64 = manga_id.parse().unwrap_or(0);
                        let sources = graphql(
                            ctx,
                            &root,
                            "get_content_comic_sources",
                            QUERY_COMIC_SOURCES,
                            json!({
                                "comicId": comic_num,
                                "dbStatuss": ["normal"],
                                "haveChapter": true,
                            }),
                        )
                        .await?;
                        sources
                            .as_array()
                            .and_then(|arr| {
                                arr.iter().find_map(|item| {
                                    let d = item.get("data")?;
                                    let src_title = d.get("srcTitle").and_then(Value::as_str).unwrap_or("");
                                    let src_lang = d.get("lang").and_then(Value::as_str).unwrap_or("");
                                    let ok_group = group.is_empty() || src_title.eq_ignore_ascii_case(&group);
                                    let ok_lang = lang.is_empty() || src_lang == lang;
                                    if ok_group && ok_lang {
                                        d.get("id").and_then(Value::as_i64)
                                    } else {
                                        None
                                    }
                                })
                            })
                            .ok_or_else(|| anyhow!("mangapark source '{source}' not found"))?
                    };
                    graphql(
                        ctx,
                        &root,
                        "get_content_source_chapterList",
                        QUERY_SOURCE_CHAPTERS,
                        json!({ "sourceId": source_id }),
                    )
                    .await?
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                } else {
                    graphql(
                        ctx,
                        &root,
                        "Get_comicChapterList",
                        QUERY_CHAPTER_LIST,
                        json!({ "comicId": manga_id }),
                    )
                    .await?
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                };

                if ctx
                    .config
                    .extractor_value("mangapark", "chapter-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    chapters.reverse();
                }

                let mut queue = Vec::new();
                for ch in chapters {
                    if let Some(url_path) = ch.pointer("/data/urlPath").and_then(Value::as_str) {
                        queue.push(format!("{root}{url_path}"));
                    }
                }
                Ok(Extraction {
                    items: Vec::new(),
                    queue,
                })
            }
            Mode::Chapter { root, chapter_id } => {
                let ch_node = graphql(
                    ctx,
                    &root,
                    "Get_chapterNode",
                    QUERY_CHAPTER_NODE,
                    json!({ "getChapterNodeId": chapter_id }),
                )
                .await?;
                let chapter = ch_node
                    .get("data")
                    .ok_or_else(|| anyhow!("mangapark chapter {chapter_id} missing data"))?;
                let comic_id = str_or_num(chapter.pointer("/comicNode/id"));
                let manga = if !comic_id.is_empty() {
                    graphql(
                        ctx,
                        &root,
                        "Get_comicNode",
                        QUERY_COMIC_NODE,
                        json!({ "getComicNodeId": comic_id }),
                    )
                    .await
                    .ok()
                    .and_then(|v| v.get("data").cloned())
                } else {
                    None
                };

                let dname = chapter.get("dname").and_then(Value::as_str).unwrap_or("");
                let (volume, ch_num, minor, title) = parse_chapter_title(dname);
                let lang = chapter.get("lang").and_then(Value::as_str).unwrap_or("en");
                let manga_name = manga
                    .as_ref()
                    .and_then(|m| m.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let artist = join_strings(manga.as_ref().and_then(|m| m.get("artists")));
                let author = join_strings(manga.as_ref().and_then(|m| m.get("authors")));
                let genre = join_strings(manga.as_ref().and_then(|m| m.get("genres")));
                let source = chapter.get("srcTitle").and_then(Value::as_str).unwrap_or("");
                let source_id = str_or_num(chapter.get("sourceId"));
                let ch_id_str = str_or_num(chapter.get("id"));
                let urls = chapter
                    .pointer("/imageFile/urlList")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let language = crate::template::code_to_language(lang);
                let language = if language.is_empty() { lang } else { language };
                let date = timestamp_to_iso(chapter.get("dateCreate").unwrap_or(&Value::Null));
                let count = urls.len();

                let mut items = Vec::with_capacity(count);
                for (idx, val) in urls.iter().enumerate() {
                    let Some(img_url) = val.as_str() else { continue };
                    let num = idx + 1;
                    let mut fields = BTreeMap::new();
                    fields.insert("category".into(), "mangapark".into());
                    fields.insert("manga".into(), manga_name.clone());
                    fields.insert("manga_id".into(), comic_id.clone());
                    fields.insert("artist".into(), artist.clone());
                    fields.insert("author".into(), author.clone());
                    fields.insert("genre".into(), genre.clone());
                    fields.insert("volume".into(), volume.clone());
                    fields.insert("chapter".into(), ch_num.clone());
                    fields.insert("chapter_minor".into(), minor.clone());
                    fields.insert("chapter_id".into(), ch_id_str.clone());
                    fields.insert("id".into(), format!("{ch_id_str}_{num}"));
                    fields.insert("page".into(), num.to_string());
                    fields.insert("title".into(), title.clone());
                    fields.insert("lang".into(), lang.to_string());
                    fields.insert("language".into(), language.to_string());
                    fields.insert("date".into(), date.clone());
                    fields.insert("source".into(), source.to_string());
                    fields.insert("source_id".into(), source_id.clone());
                    fields.insert("num".into(), num.to_string());
                    fields.insert("count".into(), count.to_string());
                    fields.insert("filename".into(), format!("{num:03}"));
                    fields.insert(
                        "extension".into(),
                        extension_from_url(img_url).unwrap_or_else(|| "jpg".into()),
                    );
                    items.push(MediaItem {
                        url: img_url.to_string(),
                        fields,
                        referer: Some(url.to_string()),
                    });
                }
                Ok(Extraction {
                    items,
                    queue: Vec::new(),
                })
            }
        }
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}"
    }

    fn filename_format(&self) -> &'static str {
        "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{manga}_{chapter}{chapter_minor}_{page}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_manga_and_chapter_urls() {
        assert!(matches!(
            parse_mode(&Url::parse("https://mangapark.net/title/12345-some-manga").unwrap()),
            Some(Mode::Manga { manga_id, .. }) if manga_id == "12345"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://mangapark.io/title/12345-some-manga/98765-en-ch.01").unwrap()),
            Some(Mode::Chapter { chapter_id, .. }) if chapter_id == "98765"
        ));
        assert!(matches!(
            parse_mode(&Url::parse("https://comicpark.org/comic/123/slug/ch-01-i44556").unwrap()),
            Some(Mode::Chapter { chapter_id, .. }) if chapter_id == "44556"
        ));
        assert!(parse_mode(&Url::parse("https://example.com/title/123-a").unwrap()).is_none());
    }

    #[test]
    fn parses_chapter_dname() {
        let (v, c, m, t) = parse_chapter_title("Vol.2 Ch.15.5: The Finale");
        assert_eq!((v.as_str(), c.as_str(), m.as_str(), t.as_str()), ("2", "15", ".5", "The Finale"));
        let (v2, c2, m2, t2) = parse_chapter_title("Chapter 42");
        assert_eq!((v2.as_str(), c2.as_str(), m2.as_str(), t2.as_str()), ("0", "42", "", ""));
    }
}
