use anyhow::{anyhow, Context, Result};
use md5::Md5;
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::filter::eval_expr;
use crate::template;

#[derive(Clone, Debug)]
pub struct PostOpSpec {
    pub op: PostOp,
    pub filter: Option<String>,
    pub event: PostEvent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostEvent {
    File,
    Post,
    After,
    Prepare,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataMode {
    Json,
    InfoJson,
    Tags,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareEqualAction {
    Abort,
    Terminate,
    Exit,
}

#[derive(Clone, Debug)]
pub enum PostOp {
    Rename { filename: String },
    RenameFrom { from_filename: String },
    Exec { command: String },
    Metadata { filename: String, mode: MetadataMode },
    Mtime { field: String },
    Zip { extension: String },
    Ugoira { extension: String },
    Classify { mapping: BTreeMap<String, String> },
    Directory { directory: String },
    Hash {
        hashes: Vec<(String, String)>, // (field_key, algo_name)
        filename: Option<String>,
    },
    Compare {
        shallow: bool,
        enumerate: bool,
        equal_action: Option<CompareEqualAction>,
        equal_max: usize,
    },
    Actions { specs: Vec<String> },
    Print { format: String, to_file: Option<PathBuf> },
}

#[derive(Clone, Debug, Default)]
pub struct CliPostOptions<'a> {
    pub write_metadata: bool,
    pub write_info_json: bool,
    pub write_tags: bool,
    pub zip: bool,
    pub cbz: bool,
    pub exec: Option<&'a str>,
    pub exec_after: Option<&'a str>,
    pub rename_from: Option<&'a str>,
    pub rename_to: Option<&'a str>,
    pub mtime_field: Option<&'a str>,
    pub ugoira: Option<&'a str>,
    pub extra_names: &'a [String],
    pub extra_options: &'a [String],
    pub no_postprocessors: bool,
    pub print_specs: &'a [String],
    pub print_and_download: &'a [String],
    pub print_to_file: &'a [String],
    pub print_to_file_and_download: &'a [String],
}

/// Build the postprocessor list from the config file plus CLI shortcuts.
pub fn build_ops(
    config_file: &Value,
    write_metadata: bool,
    zip: bool,
    cbz: bool,
) -> Vec<PostOpSpec> {
    build_ops_with_cli(
        config_file,
        &CliPostOptions {
            write_metadata,
            zip,
            cbz,
            ..Default::default()
        },
    )
}

pub fn build_ops_with_cli(config_file: &Value, cli: &CliPostOptions<'_>) -> Vec<PostOpSpec> {
    let mut ops = Vec::new();
    let shared_opts = parse_pp_options(cli.extra_options);

    // Inject print operations even if file postprocessors are disabled
    for raw in cli.print_specs.iter().chain(cli.print_and_download.iter()) {
        ops.push(parse_print_spec(raw, None));
    }
    for [fmt, file] in cli
        .print_to_file
        .as_chunks::<2>()
        .0
        .iter()
        .chain(cli.print_to_file_and_download.as_chunks::<2>().0.iter())
    {
        ops.push(parse_print_spec(fmt, Some(PathBuf::from(file))));
    }

    if cli.no_postprocessors {
        return ops;
    }

    if let Some(list) = config_file.get("postprocessors").and_then(Value::as_array) {
        for entry in list {
            if let Some(spec) = parse_spec(entry, &shared_opts) {
                ops.push(spec);
            }
        }
    }
    for name in cli.extra_names {
        let mut map = serde_json::Map::new();
        map.insert("name".into(), Value::String(name.clone()));
        for (k, v) in &shared_opts {
            map.insert(k.clone(), v.clone());
        }
        if let Some(spec) = parse_spec(&Value::Object(map), &shared_opts) {
            ops.push(spec);
        }
    }
    if let Some(from_fmt) = cli.rename_from {
        ops.push(PostOpSpec {
            op: PostOp::RenameFrom {
                from_filename: from_fmt.to_string(),
            },
            filter: None,
            event: PostEvent::Prepare,
        });
    }
    if cli.write_metadata {
        ops.push(PostOpSpec {
            op: PostOp::Metadata {
                filename: "{filename}.{extension}.json".into(),
                mode: MetadataMode::Json,
            },
            filter: None,
            event: PostEvent::File,
        });
    }
    if cli.write_tags {
        ops.push(PostOpSpec {
            op: PostOp::Metadata {
                filename: "{filename}.{extension}.txt".into(),
                mode: MetadataMode::Tags,
            },
            filter: None,
            event: PostEvent::File,
        });
    }
    if cli.write_info_json {
        ops.push(PostOpSpec {
            op: PostOp::Metadata {
                filename: "info.json".into(),
                mode: MetadataMode::InfoJson,
            },
            filter: None,
            event: PostEvent::Post,
        });
    }
    if let Some(field) = cli.mtime_field {
        ops.push(PostOpSpec {
            op: PostOp::Mtime {
                field: if field.is_empty() {
                    "date".into()
                } else {
                    field.to_string()
                },
            },
            filter: None,
            event: PostEvent::File,
        });
    }
    if let Some(fmt) = cli.ugoira {
        ops.push(PostOpSpec {
            op: PostOp::Ugoira {
                extension: fmt.to_string(),
            },
            filter: None,
            event: PostEvent::File,
        });
    }
    if let Some(to_fmt) = cli.rename_to {
        ops.push(PostOpSpec {
            op: PostOp::Rename {
                filename: to_fmt.to_string(),
            },
            filter: None,
            event: PostEvent::File,
        });
    }
    if let Some(cmd) = cli.exec {
        ops.push(PostOpSpec {
            op: PostOp::Exec {
                command: cmd.to_string(),
            },
            filter: None,
            event: PostEvent::File,
        });
    }
    if let Some(cmd) = cli.exec_after {
        ops.push(PostOpSpec {
            op: PostOp::Exec {
                command: cmd.to_string(),
            },
            filter: None,
            event: PostEvent::After,
        });
    }
    if cli.zip {
        ops.push(PostOpSpec {
            op: PostOp::Zip {
                extension: "zip".into(),
            },
            filter: None,
            event: PostEvent::File,
        });
    }
    if cli.cbz {
        ops.push(PostOpSpec {
            op: PostOp::Zip {
                extension: "cbz".into(),
            },
            filter: None,
            event: PostEvent::File,
        });
    }
    ops
}

fn parse_pp_options(raw_opts: &[String]) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    for item in raw_opts {
        if let Some((k, v)) = item.split_once('=') {
            let val: Value =
                serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_string()));
            map.insert(k.trim().to_string(), val);
        }
    }
    map
}

