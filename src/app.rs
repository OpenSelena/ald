use anyhow::{anyhow, Context, Result};
use futures_util::stream::{self, StreamExt};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use url::Url;

use crate::archive::Archive;
use crate::cache::Cache;
use crate::cli::Cli;
use crate::config::{config_create, config_open, config_status, RuntimeConfig};
use crate::downloader::{download_one, DownloadOptions, Outcome, Task};
use crate::extractor::{self, Ctx};
use crate::filter::{
    check_date_bounds, eval_expr, parse_date_epoch, CategoryFilter, DateVerdict, RangeDecision,
    RangeMatcher, TagFilter,
};
use crate::http::{sleep_range_ms, Client, HttpOptions};
use crate::postprocess::{
    self, CliPostOptions, CompareEqualAction, PostEvent, PostOp, PostOpSpec,
};
use crate::template;
use crate::update::{parse_update_mode, run_update};

const MAX_QUEUED_URLS: usize = 10_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputAction {
    ReadOnly,
    Comment,
    Delete,
}

fn append_line(path: Option<&PathBuf>, line: &str) {
    let Some(p) = path else {
        return;
    };
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(file, "{line}");
    }
}

fn handle_cache_cli(args: &Cli, config: &RuntimeConfig) -> Result<bool> {
    if args.cache_status {
        let cache = Cache::open(config.cache_file.as_deref())?;
        let (total, valid, expired) = cache.stats()?;
        println!(
            "cache file: {}\ntotal: {total}\nvalid: {valid}\nexpired: {expired}",
            cache.path.display()
        );
        return Ok(true);
    }
    if let Some(ref module) = args.cache_show {
        let cache = Cache::open(config.cache_file.as_deref())?;
        for entry in cache.list(module)? {
            println!("{}\t{}\t{}", entry.key, entry.expires, entry.value);
        }
        return Ok(true);
    }
    if let Some(ref module) = args.clear_cache {
        let cache = Cache::open(config.cache_file.as_deref())?;
        let removed = cache.clear(module)?;
        println!("removed {removed} cache entry(ies)");
        return Ok(true);
    }
    if args.cache_vacuum {
        let cache = Cache::open(config.cache_file.as_deref())?;
        let (before, after) = cache.vacuum()?;
        println!(
            "vacuumed {} ({} -> {}, saved {})",
            cache.path.display(),
            human_bytes(before),
            human_bytes(after),
            human_bytes(before.saturating_sub(after)),
        );
        return Ok(true);
    }
    Ok(false)
}

fn build_dest_path(
    config: &RuntimeConfig,
    dir_fmt: &str,
    file_fmt: &str,
    raw_fields: &BTreeMap<String, String>,
) -> PathBuf {
    let safe_fields = config.sanitizer.sanitize_fields(raw_fields);
    let mut dest_dir = config.base_dir.clone();
    for seg in template::render(dir_fmt, &safe_fields)
        .split(['/', '\\'])
        .map(|s| config.sanitizer.clean_segment(s))
        .filter(|s| !s.is_empty() && s != "." && s != "..")
    {
        dest_dir.push(seg);
    }
    let rendered_name = template::render(file_fmt, &safe_fields);
    let cleaned_name = config.sanitizer.clean_segment(&rendered_name);
    let filename = if cleaned_name.is_empty() {
        "file.bin".to_string()
    } else {
        cleaned_name
    };
    dest_dir.join(filename)
}

type TrackedInputFile = (PathBuf, InputAction, Vec<String>);

fn collect_input_urls(args: &Cli) -> Result<(Vec<String>, Vec<TrackedInputFile>)> {
    let mut raw_urls: Vec<String> = args.urls.clone();
    let mut tracked_files: Vec<TrackedInputFile> = Vec::new();

    let mut load_file = |file: &Path, action: InputAction| -> Result<()> {
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("failed to read input file {}", file.display()))?;
        let mut urls_from_file = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                raw_urls.push(trimmed.to_string());
                urls_from_file.push(trimmed.to_string());
            }
        }
        if action != InputAction::ReadOnly {
            tracked_files.push((file.to_path_buf(), action, urls_from_file));
        }
        Ok(())
    };

    for file in &args.input_files {
        load_file(file, InputAction::ReadOnly)?;
    }
    for file in &args.input_files_comment {
        load_file(file, InputAction::Comment)?;
    }
    for file in &args.input_files_delete {
        load_file(file, InputAction::Delete)?;
    }
    Ok((raw_urls, tracked_files))
}

