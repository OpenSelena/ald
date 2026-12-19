use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{
    extension_from_url, join_url, unescape_html, Ctx, Extraction, Extractor, MediaItem,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Chapter {
        site: String,
        root: String,
        path: String,
    },
    Manga {
        site: String,
        root: String,
        path: String,
        used_scheme_prefix: bool,
    },
}

pub struct FoolslideExtractor;

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    fn next_opt(&mut self, begin: &str, end: &str) -> Option<&'a str> {
        let start = self.rest.find(begin).map(|p| p + begin.len())?;
        let after = &self.rest[start..];
        let stop = after.find(end)?;
        self.rest = &after[stop + end.len()..];
        Some(&after[..stop])
    }

    fn next(&mut self, begin: &str, end: &str) -> &'a str {
        self.next_opt(begin, end).unwrap_or("")
    }
}

fn chapter_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(/read/[^/?#]+/[a-z-]+/\d+/\d+(?:/\d+)?)").unwrap())
}

fn manga_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(/series/[^/?#]+)").unwrap())
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let (target, used_scheme_prefix) = if url.scheme() == "foolslide" {
        let inner = Url::parse(url.path()).ok()?;
        (inner, true)
    } else {
        let host = url.host_str()?.to_ascii_lowercase();
        if host != "read.powermanga.org" {
            return None;
        }
        (url.clone(), false)
    };

    if !matches!(target.scheme(), "http" | "https") {
        return None;
    }
    let host = target.host_str()?.to_ascii_lowercase();
    let root = match target.port() {
        Some(port) => format!("{}://{host}:{port}", target.scheme()),
        None => format!("{}://{host}", target.scheme()),
    };
    let path = target.path();
    if let Some(caps) = chapter_path_re().captures(path) {
        return Some(Mode::Chapter {
            site: host,
            root,
            path: caps[1].to_string(),
        });
    }
    if let Some(caps) = manga_path_re().captures(path) {
        return Some(Mode::Manga {
            site: host,
            root,
            path: caps[1].to_string(),
            used_scheme_prefix,
        });
    }
    None
}

fn extract_json_array_after<'a>(text: &'a str, marker: &str) -> Option<&'a str> {
    let start = text.find(marker)? + marker.len();
    let rest = text[start..].trim_start();
    if !rest.starts_with('[') {
        return rest.split(';').next();
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (idx, ch) in rest.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[..=idx]);
                }
            }
            _ => {}
        }
    }
    rest.split(';').next()
}

fn parse_int_or_zero(s: &str) -> String {
    s.trim()
        .parse::<i64>()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "0".to_string())
}

fn nameext_from_str(raw: &str, fallback_url: &str) -> (String, String) {
    let candidate = if raw.is_empty() {
        fallback_url
            .split(['?', '#'])
            .next()
            .unwrap_or(fallback_url)
            .rsplit('/')
            .next()
            .unwrap_or("")
    } else {
        raw
    };
    let decoded = percent_decode_str(candidate).decode_utf8_lossy();
    match decoded.rsplit_once('.') {
        Some((stem, ext)) if !ext.is_empty() && ext.len() <= 10 => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (
            decoded.into_owned(),
            extension_from_url(fallback_url).unwrap_or_else(|| "jpg".to_string()),
        ),
    }
}

fn value_as_int_string(val: Option<&Value>) -> String {
    match val {
        Some(Value::Number(n)) => n
            .as_i64()
            .map(|i| i.to_string())
            .unwrap_or_else(|| n.to_string()),
        Some(Value::String(s)) => parse_int_or_zero(s),
        _ => "0".to_string(),
    }
}

