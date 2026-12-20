use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use regex::Regex;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor};

pub struct RecursiveExtractor;

fn url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"https?://[^\s"']+"#).unwrap())
}

fn target_after_scheme(url: &Url) -> Option<&str> {
    let scheme = url.scheme();
    if !matches!(scheme, "r" | "recursive") {
        return None;
    }
    let (_, rest) = url.as_str().split_once(':')?;
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn file_url_to_path(target: &str) -> Result<PathBuf> {
    let parsed = Url::parse(target).with_context(|| format!("invalid file URL: {target}"))?;
    parsed
        .to_file_path()
        .map_err(|_| anyhow!("unsupported file URL path: {target}"))
}

fn extract_links(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for m in url_re().find_iter(text) {
        let candidate = m.as_str().to_string();
        if seen.insert(candidate.clone()) {
            out.push(candidate);
        }
    }
    out
}

#[async_trait]
impl Extractor for RecursiveExtractor {
    fn name(&self) -> &'static str {
        "Recursive URL crawler"
    }

    fn category(&self) -> &'static str {
        "recursive"
    }

    fn matches(&self, url: &Url) -> bool {
        target_after_scheme(url).is_some()
    }

    fn archive_format(&self) -> &'static str {
        ""
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let target = target_after_scheme(&url)
            .ok_or_else(|| anyhow!("invalid recursive URL: {url}"))?;
        let text = if target.starts_with("file://") {
            let path = file_url_to_path(target)?;
            tokio::fs::read_to_string(&path)
                .await
                .with_context(|| format!("unable to read {}", path.display()))?
        } else {
            let fetch_url = if target.starts_with("http://") || target.starts_with("https://") {
                target.to_string()
            } else {
                format!("https://{target}")
            };
            ctx.client.get_text(&fetch_url, &[]).await?
        };
        Ok(Extraction {
            items: Vec::new(),
            queue: extract_links(&text),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_recursive_schemes() {
        let ext = RecursiveExtractor;
        let u1 = Url::parse("recursive:https://example.com/links").unwrap();
        let u2 = Url::parse("r:file:///tmp/urls.txt").unwrap();
        let u3 = Url::parse("https://example.com/links").unwrap();
        assert!(ext.matches(&u1));
        assert!(ext.matches(&u2));
        assert!(!ext.matches(&u3));
        assert_eq!(target_after_scheme(&u1), Some("https://example.com/links"));
        assert_eq!(target_after_scheme(&u2), Some("file:///tmp/urls.txt"));
    }

    #[test]
    fn extracts_deduplicated_http_links() {
        let text = r#"
            <a href="https://example.com/a.jpg">a</a>
            <a href='http://example.org/b/1'>b</a>
            https://example.com/a.jpg
            "https://other.test/c"
        "#;
        assert_eq!(
            extract_links(text),
            vec![
                "https://example.com/a.jpg",
                "http://example.org/b/1",
                "https://other.test/c",
            ]
        );
    }

    #[tokio::test]
    async fn reads_local_file_url() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ald-recursive-test-{nanos}.txt"));
        tokio::fs::write(
            &path,
            "https://example.com/1\nhttps://example.com/2\n",
        )
        .await
        .unwrap();
        let file_url = Url::from_file_path(&path).unwrap();
        let parsed = Url::parse(&format!("r:{file_url}")).unwrap();

        use clap::Parser;
        let client = crate::http::Client::new(None, None, 0, None).unwrap();
        let config = crate::config::RuntimeConfig::from_cli(&crate::cli::Cli::parse_from(["ald"]))
            .unwrap();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let res = RecursiveExtractor.extract(&ctx, parsed).await.unwrap();
        let _ = tokio::fs::remove_file(&path).await;

        assert!(res.items.is_empty());
        assert_eq!(
            res.queue,
            vec!["https://example.com/1", "https://example.com/2"]
        );
    }
}