fn update_input_files(tracked: &[TrackedInputFile], failed_inputs: &HashSet<String>) {
    for (path, action, urls) in tracked {
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        let done_set: HashSet<&str> = urls
            .iter()
            .filter(|u| !failed_inputs.contains(*u))
            .map(String::as_str)
            .collect();
        if done_set.is_empty() {
            continue;
        }
        let mut out_lines = Vec::new();
        for line in content.lines() {
            let trimmed = line.trim();
            if done_set.contains(trimmed) {
                match action {
                    InputAction::Comment => out_lines.push(format!("# {trimmed}")),
                    InputAction::Delete => {}
                    InputAction::ReadOnly => out_lines.push(line.to_string()),
                }
            } else {
                out_lines.push(line.to_string());
            }
        }
        let mut new_body = out_lines.join("\n");
        if content.ends_with('\n') && !new_body.is_empty() {
            new_body.push('\n');
        }
        let _ = std::fs::write(path, new_body);
    }
}

pub async fn run(args: Cli) -> Result<()> {
    if args.list_extractors {
        for (category, name) in extractor::list() {
            println!("{category}\t{name}");
        }
        return Ok(());
    }
    if args.list_modules {
        let unique: BTreeSet<&str> = extractor::list().into_iter().map(|(cat, _)| cat).collect();
        for module in unique {
            println!("{module}");
        }
        return Ok(());
    }
    if args.config_create {
        return config_create(args.config_type.as_deref());
    }
    if args.config_status {
        return config_status(args.config_type.as_deref());
    }
    if args.config_open {
        return config_open(args.config_type.as_deref());
    }

    let config = RuntimeConfig::from_cli(&args)?;
    if handle_cache_cli(&args, &config)? {
        return Ok(());
    }
    if let Some(mode) = parse_update_mode(args.update_check, args.update, args.update_to.as_deref()) {
        let client = Client::with_options(HttpOptions {
            user_agent: config.user_agent.clone(),
            proxy: config.proxy.clone(),
            xff: config.xff.clone(),
            timeout_secs: config.timeout_secs,
            verify_tls: config.verify_tls,
            ip_family: config.ip_family,
            print_traffic: config.print_traffic,
            ..Default::default()
        })?;
        return run_update(&client, mode).await;
    }

    let (raw_urls, tracked_inputs) = collect_input_urls(&args)?;
    if raw_urls.is_empty() {
        return Err(anyhow!("no URLs given (try --help)"));
    }

    if config.extractor_info {
        for raw in &raw_urls {
            let normalized = normalize_input_url(raw);
            let url = Url::parse(&normalized).with_context(|| format!("invalid URL: {raw}"))?;
            let ext = extractor::find(&url)
                .ok_or_else(|| anyhow!("no extractor for URL: {raw}"))?;
            let cat = ext.category();
            let dir = config.directory_format(cat, ext.directory_format());
            let fname = config.filename_format(cat, ext.filename_format());
            println!("URL: {raw}");
            println!("  Category:         {cat}");
            println!("  Name:             {}", ext.name());
            println!("  Directory format: {dir}");
            println!("  Filename format:  {fname}");
            println!("  Archive format:   {}", ext.archive_format());
        }
        return Ok(());
    }

    let print_only = !args.print_specs.is_empty()
        || (!args.print_to_file.is_empty()
            && args.print_and_download.is_empty()
            && args.print_to_file_and_download.is_empty());

    let mtime_effective = args
        .mtime_field
        .as_deref()
        .or(if args.mtime_from_date {
            Some("date|created_at")
        } else {
            None
        });
    let ugoira_effective = args
        .ugoira
        .as_deref()
        .or(args.ugoira_conv.as_deref())
        .or(if args.ugoira_conv_lossless {
            Some("vp9-lossless")
        } else if args.ugoira_conv_copy {
            Some("copy")
        } else {
            None
        });

    let post_ops = postprocess::build_ops_with_cli(
        &config.file,
        &CliPostOptions {
            write_metadata: args.write_metadata,
            write_info_json: args.write_info_json,
            write_tags: args.write_tags,
            zip: args.zip,
            cbz: args.cbz,
            exec: args.exec.as_deref(),
            exec_after: args.exec_after.as_deref(),
            rename_from: args.rename_from.as_deref(),
            rename_to: args.rename_to.as_deref(),
            mtime_field: mtime_effective,
            ugoira: ugoira_effective,
            extra_names: &args.postprocessors,
            extra_options: &args.postprocessor_options,
            no_postprocessors: args.no_postprocessors,
            print_specs: &args.print_specs,
            print_and_download: &args.print_and_download,
            print_to_file: &args.print_to_file,
            print_to_file_and_download: &args.print_to_file_and_download,
        },
    );
    if config.verbose {
        let msg = format!(
            "ald {}: {} extractor(s) registered, {} postprocessor(s)",
            env!("CARGO_PKG_VERSION"),
            extractor::list().len(),
            post_ops.len()
        );
        eprintln!("{msg}");
        append_line(config.logfile.as_ref(), &msg);
    }

    let client = Client::with_options(HttpOptions {
        user_agent: config.user_agent.clone(),
        cookie_file: config.cookie_file.clone(),
        browser_cookies: config.browser_cookies.clone(),
        retries: config.retries,
        proxy: config.proxy.clone(),
        xff: config.xff.clone(),
        timeout_secs: config.timeout_secs,
        verify_tls: config.verify_tls,
        ip_family: config.ip_family,
        sleep_request_ms: config.sleep_request_ms,
        sleep_retries: config.sleep_retries.clone(),
        sleep_429: config.sleep_429.clone(),
        write_pages: config.write_pages,
        print_traffic: config.print_traffic,
    })
    .context("failed to initialize HTTP client")?;

    let archive = match &config.archive_path {
        Some(path) => Some(Arc::new(Archive::open(path)?)),
        None => None,
    };

    let cat_whitelist = config
        .whitelist
        .as_deref()
        .map(|s| CategoryFilter::parse(s, true));
    let cat_blacklist = config
        .blacklist
        .as_deref()
        .map(|s| CategoryFilter::parse(s, false));
    let tags_whitelist = config
        .tags_whitelist
        .as_deref()
        .map(|s| TagFilter::parse(s, true));
    let tags_blacklist = config
        .tags_blacklist
        .as_deref()
        .map(|s| TagFilter::parse(s, false));
    let date_after = config.date_after.as_deref().and_then(parse_date_epoch);
    let date_before = config.date_before.as_deref().and_then(parse_date_epoch);
    let mut file_range = config
        .range
        .as_deref()
        .map(RangeMatcher::parse)
        .transpose()?;
    let mut post_range = config
        .post_range
        .as_deref()
        .map(RangeMatcher::parse)
        .transpose()?;
    let mut child_range = config
        .chapter_range
        .as_deref()
        .map(RangeMatcher::parse)
        .transpose()?;

    let mut tasks: Vec<Task> = Vec::new();
    let mut dump_records: Vec<Value> = Vec::new();
    let mut printed_keywords: HashSet<String> = HashSet::new();
    let mut post_batches: Vec<(PathBuf, BTreeMap<String, String>, String)> = Vec::new();
    let mut post_seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut failed_inputs: HashSet<String> = HashSet::new();
    let mut first_url = true;

    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let mut pending: VecDeque<String> = raw_urls.into_iter().collect();
    let mut visited: HashSet<String> = HashSet::new();
    let mut processed = 0usize;

    let print_and_action_prepare: Vec<PostOpSpec> = post_ops
        .iter()
        .filter(|s| {
            s.event == PostEvent::Prepare && matches!(s.op, PostOp::Print { .. } | PostOp::Actions { .. })
        })
        .cloned()
        .collect();

    while let Some(raw) = pending.pop_front() {
        if !visited.insert(raw.clone()) {
            continue;
        }
        processed += 1;
        if processed > MAX_QUEUED_URLS {
            eprintln!("warning: stopping after {MAX_QUEUED_URLS} URLs");
            break;
        }
        if !first_url {
            if let Some(sleep) = config.sleep_extractor_ms {
                sleep_range_ms(sleep).await;
            }
        }
        first_url = false;

        let normalized = normalize_input_url(&raw);
        let url = Url::parse(&normalized).with_context(|| format!("invalid URL: {raw}"))?;
        let Some(extractor) = extractor::find(&url) else {
            append_line(config.unsupportedfile.as_ref(), &raw);
            if config.unsupportedfile.is_some() {
                eprintln!("warning: no extractor for URL: {raw}");
                continue;
            }
            return Err(anyhow!("no extractor for URL: {raw}"));
        };
        let raw_category = extractor.category();
        let category = config.map_category(raw_category);
        if let Some(ref wf) = cat_whitelist {
            if !wf.allows(category) && !wf.allows(raw_category) {
                continue;
            }
        }
        if let Some(ref bf) = cat_blacklist {
            if !bf.allows(category) || !bf.allows(raw_category) {
                continue;
            }
        }

        let dir_fmt = config.directory_format(category, extractor.directory_format());
        let file_fmt = config.filename_format(category, extractor.filename_format());
        let archive_fmt = extractor.archive_format();
        if config.verbose {
            let msg = format!("[{category}] extracting {url}");
            eprintln!("{msg}");
            append_line(config.logfile.as_ref(), &msg);
        }

        let extraction = match extractor.extract(&ctx, url.clone()).await {
            Ok(ext) => ext,
            Err(err) => {
                failed_inputs.insert(raw.clone());
                append_line(config.errorfile.as_ref(), &raw);
                return Err(err).with_context(|| format!("{category} failed for {raw}"));
            }
        };
        if config.verbose {
            let msg = format!(
                "[{category}] {} item(s), {} queued",
                extraction.items.len(),
                extraction.queue.len()
            );
            eprintln!("{msg}");
            append_line(config.logfile.as_ref(), &msg);
        }

        for queued in extraction.queue {
            if let Some(ref expr) = config.chapter_filter {
                let q_fields = BTreeMap::from([("url".into(), queued.clone())]);
                if !eval_expr(expr, &q_fields)? {
                    continue;
                }
            }
            if let Some(ref mut matcher) = child_range {
                match matcher.next_matches() {
                    RangeDecision::Match => {}
                    RangeDecision::Skip => continue,
                    RangeDecision::Stop => break,
                }
            }
            if config.dump_json
                && !config.resolve_urls
                && !matches!(category, "urlshortener" | "recursive")
            {
                let rec = serde_json::json!({
                    "category": category,
                    "type": "queue",
                    "url": queued,
                });
                if config.jsonl {
                    println!("{}", serde_json::to_string(&rec)?);
                } else {
                    dump_records.push(rec);
                }
                continue;
            }
            pending.push_back(queued);
        }

        let mut last_post_key: Option<String> = None;
        let mut last_post_verdict = RangeDecision::Match;
        for (item_idx, mut item) in extraction.items.into_iter().enumerate() {
            if category != raw_category {
                item.fields.insert("category".into(), category.to_string());
            }
            if date_after.is_some() || date_before.is_some() {
                let date_str = item
                    .fields
                    .get("date")
                    .or_else(|| item.fields.get("created_at"))
                    .map(String::as_str)
                    .unwrap_or("");
                match check_date_bounds(date_str, date_after, date_before) {
                    DateVerdict::Allow => {}
                    DateVerdict::Skip => continue,
                    DateVerdict::StopExtraction => break,
                }
            }
            if let Some(ref tw) = tags_whitelist {
                if !tw.allows(&item.fields) {
                    continue;
                }
            }
            if let Some(ref tb) = tags_blacklist {
                if !tb.allows(&item.fields) {
                    continue;
                }
            }
            if let Some(ref expr) = config.post_filter {
                if !eval_expr(expr, &item.fields)? {
                    continue;
                }
            }
            if let Some(ref mut matcher) = post_range {
                let post_key = item
                    .fields
                    .get("post_id")
                    .or_else(|| item.fields.get("tweet_id"))
                    .or_else(|| item.fields.get("submission_id"))
                    .or_else(|| item.fields.get("id"))
                    .cloned()
                    .unwrap_or_else(|| format!("__idx_{item_idx}"));
                if last_post_key.as_deref() != Some(&post_key) {
                    last_post_key = Some(post_key);
                    last_post_verdict = matcher.next_matches();
                }
                match last_post_verdict {
                    RangeDecision::Match => {}
                    RangeDecision::Skip => continue,
                    RangeDecision::Stop => break,
                }
            }
            if let Some(ref expr) = config.filter {
                if !eval_expr(expr, &item.fields)? {
                    continue;
                }
            }
            if let Some(ref mut matcher) = file_range {
                match matcher.next_matches() {
                    RangeDecision::Match => {}
                    RangeDecision::Skip => continue,
                    RangeDecision::Stop => break,
                }
            }

            let dest = build_dest_path(&config, &dir_fmt, &file_fmt, &item.fields);
            if !print_and_action_prepare.is_empty() {
                postprocess::apply_event(
                    &print_and_action_prepare,
                    PostEvent::Prepare,
                    &dest,
                    &mut item.fields,
                    &item.url,
                )?;
            }

            if print_only {
                continue;
            }
            if config.get_urls {
                println!("{}", item.url);
                continue;
            }
            if config.list_keywords {
                if printed_keywords.insert(category.to_string()) {
                    println!("Keywords for '{category}':");
                    for (k, v) in &item.fields {
                        if !k.starts_with('_') {
                            println!("  {k}: {v}");
                        }
                    }
                }
                continue;
            }
            if config.dump_json {
                let mut meta = Map::new();
                for (k, v) in &item.fields {
                    if !k.starts_with('_') {
                        meta.insert(k.clone(), Value::String(v.clone()));
                    }
                }
                let rec = serde_json::json!({
                    "category": category,
                    "url": item.url,
                    "metadata": meta,
                });
                if config.jsonl {
                    println!("{}", serde_json::to_string(&rec)?);
                } else {
                    dump_records.push(rec);
                }
                continue;
            }

            if let Some(dir) = dest.parent() {
                let dir_buf = dir.to_path_buf();
                if post_seen_dirs.insert(dir_buf.clone()) {
                    post_batches.push((dir_buf, item.fields.clone(), raw.clone()));
                }
            }

            let archive_key = template::render(archive_fmt, &item.fields);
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

    if let Some(ref export_path) = config.cookies_export {
        let count = client.export_netscape_cookies(export_path)?;
        if config.verbose {
            eprintln!("exported {count} cookie(s) to {}", export_path.display());
        }
    }

    if print_only || config.get_urls || config.list_keywords {
        update_input_files(&tracked_inputs, &failed_inputs);
        return Ok(());
    }
    if config.dump_json {
        if !config.jsonl {
            println!("{}", serde_json::to_string_pretty(&dump_records)?);
        }
        update_input_files(&tracked_inputs, &failed_inputs);
        return Ok(());
    }

    if tasks.is_empty() {
        if config.verbose {
            eprintln!("nothing to download");
        }
        update_input_files(&tracked_inputs, &failed_inputs);
        return Ok(());
    }

    let opts = Arc::new(DownloadOptions {
        force: config.force,
        no_part: config.no_part,
        simulate: config.simulate,
        mtime: config.mtime,
        retries: config.retries,
        chunk_size: config.chunk_size,
        rate_limit: config.rate_limit,
        filesize_min: config.filesize_min,
        filesize_max: config.filesize_max,
        sleep_ms: config.sleep_ms,
        sleep_skip_ms: config.sleep_skip_ms,
        postprocessors: post_ops.clone(),
    });

    let mut downloaded = 0usize;
    let mut skipped = 0usize;
    let mut skip_streak = 0usize;
    let mut compare_equal_streak = 0usize;
    let mut failed = 0usize;
    let abort_limit = config.terminate_after.or(config.abort_after);

    let stream = stream::iter(tasks.into_iter().map(|task| {
        let client = &client;
        let archive = archive.as_deref();
        let opts = opts.clone();
        async move {
            let url = task.url.clone();
            let outcome = download_one(client, archive, task, &opts).await;
            (url, outcome)
        }
    }))
    .buffer_unordered(config.jobs);

    tokio::pin!(stream);
    while let Some((src_url, outcome)) = stream.next().await {
        match outcome {
            Outcome::Downloaded { dest, bytes } => {
                downloaded += 1;
                skip_streak = 0;
                compare_equal_streak = 0;
                if !config.quiet && !config.warning {
                    println!("saved {} ({})", dest.display(), human_bytes(bytes));
                }
                append_line(
                    config.logfile.as_ref(),
                    &format!("saved {} ({bytes} B)", dest.display()),
                );
            }
            Outcome::Simulated { dest } => {
                skip_streak = 0;
                compare_equal_streak = 0;
                println!("{}", dest.display());
            }
            Outcome::Skipped {
                dest,
                reason,
                compare_action,
            } => {
                skipped += 1;
                skip_streak += 1;
                if config.verbose {
                    let msg = format!("skipped {} ({})", dest.display(), reason);
                    eprintln!("{msg}");
                    append_line(config.logfile.as_ref(), &msg);
                }
                if let Some((action, max_hits)) = compare_action {
                    compare_equal_streak += 1;
                    if compare_equal_streak >= max_hits {
                        if config.verbose {
                            eprintln!(
                                "compare equal threshold ({compare_equal_streak}) reached"
                            );
                        }
                        if action == CompareEqualAction::Exit {
                            std::process::exit(0);
                        }
                        break;
                    }
                } else {
                    compare_equal_streak = 0;
                }
                if let Some(limit) = abort_limit {
                    if skip_streak >= limit {
                        if config.verbose {
                            eprintln!("stopping after {skip_streak} consecutive skip(s)");
                        }
                        break;
                    }
                }
            }
            Outcome::Failed { dest, error } => {
                failed += 1;
                skip_streak = 0;
                compare_equal_streak = 0;
                let msg = format!("failed {}: {}", dest.display(), error);
                eprintln!("{msg}");
                append_line(config.logfile.as_ref(), &msg);
                append_line(config.errorfile.as_ref(), &src_url);
            }
        }
    }

    if !config.simulate {
        for (dir, mut batch_fields, src_url) in post_batches {
            let anchor = dir.join("info.json");
            if let Err(err) = postprocess::apply_event(
                &post_ops,
                PostEvent::Post,
                &anchor,
                &mut batch_fields,
                &src_url,
            ) {
                eprintln!("post hook warning ({}): {err:#}", dir.display());
            }
            if let Err(err) = postprocess::apply_event(
                &post_ops,
                PostEvent::After,
                &anchor,
                &mut batch_fields,
                &src_url,
            ) {
                eprintln!("after hook warning ({}): {err:#}", dir.display());
            }
        }
    }

    update_input_files(&tracked_inputs, &failed_inputs);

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
    use clap::Parser;

    #[test]
    fn normalizes_noop_aliases() {
        assert_eq!(normalize_input_url("noop"), "noop://");
        assert_eq!(normalize_input_url("NOP"), "noop://");
        assert_eq!(normalize_input_url("noop:"), "noop://");
        assert_eq!(normalize_input_url("oauth:pixiv"), "oauth:pixiv");
        assert_eq!(
            normalize_input_url("recursive:https://example.com"),
            "recursive:https://example.com"
        );
    }

    #[test]
    fn builds_sanitized_destination_path() {
        let cli = Cli::parse_from([
            "ald",
            "--ignore-config",
            "-d",
            "/tmp/out",
            "--path-restrict",
            "windows",
        ]);
        let cfg = RuntimeConfig::from_cli(&cli).unwrap();
        let fields = BTreeMap::from([
            ("category".into(), "site".into()),
            ("artist".into(), "bad:name/here".into()),
            ("id".into(), "../escape".into()),
            ("extension".into(), "jpeg".into()),
        ]);
        let dest = build_dest_path(&cfg, "{category}/{artist}", "{id}.{extension}", &fields);
        assert_eq!(
            dest,
            PathBuf::from("/tmp/out/site/bad_name_here/.._escape.jpg")
        );
    }

    #[test]
    fn comments_processed_input_file_entries() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ald-input-comment-{nanos}.txt"));
        std::fs::write(&path, "https://a.test/1\nhttps://b.test/2\n").unwrap();
        let tracked = vec![(
            path.clone(),
            InputAction::Comment,
            vec!["https://a.test/1".into(), "https://b.test/2".into()],
        )];
        let failed = HashSet::from(["https://b.test/2".into()]);
        update_input_files(&tracked, &failed);
        let updated = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(updated, "# https://a.test/1\nhttps://b.test/2\n");
    }
}