fn parse_chapter_page(
    page: &str,
    site: &str,
    root: &str,
    page_url: &str,
    page_reverse: bool,
) -> Result<Vec<MediaItem>> {
    let mut extr = Cursor::new(page);
    extr.next("<h1 class=\"tbtitle dnone\">", "");
    let manga = unescape_html(extr.next("title=\"", "\"")).trim().to_string();
    let chapter_string = unescape_html(extr.next("title=\"", "\""));

    let info: Vec<&str> = page_url
        .split_once("/read/")
        .map(|(_, r)| r)
        .unwrap_or("")
        .trim_end_matches('/')
        .split('/')
        .collect();
    let lang = info
        .get(1)
        .and_then(|s| s.split('-').next())
        .unwrap_or("")
        .to_string();
    let volume = info
        .get(2)
        .map(|s| parse_int_or_zero(s))
        .unwrap_or_else(|| "0".to_string());
    let chapter = info
        .get(3)
        .map(|s| parse_int_or_zero(s))
        .unwrap_or_else(|| "0".to_string());
    let chapter_minor = if info.len() >= 5 && !info[4].is_empty() {
        format!(".{}", info[4])
    } else {
        String::new()
    };
    let title = chapter_string
        .split_once(':')
        .map(|(_, t)| t.trim())
        .unwrap_or("")
        .to_string();

    let json_raw = extract_json_array_after(page, "var pages = ")
        .ok_or_else(|| anyhow!("missing 'var pages' in FoOlSlide chapter page"))?;
    let imgs: Vec<Value> = serde_json::from_str(json_raw)
        .map_err(|e| anyhow!("invalid 'var pages' JSON in FoOlSlide: {e}"))?;
    if imgs.is_empty() {
        return Ok(Vec::new());
    }

    let count = imgs.len();
    let chapter_id = value_as_int_string(imgs[0].get("chapter_id"));

    let mut base_fields = BTreeMap::new();
    base_fields.insert("category".into(), site.to_string());
    base_fields.insert("manga".into(), manga);
    base_fields.insert("chapter_string".into(), chapter_string);
    base_fields.insert("title".into(), title);
    base_fields.insert("lang".into(), lang);
    base_fields.insert("volume".into(), volume);
    base_fields.insert("chapter".into(), chapter);
    base_fields.insert("chapter_minor".into(), chapter_minor);
    base_fields.insert("chapter_id".into(), chapter_id);
    base_fields.insert("count".into(), count.to_string());

    let mut items = Vec::with_capacity(count);
    for (idx, image) in imgs.iter().enumerate() {
        let raw_url = image
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if raw_url.is_empty() {
            continue;
        }
        let media_url = join_url(root, raw_url);
        let page_num = if page_reverse { count - idx } else { idx + 1 };

        let mut fields = base_fields.clone();
        if let Some(obj) = image.as_object() {
            for (k, v) in obj {
                if matches!(k.as_str(), "url" | "chapter_id" | "thumb_url") {
                    continue;
                }
                if matches!(k.as_str(), "height" | "id" | "size" | "width") {
                    fields.insert(k.clone(), value_as_int_string(Some(v)));
                } else if let Some(s) = v.as_str() {
                    fields.insert(k.clone(), s.to_string());
                } else if let Some(n) = v.as_i64() {
                    fields.insert(k.clone(), n.to_string());
                } else if let Some(b) = v.as_bool() {
                    fields.insert(k.clone(), b.to_string());
                }
            }
        }

        let raw_fname = image
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (filename, extension) = nameext_from_str(raw_fname, &media_url);
        fields.insert("page".into(), page_num.to_string());
        fields.insert("filename".into(), filename);
        fields.insert("extension".into(), extension);

        items.push(MediaItem {
            url: media_url,
            fields,
            referer: Some(page_url.to_string()),
        });
    }
    Ok(items)
}

fn parse_manga_page(
    page: &str,
    root: &str,
    used_scheme_prefix: bool,
    chapter_reverse: bool,
) -> Vec<String> {
    let mut extr = Cursor::new(page);
    let _manga = extr.next("<h1 class=\"title\">", "</h1>");
    let _author = extr.next("<b>Author</b>: ", "<br");
    let _artist = extr.next("<b>Artist</b>: ", "<br");

    let mut chapters = Vec::new();
    let mut seen = HashSet::new();
    while let Some(href) = extr.next_opt("<div class=\"title\"><a href=\"", "\"") {
        let joined = join_url(root, &unescape_html(href));
        let queued = if used_scheme_prefix {
            format!("foolslide:{joined}")
        } else {
            joined
        };
        if seen.insert(queued.clone()) {
            chapters.push(queued);
        }
    }
    if !chapter_reverse {
        chapters.reverse();
    }
    chapters
}

