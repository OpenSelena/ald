use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

use crate::extractor::{extension_from_url, Ctx, Extraction, Extractor, MediaItem};

const SITE_ROOT: &str = "https://gofile.io";
const API_ROOT: &str = "https://api.gofile.io";

pub struct GofileExtractor;

fn parse_id(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "gofile.io" | "www.gofile.io") {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    match segments.as_slice() {
        ["d", id] => Some((*id).to_string()),
        _ => None,
    }
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn website_token(user_agent: &str, api_token: &str) -> String {
    let bucket = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 14_400)
        .unwrap_or(0);
    let raw = format!("{user_agent}::en-US::{api_token}::{bucket}::5d4f7g8sd45fsd");
    sha256_hex(&raw)
}

#[async_trait]
impl Extractor for GofileExtractor {
    fn name(&self) -> &'static str {
        "Gofile"
    }

    fn category(&self) -> &'static str {
        "gofile"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_id(url).is_some()
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let content_id = parse_id(&url).ok_or_else(|| anyhow!("unsupported gofile URL"))?;
        let recursive = ctx
            .config
            .extractor_value("gofile", "recursive")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let password = ctx
            .config
            .extractor_value("gofile", "password")
            .and_then(Value::as_str);

        let token = match ctx
            .config
            .extractor_value("gofile", "api-token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            Some(t) => t.to_string(),
            None => {
                let acc = ctx
                    .client
                    .post_json(
                        &format!("{API_ROOT}/accounts"),
                        &json!({}),
                        &[("Referer", "https://gofile.io/"), ("Origin", SITE_ROOT)],
                    )
                    .await?;
                if acc.get("status").and_then(Value::as_str) != Some("ok") {
                    return Err(anyhow!("gofile guest account creation failed"));
                }
                acc.pointer("/data/token")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("gofile account missing token"))?
                    .to_string()
            }
        };

        let mut req_url = Url::parse(&format!("{API_ROOT}/contents/{content_id}"))?;
        {
            let mut qp = req_url.query_pairs_mut();
            qp.append_pair("contentFilter", "");
            qp.append_pair("page", "1");
            qp.append_pair("pageSize", "1000");
            qp.append_pair("sortField", "name");
            qp.append_pair("sortDirection", "1");
            if let Some(pw) = password {
                qp.append_pair("password", &sha256_hex(pw));
            }
        }
        let auth = format!("Bearer {token}");
        let wt = website_token(&ctx.client.user_agent, &token);
        let resp = ctx
            .client
            .get_json(
                req_url.as_str(),
                &[
                    ("Referer", "https://gofile.io/"),
                    ("Origin", SITE_ROOT),
                    ("Authorization", &auth),
                    ("X-Website-Token", &wt),
                    ("X-BL", "en-US"),
                    ("Cookie", &format!("accountToken={token}")),
                ],
            )
            .await?;

        let status = resp.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "ok" {
            return Err(anyhow!("gofile {content_id}: API error '{status}'"));
        }
        let data = resp
            .get("data")
            .ok_or_else(|| anyhow!("gofile {content_id}: missing data"))?;
        let folder_name = data
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&content_id)
            .to_string();
        let code = data
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or(&content_id)
            .to_string();
        let children = data
            .get("children")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow!("gofile {content_id}: password required or no children"))?;

        let mut items = Vec::new();
        let mut queue = Vec::new();
        let mut num = 0usize;
        for child in children.values() {
            let kind = child.get("type").and_then(Value::as_str).unwrap_or("");
            if kind == "file" {
                let Some(link) = child.get("link").and_then(Value::as_str) else {
                    continue;
                };
                num += 1;
                let id = child.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let name = child.get("name").and_then(Value::as_str).unwrap_or("file");
                let (stem, ext) = match name.rsplit_once('.') {
                    Some((s, e)) => (s.to_string(), e.to_ascii_lowercase()),
                    None => (
                        name.to_string(),
                        extension_from_url(link).unwrap_or_else(|| "bin".into()),
                    ),
                };
                let mut fields = BTreeMap::new();
                fields.insert("category".into(), "gofile".into());
                fields.insert("id".into(), id);
                fields.insert("code".into(), code.clone());
                fields.insert("name".into(), folder_name.clone());
                fields.insert("num".into(), num.to_string());
                fields.insert("filename".into(), stem);
                fields.insert("extension".into(), ext);
                items.push(MediaItem {
                    url: link.to_string(),
                    fields,
                    referer: Some(format!("{SITE_ROOT}/")),
                });
            } else if kind == "folder" && recursive {
                if let Some(sub_id) = child.get("id").and_then(Value::as_str) {
                    queue.push(format!("{SITE_ROOT}/d/{sub_id}"));
                }
            }
        }
        Ok(Extraction { items, queue })
    }

    fn directory_format(&self) -> &'static str {
        "{category}/{name} ({code})"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_gofile_urls() {
        assert_eq!(
            parse_id(&Url::parse("https://gofile.io/d/AbCdEf").unwrap()).as_deref(),
            Some("AbCdEf")
        );
        assert!(parse_id(&Url::parse("https://example.com/d/AbCdEf").unwrap()).is_none());
    }

    #[test]
    fn computes_sha256_token() {
        let h = sha256_hex("hello");
        assert_eq!(h, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
    }
}
