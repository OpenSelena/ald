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

#[derive(Clone, Debug)]
pub struct Task {
    pub url: String,
    pub dest: PathBuf,
    pub archive_key: String,
    pub referer: Option<String>,
    pub category: String,
    pub fields: std::collections::BTreeMap<String, String>,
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

pub struct DownloadOptions {
    pub force: bool,
    pub no_part: bool,
    pub simulate: bool,
    pub mtime: bool,
    pub retries: u32,
    pub chunk_size: usize,
    pub rate_limit: Option<u64>,
    pub filesize_min: Option<u64>,
    pub filesize_max: Option<u64>,
    pub sleep_ms: Option<(u64, u64)>,
    pub sleep_skip_ms: Option<(u64, u64)>,
    pub postprocessors: Vec<PostOpSpec>,
}

enum AttemptResult {
    Downloaded {
        bytes: u64,
        mtime_epoch: Option<i64>,
    },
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
        let outcome = finalize_download(archive, &task, &mut fields, opts, &part, bytes, None).await;
        if let (Outcome::Downloaded { .. }, Some(sleep)) = (&outcome, opts.sleep_ms) {
            sleep_range_ms(sleep).await;
        }
        return outcome;
    }

    if let Some(original) = task.url.strip_prefix("ytdl:").map(str::to_string) {
        let outcome = download_ytdl(archive, task, opts, &part, &original).await;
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
            AttemptResult::Downloaded { bytes, mtime_epoch } => {
                let outcome = finalize_download(
                    archive,
                    &task,
                    &mut fields,
                    opts,
                    &part,
                    bytes,
                    mtime_epoch,
                )
                .await;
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
    bytes: u64,
    mtime_epoch: Option<i64>,
) -> Outcome {
    let target_dest = match compare_before_replace(&opts.postprocessors, &task.dest, part, fields) {
        Ok(CompareDecision::NotConfigured) => task.dest.clone(),
        Ok(CompareDecision::EqualSkip {
            equal_action,
            equal_max,
        }) => {
            let _ = tokio::fs::remove_file(part).await;
            if let Some(sleep) = opts.sleep_skip_ms {
                sleep_range_ms(sleep).await;
            }
            return Outcome::Skipped {
                dest: task.dest.clone(),
                reason: "compare",
                compare_action: equal_action.map(|a| (a, equal_max)),
            };
        }
        Ok(CompareDecision::DifferentUseTarget(p)) => p,
        Err(err) => {
            return Outcome::Failed {
                dest: task.dest.clone(),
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
        apply_http_mtime(&target_dest, mtime_epoch);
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
        bytes,
    }
}

async fn download_ytdl(
    archive: Option<&Archive>,
    task: Task,
    opts: &DownloadOptions,
    part: &Path,
    original: &str,
) -> Outcome {
    let part_name = part
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".into());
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
        let template = format!("{}.%(ext)s", part.display());
        let result = tokio::process::Command::new("yt-dlp")
            .arg("-o")
            .arg(&template)
            .arg("--no-playlist")
            .arg(original)
            .status()
            .await;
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
    let mut req = if let Some(form_json) = task.fields.get("_http_post_form") {
        let pairs: Vec<(String, String)> = match serde_json::from_str(form_json) {
            Ok(p) => p,
            Err(err) => return AttemptResult::Fatal(format!("invalid _http_post_form: {err}")),
        };
        client.raw().post(&task.url).form(&pairs)
    } else {
        client.raw().get(&task.url)
    };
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
    if !status.is_success() {
        let wait_ms = client.retry_wait_ms(Some(status.as_u16()), attempt, Some(resp.headers()));
        let retryable = status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS;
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
    if let Some(content_len) = resp.content_length() {
        let projected = if append {
            resume_from.saturating_add(content_len)
        } else {
            content_len
        };
        if let Some(reason) = check_size_bounds(projected, opts) {
            return AttemptResult::Skipped(reason);
        }
    }
    let mtime_epoch = resp
        .headers()
        .get(reqwest::header::LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .and_then(http_date_to_epoch);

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
    let mut session_bytes = 0u64;
    let mut total = if append { resume_from } else { 0u64 };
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
        for slice in chunk.chunks(chunk_cap) {
            if let Err(err) = file.write_all(slice).await {
                return AttemptResult::Fatal(format!("failed writing {}: {err}", part.display()));
            }
            total = total.saturating_add(slice.len() as u64);
            session_bytes = session_bytes.saturating_add(slice.len() as u64);
            if opts.filesize_max.is_some_and(|max| total > max) {
                return AttemptResult::Skipped("filesize");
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

    AttemptResult::Downloaded {
        bytes: total,
        mtime_epoch,
    }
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
            rate_limit: None,
            filesize_min: Some(2),
            filesize_max: Some(100),
            sleep_ms: None,
            sleep_skip_ms: None,
            postprocessors: Vec::new(),
        };
        let task = Task {
            url: "text:hello world".into(),
            dest: dest.clone(),
            archive_key: "k1".into(),
            referer: None,
            category: "test".into(),
            fields: Default::default(),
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
}
