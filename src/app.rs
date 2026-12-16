use anyhow::{anyhow, Context, Result};
use futures_util::stream::{self, StreamExt};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use url::Url;

use crate::archive::Archive;
use crate::cli::Cli;
use crate::config::RuntimeConfig;
use crate::downloader::{download_one, DownloadOptions, Outcome, Task};
use crate::extractor::{self, Ctx};
use crate::http::Client;
use crate::postprocess;
use crate::template;

const MAX_QUEUED_URLS: usize = 10_000;

pub async fn run(args: Cli) -> Result<()> {
    if args.list_extractors {
        for (category, name) in extractor::list() {
            println!("{category}\t{name}");
        }
        return Ok(());
    }

    let mut raw_urls: Vec<String> = args.urls.clone();
    for file in &args.input_files {
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("failed to read input file {}", file.display()))?;
        for line in text.lines() {
            let line = line.trim();
            if !line.is_empty() && !line.starts_with('#') {
                raw_urls.push(line.to_string());
            }
        }
    }
    if raw_urls.is_empty() {
        return Err(anyhow!("no URLs given (try --help)"));
    }

    let config = RuntimeConfig::from_cli(&args)?;
    let post_ops = postprocess::build_ops(
        &config.file,
        args.write_metadata,
        args.zip,
        args.cbz,
    );
    if config.verbose {
        eprintln!(
            "ald {}: {} extractor(s) registered, {} postprocessor(s)",
            env!("CARGO_PKG_VERSION"),
            extractor::list().len(),
            post_ops.len()
        );
    }
    let client = Client::new(
        config.user_agent.clone(),
        config.cookie_file.as_deref(),
        config.retries,
        config.browser_cookies.as_deref(),
    )
    .context("failed to initialize HTTP client")?;
    let archive = match &config.archive_path {
        Some(path) => Some(Arc::new(Archive::open(path)?)),
        None => None,
    };

    let mut tasks: Vec<Task> = Vec::new();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let mut pending: VecDeque<String> = raw_urls.into_iter().collect();
    let mut visited: HashSet<String> = HashSet::new();
    let mut processed = 0usize;

    while let Some(raw) = pending.pop_front() {
        if !visited.insert(raw.clone()) {
            continue;
        }
        processed += 1;
        if processed > MAX_QUEUED_URLS {
            eprintln!("warning: stopping after {MAX_QUEUED_URLS} URLs");
            break;
        }
        let normalized = normalize_input_url(&raw);
        let url = Url::parse(&normalized).with_context(|| format!("invalid URL: {raw}"))?;
        let extractor =
            extractor::find(&url).ok_or_else(|| anyhow!("no extractor for URL: {raw}"))?;
        let dir_fmt =
            config.directory_format(extractor.category(), extractor.directory_format());
        let file_fmt =
            config.filename_format(extractor.category(), extractor.filename_format());
        let archive_fmt = extractor.archive_format();
        let category = extractor.category();
        if config.verbose {
            eprintln!("[{category}] extracting {url}");
        }
        let extraction = extractor
            .extract(&ctx, url.clone())
            .await
            .with_context(|| format!("{category} failed for {raw}"))?;
        if config.verbose {
            eprintln!(
                "[{category}] {} item(s), {} queued",
                extraction.items.len(),
                extraction.queue.len()
            );
        }
        for queued in extraction.queue {
            pending.push_back(queued);
        }
        for item in extraction.items {
            let dir = template::render(&dir_fmt, &item.fields);
            let filename = template::render(&file_fmt, &item.fields);
            let archive_key = template::render(archive_fmt, &item.fields);
            if filename.is_empty() {
                eprintln!("warning: empty filename for {} (skipping)", item.url);
                continue;
            }
            let dest = config.base_dir.join(&dir).join(&filename);
            if config.verbose {
                eprintln!(
                    "  {} -> {} (archive key: {})",
                    item.url,
                    dest.display(),
                    archive_key
                );
            }
            tasks.push(Task {
                url: item.url,
                dest,
                archive_key,
                referer: item.referer,
                category: category.to_string(),
                fields: item.fields,
            });
        }
    }

    let opts = DownloadOptions {
        force: config.force,
        no_part: config.no_part,
        simulate: config.simulate,
        retries: config.retries,
        postprocessors: post_ops,
    };
    let jobs = config.jobs;
    let mut downloaded = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;

    let client_ref = &client;
    let opts_ref = &opts;
    let archive_ref = archive.as_deref();
    let stream = stream::iter(tasks.into_iter().map(|task| async move {
        download_one(client_ref, archive_ref, task, opts_ref).await
    }))
    .buffer_unordered(jobs);
    tokio::pin!(stream);
    while let Some(outcome) = stream.next().await {
        match outcome {
            Outcome::Downloaded { dest, bytes } => {
                downloaded += 1;
                println!("saved {} ({})", dest.display(), human_bytes(bytes));
            }
            Outcome::Simulated { dest } => {
                println!("{}", dest.display());
            }
            Outcome::Skipped { dest, reason } => {
                skipped += 1;
                if config.verbose {
                    eprintln!("skipped {} ({})", dest.display(), reason);
                }
            }
            Outcome::Failed { dest, error } => {
                failed += 1;
                eprintln!("failed {}: {}", dest.display(), error);
            }
        }
    }

    if config.verbose || failed > 0 {
        eprintln!("done: {downloaded} downloaded, {skipped} skipped, {failed} failed");
    }
    if failed > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = n as f64;
    let mut idx = 0;
    while value >= 1024.0 && idx < UNITS.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[idx])
    }
}

fn normalize_input_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("noop")
        || trimmed.eq_ignore_ascii_case("nop")
        || trimmed.eq_ignore_ascii_case("noop:")
        || trimmed.eq_ignore_ascii_case("nop:")
    {
        "noop://".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_noop_aliases() {
        assert_eq!(normalize_input_url("noop"), "noop://");
        assert_eq!(normalize_input_url("NOP"), "noop://");
        assert_eq!(normalize_input_url("noop:"), "noop://");
        assert_eq!(
            normalize_input_url("oauth:pixiv"),
            "oauth:pixiv"
        );
        assert_eq!(
            normalize_input_url("recursive:https://example.com"),
            "recursive:https://example.com"
        );
    }
}
