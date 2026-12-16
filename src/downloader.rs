use anyhow::{Context, Result};
use futures_util::StreamExt;
use reqwest::header::REFERER;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

use crate::archive::Archive;
use crate::http::Client;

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
    Downloaded { dest: PathBuf, bytes: u64 },
    Skipped { dest: PathBuf, reason: &'static str },
    Simulated { dest: PathBuf },
    Failed { dest: PathBuf, error: String },
}

pub struct DownloadOptions {
    pub force: bool,
    pub no_part: bool,
    pub simulate: bool,
    pub retries: u32,
    pub postprocessors: Vec<crate::postprocess::PostOp>,
}

pub async fn download_one(
    client: &Client,
    archive: Option<&Archive>,
    task: Task,
    opts: &DownloadOptions,
) -> Outcome {
    if let Some(archive) = archive {
        if let Ok(true) = archive.contains(&task.archive_key) {
            return Outcome::Skipped {
                dest: task.dest,
                reason: "archive",
            };
        }
    }
    if !opts.force && task.dest.exists() {
        return Outcome::Skipped {
            dest: task.dest,
            reason: "exists",
        };
    }
    if opts.simulate {
        return Outcome::Simulated { dest: task.dest };
    }
    if let Some(parent) = task.dest.parent().map(|p| p.to_path_buf()) {
        if let Err(err) = tokio::fs::create_dir_all(&parent).await {
            return Outcome::Failed {
                dest: task.dest.clone(),
                error: format!("failed to create directory {}: {err}", parent.display()),
            };
        }
    }

    let part = if opts.no_part {
        task.dest.clone()
    } else {
        part_path(&task.dest)
    };

    if let Some(original) = task.url.strip_prefix("ytdl:").map(str::to_string) {
        return download_ytdl(archive, task, opts, &part, &original).await;
    }

    let mut last_error = String::new();
    for attempt in 0..=opts.retries {
        // Resume from an existing .part file when possible.
        let resume_from = if opts.no_part {
            0
        } else {
            tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0)
        };
        match try_once(client, &task, &part, resume_from).await {
            Ok(bytes) => {
                if !opts.no_part {
                    if let Err(err) = tokio::fs::rename(&part, &task.dest).await {
                        let _ = tokio::fs::remove_file(&part).await;
                        return Outcome::Failed {
                            dest: task.dest.clone(),
                            error: format!(
                                "failed to rename {} to {}: {err}",
                                part.display(),
                                task.dest.display()
                            ),
                        };
                    }
                }
                if let Some(archive) = archive {
                    let _ = archive.add(&task.archive_key);
                }
                let final_dest =
                    match crate::postprocess::apply_all(&opts.postprocessors, &task.dest, &task.fields, &task.url) {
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
            Err(err) => {
                last_error = format!("{err:#}");
                // Keep the .part file so the next attempt (or a future run)
                // can resume from it.
                if attempt < opts.retries {
                    tokio::time::sleep(Duration::from_millis(1000 * (attempt as u64 + 1))).await;
                }
            }
        }
    }
    Outcome::Failed {
        dest: task.dest,
        error: last_error,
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
        // Clean up outputs from a previous failed attempt.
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
                let produced = part
                    .parent()
                    .and_then(|parent| {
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
                if let Err(err) = tokio::fs::rename(&produced, &task.dest).await {
                    return Outcome::Failed {
                        dest: task.dest.clone(),
                        error: format!("failed to rename {} to {}: {err}", produced.display(), task.dest.display()),
                    };
                }
                if let Some(archive) = archive {
                    let _ = archive.add(&task.archive_key);
                }
                let final_dest = match crate::postprocess::apply_all(
                    &opts.postprocessors,
                    &task.dest,
                    &task.fields,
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

async fn try_once(client: &Client, task: &Task, part: &Path, resume_from: u64) -> Result<u64> {
    let mut req = if let Some(form_json) = task.fields.get("_http_post_form") {
        let pairs: Vec<(String, String)> = serde_json::from_str(form_json)
            .with_context(|| format!("invalid _http_post_form for {}", task.url))?;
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
    let resp = req.send().await.with_context(|| format!("GET {}", task.url))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(200).collect();
        anyhow::bail!("GET {} returned {status}: {snippet}", task.url);
    }
    // Append only when the server honored the Range request (206).
    let append = resume_from > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT;
    let mut file = if append {
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(part)
            .await
            .with_context(|| format!("failed to open {} for appending", part.display()))?
    } else {
        tokio::fs::File::create(part)
            .await
            .with_context(|| format!("failed to create {}", part.display()))?
    };
    let mut stream = resp.bytes_stream();
    let mut total = if append { resume_from } else { 0u64 };
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.with_context(|| format!("failed reading {}", task.url))?;
        file.write_all(&chunk)
            .await
            .with_context(|| format!("failed writing {}", part.display()))?;
        total += chunk.len() as u64;
    }
    file.flush()
        .await
        .with_context(|| format!("failed to flush {}", part.display()))?;
    Ok(total)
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
        assert_eq!(part_path(Path::new("/tmp/a/b.jpg")), PathBuf::from("/tmp/a/b.jpg.part"));
    }
}
