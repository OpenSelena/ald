use anyhow::Result;
use async_trait::async_trait;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor};

pub struct NoopExtractor;

#[async_trait]
impl Extractor for NoopExtractor {
    fn name(&self) -> &'static str {
        "No-op"
    }

    fn category(&self) -> &'static str {
        "noop"
    }

    fn matches(&self, url: &Url) -> bool {
        matches!(url.scheme(), "noop" | "nop")
    }

    fn archive_format(&self) -> &'static str {
        ""
    }

    async fn extract(&self, _ctx: &Ctx<'_>, _url: Url) -> Result<Extraction> {
        Ok(Extraction::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_noop_schemes() {
        let ext = NoopExtractor;
        assert!(ext.matches(&Url::parse("noop://").unwrap()));
        assert!(ext.matches(&Url::parse("nop://").unwrap()));
        assert!(!ext.matches(&Url::parse("https://example.com").unwrap()));
    }

    #[tokio::test]
    async fn extracts_empty() {
        use clap::Parser;
        let client = crate::http::Client::new(None, None, 0, None).unwrap();
        let config = crate::config::RuntimeConfig::from_cli(&crate::cli::Cli::parse_from(["ald"]))
            .unwrap();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        let res = NoopExtractor
            .extract(&ctx, Url::parse("noop://").unwrap())
            .await
            .unwrap();
        assert!(res.items.is_empty());
        assert!(res.queue.is_empty());
    }
}
