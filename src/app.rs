use anyhow::{anyhow, Context, Result};
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::archive::Archive;
use crate::cache::Cache;
use crate::cli::Cli;
use crate::config::{
    config_create, config_open, config_status, LogActionRule, RuntimeConfig,
};
use crate::downloader::{download_one, DownloadOptions, Outcome, Task, TaskHttpConfig};
use crate::extractor::{self, Ctx};
use crate::filter::{
    check_date_bounds, eval_expr, parse_date_epoch, CategoryFilter, DateVerdict, RangeDecision,
    RangeMatcher, TagFilter,
};
use crate::http::{sleep_range_ms, Client, HttpOptions, HttpScope, ReplayTransport};
use crate::postprocess::{
    self, ActionControl, CliPostOptions, CompareEqualAction, PostEvent, PostOp, PostOpSpec,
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

#[derive(Clone, Default)]
struct QueueEntry {
    url: String,
    parent_fields: Option<BTreeMap<String, String>>,
    parent_dir_fmt: Option<String>,
    parent_category: Option<String>,
    parent_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy)]
pub struct ExitCodeError(pub i32);

impl std::fmt::Display for ExitCodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exit status {}", self.0)
    }
}

impl std::error::Error for ExitCodeError {}

fn init_logfile(config: &RuntimeConfig) {
    if config.logfile_append {
        return;
    }
    if let Some(ref p) = config.logfile {
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let _ = std::fs::write(p, b"");
    }
}

async fn emit_log(
    config: &RuntimeConfig,
    rules: &[LogActionRule],
    action_status: &mut i32,
    level: &str,
    msg: &str,
) -> ActionControl {
    let mut ctrl = ActionControl::default();
    let mut dummy_fields = BTreeMap::new();
    for rule in rules {
        let lvl_ok = rule
            .level
            .as_deref()
            .is_none_or(|l| l.eq_ignore_ascii_case(level));
        let pat_ok = rule
            .pattern
            .as_ref()
            .is_none_or(|re| re.is_match(msg));
        if lvl_ok && pat_ok {
            let specs_owned = rule.specs.clone();
            let no_input = config.no_input;
            let mut fields_moved = std::mem::take(&mut dummy_fields);
            if let Ok((Ok(next), updated_fields)) = tokio::task::spawn_blocking(move || {
                let res = postprocess::execute_action_specs(&specs_owned, &mut fields_moved, no_input);
                (res, fields_moved)
            })
            .await
            {
                dummy_fields = updated_fields;
                if next.status != 0 {
                    *action_status |= next.status;
                    ctrl.status = next.status;
                }
                if next.log_level_override.is_some() {
                    ctrl.log_level_override = next.log_level_override;
                }
                if next.exit_code.is_some() {
                    ctrl.exit_code = next.exit_code;
                }
                ctrl.terminate |= next.terminate;
                ctrl.restart |= next.restart;
                if ctrl.exit_code.is_some() {
                    break;
                }
            }
        }
    }
    let effective_lvl = ctrl.log_level_override.as_deref().unwrap_or(level);
    let min_allowed = config
        .output
        .log_level
        .as_deref()
        .map(|s| s.to_ascii_lowercase());
    let suppressed_by_cfg = matches!(min_allowed.as_deref(), Some("error"))
        && !effective_lvl.eq_ignore_ascii_case("error")
        || matches!(min_allowed.as_deref(), Some("warning"))
            && matches!(effective_lvl, "debug" | "info");
    if !suppressed_by_cfg {
        let line = config.output.format_log(effective_lvl, msg);
        eprintln!("{line}");
        append_line(config.logfile.as_ref(), msg);
    }
    ctrl
}

fn install_signal_handlers(config: &RuntimeConfig) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let to_kind = |name: &str| match name.trim().to_ascii_uppercase().as_str() {
            "SIGINT" | "INT" => Some(SignalKind::interrupt()),
            "SIGTERM" | "TERM" => Some(SignalKind::terminate()),
            "SIGHUP" | "HUP" => Some(SignalKind::hangup()),
            "SIGUSR1" | "USR1" => Some(SignalKind::user_defined1()),
            "SIGUSR2" | "USR2" => Some(SignalKind::user_defined2()),
            _ => None,
        };
        for sig_name in &config.signals_ignore {
            if let Some(kind) = to_kind(sig_name) {
                if let Ok(mut rx) = signal(kind) {
                    tokio::spawn(async move {
                        while rx.recv().await.is_some() {}
                    });
                }
            } else if config.verbose {
                eprintln!("warning: signal '{sig_name}' is not supported");
            }
        }
        for (sig_name, specs) in &config.signals_actions {
            if let Some(kind) = to_kind(sig_name) {
                let specs_owned = specs.clone();
                let no_input = config.no_input;
                if let Ok(mut rx) = signal(kind) {
                    tokio::spawn(async move {
                        while rx.recv().await.is_some() {
                            let s = specs_owned.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                let mut fields = BTreeMap::new();
                                let _ = postprocess::execute_action_specs(&s, &mut fields, no_input);
                            })
                            .await;
                        }
                    });
                }
            } else if config.verbose {
                eprintln!("warning: signal '{sig_name}' is not supported");
            }
        }
    }
    #[cfg(not(unix))]
    {
        if config.signals_ignore.iter().any(|s| s.eq_ignore_ascii_case("SIGINT")) {
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
            });
        } else if let Some(specs) = config.signals_actions.get("SIGINT").cloned() {
            let no_input = config.no_input;
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    let _ = tokio::task::spawn_blocking(move || {
                        let mut fields = BTreeMap::new();
                        let _ = postprocess::execute_action_specs(&specs, &mut fields, no_input);
                    })
                    .await;
                }
            });
        }
    }
}

#[cfg(test)]
fn build_dest_path_in_base(
    config: &RuntimeConfig,
    base_dir: &Path,
    dir_fmt: &str,
    file_fmt: &str,
    raw_fields: &BTreeMap<String, String>,
) -> PathBuf {
    build_dest_path_with_default(config, base_dir, dir_fmt, file_fmt, raw_fields, None)
}

fn build_dest_path_for(
    config: &RuntimeConfig,
    category: &str,
    base_dir: &Path,
    dir_fmt: &str,
    file_fmt: &str,
    raw_fields: &BTreeMap<String, String>,
) -> PathBuf {
    let kw_default = config.extractor_keywords_default(category);
    build_dest_path_with_default(
        config,
        base_dir,
        dir_fmt,
        file_fmt,
        raw_fields,
        kw_default.as_deref(),
    )
}

