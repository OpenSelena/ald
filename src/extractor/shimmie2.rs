use anyhow::{anyhow, Result};
use async_trait::async_trait;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{between, extension_from_url, Ctx, Extraction, Extractor, MediaItem};

#[derive(Debug, Clone)]
struct Instance {
    site: &'static str,
    root: &'static str,
    origin: &'static str,
    cavemanon_fmt: bool,
    force_quote: Option<char>,
}

#[derive(Debug, Clone)]
enum Mode {
    Tag {
        inst: Instance,
        tags: String,
        page: u32,
    },
    Post {
        inst: Instance,
        id: String,
    },
}

pub struct Shimmie2Extractor;

fn match_instance(url: &Url) -> Option<Instance> {
    let host = url.host_str()?.to_ascii_lowercase();
    let path = url.path();
    match host.as_str() {
        "booru.cavemanon.xyz" => Some(Instance {
            site: "cavemanon",
            root: "https://booru.cavemanon.xyz",
            origin: "https://booru.cavemanon.xyz",
            cavemanon_fmt: true,
            force_quote: None,
        }),
        "rule34hentai.net" => Some(Instance {
            site: "rule34hentai",
            root: "https://rule34hentai.net",
            origin: "https://rule34hentai.net",
            cavemanon_fmt: false,
            force_quote: None,
        }),
        "vidya.pics" => Some(Instance {
            site: "vidyapics",
            root: "https://vidya.pics",
            origin: "https://vidya.pics",
            cavemanon_fmt: false,
            force_quote: None,
        }),
        "noz.rip" if path == "/booru" || path.starts_with("/booru/") => Some(Instance {
            site: "nozrip",
            root: "https://noz.rip/booru",
            origin: "https://noz.rip",
            cavemanon_fmt: false,
            force_quote: None,
        }),
        "co.llection.pics" => Some(Instance {
            site: "thecollectionS",
            root: "https://co.llection.pics",
            origin: "https://co.llection.pics",
            cavemanon_fmt: false,
            force_quote: None,
        }),
        "soybooru.com" => Some(Instance {
            site: "soybooru",
            root: "https://soybooru.com",
            origin: "https://soybooru.com",
            cavemanon_fmt: false,
            force_quote: Some('\''),
        }),
        _ => None,
    }
}

fn shimmie_subpath(url: &Url, inst: &Instance) -> String {
    if let Some(q_val) = url.query_pairs().find(|(k, _)| k == "q").map(|(_, v)| v.into_owned()) {
        return q_val.trim_start_matches('/').to_string();
    }
    let raw_path = url.path();
    let rel = if inst.site == "nozrip" {
        raw_path.strip_prefix("/booru").unwrap_or(raw_path)
    } else {
        raw_path
    };
    rel.trim_start_matches('/').to_string()
}

fn parse_mode(url: &Url) -> Option<Mode> {
    let inst = match_instance(url)?;
    let sub = shimmie_subpath(url, &inst);
    let segments: Vec<&str> = sub.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["post", "view", id] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
            Some(Mode::Post {
                inst,
                id: (*id).to_string(),
            })
        }
        ["post", "list", tags] if !tags.is_empty() => Some(Mode::Tag {
            inst,
            tags: percent_decode_str(tags).decode_utf8_lossy().into_owned(),
            page: 1,
        }),
        ["post", "list", tags, pnum]
            if !tags.is_empty() && pnum.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Mode::Tag {
                inst,
                tags: percent_decode_str(tags).decode_utf8_lossy().into_owned(),
                page: pnum.parse::<u32>().unwrap_or(1).max(1),
            })
        }
        _ => None,
    }
}

fn detect_quote(page: &str, forced: Option<char>) -> char {
    if let Some(q) = forced {
        return q;
    }
    page.find("<link rel=")
        .and_then(|pos| page.as_bytes().get(pos + 10).copied())
        .map(|b| b as char)
        .filter(|c| *c == '\'' || *c == '"')
        .unwrap_or('\'')
}

