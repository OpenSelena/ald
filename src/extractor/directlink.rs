use anyhow::Result;
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use url::Url;

use crate::extractor::{Ctx, Extractor, Extraction, MediaItem};

const EXTS: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "gif", "bmp", "svg", "webp", "webm", "avif", "heic", "psd",
    "mp4", "m4v", "mov", "mkv", "ogg", "ogv", "ogm", "wav", "mp3", "opus", "zip", "rar", "7z",
    "pdf", "swf",
];

pub struct DirectlinkExtractor;

#[async_trait]
impl Extractor for DirectlinkExtractor {
    fn name(&self) -> &'static str {
        "Direct links"
    }

    fn category(&self) -> &'static str {
        "directlink"
    }

    fn matches(&self, url: &Url) -> bool {
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        let Some(segment) = url.path_segments().and_then(|mut s| s.next_back()) else {
            return false;
        };
        let Some((_, ext)) = segment.rsplit_once('.') else {
            return false;
        };
        EXTS.contains(&ext.to_ascii_lowercase().as_str())
    }

    async fn extract(&self, _ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let decoded_path = percent_decode_str(url.path()).decode_utf8_lossy().to_string();
        let trimmed = decoded_path.trim_start_matches('/');
        let (dir, file) = match trimmed.rsplit_once('/') {
            Some((d, f)) => (d.to_string(), f.to_string()),
            None => (String::new(), trimmed.to_string()),
        };
        let (stem, ext) = file
            .rsplit_once('.')
            .map(|(a, b)| (a.to_string(), b.to_ascii_lowercase()))
            .unwrap_or((file.clone(), String::new()));
        let host = url.host_str().unwrap_or("").to_string();
        let labels: Vec<&str> = host.split('.').collect();
        let domain = if labels.len() >= 2 {
            labels[labels.len() - 2..].join(".")
        } else {
            host.clone()
        };

        let mut fields = BTreeMap::new();
        fields.insert("category".into(), "directlink".into());
        fields.insert("subcategory".into(), domain.clone());
        fields.insert("domain".into(), host);
        fields.insert("path".into(), dir);
        fields.insert("id".into(), stem.clone());
        fields.insert("filename".into(), stem);
        fields.insert("extension".into(), ext);
        fields.insert("url".into(), url.to_string());
        if let Some(query) = url.query().filter(|q| !q.is_empty()) {
            fields.insert(
                "query".into(),
                percent_decode_str(query).decode_utf8_lossy().into_owned(),
            );
        }
        if let Some(fragment) = url.fragment().filter(|f| !f.is_empty()) {
            fields.insert(
                "fragment".into(),
                percent_decode_str(fragment).decode_utf8_lossy().into_owned(),
            );
        }

        let url_string = url.to_string();
        Ok(Extraction {
            items: vec![MediaItem {
                url: url_string.clone(),
                fields,
                referer: Some(url_string),
            }],
            queue: Vec::new(),
        })
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{domain}/{path}/{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{domain}/{path}/{filename}.{extension}"
    }
}
