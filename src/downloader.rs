use anyhow::{Context, Result};
use futures_util::StreamExt;
use reqwest::header::REFERER;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;

use crate::archive::Archive;
use crate::http::{http_date_to_epoch, sleep_range_ms, Client};
use crate::postprocess::{
    compare_before_replace, has_compare_op, CompareDecision, CompareEqualAction, PostEvent,
    PostOp, PostOpSpec,
};

#[derive(Clone, Debug, Default)]
pub struct TaskHttpConfig {
    pub verify_tls: Option<bool>,
    pub headers: Vec<(String, String)>,
    pub retry_codes: Vec<u16>,
}

#[derive(Clone, Debug)]
pub struct Task {
    pub url: String,
    pub dest: PathBuf,
    pub archive_key: String,
    pub referer: Option<String>,
    pub category: String,
    pub fields: std::collections::BTreeMap<String, String>,
    pub http: TaskHttpConfig,
}

#[derive(Debug)]
pub enum Outcome {
    Downloaded {
        dest: PathBuf,
        bytes: u64,
    },
    Skipped {
        dest: PathBuf,
        reason: &'static str,
        compare_action: Option<(CompareEqualAction, usize)>,
    },
    Simulated {
        dest: PathBuf,
    },
    Failed {
        dest: PathBuf,
        error: String,
    },
}

#[derive(Clone, Debug)]
pub struct DownloadOptions {
    pub force: bool,
    pub no_part: bool,
    pub simulate: bool,
    pub mtime: bool,
    pub quiet: bool,
    pub retries: u32,
    pub chunk_size: usize,
    pub rate_limit: Option<u64>,
    pub filesize_min: Option<u64>,
    pub filesize_max: Option<u64>,
    pub sleep_ms: Option<(u64, u64)>,
    pub sleep_skip_ms: Option<(u64, u64)>,
    pub adjust_extensions: bool,
    pub validate_html: bool,
    pub consume_content: bool,
    pub retry_codes: Vec<u16>,
    pub progress: Option<u64>,
    pub metadata_http: Option<String>,
    pub metadata_path: Option<String>,
    pub ytdl_module: Option<String>,
    pub ytdl_outtmpl: Option<String>,
    pub ytdl_forward_cookies: bool,
    pub ytdl_verify: bool,
    pub ytdl_progress: bool,
    pub postprocessors: Vec<PostOpSpec>,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            force: false,
            no_part: false,
            simulate: false,
            mtime: true,
            quiet: false,
            retries: 4,
            chunk_size: 32_768,
            rate_limit: None,
            filesize_min: None,
            filesize_max: None,
            sleep_ms: None,
            sleep_skip_ms: None,
            adjust_extensions: true,
            validate_html: true,
            consume_content: false,
            retry_codes: Vec::new(),
            progress: None,
            metadata_http: None,
            metadata_path: None,
            ytdl_module: None,
            ytdl_outtmpl: None,
            ytdl_forward_cookies: false,
            ytdl_verify: true,
            ytdl_progress: true,
            postprocessors: Vec::new(),
        }
    }
}

struct DownloadMeta {
    bytes: u64,
    mtime_epoch: Option<i64>,
    detected_ext: Option<&'static str>,
    http_meta: Option<String>,
}

enum AttemptResult {
    Downloaded(DownloadMeta),
    Skipped(&'static str),
    Retryable {
        error: String,
        wait_ms: u64,
    },
    Fatal(String),
}

fn check_size_bounds(size: u64, opts: &DownloadOptions) -> Option<&'static str> {
    if opts.filesize_min.is_some_and(|min| size < min) {
        return Some("filesize");
    }
    if opts.filesize_max.is_some_and(|max| size > max) {
        return Some("filesize");
    }
    None
}

fn apply_http_mtime(path: &Path, mtime_epoch: Option<i64>) {
    if let Some(secs) = mtime_epoch.filter(|&s| s >= 0) {
        let modified = UNIX_EPOCH + Duration::from_secs(secs as u64);
        let times = std::fs::FileTimes::new().set_modified(modified);
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
            let _ = file.set_times(times);
        }
    }
}