#[async_trait]
impl Extractor for FoolslideExtractor {
    fn name(&self) -> &'static str {
        "FoOlSlide"
    }

    fn category(&self) -> &'static str {
        "foolslide"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{manga}/{chapter_string}"
    }

    fn filename_format(&self) -> &'static str {
        "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported FoOlSlide URL"))?;
        match mode {
            Mode::Chapter { site, root, path } => {
                let page_url = format!("{root}{path}");
                let bytes = ctx
                    .client
                    .post_form(&page_url, &[("adult", "true")], &[])
                    .await?;
                let page = String::from_utf8_lossy(&bytes);
                if page.is_empty() {
                    bail!("empty response from {page_url}");
                }
                let page_reverse = ctx
                    .config
                    .extractor_value("foolslide", "page-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(Extraction {
                    items: parse_chapter_page(&page, &site, &root, &page_url, page_reverse)?,
                    queue: Vec::new(),
                })
            }
            Mode::Manga {
                root,
                path,
                used_scheme_prefix,
                ..
            } => {
                let page_url = format!("{root}{path}");
                let bytes = ctx
                    .client
                    .post_form(&page_url, &[("adult", "true")], &[])
                    .await?;
                let page = String::from_utf8_lossy(&bytes);
                let chapter_reverse = ctx
                    .config
                    .extractor_value("foolslide", "chapter-reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(Extraction {
                    items: Vec::new(),
                    queue: parse_manga_page(&page, &root, used_scheme_prefix, chapter_reverse),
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
        assert_eq!(
            parse_mode(&Url::parse("foolslide:https://reader.example.org/read/MANGA/en/0/123/").unwrap()),
            Some(Mode::Chapter {
                site: "reader.example.org".into(),
                root: "https://reader.example.org".into(),
                path: "/read/MANGA/en/0/123".into(),
            })
        );
        assert_eq!(
            parse_mode(&Url::parse("https://read.powermanga.org/series/MANGA/").unwrap()),
            Some(Mode::Manga {
                site: "read.powermanga.org".into(),
                root: "https://read.powermanga.org".into(),
                path: "/series/MANGA".into(),
                used_scheme_prefix: false,
            })
        );
        assert!(parse_mode(&Url::parse("https://example.org/series/MANGA/").unwrap()).is_none());
    }

    #[test]
    fn parses_chapter_and_manga_html() {
        let ch_html = r#"
            <h1 class="tbtitle dnone"><a title="Power Manga"></a><a title="Vol.1 Ch.123: Big Fight"></a></h1>
            <script>var pages = [{"id":"99","chapter_id":"42","filename":"001.png","url":"https://cdn.example/001.png","width":"800","height":"1200","size":"54321"}];</script>
        "#;
        let items = parse_chapter_page(
            ch_html,
            "read.powermanga.org",
            "https://read.powermanga.org",
            "https://read.powermanga.org/read/MANGA/en/1/123/5",
            false,
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].fields["manga"], "Power Manga");
        assert_eq!(items[0].fields["title"], "Big Fight");
        assert_eq!(items[0].fields["chapter"], "123");
        assert_eq!(items[0].fields["chapter_minor"], ".5");
        assert_eq!(items[0].fields["chapter_id"], "42");
        assert_eq!(items[0].fields["id"], "99");
        assert_eq!(items[0].fields["extension"], "png");

        let manga_html = r#"
            <h1 class="title">Power Manga</h1>
            <b>Author</b>: Alice<br>
            <b>Artist</b>: Bob<br>
            <div class="title"><a href="/read/MANGA/en/1/2/" title="Ch 2"></a></div>
            <div class="title"><a href="/read/MANGA/en/1/1/" title="Ch 1"></a></div>
        "#;
        assert_eq!(
            parse_manga_page(manga_html, "https://reader.example.org", true, false),
            vec![
                "foolslide:https://reader.example.org/read/MANGA/en/1/1/",
                "foolslide:https://reader.example.org/read/MANGA/en/1/2/",
            ]
        );
    }
}