fn parse_print_spec(raw: &str, to_file: Option<PathBuf>) -> PostOpSpec {
    let (event, format) = match raw.split_once(':') {
        Some(("prepare", rest)) => (PostEvent::Prepare, rest.to_string()),
        Some(("file", rest)) => (PostEvent::File, rest.to_string()),
        Some(("post", rest)) => (PostEvent::Post, rest.to_string()),
        Some(("after" | "finalize", rest)) => (PostEvent::After, rest.to_string()),
        _ => (PostEvent::Prepare, raw.to_string()),
    };
    PostOpSpec {
        op: PostOp::Print { format, to_file },
        filter: None,
        event,
    }
}

fn parse_event(raw: Option<&str>, default: PostEvent) -> PostEvent {
    match raw.map(str::trim) {
        Some("post") => PostEvent::Post,
        Some("after" | "finalize") => PostEvent::After,
        Some("prepare") => PostEvent::Prepare,
        Some("file") => PostEvent::File,
        _ => default,
    }
}

fn parse_hash_spec(entry: &Value) -> Vec<(String, String)> {
    let raw = entry.get("mode").or_else(|| entry.get("hashes"));
    match raw {
        Some(Value::Object(map)) => map
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_ascii_lowercase())))
            .collect(),
        Some(Value::String(s)) => s
            .split(',')
            .filter_map(|part| {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    return None;
                }
                match trimmed.split_once(':') {
                    Some((algo, key)) => {
                        Some((key.trim().to_string(), algo.trim().to_ascii_lowercase()))
                    }
                    None => Some((trimmed.to_ascii_lowercase(), trimmed.to_ascii_lowercase())),
                }
            })
            .collect(),
        _ => vec![
            ("md5".into(), "md5".into()),
            ("sha1".into(), "sha1".into()),
        ],
    }
}