pub async fn download_one(
    client: &Client,
    archive: Option<&Archive>,
    task: Task,
    opts: &DownloadOptions,
) -> Outcome {
    let mut fields = task.fields.clone();
    // Execute non-print Prepare ops (e.g. RenameFrom) before exists check;
    // Print ops on Prepare are evaluated once in app.rs so -N/--Print don't duplicate.
    let non_print_prepare: Vec<PostOpSpec> = opts
        .postprocessors
        .iter()
        .filter(|spec| !matches!(spec.op, PostOp::Print { .. }))
        .cloned()
        .collect();
    if let Err(err) = crate::postprocess::apply_event(
        &non_print_prepare,
        PostEvent::Prepare,
        &task.dest,
        &mut fields,
        &task.url,
    ) {
        return Outcome::Failed {
            dest: task.dest,
            error: format!("prepare hook failed: {err:#}"),
        };
    }

    if let Some(archive) = archive {
        if let Ok(true) = archive.contains(&task.archive_key) {
            if let Some(sleep) = opts.sleep_skip_ms {
                sleep_range_ms(sleep).await;
            }
            return Outcome::Skipped {
                dest: task.dest,
                reason: "archive",
                compare_action: None,
            };
        }
    }

    let compare_active = has_compare_op(&opts.postprocessors);
    if !opts.force && !compare_active && task.dest.exists() {
        if let Some(sleep) = opts.sleep_skip_ms {
            sleep_range_ms(sleep).await;
        }
        return Outcome::Skipped {
            dest: task.dest,
            reason: "exists",
            compare_action: None,
        };
    }
    if opts.simulate {
        return Outcome::Simulated { dest: task.dest };
    }
    if let Some(parent) = task.dest.parent().map(Path::to_path_buf) {
        if let Err(err) = tokio::fs::create_dir_all(&parent).await {
            return Outcome::Failed {
                dest: task.dest.clone(),
                error: format!("failed to create directory {}: {err}", parent.display()),
            };
        }
    }

    let part = if opts.no_part && !compare_active {
        task.dest.clone()
    } else {
        part_path(&task.dest)
    };

    if let Some(text_body) = task.url.strip_prefix("text:") {
        let bytes = text_body.len() as u64;
        if let Some(reason) = check_size_bounds(bytes, opts) {
            return Outcome::Skipped {
                dest: task.dest,
                reason,
                compare_action: None,
            };
        }
        if let Err(err) = tokio::fs::write(&part, text_body.as_bytes()).await {
            return Outcome::Failed {
                dest: task.dest,
                error: format!("failed to write {}: {err}", part.display()),
            };
        }
        let outcome = finalize_download(
            archive,
            &task,
            &mut fields,
            opts,
            &part,
            DownloadMeta {
                bytes,
                mtime_epoch: None,
                detected_ext: None,
                http_meta: None,
            },
        )
        .await;
        if let (Outcome::Downloaded { .. }, Some(sleep)) = (&outcome, opts.sleep_ms) {
            sleep_range_ms(sleep).await;
        }
        return outcome;
    }

    if let Some(original) = task.url.strip_prefix("ytdl:").map(str::to_string) {
        let outcome = download_ytdl(client, archive, task, opts, &part, &original).await;
        if let (Outcome::Downloaded { .. }, Some(sleep)) = (&outcome, opts.sleep_ms) {
            sleep_range_ms(sleep).await;
        }
        return outcome;
    }

    let mut last_error = String::new();
    for attempt in 0..=opts.retries {
        let resume_from = if opts.no_part || compare_active {
            0
        } else {
            tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0)
        };
        match try_once(client, &task, &part, resume_from, attempt, opts).await {
            AttemptResult::Downloaded(meta) => {
                let outcome =
                    finalize_download(archive, &task, &mut fields, opts, &part, meta).await;
                if let (Outcome::Downloaded { .. }, Some(sleep)) = (&outcome, opts.sleep_ms) {
                    sleep_range_ms(sleep).await;
                }
                return outcome;
            }
            AttemptResult::Skipped(reason) => {
                let _ = tokio::fs::remove_file(&part).await;
                if let Some(sleep) = opts.sleep_skip_ms {
                    sleep_range_ms(sleep).await;
                }
                return Outcome::Skipped {
                    dest: task.dest,
                    reason,
                    compare_action: None,
                };
            }
            AttemptResult::Fatal(error) => {
                return Outcome::Failed {
                    dest: task.dest,
                    error,
                };
            }
            AttemptResult::Retryable { error, wait_ms } => {
                last_error = error;
                if attempt < opts.retries {
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                }
            }
        }
    }
    Outcome::Failed {
        dest: task.dest,
        error: last_error,
    }
}