fn parse_list_page(page: &str, inst: &Instance, search_tags: &str, next_pnum: u32) -> (Vec<MediaItem>, bool) {
    let qt = detect_quote(page, inst.force_quote);
    let has_mime = page.contains(" data-mime=");
    let has_pid = page.contains(" data-post-id=");

    let mut items = Vec::new();
    let mut rest = page;
    let mut mime = "";

    loop {
        if has_mime {
            let needle = format!(" data-mime={qt}");
            if let Some(pos) = rest.find(&needle) {
                let after = &rest[pos + needle.len()..];
                if let Some(end) = after.find(qt) {
                    mime = &after[..end];
                    rest = &after[end + 1..];
                }
            }
        }

        let pid_needle = if has_pid {
            format!(" data-post-id={qt}")
        } else {
            " href='/post/view/".to_string()
        };
        let Some(ppos) = rest.find(&pid_needle) else {
            break;
        };
        rest = &rest[ppos + pid_needle.len()..];
        let Some(pend) = rest.find(qt) else {
            break;
        };
        let pid = &rest[..pend];
        rest = &rest[pend + 1..];
        if pid.is_empty() {
            break;
        }

        let title_needle = format!("title={qt}");
        let title_attr = between(rest, &title_needle, &qt.to_string());
        let mut parts = title_attr.split(" // ");
        let raw_tags = parts.next().unwrap_or("");
        let dims = parts.next().unwrap_or("");
        let (width, height) = dims.split_once('x').unwrap_or(("", ""));
        let md5 = between(rest, "/_thumbs/", "/");
        if let Some(tpos) = rest.find("/_thumbs/") {
            rest = &rest[tpos + 9..];
        }

        let ext = mime.rsplit_once('/').map(|(_, e)| e).filter(|e| !e.is_empty()).unwrap_or("jpg");
        let file_url = if inst.cavemanon_fmt {
            format!("{}/index.php?q=image/{pid}.{ext}", inst.root)
        } else {
            let enc_tags = utf8_percent_encode(raw_tags, NON_ALPHANUMERIC).to_string();
            format!("{}/_images/{md5}/{pid}%20-%20{enc_tags}.{ext}", inst.root)
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), inst.site.to_string());
        fields.insert("id".into(), pid.to_string());
        fields.insert("search_tags".into(), search_tags.to_string());
        if !search_tags.is_empty() {
            fields.insert(
                "_directory_format".into(),
                "{category}/{search_tags}".into(),
            );
        }
        if !md5.is_empty() {
            fields.insert("md5".into(), md5.to_string());
        }
        fields.insert(
            "tags".into(),
            percent_decode_str(raw_tags).decode_utf8_lossy().into_owned(),
        );
        if !width.is_empty() {
            fields.insert("width".into(), width.to_string());
            fields.insert("height".into(), height.to_string());
        }
        fields.insert(
            "filename".into(),
            if md5.is_empty() {
                format!("{}_{pid}", inst.site)
            } else {
                format!("{}_{pid}_{md5}", inst.site)
            },
        );
        fields.insert("extension".into(), ext.to_string());

        items.push(MediaItem {
            url: file_url,
            fields,
            referer: Some(format!("{}/post/view/{pid}", inst.root)),
        });
    }

    let next_marker = format!("/{next_pnum}{qt}>Next</");
    let has_next = page.contains(&next_marker);
    (items, has_next)
}

fn parse_post_page(page: &str, inst: &Instance, post_id: &str) -> Option<MediaItem> {
    let qt = detect_quote(page, inst.force_quote);
    let q_str = qt.to_string();
    let img_needle = format!("id={qt}main_image{qt} src={qt}");
    let src_needle = format!("<source src={qt}");
    let rel_url = {
        let primary = between(page, &img_needle, &q_str);
        if !primary.is_empty() {
            primary
        } else {
            between(page, &src_needle, &q_str)
        }
    }
    .trim_start_matches('.');
    if rel_url.is_empty() {
        return None;
    }

    let file_url = if rel_url.starts_with("http://") || rel_url.starts_with("https://") {
        rel_url.to_string()
    } else if rel_url.starts_with('/') {
        format!("{}{rel_url}", inst.origin)
    } else {
        format!("{}/{rel_url}", inst.origin)
    };

    let md5 = {
        let thumb_md5 = between(page, "/_thumbs/", "/");
        if !thumb_md5.is_empty() {
            thumb_md5
        } else {
            between(&file_url, "/_images/", "/")
        }
    };

    let mut fields = BTreeMap::new();
    fields.insert("category".into(), inst.site.to_string());
    fields.insert("id".into(), post_id.to_string());
    if !md5.is_empty() {
        fields.insert("md5".into(), md5.to_string());
    }
    fields.insert(
        "filename".into(),
        if md5.is_empty() {
            format!("{}_{post_id}", inst.site)
        } else {
            format!("{}_{post_id}_{md5}", inst.site)
        },
    );
    if let Some(ext) = extension_from_url(&file_url) {
        fields.insert("extension".into(), ext);
    }

    Some(MediaItem {
        url: file_url,
        fields,
        referer: Some(format!("{}/post/view/{post_id}", inst.root)),
    })
}

