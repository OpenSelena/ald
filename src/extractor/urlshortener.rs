use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use reqwest::redirect::Policy;
use std::sync::OnceLock;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor};

pub struct UrlshortenerExtractor;

fn shortener_host(url: &Url) -> Option<&'static str> {
    let host = url.host_str()?.to_ascii_lowercase();
    match host.as_str() {
        "bit.ly" | "www.bit.ly" => Some("bit.ly"),
        "t.co" | "www.t.co" => Some("t.co"),
        _ => None,
    }
}

fn meta_refresh_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)<meta[^>]+http-equiv\s*=\s*["']?refresh["']?[^>]+content\s*=\s*["'][^"']*url=([^"'>\s]+)"#).unwrap()
    })
}

fn title_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<title>\s*(https?://[^<\s]+)\s*</title>").unwrap())
}

fn extract_html_redirect(html: &str) -> Option<String> {
    meta_refresh_re()
        .captures(html)
        .or_else(|| title_url_re().captures(html))
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().replace("&amp;", "&"))
}

fn resolve_target(base: &Url, target: &str) -> Option<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    base.join(trimmed).ok().map(Into::into)
}

#[async_trait]
impl Extractor for UrlshortenerExtractor {
    fn name(&self) -> &'static str {
        "URL shorteners (bit.ly, t.co)"
    }

    fn category(&self) -> &'static str {
        "urlshortener"
    }

    fn matches(&self, url: &Url) -> bool {
        if !matches!(url.scheme(), "http" | "https") || shortener_host(url).is_none() {
            return false;
        }
        url.path_segments()
            .and_then(|mut s| s.next())
            .is_some_and(|first| !first.is_empty())
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let host = shortener_host(&url)
            .ok_or_else(|| anyhow!("unsupported shortener URL: {url}"))?;

        if host == "t.co" {
            // t.co responds with HTTP 301/302 Location when no browser User-Agent is sent,
            // and 200 HTML meta-refresh when a browser User-Agent is present.
            let bare = reqwest::Client::builder()
                .redirect(Policy::none())
                .build()?;
            let resp = bare.get(url.as_str()).send().await?;
            if let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|loc| resolve_target(&url, loc))
            {
                return Ok(Extraction {
                    items: Vec::new(),
                    queue: vec![loc],
                });
            }
            let body = resp.text().await.unwrap_or_default();
            if let Some(target) = extract_html_redirect(&body).and_then(|t| resolve_target(&url, &t))
            {
                return Ok(Extraction {
                    items: Vec::new(),
                    queue: vec![target],
                });
            }
            return Err(anyhow!("urlshortener: unable to resolve t.co link {url}"));
        }

        let (_status, location) = ctx.client.redirect_location(url.as_str(), &[]).await?;
        if let Some(target) = location.as_deref().and_then(|loc| resolve_target(&url, loc)) {
            return Ok(Extraction {
                items: Vec::new(),
                queue: vec![target],
            });
        }

        let body = ctx.client.get_text(url.as_str(), &[]).await.unwrap_or_default();
        if let Some(target) = extract_html_redirect(&body).and_then(|t| resolve_target(&url, &t)) {
            return Ok(Extraction {
                items: Vec::new(),
                queue: vec![target],
            });
        }

        Err(anyhow!("urlshortener: unable to resolve shortlink {url}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_shortlinks() {
        let ext = UrlshortenerExtractor;
        assert!(ext.matches(&Url::parse("https://bit.ly/3abcXYZ").unwrap()));
        assert!(ext.matches(&Url::parse("http://t.co/abc123").unwrap()));
        assert!(!ext.matches(&Url::parse("https://bit.ly/").unwrap()));
        assert!(!ext.matches(&Url::parse("https://example.com/abc").unwrap()));
    }

    #[test]
    fn extracts_meta_refresh_and_title_redirects() {
        let html = r#"<noscript><META http-equiv="refresh" content="0;URL=https://example.com/a?x=1&amp;y=2"></noscript>"#;
        assert_eq!(
            extract_html_redirect(html).as_deref(),
            Some("https://example.com/a?x=1&y=2")
        );

        let html_title = "<html><head><title>https://example.org/post/42</title></head></html>";
        assert_eq!(
            extract_html_redirect(html_title).as_deref(),
            Some("https://example.org/post/42")
        );
    }

    #[test]
    fn resolves_relative_locations() {
        let base = Url::parse("https://bit.ly/abc").unwrap();
        assert_eq!(
            resolve_target(&base, "/fallback").as_deref(),
            Some("https://bit.ly/fallback")
        );
        assert_eq!(
            resolve_target(&base, "https://target.example/page").as_deref(),
            Some("https://target.example/page")
        );
    }
}