async fn finalize_download(
    archive: Option<&Archive>,
    task: &Task,
    fields: &mut std::collections::BTreeMap<String, String>,
    opts: &DownloadOptions,
    part: &Path,
    meta: DownloadMeta,
) -> Outcome {
    if let (Some(key), Some(http_json)) = (&opts.metadata_http, meta.http_meta) {
        fields.insert(key.clone(), http_json);
    }

    let mut base_dest = task.dest.clone();
    if opts.adjust_extensions {
        if let Some(detected) = meta.detected_ext {
            if should_adjust_extension(&base_dest, detected) {
                base_dest.set_extension(detected);
                fields.insert("extension".into(), detected.to_string());
                if let Some(ref key) = opts.metadata_path {
                    fields.insert(key.clone(), base_dest.display().to_string());
                }
            }
        }
    }

    let target_dest = match compare_before_replace(&opts.postprocessors, &base_dest, part, fields) {
        Ok(CompareDecision::NotConfigured) => base_dest.clone(),
        Ok(CompareDecision::EqualSkip {
            equal_action,
            equal_max,
        }) => {
            let _ = tokio::fs::remove_file(part).await;
            if let Some(sleep) = opts.sleep_skip_ms {
                sleep_range_ms(sleep).await;
            }
            return Outcome::Skipped {
                dest: base_dest,
                reason: "compare",
                compare_action: equal_action.map(|a| (a, equal_max)),
            };
        }
        Ok(CompareDecision::DifferentUseTarget(p)) => p,
        Err(err) => {
            return Outcome::Failed {
                dest: base_dest,
                error: format!("compare postprocessor failed: {err:#}"),
            };
        }
    };

    if part != target_dest {
        if let Err(err) = tokio::fs::rename(part, &target_dest).await {
            let _ = tokio::fs::remove_file(part).await;
            return Outcome::Failed {
                dest: target_dest.clone(),
                error: format!(
                    "failed to rename {} to {}: {err}",
                    part.display(),
                    target_dest.display()
                ),
            };
        }
    }
    if opts.mtime {
        apply_http_mtime(&target_dest, meta.mtime_epoch);
    }
    if let Some(archive) = archive {
        let _ = archive.add(&task.archive_key);
    }
    let final_dest = match crate::postprocess::apply_all(
        &opts.postprocessors,
        &target_dest,
        fields,
        &task.url,
    ) {
        Ok(path) => path,
        Err(err) => {
            return Outcome::Failed {
                dest: target_dest,
                error: format!("postprocessor failed: {err:#}"),
            };
        }
    };
    Outcome::Downloaded {
        dest: final_dest,
        bytes: meta.bytes,
    }
}

struct TempCookieGuard(Option<PathBuf>);

impl Drop for TempCookieGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