fn parse_spec(entry: &Value, shared: &BTreeMap<String, Value>) -> Option<PostOpSpec> {
    if let Some(short) = entry.as_str() {
        let mut map = serde_json::Map::new();
        map.insert("name".into(), Value::String(short.to_string()));
        for (k, v) in shared {
            map.insert(k.clone(), v.clone());
        }
        return parse_spec(&Value::Object(map), shared);
    }
    let name = entry.get("name").and_then(Value::as_str)?;
    let filter = entry
        .get("filter")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let get = |key: &str| {
        entry
            .get(key)
            .or_else(|| shared.get(key))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let mut default_event = PostEvent::File;

    let op = match name {
        "rename" => {
            if let Some(from) = get("from") {
                default_event = PostEvent::Prepare;
                PostOp::RenameFrom {
                    from_filename: from,
                }
            } else {
                PostOp::Rename {
                    filename: get("filename").unwrap_or_else(|| "{filename}.{extension}".into()),
                }
            }
        }
        "exec" => PostOp::Exec {
            command: get("command")?,
        },
        "metadata" => {
            let mode = match get("mode").as_deref() {
                Some("tags") => MetadataMode::Tags,
                Some("infojson" | "info-json") => {
                    default_event = PostEvent::Post;
                    MetadataMode::InfoJson
                }
                _ => MetadataMode::Json,
            };
            let def_name = match mode {
                MetadataMode::Tags => "{filename}.{extension}.txt",
                MetadataMode::InfoJson => "info.json",
                MetadataMode::Json => "{filename}.{extension}.json",
            };
            PostOp::Metadata {
                filename: get("filename").unwrap_or_else(|| def_name.into()),
                mode,
            }
        }
        "mtime" => PostOp::Mtime {
            field: get("field").unwrap_or_else(|| "date".into()),
        },
        "zip" => PostOp::Zip {
            extension: get("extension").unwrap_or_else(|| "zip".into()),
        },
        "ugoira" => PostOp::Ugoira {
            extension: get("extension").unwrap_or_else(|| "webm".into()),
        },
        "classify" => {
            let mut mapping = BTreeMap::new();
            if let Some(map) = entry.get("mapping").and_then(Value::as_object) {
                for (ext, dir) in map {
                    if let Some(dir) = dir.as_str() {
                        mapping.insert(ext.clone(), dir.to_string());
                    }
                }
            }
            PostOp::Classify { mapping }
        }
        "directory" => PostOp::Directory {
            directory: get("directory")?,
        },
        "hash" => PostOp::Hash {
            hashes: parse_hash_spec(entry),
            filename: get("filename"),
        },
        "compare" => {
            let shallow = entry
                .get("shallow")
                .or_else(|| shared.get("shallow"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let enumerate = get("action").as_deref() == Some("enumerate");
            let (equal_action, equal_max) = match get("equal") {
                Some(raw) => {
                    let (act, max_s) = raw.split_once(':').unwrap_or((&raw, "1"));
                    let parsed_act = match act.trim() {
                        "abort" => Some(CompareEqualAction::Abort),
                        "terminate" => Some(CompareEqualAction::Terminate),
                        "exit" => Some(CompareEqualAction::Exit),
                        _ => None,
                    };
                    (
                        parsed_act,
                        max_s.trim().parse::<usize>().unwrap_or(1).max(1),
                    )
                }
                None => (None, 1),
            };
            PostOp::Compare {
                shallow,
                enumerate,
                equal_action,
                equal_max,
            }
        }
        "actions" => {
            default_event = PostEvent::Prepare;
            let specs = match entry.get("mode").or_else(|| entry.get("action")) {
                Some(Value::String(s)) => vec![s.clone()],
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            };
            PostOp::Actions { specs }
        }
        _ => return None,
    };

    Some(PostOpSpec {
        op,
        filter,
        event: parse_event(entry.get("event").and_then(Value::as_str), default_event),
    })
}

pub fn has_compare_op(ops: &[PostOpSpec]) -> bool {
    ops.iter()
        .any(|spec| matches!(spec.op, PostOp::Compare { .. }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareDecision {
    NotConfigured,
    EqualSkip {
        equal_action: Option<CompareEqualAction>,
        equal_max: usize,
    },
    DifferentUseTarget(PathBuf),
}

pub fn compare_before_replace(
    ops: &[PostOpSpec],
    existing: &Path,
    candidate: &Path,
    fields: &BTreeMap<String, String>,
) -> Result<CompareDecision> {
    let mut compare_cfg = None;
    for spec in ops {
        if let PostOp::Compare {
            shallow,
            enumerate,
            equal_action,
            equal_max,
        } = &spec.op
        {
            if let Some(ref f) = spec.filter {
                if !eval_expr(f, fields)? {
                    continue;
                }
            }
            compare_cfg = Some((*shallow, *enumerate, *equal_action, *equal_max));
            break;
        }
    }
    let Some((shallow, enumerate, equal_action, equal_max)) = compare_cfg else {
        return Ok(CompareDecision::NotConfigured);
    };
    if !existing.exists() {
        return Ok(CompareDecision::DifferentUseTarget(existing.to_path_buf()));
    }
    if files_equal(existing, candidate, shallow)? {
        return Ok(CompareDecision::EqualSkip {
            equal_action,
            equal_max,
        });
    }
    if !enumerate {
        return Ok(CompareDecision::DifferentUseTarget(existing.to_path_buf()));
    }
    let stem = existing
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = existing
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    for num in 1usize..10_000 {
        let name = if ext.is_empty() {
            format!("{stem}.{num}")
        } else {
            format!("{stem}.{num}.{ext}")
        };
        let next = existing.with_file_name(name);
        if !next.exists() {
            return Ok(CompareDecision::DifferentUseTarget(next));
        }
        if files_equal(&next, candidate, shallow)? {
            return Ok(CompareDecision::EqualSkip {
                equal_action,
                equal_max,
            });
        }
    }
    Err(anyhow!("compare enumerate exceeded 10,000 variants"))
}

fn files_equal(a: &Path, b: &Path, shallow: bool) -> Result<bool> {
    let ma = std::fs::metadata(a)?;
    let mb = std::fs::metadata(b)?;
    if ma.len() != mb.len() {
        return Ok(false);
    }
    if shallow {
        return Ok(true);
    }
    let mut fa = std::fs::File::open(a)?;
    let mut fb = std::fs::File::open(b)?;
    let mut ba = [0u8; 16_384];
    let mut bb = [0u8; 16_384];
    loop {
        let na = fa.read(&mut ba)?;
        let nb = fb.read(&mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

/// Apply postprocessors for a specific lifecycle event, returning the final file path.
pub fn apply_event(
    ops: &[PostOpSpec],
    event: PostEvent,
    dest: &Path,
    fields: &mut BTreeMap<String, String>,
    url: &str,
) -> Result<PathBuf> {
    let mut current = dest.to_path_buf();
    for spec in ops {
        if spec.event != event {
            continue;
        }
        if let Some(ref f) = spec.filter {
            if !eval_expr(f, fields)? {
                continue;
            }
        }
        current = apply_one(&spec.op, &current, fields, url)?;
    }
    Ok(current)
}

/// Apply default `File` postprocessors to a downloaded file, returning its final path.
pub fn apply_all(
    ops: &[PostOpSpec],
    dest: &Path,
    fields: &mut BTreeMap<String, String>,
    url: &str,
) -> Result<PathBuf> {
    apply_event(ops, PostEvent::File, dest, fields, url)
}

fn apply_one(
    op: &PostOp,
    dest: &Path,
    fields: &mut BTreeMap<String, String>,
    url: &str,
) -> Result<PathBuf> {
    match op {
        PostOp::Rename { filename } => {
            let mut f = fields.clone();
            fill_path_fields(&mut f, dest);
            let name = template::render(filename, &f);
            let target = dest.with_file_name(&name);
            if target != dest && dest.exists() {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::rename(dest, &target).with_context(|| {
                    format!("failed to rename {} to {}", dest.display(), target.display())
                })?;
                return Ok(target);
            }
            Ok(dest.to_path_buf())
        }
        PostOp::RenameFrom { from_filename } => {
            if !dest.exists() {
                let mut f = fields.clone();
                fill_path_fields(&mut f, dest);
                let old_name = template::render(from_filename, &f);
                let old_path = dest.with_file_name(&old_name);
                if old_path != dest && old_path.exists() {
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::rename(&old_path, dest).with_context(|| {
                        format!(
                            "failed to rename {} to {}",
                            old_path.display(),
                            dest.display()
                        )
                    })?;
                }
            }
            Ok(dest.to_path_buf())
        }
        PostOp::Exec { command } => {
            let quoted_path = shell_quote(&dest.to_string_lossy());
            let dir_str = dest
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".".into());
            let fname_str = dest
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let cmd = command
                .replace("{}", &quoted_path)
                .replace("{_path}", &quoted_path)
                .replace("{_directory}", &shell_quote(&dir_str))
                .replace("{_filename}", &shell_quote(&fname_str));
            let status = std::process::Command::new("sh")
                .arg("-c")
                .arg(&cmd)
                .status()
                .with_context(|| format!("failed to run postprocessor command: {cmd}"))?;
            if !status.success() {
                anyhow::bail!("postprocessor command failed ({status}): {cmd}");
            }
            Ok(dest.to_path_buf())
        }
        PostOp::Metadata { filename, mode } => {
            let mut f = fields.clone();
            fill_path_fields(&mut f, dest);
            f.entry("url".into()).or_insert_with(|| url.to_string());
            let name = template::render(filename, &f);
            let target = dest.with_file_name(&name);
            if let Some(parent) = target.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            let content = match mode {
                MetadataMode::Tags => {
                    let raw = f
                        .get("tags")
                        .or_else(|| f.get("tag_string"))
                        .cloned()
                        .unwrap_or_default();
                    let lines: Vec<&str> = if raw.contains(", ") {
                        raw.split(", ").collect()
                    } else {
                        raw.split_whitespace().collect()
                    };
                    let mut out = lines.join("\n");
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out
                }
                MetadataMode::Json | MetadataMode::InfoJson => {
                    let mut map = serde_json::Map::new();
                    for (key, value) in &f {
                        if key.starts_with('_') {
                            continue;
                        }
                        map.insert(key.clone(), Value::String(value.clone()));
                    }
                    serde_json::to_string_pretty(&Value::Object(map))?
                }
            };
            std::fs::write(&target, content)
                .with_context(|| format!("failed to write metadata {}", target.display()))?;
            Ok(dest.to_path_buf())
        }
        PostOp::Mtime { field } => {
            let clean = field.trim_matches(|c| c == '{' || c == '}');
            let stamp = clean
                .split('|')
                .find_map(|key| {
                    let raw = fields.get(key.trim())?;
                    raw.trim().parse::<i64>().ok().or_else(|| parse_iso_epoch(raw))
                });
            if let Some(stamp) = stamp {
                if stamp >= 0 {
                    let modified = std::time::SystemTime::UNIX_EPOCH
                        + std::time::Duration::from_secs(stamp as u64);
                    let times = std::fs::FileTimes::new().set_modified(modified);
                    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(dest) {
                        let _ = file.set_times(times);
                    }
                }
            }
            Ok(dest.to_path_buf())
        }
        PostOp::Zip { extension } => {
            let archive_path = dest.with_extension(extension);
            create_zip(dest, &archive_path)?;
            let _ = std::fs::remove_file(dest);
            Ok(archive_path)
        }
        PostOp::Ugoira { extension } => {
            if extension.eq_ignore_ascii_case("zip") {
                return Ok(dest.to_path_buf());
            }
            let spec = fields.get("ugoira_frames").cloned().unwrap_or_default();
            if spec.is_empty() {
                anyhow::bail!("ugoira postprocessor requires ugoira_frames metadata");
            }
            let frames = parse_frames_spec(&spec);
            if frames.is_empty() {
                anyhow::bail!("ugoira postprocessor found no frames in metadata");
            }
            let tmpdir = dest.with_extension("ugoira-tmp");
            if tmpdir.exists() {
                let _ = std::fs::remove_dir_all(&tmpdir);
            }
            std::fs::create_dir_all(&tmpdir)?;
            let archive_file = std::fs::File::open(dest)
                .with_context(|| format!("failed to open {}", dest.display()))?;
            let mut archive = zip::ZipArchive::new(archive_file)?;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index)?;
                let Some(name) = entry.name().rsplit('/').next().map(str::to_string) else {
                    continue;
                };
                if name.is_empty() {
                    continue;
                }
                let mut out = std::fs::File::create(tmpdir.join(&name))?;
                std::io::copy(&mut entry, &mut out)?;
            }
            drop(archive);
            let list_path = tmpdir.join("concat.txt");
            std::fs::write(&list_path, build_concat_list(&frames))?;

            let (out_ext, codec_args): (&str, &[&str]) = match extension.as_str() {
                "vp8" => ("webm", &["-c:v", "libvpx", "-crf", "4", "-b:v", "5000k", "-pix_fmt", "yuv420p"]),
                "vp9" => ("webm", &["-c:v", "libvpx-vp9", "-crf", "12", "-b:v", "0", "-pix_fmt", "yuv420p"]),
                "vp9-lossless" => ("webm", &["-c:v", "libvpx-vp9", "-lossless", "1", "-pix_fmt", "yuv420p"]),
                "copy" => ("mkv", &["-c", "copy"]),
                other => (other, &["-pix_fmt", "yuv420p"]),
            };
            let output = dest.with_extension(out_ext);
            let list_str = list_path.to_string_lossy().into_owned();
            let out_str = output.to_string_lossy().into_owned();
            let mut cmd = std::process::Command::new("ffmpeg");
            cmd.args(["-y", "-f", "concat", "-safe", "0", "-i", &list_str, "-vsync", "vfr"]);
            cmd.args(codec_args);
            cmd.arg(&out_str);
            let status = cmd
                .status()
                .context("failed to run ffmpeg (is it installed?)")?;
            let _ = std::fs::remove_dir_all(&tmpdir);
            if !status.success() {
                anyhow::bail!("ffmpeg ugoira conversion failed ({status})");
            }
            let _ = std::fs::remove_file(dest);
            Ok(output)
        }
        PostOp::Classify { mapping } => {
            let ext = dest
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if let Some(subdir) = mapping.get(&ext) {
                let dir = dest
                    .parent()
                    .map(|p| p.join(subdir))
                    .unwrap_or_else(|| PathBuf::from(subdir));
                std::fs::create_dir_all(&dir)?;
                let target = dir.join(dest.file_name().unwrap_or_default());
                std::fs::rename(dest, &target)?;
                return Ok(target);
            }
            Ok(dest.to_path_buf())
        }
        PostOp::Directory { directory } => {
            let mut f = fields.clone();
            fill_path_fields(&mut f, dest);
            let rendered = template::render(directory, &f);
            let base = dest
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            let dir = base.join(&rendered);
            std::fs::create_dir_all(&dir)?;
            let target = dir.join(dest.file_name().unwrap_or_default());
            std::fs::rename(dest, &target)?;
            Ok(target)
        }
        PostOp::Hash { hashes, filename } => {
            let digests = compute_hashes(dest, hashes)?;
            for (key, hex) in digests {
                fields.insert(key, hex);
            }
            if let Some(fmt) = filename {
                let mut f = fields.clone();
                fill_path_fields(&mut f, dest);
                let new_name = template::render(fmt, &f);
                let target = dest.with_file_name(&new_name);
                if target != dest {
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::rename(dest, &target)?;
                    return Ok(target);
                }
            }
            Ok(dest.to_path_buf())
        }
        PostOp::Compare { .. } => Ok(dest.to_path_buf()),
        PostOp::Actions { specs } => {
            for action in specs {
                let (kind, rest) = action
                    .split_once(' ')
                    .map(|(a, b)| (a.trim(), b.trim()))
                    .unwrap_or((action.trim(), ""));
                match kind {
                    "print" => {
                        let rendered = template::render(rest, fields);
                        println!("{rendered}");
                    }
                    "set" => {
                        if let Some((k, v)) = rest.split_once('=') {
                            let val = template::render(v.trim(), fields);
                            fields.insert(k.trim().to_string(), val);
                        }
                    }
                    "wait" => {
                        if let Ok(secs) = rest.parse::<f64>() {
                            if secs > 0.0 {
                                std::thread::sleep(std::time::Duration::from_secs_f64(secs));
                            }
                        }
                    }
                    "error" | "abort" => {
                        anyhow::bail!("{}", if rest.is_empty() { "aborted by action" } else { rest });
                    }
                    _ => {}
                }
            }
            Ok(dest.to_path_buf())
        }
        PostOp::Print { format, to_file } => {
            let mut f = fields.clone();
            fill_path_fields(&mut f, dest);
            f.entry("url".into()).or_insert_with(|| url.to_string());
            let line = template::render(format, &f);
            match to_file {
                Some(path) => {
                    if let Some(parent) = path.parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent)?;
                        }
                    }
                    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
                    writeln!(file, "{line}")?;
                }
                None => println!("{line}"),
            }
            Ok(dest.to_path_buf())
        }
    }
}

fn compute_hashes(path: &Path, specs: &[(String, String)]) -> Result<Vec<(String, String)>> {
    enum HasherState {
        Md5(Md5),
        Sha1(Sha1),
        Sha256(Sha256),
    }

    let mut active = Vec::new();
    for (key, algo) in specs {
        let state = match algo.as_str() {
            "md5" => HasherState::Md5(Md5::new()),
            "sha1" => HasherState::Sha1(Sha1::new()),
            "sha256" => HasherState::Sha256(Sha256::new()),
            other => {
                anyhow::bail!("unsupported hash algorithm '{other}' (supported: md5, sha1, sha256)")
            }
        };
        active.push((key.clone(), state));
    }

    let mut file = std::fs::File::open(path)
        .with_context(|| format!("failed to open {} for hashing", path.display()))?;
    let mut buf = [0u8; 32_768];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        for (_, h) in &mut active {
            match h {
                HasherState::Md5(m) => m.update(chunk),
                HasherState::Sha1(s) => s.update(chunk),
                HasherState::Sha256(s) => s.update(chunk),
            }
        }
    }

    let out = active
        .into_iter()
        .map(|(k, h)| {
            let hex = match h {
                HasherState::Md5(m) => format!("{:x}", m.finalize()),
                HasherState::Sha1(s) => format!("{:x}", s.finalize()),
                HasherState::Sha256(s) => format!("{:x}", s.finalize()),
            };
            (k, hex)
        })
        .collect();
    Ok(out)
}

fn fill_path_fields(fields: &mut BTreeMap<String, String>, dest: &Path) {
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = dest
        .extension()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    fields.entry("filename".to_string()).or_insert(stem);
    fields.entry("extension".to_string()).or_insert(ext);
    fields
        .entry("filepath".to_string())
        .or_insert_with(|| dest.to_string_lossy().into_owned());
}

fn parse_frames_spec(spec: &str) -> Vec<(String, u64)> {
    spec.split(',')
        .filter_map(|part| {
            let (file, delay) = part.rsplit_once(':')?;
            let delay: u64 = delay.trim().parse().ok()?;
            let file = file.trim();
            if file.is_empty() {
                None
            } else {
                Some((file.to_string(), delay))
            }
        })
        .collect()
}

fn build_concat_list(frames: &[(String, u64)]) -> String {
    let mut out = String::new();
    for (file, delay_ms) in frames {
        out.push_str(&format!("file '{file}'\n"));
        out.push_str(&format!("duration {:.3}\n", *delay_ms as f64 / 1000.0));
    }
    if let Some((last, _)) = frames.last() {
        out.push_str(&format!("file '{last}'\n"));
    }
    out
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn create_zip(source: &Path, archive_path: &Path) -> Result<()> {
    let file = std::fs::File::create(archive_path)
        .with_context(|| format!("failed to create {}", archive_path.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    let options =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    writer.start_file(name, options)?;
    let mut data =
        std::fs::read(source).with_context(|| format!("failed to read {}", source.display()))?;
    writer.write_all(&data)?;
    data.clear();
    writer.finish()?;
    Ok(())
}

/// Parse an ISO-8601 timestamp into Unix epoch seconds (UTC). Returns `None`
/// for unparseable input. Handles `Z` and `±HH:MM` offsets.
pub fn parse_iso_epoch(value: &str) -> Option<i64> {
    let year: i32 = value.get(0..4)?.parse().ok()?;
    let month: u32 = value.get(5..7)?.parse().ok()?;
    let day: u32 = value.get(8..10)?.parse().ok()?;
    let hour: u32 = value.get(11..13).unwrap_or("").parse().unwrap_or(0);
    let minute: u32 = value.get(14..16).unwrap_or("").parse().unwrap_or(0);
    let second: u32 = value.get(17..19).unwrap_or("").parse().unwrap_or(0);
    let mut epoch = template::days_from_civil(year, month, day) * 86400
        + hour as i64 * 3600
        + minute as i64 * 60
        + second as i64;
    let rest = &value[19.min(value.len())..];
    if let Some(idx) = rest.find(['+', '-']) {
        let sign = if rest.as_bytes()[idx] == b'+' { 1 } else { -1 };
        let off = &rest[idx + 1..];
        let off_hours: i64 = off.get(0..2)?.parse().ok()?;
        let off_mins: i64 = off.get(3..5)?.parse().unwrap_or(0);
        epoch -= sign * (off_hours * 3600 + off_mins * 60);
    }
    Some(epoch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_ops_from_config_and_cli() {
        let cfg = json!({
            "postprocessors": [
                {"name": "hash", "mode": "md5,sha256:hash256"},
                {"name": "metadata", "filter": "extension == 'jpg'"},
                {"name": "compare", "action": "enumerate", "equal": "terminate:3"},
                {"name": "exec", "command": "echo {}"},
                {"name": "unknown-thing"}
            ]
        });
        let ops = build_ops_with_cli(
            &cfg,
            &CliPostOptions {
                zip: true,
                write_tags: true,
                write_info_json: true,
                exec_after: Some("echo done"),
                print_specs: &["post:{id}".into(), "https://raw.url/{id}".into()],
                ..Default::default()
            },
        );
        assert!(ops
            .iter()
            .any(|s| matches!(s.op, PostOp::Metadata { mode: MetadataMode::Tags, .. })));
        assert!(ops.iter().any(|s| {
            matches!(s.op, PostOp::Metadata { mode: MetadataMode::InfoJson, .. })
                && s.event == PostEvent::Post
        }));
        assert!(ops
            .iter()
            .any(|s| matches!(s.op, PostOp::Exec { .. }) && s.event == PostEvent::After));
        assert!(ops.iter().any(|s| {
            matches!(&s.op, PostOp::Print { format, .. } if format == "https://raw.url/{id}")
                && s.event == PostEvent::Prepare
        }));
    }

    #[test]
    fn hashes_compares_tags_and_renames() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ald-pp-test-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let existing = dir.join("img.txt");
        let cand_same = dir.join("cand_same.txt");
        let cand_diff = dir.join("cand_diff.txt");
        std::fs::write(&existing, b"hello").unwrap();
        std::fs::write(&cand_same, b"hello").unwrap();
        std::fs::write(&cand_diff, b"world!").unwrap();

        let mut fields = BTreeMap::from([("tags".into(), "wolf forest".into())]);
        let ops = vec![
            PostOpSpec {
                op: PostOp::Hash {
                    hashes: vec![("md5".into(), "md5".into())],
                    filename: None,
                },
                filter: None,
                event: PostEvent::File,
            },
            PostOpSpec {
                op: PostOp::Metadata {
                    filename: "{filename}.{extension}.tags".into(),
                    mode: MetadataMode::Tags,
                },
                filter: None,
                event: PostEvent::File,
            },
        ];
        apply_all(&ops, &existing, &mut fields, "https://x.test").unwrap();
        assert_eq!(
            fields.get("md5").map(String::as_str),
            Some("5d41402abc4b2a76b9719d911017c592")
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("img.txt.tags")).unwrap(),
            "wolf\nforest\n"
        );

        let cmp_op = vec![PostOpSpec {
            op: PostOp::Compare {
                shallow: false,
                enumerate: true,
                equal_action: Some(CompareEqualAction::Abort),
                equal_max: 2,
            },
            filter: None,
            event: PostEvent::File,
        }];
        assert_eq!(
            compare_before_replace(&cmp_op, &existing, &cand_same, &fields).unwrap(),
            CompareDecision::EqualSkip {
                equal_action: Some(CompareEqualAction::Abort),
                equal_max: 2,
            }
        );
        assert_eq!(
            compare_before_replace(&cmp_op, &existing, &cand_diff, &fields).unwrap(),
            CompareDecision::DifferentUseTarget(dir.join("img.1.txt"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_iso_timestamps_and_ugoira_list() {
        assert_eq!(parse_iso_epoch("2026-12-16T10:11:12+01:00"), parse_iso_epoch("2026-12-16T09:11:12Z"));
        assert_eq!(parse_iso_epoch("1970-01-01T00:00:00Z"), Some(0));
        let list = build_concat_list(&parse_frames_spec("000001.jpg:100,000002.jpg:250"));
        assert!(list.contains("file '000001.jpg'\nduration 0.100\n"));
        assert!(list.ends_with("file '000002.jpg'\n"));
    }
}