#[async_trait]
impl Extractor for Shimmie2Extractor {
    fn name(&self) -> &'static str {
        "Shimmie2"
    }

    fn category(&self) -> &'static str {
        "shimmie2"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_mode(url).is_some()
    }

        fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{category}_{id}{md5:?_//}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{id}"
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        extract_shimmie2_impl(ctx, url, None).await
    }

    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let out = extract_shimmie2_impl(ctx, url, Some(&tx)).await?;
        for item in out.items {
            let _ = tx.send(item);
        }
        Ok(out.queue)
    }
}

async fn extract_shimmie2_impl(
    ctx: &Ctx<'_>,
    url: Url,
    tx: Option<&tokio::sync::mpsc::UnboundedSender<MediaItem>>,
) -> Result<Extraction> {
    let mode = parse_mode(&url).ok_or_else(|| anyhow!("unsupported Shimmie2 URL"))?;
    match mode {
        Mode::Post { inst, id } => {
            let page_url = format!("{}/post/view/{id}", inst.root);
            let html = ctx.client.get_text(&page_url, &[]).await?;
            let items = parse_post_page(&html, &inst, &id).into_iter().collect();
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
        Mode::Tag { inst, tags, page } => {
            let mut items = Vec::new();
            for pnum in (page..).take(200) {
                let list_url = format!("{}/post/list/{tags}/{pnum}", inst.root);
                let html = ctx.client.get_text(&list_url, &[]).await?;
                let (page_items, has_next) = parse_list_page(&html, &inst, &tags, pnum + 1);
                let count = page_items.len();
                if let Some(sender) = tx {
                    let mut closed = false;
                    for item in page_items {
                        if sender.send(item).is_err() {
                            closed = true;
                            break;
                        }
                    }
                    if closed {
                        break;
                    }
                } else {
                    items.extend(page_items);
                }
                if !has_next || count == 0 {
                    break;
                }
            }
            Ok(Extraction {
                items,
                queue: Vec::new(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_matching() {
        for raw in [
            "https://vidya.pics/post/list/solo/1",
            "https://booru.cavemanon.xyz/index.php?q=/post/view/1234",
            "https://noz.rip/booru/post/view/555",
            "https://soybooru.com/post/list/art",
        ] {
            assert!(Shimmie2Extractor.matches(&Url::parse(raw).unwrap()), "failed {raw}");
        }
    }

    #[test]
    fn parses_list_and_post_html() {
        let list_html = r#"<link rel="stylesheet"><div data-mime="image/png" data-post-id="42" title="tag1 tag2 // 800x600 // 12KB"><img src="/_thumbs/abc123/thumb.jpg"></div>"#;
        let inst = match_instance(&Url::parse("https://vidya.pics/post/list/tag1/1").unwrap()).unwrap();
        let (items, has_next) = parse_list_page(list_html, &inst, "tag1", 2);
        assert!(!has_next);
        assert_eq!(items.len(), 1);
        assert!(items[0].url.contains("vidya.pics/_images/abc123/42%20-%20tag1%20tag2.png"));

        let post_html = r#"<link rel='stylesheet'><img id='main_image' src='/_images/deadbeef/99.jpg'>"#;
        let inst2 = match_instance(&Url::parse("https://soybooru.com/post/view/99").unwrap()).unwrap();
        let p = parse_post_page(post_html, &inst2, "99").unwrap();
        assert_eq!(p.url, "https://soybooru.com/_images/deadbeef/99.jpg");
    }
}