async fn download_ytdl(
    client: &Client,
    archive: Option<&Archive>,
    task: Task,
    opts: &DownloadOptions,
    part: &Path,
    original: &str,
) -> Outcome {
    let bin = opts
        .ytdl_module
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("yt-dlp");
    let part_name = part
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".into());
    let mut cookie_guard = TempCookieGuard(None);
    if opts.ytdl_forward_cookies {
        let (body, count) = client.export_netscape_cookies_string();
        if count > 0 {
            let nanos = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let cookie_path =
                std::env::temp_dir().join(format!("ald-ytdl-{}-{nanos}.txt", std::process::id()));
            if std::fs::write(&cookie_path, body).is_ok() {
                cookie_guard.0 = Some(cookie_path);
            }
        }
    }

    let mut last_error = String::new();
    for attempt in 0..=opts.retries {
        if let Some(parent) = part.parent() {
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with(&part_name) {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }
        let template = match opts.ytdl_outtmpl.as_deref().filter(|s| !s.is_empty()) {
            Some(custom) => format!("{}.{custom}", part.display()),
            None => format!("{}.%(ext)s", part.display()),
        };
        let mut cmd = tokio::process::Command::new(bin);
        cmd.arg("-o").arg(&template).arg("--no-playlist");
        if !opts.ytdl_verify {
            cmd.arg("--no-check-certificates");
        }
        if !opts.ytdl_progress {
            cmd.arg("--no-progress").arg("--quiet");
        }
        if let Some(ref cookie_path) = cookie_guard.0 {
            cmd.arg("--cookies").arg(cookie_path);
        }
        let result = cmd.arg(original).status().await;
        match result {
            Ok(status) if status.success() => {
                let produced = part.parent().and_then(|parent| {
                    std::fs::read_dir(parent).ok().and_then(|entries| {
                        entries.flatten().find_map(|entry| {
                            let name = entry.file_name().to_string_lossy().into_owned();
                            if name.starts_with(&part_name) {
                                Some(entry.path())
                            } else {
                                None
                            }
                        })
                    })
                });
                let Some(produced) = produced else {
                    last_error = "yt-dlp reported success but produced no file".into();
                    continue;
                };
                let bytes = std::fs::metadata(&produced).map(|m| m.len()).unwrap_or(0);
                if let Some(reason) = check_size_bounds(bytes, opts) {
                    let _ = tokio::fs::remove_file(&produced).await;
                    return Outcome::Skipped {
                        dest: task.dest,
                        reason,
                        compare_action: None,
                    };
                }
                if let Err(err) = tokio::fs::rename(&produced, &task.dest).await {
                    return Outcome::Failed {
                        dest: task.dest.clone(),
                        error: format!(
                            "failed to rename {} to {}: {err}",
                            produced.display(),
                            task.dest.display()
                        ),
                    };
                }
                if let Some(archive) = archive {
                    let _ = archive.add(&task.archive_key);
                }
                let mut fields = task.fields.clone();
                let final_dest = match crate::postprocess::apply_all(
                    &opts.postprocessors,
                    &task.dest,
                    &mut fields,
                    &task.url,
                ) {
                    Ok(path) => path,
                    Err(err) => {
                        return Outcome::Failed {
                            dest: task.dest.clone(),
                            error: format!("postprocessor failed: {err:#}"),
                        };
                    }
                };
                return Outcome::Downloaded {
                    dest: final_dest,
                    bytes,
                };
            }
            Ok(status) => {
                last_error = format!("yt-dlp exited with {status}");
            }
            Err(err) => {
                last_error = format!("failed to run yt-dlp (is it installed?): {err}");
                break;
            }
        }
        if attempt < opts.retries {
            tokio::time::sleep(Duration::from_millis(1000 * (attempt as u64 + 1))).await;
        }
    }
    Outcome::Failed {
        dest: task.dest,
        error: last_error,
    }
}

async fn try_once(
    client: &Client,
    task: &Task,
    part: &Path,
    resume_from: u64,
    attempt: u32,
    opts: &DownloadOptions,
) -> AttemptResult {
    client.pace_request().await;
    let override_client = match task.http.verify_tls {
        Some(v) if v != client.verify_tls_enabled() => match client.client_with_verify(v) {
            Ok(c) => Some(c),
            Err(err) => {
                return AttemptResult::Fatal(format!("failed building HTTP client: {err:#}"))
            }
        },
        _ => None,
    };
    let raw_client = override_client.as_ref().unwrap_or_else(|| client.raw());

    let mut req = if let Some(form_json) = task.fields.get("_http_post_form") {
        let pairs: Vec<(String, String)> = match serde_json::from_str(form_json) {
            Ok(p) => p,
            Err(err) => return AttemptResult::Fatal(format!("invalid _http_post_form: {err}")),
        };
        raw_client.post(&task.url).form(&pairs)
    } else {
        raw_client.get(&task.url)
    };
    for (name, value) in &task.http.headers {
        req = req.header(name, value);
    }
    if let Some(referer) = &task.referer {
        req = req.header(REFERER, referer);
    }
    if let Some(auth) = task.fields.get("_http_auth") {
        req = req.header(reqwest::header::AUTHORIZATION, auth);
    }
    if resume_from > 0 && !task.fields.contains_key("_http_post_form") {
        req = req.header(reqwest::header::RANGE, format!("bytes={resume_from}-"));
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(err) => {
            return AttemptResult::Retryable {
                error: format!("GET {}: {err:#}", task.url),
                wait_ms: client.retry_wait_ms(None, attempt, None),
            };
        }
    };

    let status = resp.status();
    let effective_retry_codes: &[u16] = if !task.http.retry_codes.is_empty() {
        &task.http.retry_codes
    } else if !opts.retry_codes.is_empty() {
        &opts.retry_codes
    } else {
        client.retry_codes()
    };

    if !status.is_success() {
        let wait_ms = client.retry_wait_ms(Some(status.as_u16()), attempt, Some(resp.headers()));
        let code = status.as_u16();
        let retryable = status.is_server_error()
            || status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || effective_retry_codes.contains(&code);
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(200).collect();
        let msg = format!("GET {} returned {status}: {snippet}", task.url);
        return if retryable {
            AttemptResult::Retryable {
                error: msg,
                wait_ms,
            }
        } else {
            AttemptResult::Fatal(msg)
        };
    }

    let append = resume_from > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT;
    let content_len = resp.content_length();
    if let Some(len) = content_len {
        let projected = if append {
            resume_from.saturating_add(len)
        } else {
            len
        };
        if let Some(reason) = check_size_bounds(projected, opts) {
            if opts.consume_content {
                let _ = resp.bytes().await;
            }
            return AttemptResult::Skipped(reason);
        }
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let last_modified_hdr = resp
        .headers()
        .get(reqwest::header::LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let mtime_epoch = last_modified_hdr.as_deref().and_then(http_date_to_epoch);
    let http_meta = opts.metadata_http.as_ref().map(|_| {
        serde_json::json!({
            "status": status.as_u16(),
            "content-type": content_type,
            "content-length": content_len,
            "last-modified": last_modified_hdr,
        })
        .to_string()
    });

    let file_res: Result<tokio::fs::File> = if append {
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(part)
            .await
            .with_context(|| format!("failed to open {} for appending", part.display()))
    } else {
        tokio::fs::File::create(part)
            .await
            .with_context(|| format!("failed to create {}", part.display()))
    };
    let mut file = match file_res {
        Ok(f) => f,
        Err(err) => return AttemptResult::Fatal(format!("{err:#}")),
    };

    let started = Instant::now();
    let mut last_progress = started;
    let mut session_bytes = 0u64;
    let mut total = if append { resume_from } else { 0u64 };
    let mut header_probe: Vec<u8> = Vec::with_capacity(64);
    let mut validated_html = false;
    let mut stream = resp.bytes_stream();
    let chunk_cap = opts.chunk_size.max(1024);

    while let Some(chunk_res) = stream.next().await {
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(err) => {
                return AttemptResult::Retryable {
                    error: format!("failed reading {}: {err:#}", task.url),
                    wait_ms: client.retry_wait_ms(None, attempt, None),
                };
            }
        };
        if header_probe.len() < 64 {
            let take = (64 - header_probe.len()).min(chunk.len());
            header_probe.extend_from_slice(&chunk[..take]);
        }
        if opts.validate_html && !validated_html && !append && !header_probe.is_empty() {
            validated_html = true;
            if looks_like_unexpected_html(&task.dest, content_type.as_deref(), &header_probe) {
                drop(file);
                let _ = tokio::fs::remove_file(part).await;
                if opts.consume_content {
                    while stream.next().await.is_some() {}
                }
                return AttemptResult::Retryable {
                    error: format!("GET {} returned unexpected HTML payload", task.url),
                    wait_ms: client.retry_wait_ms(None, attempt, None),
                };
            }
        }
        for slice in chunk.chunks(chunk_cap) {
            if let Err(err) = file.write_all(slice).await {
                return AttemptResult::Fatal(format!("failed writing {}: {err}", part.display()));
            }
            total = total.saturating_add(slice.len() as u64);
            session_bytes = session_bytes.saturating_add(slice.len() as u64);
            if opts.filesize_max.is_some_and(|max| total > max) {
                return AttemptResult::Skipped("filesize");
            }
            if !opts.quiet {
                if let Some(delay_ms) = opts.progress {
                    if started.elapsed().as_millis() as u64 >= delay_ms
                        && last_progress.elapsed() >= Duration::from_secs(1)
                    {
                        last_progress = Instant::now();
                        eprintln!(
                            "downloading {}: {} B",
                            task.dest.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
                            total
                        );
                    }
                }
            }
            if let Some(rate) = opts.rate_limit.filter(|&r| r > 0) {
                let target_secs = session_bytes as f64 / rate as f64;
                let elapsed = started.elapsed().as_secs_f64();
                if target_secs > elapsed {
                    tokio::time::sleep(Duration::from_secs_f64(target_secs - elapsed)).await;
                }
            }
        }
    }

    if let Err(err) = file.flush().await {
        return AttemptResult::Fatal(format!("failed to flush {}: {err}", part.display()));
    }
    if let Some(reason) = check_size_bounds(total, opts) {
        return AttemptResult::Skipped(reason);
    }

    let detected_ext = if opts.adjust_extensions {
        detect_media_extension(&header_probe, content_type.as_deref())
    } else {
        None
    };

    AttemptResult::Downloaded(DownloadMeta {
        bytes: total,
        mtime_epoch,
        detected_ext,
        http_meta,
    })
}

fn looks_like_unexpected_html(dest: &Path, content_type: Option<&str>, prefix: &[u8]) -> bool {
    let ext = dest
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if matches!(
        ext.as_str(),
        "" | "html" | "htm" | "xhtml" | "txt" | "xml" | "svg" | "json" | "m3u8" | "mpd"
    ) {
        return false;
    }
    if detect_extension_from_bytes(prefix).is_some() {
        return false;
    }
    let ct_html = content_type.is_some_and(|ct| {
        let lower = ct.to_ascii_lowercase();
        lower.contains("text/html") || lower.contains("application/xhtml")
    });
    let trimmed = prefix
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|pos| &prefix[pos..])
        .unwrap_or(&[]);
    let head = String::from_utf8_lossy(&trimmed[..trimmed.len().min(32)]).to_ascii_lowercase();
    let body_html = head.starts_with("<!doctype html")
        || head.starts_with("<!doctype ")
        || head.starts_with("<html")
        || head.starts_with("<head")
        || head.starts_with("<title")
        || head.starts_with("<body");
    ct_html || body_html
}

fn detect_extension_from_bytes(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpg");
    }
    if head.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("png");
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("webp");
    }
    if head.len() >= 14 && head.starts_with(b"BM") && head[6..10] == [0, 0, 0, 0] {
        return Some("bmp");
    }
    if head.starts_with(&[0xFF, 0x0A])
        || head.starts_with(&[0x00, 0x00, 0x00, 0x0C, 0x4A, 0x58, 0x4C, 0x20])
    {
        return Some("jxl");
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return match &head[8..12] {
            b"avif" | b"avis" => Some("avif"),
            b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1" => Some("heic"),
            b"M4A " | b"m4a " => Some("m4a"),
            b"qt  " => Some("mov"),
            b"mp41" | b"mp42" | b"isom" | b"iso2" | b"avc1" | b"M4V " => Some("mp4"),
            _ => None,
        };
    }
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        if head.windows(4).any(|w| w == b"webm") {
            return Some("webm");
        }
        if head.windows(8).any(|w| w == b"matroska") {
            return Some("mkv");
        }
    }
    if head.starts_with(b"%PDF-") {
        return Some("pdf");
    }
    if head.starts_with(&[0x50, 0x4B, 0x03, 0x04]) {
        return Some("zip");
    }
    None
}