fn build_dest_path_with_default(
    config: &RuntimeConfig,
    base_dir: &Path,
    dir_fmt: &str,
    file_fmt: &str,
    raw_fields: &BTreeMap<String, String>,
    kw_default: Option<&str>,
) -> PathBuf {
    let safe_fields = config.sanitizer.sanitize_fields(raw_fields);
    let safe_default = kw_default.map(|d| config.sanitizer.clean_chars(d));
    let mut dest_dir = base_dir.to_path_buf();
    for seg in template::render_with_default(dir_fmt, &safe_fields, safe_default.as_deref())
        .split(['/', '\\'])
        .map(|s| config.sanitizer.clean_segment(s))
        .filter(|s| !s.is_empty() && s != "." && s != "..")
    {
        dest_dir.push(seg);
    }
    dest_dir = config.sanitizer.finalize_dir(&dest_dir);
    let rendered_name =
        template::render_with_default(file_fmt, &safe_fields, safe_default.as_deref());
    let cleaned_name = config.sanitizer.clean_segment(&rendered_name);
    let filename = if cleaned_name.is_empty() {
        "file.bin".to_string()
    } else {
        cleaned_name
    };
    dest_dir.join(filename)
}

fn follow_template_for(config: &RuntimeConfig, category: &str) -> Option<String> {
    let cat_ptr = format!("/extractor/{category}/follow");
    config
        .file
        .pointer(&cat_ptr)
        .or_else(|| config.file.pointer("/extractor/base/follow"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parent_metadata_prefix(config: &RuntimeConfig, category: &str) -> Option<String> {
    let cat_ptr = format!("/extractor/{category}/parent-metadata");
    match config.file.pointer(&cat_ptr) {
        Some(Value::Bool(true)) => Some(String::new()),
        Some(Value::Bool(false)) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => config.parent_metadata.clone(),
    }
}

fn inject_item_metadata(
    config: &RuntimeConfig,
    category: &str,
    extractor_name: &str,
    item_url: &str,
    entry: &QueueEntry,
    fields: &mut BTreeMap<String, String>,
) {
    if let (Some(prefix), Some(parent_fields)) =
        (parent_metadata_prefix(config, category), entry.parent_fields.as_ref())
    {
        if prefix.is_empty() {
            for (k, v) in parent_fields {
                if !k.starts_with('_') {
                    fields.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        } else {
            let mut clean_parent = Map::new();
            for (k, v) in parent_fields {
                if !k.starts_with('_') {
                    fields.insert(format!("{prefix}_{k}"), v.clone());
                    clean_parent.insert(k.clone(), Value::String(v.clone()));
                }
            }
            if let Ok(json_str) = serde_json::to_string(&Value::Object(clean_parent)) {
                fields.insert(prefix, json_str);
            }
        }
    }
    if let Some(ref k) = config.metadata_extractor {
        fields
            .entry(k.clone())
            .or_insert_with(|| extractor_name.to_string());
    }
    if let Some(ref k) = config.metadata_url {
        fields.insert(k.clone(), item_url.to_string());
    }
    if let Some(ref k) = config.metadata_version {
        fields
            .entry(k.clone())
            .or_insert_with(|| env!("CARGO_PKG_VERSION").to_string());
    }
    for (k, v) in config.extractor_keywords(category) {
        let final_val = if config.keywords_eval {
            template::render(&v, fields)
        } else {
            v
        };
        fields.insert(k, final_val);
    }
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

/// Per-extractor User-Agent overrides mirroring gallery-dl's
/// `useragent = util.USERAGENT_GALLERYDL` assignments.
fn default_category_user_agent(category: &str) -> Option<&'static str> {
    match category {
        // are.na's API answers `403 Automated access blocked` to any
        // Mozilla-flavoured UA, including the default Firefox string.
        "arena" => Some("gallery-dl/1.32.22"),
        _ => None,
    }
}

fn default_category_browser(category: &str) -> Option<&'static str> {
    match category {
        "artstation" | "asurascans" | "behance" | "civitai" | "fanbox" | "leakgallery"
        | "picazor" | "simplyhentai" | "twitter" | "vsco" => Some("firefox"),
        "comicartfans" | "instagram" | "khinsider" => Some("chrome"),
        _ => None,
    }
}

fn build_http_client(
    opts: &HttpOptions,
    replay: Option<&ReplayTransport>,
) -> Result<Client> {
    match replay {
        Some(replay) => Client::with_replay(opts.clone(), replay.clone()),
        None => Client::with_options(opts.clone()),
    }
}

fn run_exit_status(
    action_status: i32,
    exit_override: Option<i32>,
    failed_downloads: usize,
) -> i32 {
    if let Some(ec) = exit_override {
        ec
    } else if failed_downloads > 0 {
        action_status | 1
    } else {
        action_status
    }
}

fn finish_run(
    action_status: i32,
    exit_override: Option<i32>,
    failed_downloads: usize,
) -> Result<()> {
    let exit_code = run_exit_status(action_status, exit_override, failed_downloads);
    if exit_code != 0 {
        return Err(ExitCodeError(exit_code).into());
    }
    Ok(())
}

pub async fn run(args: Cli) -> Result<()> {
    run_inner(args, None).await
}

/// Offline-test seam: run the CLI with recorded HTTP responses in place of
/// network requests.
#[doc(hidden)]
pub async fn run_with_replay(args: Cli, replay: ReplayTransport) -> Result<()> {
    run_inner(args, Some(replay)).await
}

async fn run_inner(args: Cli, replay: Option<ReplayTransport>) -> Result<()> {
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
        let client = build_http_client(
            &HttpOptions {
                user_agent: config.user_agent.clone(),
                browser: config.browser.clone(),
                proxy: config.proxy.clone(),
                proxy_env: config.proxy_env,
                xff: config.xff.clone(),
                timeout_secs: config.timeout_secs,
                verify_tls: config.verify_tls,
                tls12: config.tls12,
                truststore: config.truststore.clone(),
                ip_family: config.ip_family,
                default_headers: config.default_headers.clone(),
                retry_codes: config.retry_codes.clone(),
                print_traffic: config.print_traffic,
                ..Default::default()
            },
            replay.as_ref(),
        )?;
        return run_update(&client, mode).await;
    }

    let (raw_urls, tracked_inputs) = collect_input_urls(&args)?;
    if raw_urls.is_empty() {
        return Err(anyhow!("no URLs given (try --help)"));
    }

    if config.extractor_info {
        for raw in &raw_urls {
            let resolved = extractor::resolve_input_with_config(raw, &config)?
                .ok_or_else(|| anyhow!("no extractor for URL: {raw}"))?;
            let ext = resolved.extractor;
            let cat = resolved.category;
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
    let mut action_status: i32 = 0;
    let mut exit_override: Option<i32> = None;
    let mut warned_ciphers: HashSet<String> = HashSet::new();
    init_logfile(&config);
    install_signal_handlers(&config);

    if config.verbose {
        let msg = format!(
            "ald {}: {} extractor(s) registered, {} postprocessor(s)",
            env!("CARGO_PKG_VERSION"),
            extractor::list().len(),
            post_ops.len()
        );
        let ctrl = emit_log(&config, &config.log_actions, &mut action_status, "debug", &msg).await;
        if let Some(ec) = ctrl.exit_code {
            return if ec != 0 { Err(ExitCodeError(ec).into()) } else { Ok(()) };
        }
    }

    let http_opts = HttpOptions {
        user_agent: config.user_agent.clone(),
        browser: config.browser.clone(),
        cookie_file: config.cookie_file.clone(),
        browser_cookies: config.browser_cookies.clone(),
        retries: config.retries,
        proxy: config.proxy.clone(),
        proxy_env: config.proxy_env,
        xff: config.xff.clone(),
        timeout_secs: config.timeout_secs,
        verify_tls: config.verify_tls,
        tls12: config.tls12,
        truststore: config.truststore.clone(),
        ip_family: config.ip_family,
        default_headers: config.default_headers.clone(),
        retry_codes: config.retry_codes.clone(),
        sleep_request_ms: config.sleep_request_ms,
        sleep_retries: config.sleep_retries.clone(),
        sleep_429: config.sleep_429.clone(),
        write_pages: config.write_pages,
        print_traffic: config.print_traffic,
    };
    let client = build_http_client(&http_opts, replay.as_ref())
        .context("failed to initialize HTTP client")?;

    if let Some(ref expr) = config.init_expr {
        let _ = eval_expr(expr, &BTreeMap::new())
            .with_context(|| format!("invalid extractor.base.init expression '{expr}'"))?;
    }

    let archive = match &config.archive_path {
        Some(path) => Some(Arc::new(Archive::open_with_options(
            path,
            config.archive_table.as_deref(),
            &config.archive_pragma,
        )?)),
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
    let file_range_template = config
        .range
        .as_deref()
        .map(RangeMatcher::parse)
        .transpose()?;
    let post_range_template = config
        .post_range
        .as_deref()
        .map(RangeMatcher::parse)
        .transpose()?;
    let child_range_template = config
        .chapter_range
        .as_deref()
        .map(RangeMatcher::parse)
        .transpose()?;

    let mut dump_records: Vec<Value> = Vec::new();
    let mut printed_keywords: HashSet<String> = HashSet::new();
    let mut post_batches: Vec<(PathBuf, BTreeMap<String, String>, String)> = Vec::new();
    let mut post_seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut failed_inputs: HashSet<String> = HashSet::new();
    let mut first_url = true;

    let mut visited: HashSet<String> = HashSet::new();
    let mut processed = 0usize;

    let opts = Arc::new(DownloadOptions {
        force: config.force,
        no_part: config.no_part,
        simulate: config.simulate,
        mtime: config.mtime,
        quiet: config.quiet,
        retries: config.retries,
        chunk_size: config.chunk_size,
        rate_limit: config.rate_limit,
        filesize_min: config.filesize_min,
        filesize_max: config.filesize_max,
        sleep_ms: config.sleep_ms,
        sleep_skip_ms: config.sleep_skip_ms,
        adjust_extensions: config.adjust_extensions,
        validate_html: config.validate_html,
        consume_content: config.consume_content,
        retry_codes: config.retry_codes.clone(),
        progress: config.progress,
        progress_enabled: config.output.progress,
        progress_format: config.output.progress_format().map(str::to_string),
        metadata_http: config.metadata_http.clone(),
        metadata_path: config.metadata_path.clone(),
        ytdl_module: config.ytdl_module.clone(),
        ytdl_outtmpl: config.ytdl_outtmpl.clone(),
        ytdl_forward_cookies: config.ytdl_forward_cookies,
        ytdl_cookies_from_browser: config.browser_cookies.clone(),
        ytdl_verify: config.ytdl_verify,
        ytdl_progress: config.ytdl_progress,
        ytdl_cmdline_args: config.ytdl_cmdline_args.clone(),
        ytdl_config_file: config.ytdl_config_file.clone(),
        ytdl_raw_options: config.ytdl_raw_options.clone(),
        ytdl_deprecations: config.ytdl_deprecations,
        ytdl_logging: config.ytdl_logging,
        part_directory: config.part_directory.clone(),
        fallback: config.fallback,
        postprocessors: post_ops.clone(),
    });
    let mut dl_state = DownloadLoopState {
        downloaded: 0,
        skipped: 0,
        skip_streak: 0,
        last_scope: None,
        compare_equal_streak: 0,
        failed: 0,
        any_tasks: false,
        stop_run: false,
    };
    let abort_limit = config.terminate_after.or(config.abort_after);

    let print_and_action_prepare: Vec<PostOpSpec> = post_ops
        .iter()
        .filter(|s| {
            s.event == PostEvent::Prepare && matches!(s.op, PostOp::Print { .. } | PostOp::Actions { .. })
        })
        .cloned()
        .collect();

    let mut pending: VecDeque<QueueEntry> = raw_urls
        .into_iter()
        .map(|url| QueueEntry {
            url,
            ..Default::default()
        })
        .collect();
    while let Some(entry) = pending.pop_front() {
        if dl_state.stop_run {
            break;
        }
        let mut file_range = file_range_template.clone();
        let mut post_range = post_range_template.clone();
        let mut child_range = child_range_template.clone();
        let raw = entry.url.clone();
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

        let Some(resolved) = extractor::resolve_input_with_config(&raw, &config)? else {
            append_line(config.unsupportedfile.as_ref(), &raw);
            if entry.parent_category.is_some() {
                // Unsupported queued child (e.g. an external file host linked
                // from a forum post): warn and continue with the rest of the
                // queue instead of aborting downloads already completed.
                let msg = format!("warning: no extractor for URL: {raw}");
                let ctrl = emit_log(&config, &config.log_actions, &mut action_status, "warning", &msg).await;
                failed_inputs.insert(raw.clone());
                append_line(config.errorfile.as_ref(), &raw);
                if ctrl.exit_code.is_some() {
                    exit_override = ctrl.exit_code;
                    break;
                }
                if ctrl.terminate {
                    break;
                }
                continue;
            }
            if config.unsupportedfile.is_some() {
                let msg = format!("warning: no extractor for URL: {raw}");
                let ctrl = emit_log(&config, &config.log_actions, &mut action_status, "warning", &msg).await;
                if ctrl.exit_code.is_some() {
                    exit_override = ctrl.exit_code;
                    break;
                }
                if ctrl.terminate {
                    break;
                }
                continue;
            }
            return Err(anyhow!("no extractor for URL: {raw}"));
        };
        let extractor = resolved.extractor;
        let url = resolved.url;
        let raw_category = resolved.category;
        let transfer_active = entry.parent_category.is_some()
            && config.extractor_bool(raw_category, "category-transfer", config.category_transfer);
        let effective_raw_cat = if transfer_active {
            entry.parent_category.as_deref().unwrap_or(raw_category)
        } else {
            raw_category
        };
        let category = config.map_category(effective_raw_cat);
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

        let dir_fmt = if transfer_active {
            entry
                .parent_dir_fmt
                .as_deref()
                .unwrap_or_else(|| extractor.directory_format())
                .to_string()
        } else {
            config.directory_format(category, extractor.directory_format())
        };
        let file_fmt = config.filename_format(category, extractor.filename_format());
        let archive_fmt = config.extractor_archive_format(category, extractor.archive_format());
        let archive_prefix = config.extractor_archive_prefix(category);
        let archive_table = config.extractor_archive_table(category);
        let entry_actions = config.extractor_actions(category);
        if config.verbose
            && config.extractor_ciphers(category).is_some()
            && warned_ciphers.insert(category.to_string())
        {
            let ctrl = emit_log(
                &config,
                &entry_actions,
                &mut action_status,
                "warning",
                &format!("[{category}] custom OpenSSL 'ciphers' strings are managed by the TLS backend"),
            )
            .await;
            if ctrl.exit_code.is_some() {
                exit_override = ctrl.exit_code;
                break;
            }
        }
        if config.verbose {
            let msg = format!("[{category}] extracting {url}");
            let ctrl = emit_log(&config, &entry_actions, &mut action_status, "debug", &msg).await;
            if ctrl.exit_code.is_some() {
                exit_override = ctrl.exit_code;
                break;
            }
            if ctrl.terminate {
                break;
            }
        }

        let browser_setting = config
            .extractor_value(raw_category, "browser")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| default_category_browser(raw_category).map(str::to_string));
        let user_agent_setting = config
            .user_agent
            .clone()
            .or_else(|| default_category_user_agent(raw_category).map(str::to_string));
        let scoped_headers = config.extractor_http_headers(raw_category);
        let specific_retry_codes = config.extractor_retry_codes(raw_category);
        let scoped_retry_codes = if specific_retry_codes.is_empty() {
            client.retry_codes().to_vec()
        } else {
            specific_retry_codes
        };
        let scoped_retries = config.extractor_retries(raw_category);
        let scoped_sleep_retries = config.extractor_sleep_retries(raw_category);
        let scoped_sleep_429 = config.extractor_sleep_429(raw_category);
        let scoped_client = client.scoped(HttpScope {
            browser: browser_setting.as_deref(),
            user_agent: user_agent_setting.as_deref(),
            headers: &scoped_headers,
            retries: scoped_retries,
            retry_codes: scoped_retry_codes.clone(),
            sleep_retries: scoped_sleep_retries.clone(),
            sleep_429: scoped_sleep_429.clone(),
        });
        let isolated_client = if entry.parent_category.is_some()
            && config
                .extractor_bool_opt(category, "parent-session")
                .or(config.parent_session)
                == Some(false)
        {
            let mut isolated_opts = http_opts.clone();
            isolated_opts.browser = browser_setting;
            isolated_opts.default_headers = scoped_headers;
            isolated_opts.retries = scoped_retries;
            isolated_opts.retry_codes = scoped_retry_codes;
            isolated_opts.sleep_retries = scoped_sleep_retries;
            isolated_opts.sleep_429 = scoped_sleep_429;
            Some(build_http_client(&isolated_opts, replay.as_ref())?)
        } else {
            None
        };
        let entry_client = isolated_client.as_ref().unwrap_or(&scoped_client);
        let origin = url.origin().ascii_serialization();
        entry_client.set_default_referer(
            (origin != "null" && extractor.referer_enabled()).then(|| format!("{origin}/")),
        );
        let entry_ctx = Ctx {
            client: entry_client,
            config: &config,
        };
        let reverse_pages = config.extractor_bool(category, "page-reverse", config.page_reverse);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<extractor::MediaItem>();
        let stream_ctx = StreamConsumeCtx {
            config: &config,
            client: &client,
            archive: archive.as_deref(),
            opts: &opts,
            abort_limit,
            category,
            raw_category,
            extractor_name: extractor.name(),
            entry: &entry,
            dir_fmt: &dir_fmt,
            file_fmt: &file_fmt,
            archive_fmt: &archive_fmt,
            archive_prefix: &archive_prefix,
            archive_table: &archive_table,
            tags_whitelist: tags_whitelist.as_ref(),
            tags_blacklist: tags_blacklist.as_ref(),
            date_after,
            date_before,
            print_only,
            print_and_action_prepare: &print_and_action_prepare,
            follow_tmpl: follow_template_for(&config, category),
            raw_input: &raw,
        };
        let mut range_state = StreamRangeState {
            file_range: &mut file_range,
            post_range: &mut post_range,
            dump_records: &mut dump_records,
            printed_keywords: &mut printed_keywords,
            post_batches: &mut post_batches,
            post_seen_dirs: &mut post_seen_dirs,
            action_status: &mut action_status,
            exit_override: &mut exit_override,
            dl_state: &mut dl_state,
        };
        let (extract_res, consume_res) = if reverse_pages {
            let ext_res = extractor.extract(&entry_ctx, url.clone()).await;
            let q_res = match ext_res {
                Ok(mut ext) => {
                    ext.items.reverse();
                    for item in ext.items {
                        if tx.send(item).is_err() {
                            break;
                        }
                    }
                    drop(tx);
                    Ok(ext.queue)
                }
                Err(e) => {
                    drop(tx);
                    Err(e)
                }
            };
            let c_res = consume_entry_stream(&stream_ctx, &mut range_state, rx, processed).await;
            (q_res, c_res)
        } else {
            tokio::join!(
                extractor.extract_stream(&entry_ctx, url.clone(), tx),
                consume_entry_stream(&stream_ctx, &mut range_state, rx, processed),
            )
        };

        let mut raw_queue = match extract_res {
            Ok(q) => q,
            Err(err) => {
                failed_inputs.insert(raw.clone());
                append_line(config.errorfile.as_ref(), &raw);
                if entry.parent_category.is_some() {
                    // A queued child (e.g. one tray reel) must not abort the
                    // whole run; warn, mark failure status, and move on.
                    let msg = format!(
                        "warning: [{category}] queued URL failed for {raw}: {err:#}"
                    );
                    let ctrl = emit_log(
                        &config,
                        &entry_actions,
                        &mut action_status,
                        "warning",
                        &msg,
                    )
                    .await;
                    action_status |= 1;
                    if ctrl.exit_code.is_some() {
                        exit_override = ctrl.exit_code;
                        break;
                    }
                    if ctrl.terminate {
                        break;
                    }
                    continue;
                }
                return Err(err).with_context(|| format!("{category} failed for {raw}"));
            }
        };
        let consumed = consume_res?;
        if config.extractor_bool(category, "chapter-reverse", config.chapter_reverse) {
            raw_queue.reverse();
        }
        if config.verbose {
            let msg = format!(
                "[{category}] {} item(s), {} queued",
                consumed.seen_items,
                raw_queue.len()
            );
            let ctrl = emit_log(&config, &entry_actions, &mut action_status, "info", &msg).await;
            if ctrl.exit_code.is_some() {
                exit_override = ctrl.exit_code;
                break;
            }
            if ctrl.terminate {
                break;
            }
        }

        let parent_base = entry.parent_dir.as_deref().unwrap_or(&config.base_dir);
        let parent_dir_for_children = if config.extractor_bool(category, "parent-directory", config.parent_directory) {
            consumed.first_item_fields.as_ref().and_then(|fields| {
                build_dest_path_for(&config, category, parent_base, &dir_fmt, &file_fmt, fields)
                    .parent()
                    .map(Path::to_path_buf)
            })
        } else {
            entry.parent_dir.clone()
        };
        let child_parent_fields = consumed.first_item_fields;
        let allow_follow = config.extractor_bool(category, "follow", config.follow)
            || matches!(raw_category, "urlshortener" | "recursive");

        if allow_follow {
            for queued in raw_queue {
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
                    && !matches!(raw_category, "urlshortener" | "recursive")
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
                pending.push_back(QueueEntry {
                    url: queued,
                    parent_fields: child_parent_fields.clone(),
                    parent_dir_fmt: Some(dir_fmt.clone()),
                    parent_category: Some(category.to_string()),
                    parent_dir: parent_dir_for_children.clone(),
                });
            }
        }
        for furl in consumed.follow_urls {
            pending.push_back(QueueEntry {
                url: furl.0,
                parent_fields: Some(furl.1),
                parent_dir_fmt: Some(dir_fmt.clone()),
                parent_category: Some(category.to_string()),
                parent_dir: parent_dir_for_children.clone(),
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
        return finish_run(action_status, exit_override, dl_state.failed);
    }
    if config.dump_json {
        if !config.jsonl {
            println!("{}", serde_json::to_string_pretty(&dump_records)?);
        }
        update_input_files(&tracked_inputs, &failed_inputs);
        return finish_run(action_status, exit_override, dl_state.failed);
    }

    if !dl_state.any_tasks {
        if config.verbose {
            eprintln!("nothing to download");
        }
        update_input_files(&tracked_inputs, &failed_inputs);
        return finish_run(action_status, exit_override, dl_state.failed);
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

    let downloaded = dl_state.downloaded;
    let skipped = dl_state.skipped;
    let failed = dl_state.failed;
    if config.verbose || failed > 0 {
        eprintln!("done: {downloaded} downloaded, {skipped} skipped, {failed} failed");
    }
    finish_run(action_status, exit_override, failed)
}

struct DownloadLoopState {
    downloaded: usize,
    skipped: usize,
    skip_streak: usize,
    last_scope: Option<usize>,
    compare_equal_streak: usize,
    failed: usize,
    any_tasks: bool,
    stop_run: bool,
}

struct StreamConsumeCtx<'a> {
    config: &'a RuntimeConfig,
    client: &'a Client,
    archive: Option<&'a Archive>,
    opts: &'a Arc<DownloadOptions>,
    abort_limit: Option<usize>,
    category: &'a str,
    raw_category: &'a str,
    extractor_name: &'a str,
    entry: &'a QueueEntry,
    dir_fmt: &'a str,
    file_fmt: &'a str,
    archive_fmt: &'a str,
    archive_prefix: &'a str,
    archive_table: &'a Option<String>,
    tags_whitelist: Option<&'a TagFilter>,
    tags_blacklist: Option<&'a TagFilter>,
    date_after: Option<i64>,
    date_before: Option<i64>,
    print_only: bool,
    print_and_action_prepare: &'a [PostOpSpec],
    follow_tmpl: Option<String>,
    raw_input: &'a str,
}

struct StreamRangeState<'a> {
    file_range: &'a mut Option<RangeMatcher>,
    post_range: &'a mut Option<RangeMatcher>,
    dump_records: &'a mut Vec<Value>,
    printed_keywords: &'a mut HashSet<String>,
    post_batches: &'a mut Vec<(PathBuf, BTreeMap<String, String>, String)>,
    post_seen_dirs: &'a mut HashSet<PathBuf>,
    action_status: &'a mut i32,
    exit_override: &'a mut Option<i32>,
    dl_state: &'a mut DownloadLoopState,
}

struct ConsumeSummary {
    seen_items: usize,
    first_item_fields: Option<BTreeMap<String, String>>,
    follow_urls: Vec<(String, BTreeMap<String, String>)>,
}

async fn handle_download_outcome(
    ctx: &StreamConsumeCtx<'_>,
    state: &mut StreamRangeState<'_>,
    src_url: String,
    scope_id: usize,
    reset_skip: bool,
    outcome: Outcome,
) -> bool {
    let dl = &mut state.dl_state;
    if dl.last_scope != Some(scope_id) {
        dl.last_scope = Some(scope_id);
        if reset_skip {
            dl.skip_streak = 0;
        }
    }
    match outcome {
        Outcome::Downloaded { dest, bytes } => {
            dl.downloaded += 1;
            dl.skip_streak = 0;
            dl.compare_equal_streak = 0;
            if !ctx.config.quiet && !ctx.config.warning {
                if let Some(line) = ctx
                    .config
                    .output
                    .format_saved(&dest.display().to_string(), Some(&human_bytes(bytes)))
                {
                    println!("{line}");
                }
            }
            append_line(
                ctx.config.logfile.as_ref(),
                &format!("saved {} ({bytes} B)", dest.display()),
            );
        }
        Outcome::Simulated { dest } => {
            dl.skip_streak = 0;
            dl.compare_equal_streak = 0;
            if let Some(line) = ctx
                .config
                .output
                .format_saved(&dest.display().to_string(), None)
            {
                println!("{line}");
            }
        }
        Outcome::Skipped {
            dest,
            reason,
            compare_action,
        } => {
            dl.skipped += 1;
            dl.skip_streak += 1;
            if ctx.config.verbose {
                if let Some(line) = ctx
                    .config
                    .output
                    .format_skipped(&dest.display().to_string(), reason)
                {
                    eprintln!("{line}");
                }
                append_line(
                    ctx.config.logfile.as_ref(),
                    &format!("skipped {} ({reason})", dest.display()),
                );
            }
            if let Some((action, max_hits)) = compare_action {
                dl.compare_equal_streak += 1;
                if dl.compare_equal_streak >= max_hits {
                    if ctx.config.verbose {
                        eprintln!(
                            "compare equal threshold ({}) reached",
                            dl.compare_equal_streak
                        );
                    }
                    if action == CompareEqualAction::Exit {
                        *state.exit_override = Some(0);
                    }
                    dl.stop_run = true;
                    return true;
                }
            } else {
                dl.compare_equal_streak = 0;
            }
            if ctx.abort_limit.is_some_and(|limit| dl.skip_streak >= limit) {
                if ctx.config.verbose {
                    eprintln!("stopping after {} consecutive skip(s)", dl.skip_streak);
                }
                dl.stop_run = true;
                return true;
            }
        }
        Outcome::Failed { dest, error } => {
            dl.failed += 1;
            dl.skip_streak = 0;
            dl.compare_equal_streak = 0;
            let msg = format!("failed {}: {}", dest.display(), error);
            let ctrl = emit_log(
                ctx.config,
                &ctx.config.log_actions,
                state.action_status,
                "error",
                &msg,
            )
            .await;
            append_line(ctx.config.errorfile.as_ref(), &src_url);
            if ctrl.exit_code.is_some() {
                *state.exit_override = ctrl.exit_code;
                dl.stop_run = true;
                return true;
            }
            if ctrl.terminate {
                dl.stop_run = true;
                return true;
            }
        }
    }
    false
}

async fn consume_entry_stream(
    ctx: &StreamConsumeCtx<'_>,
    state: &mut StreamRangeState<'_>,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<extractor::MediaItem>,
    scope_id: usize,
) -> Result<ConsumeSummary> {
    let use_parent_dir = ctx.entry.parent_dir.is_some()
        && ctx
            .config
            .extractor_bool(ctx.category, "parent-directory", ctx.config.parent_directory);
    let effective_base = if use_parent_dir {
        ctx.entry.parent_dir.as_deref().unwrap_or(&ctx.config.base_dir)
    } else {
        &ctx.config.base_dir
    };
    let reset_skip = ctx.entry.parent_category.is_some()
        && !ctx
            .config
            .extractor_bool(ctx.category, "parent-skip", ctx.config.parent_skip);
    let max_jobs = ctx.config.jobs.max(1);

    let mut seen_items = 0usize;
    let mut first_item_fields: Option<BTreeMap<String, String>> = None;
    let mut follow_urls: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    let mut last_post_key: Option<String> = None;
    let mut last_post_verdict = RangeDecision::Match;
    let mut in_flight: FuturesUnordered<_> = FuturesUnordered::new();
    let mut rx_open = true;

    while rx_open || !in_flight.is_empty() {
        if rx_open && in_flight.len() >= max_jobs {
            if let Some((src_url, reset, outcome)) = in_flight.next().await {
                if handle_download_outcome(ctx, state, src_url, scope_id, reset, outcome).await {
                    rx.close();
                    break;
                }
            }
            continue;
        }
        tokio::select! {
            maybe_item = rx.recv(), if rx_open => {
                let Some(mut item) = maybe_item else {
                    rx_open = false;
                    continue;
                };
                if first_item_fields.is_none() {
                    first_item_fields = Some(item.fields.clone());
                }
                let item_idx = seen_items;
                seen_items += 1;

                if ctx.category != ctx.raw_category {
                    item.fields.insert("category".into(), ctx.category.to_string());
                }
                inject_item_metadata(
                    ctx.config,
                    ctx.category,
                    ctx.extractor_name,
                    &item.url,
                    ctx.entry,
                    &mut item.fields,
                );
                if let Some(ref tmpl) = ctx.follow_tmpl {
                    for furl in template::render(tmpl, &item.fields).split_whitespace() {
                        if furl.starts_with("http://") || furl.starts_with("https://") {
                            follow_urls.push((furl.to_string(), item.fields.clone()));
                        }
                    }
                }
                if ctx.date_after.is_some() || ctx.date_before.is_some() {
                    let date_str = item
                        .fields
                        .get("date")
                        .or_else(|| item.fields.get("created_at"))
                        .map(String::as_str)
                        .unwrap_or("");
                    match check_date_bounds(date_str, ctx.date_after, ctx.date_before) {
                        DateVerdict::Allow => {}
                        DateVerdict::Skip => continue,
                        DateVerdict::StopExtraction => {
                            rx_open = false;
                            rx.close();
                            continue;
                        }
                    }
                }
                if let Some(ref fmt) = ctx.config.date_format {
                    if let Some(orig) = item.fields.get("date").cloned() {
                        let formatted = template::format_date(&orig, fmt);
                        if !formatted.is_empty() && formatted != orig {
                            item.fields.insert("date".into(), formatted);
                        }
                    }
                }
                if ctx.tags_whitelist.is_some_and(|tw| !tw.allows(&item.fields)) {
                    continue;
                }
                if ctx.tags_blacklist.is_some_and(|tb| !tb.allows(&item.fields)) {
                    continue;
                }
                if let Some(ref expr) = ctx.config.post_filter {
                    if !eval_expr(expr, &item.fields)? {
                        continue;
                    }
                }
                if let Some(ref mut matcher) = state.post_range {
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
                        RangeDecision::Stop => {
                            rx_open = false;
                            rx.close();
                            continue;
                        }
                    }
                }
                if let Some(ref expr) = ctx.config.filter {
                    if !eval_expr(expr, &item.fields)? {
                        continue;
                    }
                }
                if let Some(ref mut matcher) = state.file_range {
                    match matcher.next_matches() {
                        RangeDecision::Match => {}
                        RangeDecision::Skip => continue,
                        RangeDecision::Stop => {
                            rx_open = false;
                            rx.close();
                            continue;
                        }
                    }
                }

                let item_dir_fmt = item
                    .fields
                    .get("_directory_format")
                    .map(String::as_str)
                    .unwrap_or(ctx.dir_fmt);
                let item_file_fmt = item
                    .fields
                    .get("_filename_format")
                    .map(String::as_str)
                    .unwrap_or(ctx.file_fmt);
                let dest = build_dest_path_for(
                    ctx.config,
                    ctx.category,
                    effective_base,
                    item_dir_fmt,
                    item_file_fmt,
                    &item.fields,
                );
                if let Some(ref k) = ctx.config.metadata_path {
                    item.fields.insert(k.clone(), dest.display().to_string());
                }
                if !ctx.print_and_action_prepare.is_empty() {
                    postprocess::apply_event(
                        ctx.print_and_action_prepare,
                        PostEvent::Prepare,
                        &dest,
                        &mut item.fields,
                        &item.url,
                    )?;
                }

                if ctx.print_only {
                    continue;
                }
                if ctx.config.get_urls {
                    println!("{}", item.url);
                    continue;
                }
                if ctx.config.list_keywords {
                    if state.printed_keywords.insert(ctx.category.to_string()) {
                        println!("Keywords for '{}':", ctx.category);
                        for (k, v) in &item.fields {
                            if !k.starts_with('_') {
                                println!("  {k}: {v}");
                            }
                        }
                    }
                    continue;
                }
                if ctx.config.dump_json {
                    let mut meta = Map::new();
                    for (k, v) in &item.fields {
                        if !k.starts_with('_') {
                            let value = if v.starts_with('{') || v.starts_with('[') {
                                serde_json::from_str::<Value>(v)
                                    .unwrap_or_else(|_| Value::String(v.clone()))
                            } else {
                                Value::String(v.clone())
                            };
                            meta.insert(k.clone(), value);
                        }
                    }
                    let rec = serde_json::json!({
                        "category": ctx.category,
                        "url": item.url,
                        "metadata": meta,
                    });
                    if ctx.config.jsonl {
                        println!("{}", serde_json::to_string(&rec)?);
                    } else {
                        state.dump_records.push(rec);
                    }
                    continue;
                }

                if let Some(dir) = dest.parent() {
                    let dir_buf = dir.to_path_buf();
                    if state.post_seen_dirs.insert(dir_buf.clone()) {
                        state.post_batches.push((
                            dir_buf,
                            item.fields.clone(),
                            ctx.raw_input.to_string(),
                        ));
                    }
                }

                let item_archive_fmt = item
                    .fields
                    .get("_archive_format")
                    .map(String::as_str)
                    .unwrap_or(ctx.archive_fmt);
                let archive_key = format!(
                    "{}{}",
                    ctx.archive_prefix,
                    template::render(item_archive_fmt, &item.fields)
                );
                let referer = ctx.config.extractor_referer(ctx.category).or(item.referer);
                state.dl_state.any_tasks = true;
                let task = Task {
                    url: item.url,
                    fallback: Vec::new(),
                    dest,
                    archive_key,
                    archive_table: ctx.archive_table.clone(),
                    referer,
                    category: ctx.category.to_string(),
                    fields: item.fields,
                    http: TaskHttpConfig {
                        verify_tls: ctx.config.extractor_verify_tls(ctx.category),
                        headers: ctx.config.extractor_headers(ctx.category),
                        retry_codes: ctx.config.extractor_retry_codes(ctx.category),
                    },
                };
                let client = ctx.client;
                let archive = ctx.archive;
                let opts = ctx.opts.clone();
                in_flight.push(async move {
                    let src_url = task.url.clone();
                    let outcome = download_one(client, archive, task, &opts).await;
                    (src_url, reset_skip, outcome)
                });
            }
            Some((src_url, reset, outcome)) = in_flight.next(), if !in_flight.is_empty() => {
                if handle_download_outcome(ctx, state, src_url, scope_id, reset, outcome).await {
                    rx.close();
                    break;
                }
            }
        }
    }

    Ok(ConsumeSummary {
        seen_items,
        first_item_fields,
        follow_urls,
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn default_category_browser_matches_gallery_dl_extractors() {
        for category in [
            "artstation",
            "asurascans",
            "behance",
            "civitai",
            "fanbox",
            "leakgallery",
            "picazor",
            "simplyhentai",
            "twitter",
            "vsco",
        ] {
            assert_eq!(default_category_browser(category), Some("firefox"), "{category}");
        }
        for category in ["comicartfans", "instagram", "khinsider"] {
            assert_eq!(default_category_browser(category), Some("chrome"), "{category}");
        }
        assert_eq!(default_category_browser("e621"), None);
        assert_eq!(default_category_user_agent("arena"), Some("gallery-dl/1.32.22"));
        assert_eq!(default_category_user_agent("e621"), None);
    }

    #[test]
    fn normalizes_noop_aliases() {
        for raw in ["noop", "NOP", "noop:", "nop"] {
            let resolved = extractor::resolve_input(raw)
                .unwrap()
                .unwrap_or_else(|| panic!("no resolution for {raw}"));
            assert_eq!(resolved.category, "noop");
        }
        let oauth = extractor::resolve_input("oauth:pixiv").unwrap().unwrap();
        assert_eq!(oauth.category, "oauth");
        let recursive = extractor::resolve_input("recursive:https://example.com")
            .unwrap()
            .unwrap();
        assert_eq!(recursive.category, "recursive");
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
        let dest = build_dest_path_in_base(
            &cfg,
            &cfg.base_dir,
            "{category}/{artist}",
            "{id}.{extension}",
            &fields,
        );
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

    #[test]
    fn injects_parent_metadata_and_evaluated_keywords() {
        let mut cfg = RuntimeConfig::from_cli(&Cli::parse_from(["ald", "--ignore-config"])).unwrap();
        cfg.parent_metadata = Some("_parent".into());
        cfg.metadata_extractor = Some("_extr".into());
        cfg.metadata_url = Some("_url".into());
        cfg.metadata_version = Some("_ver".into());
        cfg.keywords_eval = true;
        cfg.file = serde_json::json!({
            "extractor": {
                "base": {
                    "keywords-global": {"custom": "{id}-tag"},
                    "follow": "{source_url}"
                }
            }
        });
        let entry = QueueEntry {
            url: "https://example.com/item".into(),
            parent_fields: Some(BTreeMap::from([("author".into(), "alice".into())])),
            parent_dir: Some(PathBuf::from("/tmp/parent_dir")),
            ..Default::default()
        };
        let mut fields = BTreeMap::from([("id".into(), "42".into())]);
        inject_item_metadata(&cfg, "site", "sitepost", "https://cdn/42.jpg", &entry, &mut fields);
        assert_eq!(fields.get("_parent_author").map(String::as_str), Some("alice"));
        assert_eq!(fields.get("_extr").map(String::as_str), Some("sitepost"));
        assert_eq!(fields.get("_url").map(String::as_str), Some("https://cdn/42.jpg"));
        assert_eq!(fields.get("_ver").map(String::as_str), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(fields.get("custom").map(String::as_str), Some("42-tag"));
        assert_eq!(follow_template_for(&cfg, "site").as_deref(), Some("{source_url}"));

        let sub = build_dest_path_in_base(&cfg, entry.parent_dir.as_deref().unwrap(), "{category}", "{id}.jpg", &fields);
        assert_eq!(sub, PathBuf::from("/tmp/parent_dir/42.jpg"));
    }

    #[test]
    fn resolves_archive_overrides_and_reverse_flags() {
        let mut cfg = RuntimeConfig::from_cli(&Cli::parse_from(["ald", "--ignore-config"])).unwrap();
        cfg.file = serde_json::json!({
            "extractor": {
                "base": {
                    "archive-prefix": "base_",
                    "parent-session": false,
                    "chapter-reverse": true
                },
                "site": {
                    "archive-table": "site_items",
                    "archive-format": "{slug}",
                    "page-reverse": true
                }
            }
        });
        assert_eq!(cfg.extractor_archive_prefix("site"), "base_");
        assert_eq!(cfg.extractor_archive_table("site").as_deref(), Some("site_items"));
        assert_eq!(cfg.extractor_archive_format("site", "{id}"), "{slug}");
        assert_eq!(cfg.extractor_bool_opt("site", "parent-session"), Some(false));
        assert!(cfg.extractor_bool("site", "chapter-reverse", false));
        assert!(cfg.extractor_bool("site", "page-reverse", false));
    }

    #[test]
    fn builds_paths_with_keywords_default_and_path_convert() {
        let mut cfg = RuntimeConfig::from_cli(&Cli::parse_from(["ald", "--ignore-config"])).unwrap();
        cfg.keywords_default = Some("None".into());
        cfg.sanitizer = cfg.sanitizer.with_convert_and_extended(Some("l"), false);
        let fields = BTreeMap::from([("id".into(), "42".into()), ("extension".into(), "JPG".into())]);
        let dest = build_dest_path_for(
            &cfg,
            "pixiv",
            Path::new("/tmp/base"),
            "{category}/{artist}",
            "{id}_{title}.{extension}",
            &fields,
        );
        assert_eq!(dest, PathBuf::from("/tmp/base/none/none/42_none.jpg"));
    }

    #[tokio::test]
    async fn ranges_stop_only_current_entry() {
        let cli = Cli::parse_from(["ald", "--ignore-config", "--dump-json", "--range", "1-2"]);
        let cfg = RuntimeConfig::from_cli(&cli).unwrap();
        let client = build_http_client(&HttpOptions::default(), None).unwrap();
        let opts = Arc::new(DownloadOptions::default());
        let entry = QueueEntry::default();
        let archive_table = None;
        let stream_ctx = StreamConsumeCtx {
            config: &cfg,
            client: &client,
            archive: None,
            opts: &opts,
            abort_limit: None,
            category: "site",
            raw_category: "site",
            extractor_name: "site",
            entry: &entry,
            dir_fmt: "{category}",
            file_fmt: "{id}.jpg",
            archive_fmt: "{id}",
            archive_prefix: "",
            archive_table: &archive_table,
            tags_whitelist: None,
            tags_blacklist: None,
            date_after: None,
            date_before: None,
            print_only: false,
            print_and_action_prepare: &[],
            follow_tmpl: None,
            raw_input: "https://example.com/",
        };
        let template = RangeMatcher::parse("1-2").unwrap();
        let mut dump_records = Vec::new();
        let mut printed_keywords = HashSet::new();
        let mut post_batches = Vec::new();
        let mut post_seen_dirs = HashSet::new();
        let mut action_status = 0;
        let mut exit_override = None;
        let mut dl_state = DownloadLoopState {
            downloaded: 0,
            skipped: 0,
            skip_streak: 0,
            last_scope: None,
            compare_equal_streak: 0,
            failed: 0,
            any_tasks: false,
            stop_run: false,
        };

        for scope_id in 0..2 {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            for n in 1..=4 {
                tx.send(extractor::MediaItem {
                    url: format!("https://cdn.example/{scope_id}/{n}.jpg"),
                    fields: BTreeMap::from([("id".into(), format!("{scope_id}-{n}"))]),
                    referer: None,
                })
                .unwrap();
            }
            drop(tx);
            let mut file_range = Some(template.clone());
            let mut post_range = None;
            let mut state = StreamRangeState {
                file_range: &mut file_range,
                post_range: &mut post_range,
                dump_records: &mut dump_records,
                printed_keywords: &mut printed_keywords,
                post_batches: &mut post_batches,
                post_seen_dirs: &mut post_seen_dirs,
                action_status: &mut action_status,
                exit_override: &mut exit_override,
                dl_state: &mut dl_state,
            };
            consume_entry_stream(&stream_ctx, &mut state, rx, scope_id)
                .await
                .unwrap();
        }

        let urls: Vec<&str> = dump_records
            .iter()
            .filter_map(|r| r.get("url").and_then(Value::as_str))
            .collect();
        assert_eq!(
            urls,
            vec![
                "https://cdn.example/0/1.jpg",
                "https://cdn.example/0/2.jpg",
                "https://cdn.example/1/1.jpg",
                "https://cdn.example/1/2.jpg",
            ]
        );
        assert!(!dl_state.stop_run);

        dump_records.clear();
        let post_template = RangeMatcher::parse("1-2").unwrap();
        for scope_id in 0..2 {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            for post_id in 1..=3 {
                for file_idx in 1..=2 {
                    tx.send(extractor::MediaItem {
                        url: format!("https://cdn.example/p/{scope_id}/{post_id}/{file_idx}.jpg"),
                        fields: BTreeMap::from([
                            ("post_id".into(), format!("{scope_id}-{post_id}")),
                            ("id".into(), format!("{scope_id}-{post_id}-{file_idx}")),
                        ]),
                        referer: None,
                    })
                    .unwrap();
                }
            }
            drop(tx);
            let mut file_range = None;
            let mut post_range = Some(post_template.clone());
            let mut state = StreamRangeState {
                file_range: &mut file_range,
                post_range: &mut post_range,
                dump_records: &mut dump_records,
                printed_keywords: &mut printed_keywords,
                post_batches: &mut post_batches,
                post_seen_dirs: &mut post_seen_dirs,
                action_status: &mut action_status,
                exit_override: &mut exit_override,
                dl_state: &mut dl_state,
            };
            consume_entry_stream(&stream_ctx, &mut state, rx, scope_id + 10)
                .await
                .unwrap();
        }
        let post_urls: Vec<&str> = dump_records
            .iter()
            .filter_map(|r| r.get("url").and_then(Value::as_str))
            .collect();
        assert_eq!(
            post_urls,
            vec![
                "https://cdn.example/p/0/1/1.jpg",
                "https://cdn.example/p/0/1/2.jpg",
                "https://cdn.example/p/0/2/1.jpg",
                "https://cdn.example/p/0/2/2.jpg",
                "https://cdn.example/p/1/1/1.jpg",
                "https://cdn.example/p/1/1/2.jpg",
                "https://cdn.example/p/1/2/1.jpg",
                "https://cdn.example/p/1/2/2.jpg",
            ]
        );
        assert!(!dl_state.stop_run);
    }
}
