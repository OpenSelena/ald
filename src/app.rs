use anyhow::{anyhow, Context, Result};
use futures_util::stream::{self, StreamExt};
use std::sync::Arc;
use url::Url;

use crate::archive::Archive;
use crate::cli::Cli;
use crate::config::RuntimeConfig;
use crate::downloader::{download_one, DownloadOptions, Outcome, Task};
use crate::extractor::{self, Ctx};
use crate::http::Client;
use crate::template;

pub async fn run(args: Cli) -> Result<()> {
    if args.list_extractors {
        for (category, name) in extractor::list() {
            println!("{category}\t{name}");
        }
        return Ok(());
    }
    if args.urls.is_empty() {
        return Err(anyhow!("no URLs given (try --help)"));
    }

    let config = RuntimeConfig::from_cli(&args)?;
    if config.verbose {
        eprintln!(
            "ald {}: {} extractor(s) registered",
            env!("CARGO_PKG_VERSION"),
            extractor::list().len()
        );
    }
    let client = Client::new(
        config.user_agent.clone(),
        config.cookie_file.as_deref(),
        config.retries,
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
    for raw in &args.urls {
        let url = Url::parse(raw).with_context(|| format!("invalid URL: {raw}"))?;
        let extractor = extractor::find(&url).ok_or_else(|| anyhow!("no extractor for URL: {raw}"))?;
        let dir_fmt = config.directory_format(extractor.category(), extractor.directory_format());
        let file_fmt = config.filename_format(extractor.category(), extractor.filename_format());
        let archive_fmt = extractor.archive_format();
        if config.verbose {
            eprintln!("[{}] extracting {}", extractor.category(), url);
        }
        let extraction = extractor
            .extract(&ctx, url.clone())
            .await
            .with_context(|| format!("{} failed for {}", extractor.category(), raw))?;
        if config.verbose {
            eprintln!("[{}] {} item(s)", extractor.category(), extraction.items.len());
        }
        for item in extraction.items {
            let dir = template::render(&dir_fmt, &item.fields);
            let filename = template::render(&file_fmt, &item.fields);
            let archive_key = template::render(archive_fmt, &item.fields);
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
                category: extractor.category().to_string(),
            });
        }
    }

    let opts = DownloadOptions {
        force: config.force,
        no_part: config.no_part,
        simulate: config.simulate,
        retries: config.retries,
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