fn detect_extension_from_content_type(ct: &str) -> Option<&'static str> {
    let mime = ct.split(';').next()?.trim().to_ascii_lowercase();
    match mime.as_str() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/avif" => Some("avif"),
        "image/bmp" => Some("bmp"),
        "image/jxl" => Some("jxl"),
        "image/svg+xml" => Some("svg"),
        "video/mp4" => Some("mp4"),
        "video/webm" => Some("webm"),
        "video/quicktime" => Some("mov"),
        "audio/mpeg" => Some("mp3"),
        "audio/ogg" => Some("ogg"),
        "application/pdf" => Some("pdf"),
        _ => None,
    }
}

fn detect_media_extension(head: &[u8], content_type: Option<&str>) -> Option<&'static str> {
    detect_extension_from_bytes(head)
        .or_else(|| content_type.and_then(detect_extension_from_content_type))
}

fn should_adjust_extension(dest: &Path, detected: &str) -> bool {
    let current = dest
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if current.is_empty() || current == detected {
        return false;
    }
    if matches!(
        (current.as_str(), detected),
        ("jpeg" | "jpe", "jpg")
            | ("tiff", "tif")
            | ("htm", "html")
            | ("cbz" | "epub" | "ugoira" | "docx", "zip")
    ) {
        return false;
    }
    true
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_path_appends_suffix() {
        assert_eq!(
            part_path(Path::new("/tmp/a/b.jpg")),
            PathBuf::from("/tmp/a/b.jpg.part")
        );
    }

    #[tokio::test]
    async fn downloads_text_scheme_and_enforces_size() {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ald-dl-text-{nanos}"));
        let dest = dir.join("note.txt");
        let client = Client::new(None, None, 0, None).unwrap();
        let opts = DownloadOptions {
            force: true,
            no_part: false,
            simulate: false,
            mtime: false,
            retries: 0,
            chunk_size: 32_768,
            filesize_min: Some(2),
            filesize_max: Some(100),
            ..Default::default()
        };
        let task = Task {
            url: "text:hello world".into(),
            dest: dest.clone(),
            archive_key: "k1".into(),
            referer: None,
            category: "test".into(),
            fields: Default::default(),
            http: TaskHttpConfig::default(),
        };
        let outcome = download_one(&client, None, task, &opts).await;
        assert!(matches!(outcome, Outcome::Downloaded { bytes: 11, .. }));
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "hello world");

        let skipped = download_one(
            &client,
            None,
            Task {
                url: format!("text:{}", "x".repeat(200)),
                dest: dir.join("big.txt"),
                archive_key: "k2".into(),
                referer: None,
                category: "test".into(),
                fields: Default::default(),
                http: TaskHttpConfig::default(),
            },
            &opts,
        )
        .await;
        assert!(matches!(
            skipped,
            Outcome::Skipped {
                reason: "filesize",
                ..
            }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_media_extensions_and_unexpected_html() {
        let png = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
        assert_eq!(detect_media_extension(&png, Some("image/jpeg")), Some("png"));
        assert!(!should_adjust_extension(Path::new("a.jpeg"), "jpg"));
        assert!(should_adjust_extension(Path::new("a.jpg"), "png"));
        assert!(!should_adjust_extension(Path::new("a.cbz"), "zip"));

        assert!(looks_like_unexpected_html(
            Path::new("img.jpg"),
            Some("text/html; charset=utf-8"),
            b"<html><body>403</body></html>",
        ));
        assert!(!looks_like_unexpected_html(
            Path::new("img.jpg"),
            Some("text/html"),
            &png,
        ));
        assert!(!looks_like_unexpected_html(
            Path::new("page.html"),
            Some("text/html"),
            b"<!DOCTYPE html><html></html>",
        ));
    }
}
