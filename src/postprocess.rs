use anyhow::{anyhow, Context, Result};
use md5::Md5;
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::archive::Archive;
use crate::filter::eval_expr;
use crate::template;

#[derive(Clone, Debug)]
pub struct OpArchiveConfig {
    pub path: PathBuf,
    pub table: Option<String>,
    pub prefix: Option<String>,
    pub format: String,
    pub pragmas: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ActionControl {
    pub status: i32,
    pub stop_file: bool,
    pub stop_post: bool,
    pub stop_child: bool,
    pub stop_download: bool,
    pub skip_item: bool,
    pub terminate: bool,
    pub restart: bool,
    pub log_level_override: Option<String>,
    pub exit_code: Option<i32>,
}

#[derive(Clone, Debug)]
pub struct PostOpSpec {
    pub op: PostOp,
    pub filter: Option<String>,
    pub event: PostEvent,
    pub archive: Option<OpArchiveConfig>,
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
    Custom,
    Print,
    Jsonl,
    Modify,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareEqualAction {
    Abort,
    Terminate,
    Exit,
}

#[derive(Clone, Debug)]
pub struct MetadataConfig {
    pub content_format: Option<String>,
    pub extension: Option<String>,
    pub extension_format: Option<String>,
    pub metadata_path: Option<String>,
    pub include: Option<Vec<String>>,
    pub exclude: BTreeSet<String>,
    pub private: bool,
    pub sort: bool,
    pub indent: Option<usize>,
    pub separators: Option<(String, String)>,
    pub ascii: bool,
    pub newline: Option<String>,
    pub encoding: String,
    pub open_mode: String,
    pub base_directory: Option<String>,
    pub directory: Option<String>,
    pub skip: bool,
    pub modify_fields: BTreeMap<String, String>,
    pub delete_fields: Vec<String>,
}

impl Default for MetadataConfig {
    fn default() -> Self {
        Self {
            content_format: None,
            extension: None,
            extension_format: None,
            metadata_path: None,
            include: None,
            exclude: BTreeSet::new(),
            private: false,
            sort: false,
            indent: Some(4),
            separators: None,
            ascii: false,
            newline: None,
            encoding: "utf-8".into(),
            open_mode: "w".into(),
            base_directory: None,
            directory: None,
            skip: false,
            modify_fields: BTreeMap::new(),
            delete_fields: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum ExecCommand {
    Shell(String),
    Args(Vec<String>),
}

#[derive(Clone, Debug)]
pub struct ExecConfig {
    pub commands: Vec<ExecCommand>,
    pub async_exec: bool,
    pub output: bool,
    pub session: bool,
    pub success: Option<String>,
    pub error: Option<String>,
    pub verbose: bool,
}

#[derive(Clone, Debug)]
pub struct UgoiraConfig {
    pub extension: String,
    pub ffmpeg_args: Vec<String>,
    pub ffmpeg_demuxer: String,
    pub ffmpeg_location: String,
    pub ffmpeg_output: Option<String>,
    pub ffmpeg_twopass: bool,
    pub mkvmerge_args: Vec<String>,
    pub mkvmerge_location: String,
    pub mkvmerge_metadata: bool,
    pub mkvmerge_mtime: bool,
    pub mkvmerge_output: bool,
    pub framerate: String,
    pub keep_files: bool,
    pub libx264_prevent_odd: bool,
    pub repeat_last_frame: bool,
    pub skip: bool,
    pub archive_metadata: Option<String>,
}

impl Default for UgoiraConfig {
    fn default() -> Self {
        Self {
            extension: "webm".into(),
            ffmpeg_args: Vec::new(),
            ffmpeg_demuxer: "auto".into(),
            ffmpeg_location: "ffmpeg".into(),
            ffmpeg_output: Some("error".into()),
            ffmpeg_twopass: false,
            mkvmerge_args: Vec::new(),
            mkvmerge_location: "mkvmerge".into(),
            mkvmerge_metadata: true,
            mkvmerge_mtime: false,
            mkvmerge_output: false,
            framerate: "auto".into(),
            keep_files: false,
            libx264_prevent_odd: true,
            repeat_last_frame: true,
            skip: true,
            archive_metadata: Some("animation.json".into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZipCompression {
    Store,
    Deflate,
}

#[derive(Clone, Debug)]
pub struct ZipConfig {
    pub extension: String,
    pub compression: ZipCompression,
    pub files: Vec<String>,
    pub keep_files: bool,
    pub safe_mode: bool,
}

#[derive(Clone, Debug)]
pub enum PostOp {
    Rename {
        filename: String,
        skip: bool,
    },
    RenameFrom {
        from_filename: String,
        to_filename: Option<String>,
        skip: bool,
    },
    Exec(Box<ExecConfig>),
    Metadata {
        filename: String,
        mode: MetadataMode,
        cfg: Box<MetadataConfig>,
    },
    Mtime {
        field: String,
        value: Option<String>,
    },
    Zip(ZipConfig),
    Ugoira(Box<UgoiraConfig>),
    Classify {
        mapping: BTreeMap<String, String>,
    },
    Directory {
        directory: String,
    },
    Hash {
        hashes: Vec<(String, String)>, // (field_key, algo_name)
        filename: Option<String>,
        chunk_size: usize,
    },
    Compare {
        shallow: bool,
        enumerate: bool,
        equal_action: Option<CompareEqualAction>,
        equal_max: usize,
    },
    Actions {
        specs: Vec<String>,
    },
    Print {
        format: String,
        to_file: Option<PathBuf>,
    },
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
                to_filename: cli.rename_to.map(str::to_string),
                skip: true,
            },
            filter: None,
            event: PostEvent::Prepare,
            archive: None,
        });
    }
    if cli.write_metadata {
        ops.push(PostOpSpec {
            op: PostOp::Metadata {
                filename: "{filename}.{extension}.json".into(),
                mode: MetadataMode::Json,
                cfg: Box::default(),
            },
            filter: None,
            event: PostEvent::File,
            archive: None,
        });
    }
    if cli.write_tags {
        ops.push(PostOpSpec {
            op: PostOp::Metadata {
                filename: "{filename}.{extension}.txt".into(),
                mode: MetadataMode::Tags,
                cfg: Box::default(),
            },
            filter: None,
            event: PostEvent::File,
            archive: None,
        });
    }
    if cli.write_info_json {
        ops.push(PostOpSpec {
            op: PostOp::Metadata {
                filename: "info.json".into(),
                mode: MetadataMode::InfoJson,
                cfg: Box::default(),
            },
            filter: None,
            event: PostEvent::Post,
            archive: None,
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
                value: None,
            },
            filter: None,
            event: PostEvent::File,
            archive: None,
        });
    }
    if let Some(fmt) = cli.ugoira {
        ops.push(PostOpSpec {
            op: PostOp::Ugoira(Box::new(UgoiraConfig {
                extension: fmt.to_string(),
                ..Default::default()
            })),
            filter: None,
            event: PostEvent::File,
            archive: None,
        });
    }
    if let Some(to_fmt) = cli.rename_to.filter(|_| cli.rename_from.is_none()) {
        ops.push(PostOpSpec {
            op: PostOp::Rename {
                filename: to_fmt.to_string(),
                skip: true,
            },
            filter: None,
            event: PostEvent::File,
            archive: None,
        });
    }
    if let Some(cmd) = cli.exec {
        ops.push(PostOpSpec {
            op: PostOp::Exec(Box::new(ExecConfig {
                commands: vec![ExecCommand::Shell(cmd.to_string())],
                async_exec: false,
                output: true,
                session: false,
                success: None,
                error: None,
                verbose: true,
            })),
            filter: None,
            event: PostEvent::File,
            archive: None,
        });
    }
    if let Some(cmd) = cli.exec_after {
        ops.push(PostOpSpec {
            op: PostOp::Exec(Box::new(ExecConfig {
                commands: vec![ExecCommand::Shell(cmd.to_string())],
                async_exec: false,
                output: true,
                session: false,
                success: None,
                error: None,
                verbose: true,
            })),
            filter: None,
            event: PostEvent::After,
            archive: None,
        });
    }
    if cli.zip {
        ops.push(PostOpSpec {
            op: PostOp::Zip(ZipConfig {
                extension: "zip".into(),
                compression: ZipCompression::Store,
                files: Vec::new(),
                keep_files: false,
                safe_mode: false,
            }),
            filter: None,
            event: PostEvent::File,
            archive: None,
        });
    }
    if cli.cbz {
        ops.push(PostOpSpec {
            op: PostOp::Zip(ZipConfig {
                extension: "cbz".into(),
                compression: ZipCompression::Store,
                files: Vec::new(),
                keep_files: false,
                safe_mode: false,
            }),
            filter: None,
            event: PostEvent::File,
            archive: None,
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
        archive: None,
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
    let raw_val = |key: &str| entry.get(key).or_else(|| shared.get(key));
    let get = |key: &str| raw_val(key).and_then(Value::as_str).map(str::to_string);
    let get_bool = |key: &str, default: bool| {
        raw_val(key).and_then(Value::as_bool).unwrap_or(default)
    };
    let mut default_event = PostEvent::File;

    let op = match name {
        "rename" => {
            let skip = get_bool("skip", true);
            if let Some(from) = get("from") {
                default_event = PostEvent::Prepare;
                PostOp::RenameFrom {
                    from_filename: from,
                    to_filename: get("to").or_else(|| get("filename")),
                    skip,
                }
            } else {
                PostOp::Rename {
                    filename: get("to")
                        .or_else(|| get("filename"))
                        .unwrap_or_else(|| "{filename}.{extension}".into()),
                    skip,
                }
            }
        }
        "exec" => PostOp::Exec(Box::new(parse_exec_config(entry, shared)?)),
        "metadata" => {
            let cfg = parse_metadata_config(entry, shared);
            let mode = match get("mode").as_deref() {
                Some("tags") => MetadataMode::Tags,
                Some("infojson" | "info-json") => {
                    default_event = PostEvent::Post;
                    MetadataMode::InfoJson
                }
                Some("custom") => MetadataMode::Custom,
                Some("print") => MetadataMode::Print,
                Some("jsonl") => MetadataMode::Jsonl,
                Some("modify") => MetadataMode::Modify,
                Some("delete") => MetadataMode::Delete,
                None if cfg.content_format.is_some() => MetadataMode::Custom,
                _ => MetadataMode::Json,
            };
            let def_name = match mode {
                MetadataMode::Tags => "{filename}.{extension}.txt",
                MetadataMode::InfoJson => "info.json",
                MetadataMode::Custom => "{filename}.{extension}.txt",
                MetadataMode::Print => "-",
                MetadataMode::Jsonl => "data.jsonl",
                MetadataMode::Json => "{filename}.{extension}.json",
                MetadataMode::Modify | MetadataMode::Delete => "",
            };
            let filename = if mode == MetadataMode::Print {
                get("filename").unwrap_or_else(|| "-".into())
            } else {
                get("filename").unwrap_or_else(|| def_name.into())
            };
            let mut final_cfg = cfg;
            if final_cfg.open_mode == "w" && mode == MetadataMode::Jsonl {
                final_cfg.open_mode = "a".into();
            }
            if raw_val("indent").is_none() && mode == MetadataMode::Jsonl {
                final_cfg.indent = None;
            }
            PostOp::Metadata {
                filename,
                mode,
                cfg: Box::new(final_cfg),
            }
        }
        "mtime" => PostOp::Mtime {
            field: get("mode")
                .or_else(|| get("key"))
                .or_else(|| get("field"))
                .unwrap_or_else(|| "date".into()),
            value: get("value"),
        },
        "zip" => {
            let comp = match get("compression").as_deref() {
                Some("zip" | "deflate" | "deflated") => ZipCompression::Deflate,
                Some("bzip2" | "lzma") => {
                    eprintln!("warning: zip compression bzip2/lzma unavailable; using deflate");
                    ZipCompression::Deflate
                }
                _ => ZipCompression::Store,
            };
            PostOp::Zip(ZipConfig {
                extension: get("extension").unwrap_or_else(|| "zip".into()),
                compression: comp,
                files: parse_string_list(raw_val("files")),
                keep_files: get_bool("keep-files", false),
                safe_mode: get("mode").as_deref() == Some("safe"),
            })
        }
        "ugoira" => PostOp::Ugoira(Box::new(parse_ugoira_config(entry, shared))),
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
            chunk_size: raw_val("chunk-size")
                .and_then(Value::as_u64)
                .map(|v| (v as usize).max(1024))
                .unwrap_or(32_768),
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
            let specs = match entry
                .get("mode")
                .or_else(|| entry.get("action"))
                .or_else(|| entry.get("commands"))
            {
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

    let archive = parse_op_archive_config(name, entry, shared);
    Some(PostOpSpec {
        op,
        filter,
        event: parse_event(entry.get("event").and_then(Value::as_str), default_event),
        archive,
    })
}

fn parse_op_archive_config(
    name: &str,
    entry: &Value,
    shared: &BTreeMap<String, Value>,
) -> Option<OpArchiveConfig> {
    let raw = |k: &str| entry.get(k).or_else(|| shared.get(k));
    let path = raw("archive")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(expand_user_path)?;
    let table = raw("archive-table")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let prefix = raw("archive-prefix")
        .and_then(Value::as_str)
        .map(str::to_string);
    let default_prefix = if name == "metadata" { "MD" } else { "" };
    let format = raw("archive-format")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let tag = if default_prefix.is_empty() {
                name.to_ascii_uppercase()
            } else {
                default_prefix.to_string()
            };
            format!("_{tag}_{{id}}")
        });
    let pragmas = parse_string_list(raw("archive-pragma"));
    Some(OpArchiveConfig {
        path: PathBuf::from(path),
        table,
        prefix,
        format,
        pragmas,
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
        if let Some(ref arch_cfg) = spec.archive {
            let key = postproc_archive_key(arch_cfg, fields, url);
            let archive = Archive::open_with_options(
                &arch_cfg.path,
                arch_cfg.table.as_deref(),
                &arch_cfg.pragmas,
            )?;
            if archive.contains_in(arch_cfg.table.as_deref(), &key)? {
                continue;
            }
            current = apply_one(&spec.op, &current, fields, url)?;
            archive.add_in(arch_cfg.table.as_deref(), &key)?;
        } else {
            current = apply_one(&spec.op, &current, fields, url)?;
        }
    }
    Ok(current)
}

fn postproc_archive_key(
    arch: &OpArchiveConfig,
    fields: &BTreeMap<String, String>,
    url: &str,
) -> String {
    let mut f = fields.clone();
    f.entry("url".into()).or_insert_with(|| url.to_string());
    if !f.contains_key("id") {
        f.insert("id".into(), url.to_string());
    }
    let prefix = match arch.prefix.as_deref() {
        Some(p) => p,
        None if arch.table.is_none() => fields.get("category").map(String::as_str).unwrap_or(""),
        None => "",
    };
    let rendered = template::render(&arch.format, &f);
    format!("{prefix}{rendered}")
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
        PostOp::Rename { filename, skip } => {
            let mut f = fields.clone();
            fill_path_fields(&mut f, dest);
            let name = template::render(filename, &f);
            let target = dest.with_file_name(&name);
            if target != dest && dest.exists() {
                if *skip && target.exists() {
                    return Ok(dest.to_path_buf());
                }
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
        PostOp::RenameFrom {
            from_filename,
            to_filename,
            skip,
        } => {
            let mut f = fields.clone();
            fill_path_fields(&mut f, dest);
            let old_name = template::render(from_filename, &f);
            let old_path = dest.with_file_name(&old_name);
            let target = match to_filename {
                Some(to_fmt) => dest.with_file_name(template::render(to_fmt, &f)),
                None => dest.to_path_buf(),
            };
            if old_path != target && old_path.exists() {
                if *skip && target.exists() {
                    return Ok(dest.to_path_buf());
                }
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::rename(&old_path, &target).with_context(|| {
                    format!(
                        "failed to rename {} to {}",
                        old_path.display(),
                        target.display()
                    )
                })?;
            }
            Ok(dest.to_path_buf())
        }
        PostOp::Exec(cfg) => {
            run_exec_op(cfg, dest, fields)?;
            Ok(dest.to_path_buf())
        }
        PostOp::Metadata {
            filename,
            mode,
            cfg,
        } => {
            run_metadata_op(filename, *mode, cfg, dest, fields, url)?;
            Ok(dest.to_path_buf())
        }
        PostOp::Mtime { field, value } => {
            let stamp = if let Some(val_tmpl) = value {
                let raw = template::render(val_tmpl, fields);
                raw.trim().parse::<i64>().ok().or_else(|| parse_iso_epoch(&raw))
            } else {
                let clean = field.trim_matches(|c| c == '{' || c == '}');
                clean.split('|').find_map(|key| {
                    let raw = fields.get(key.trim())?;
                    raw.trim().parse::<i64>().ok().or_else(|| parse_iso_epoch(raw))
                })
            };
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
        PostOp::Zip(cfg) => run_zip_op(cfg, dest, fields),
        PostOp::Ugoira(cfg) => run_ugoira_op(cfg, dest, fields),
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
        PostOp::Hash {
            hashes,
            filename,
            chunk_size,
        } => {
            let digests = compute_hashes(dest, hashes, *chunk_size)?;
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
            run_action_specs(specs, fields)?;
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

fn parse_string_list(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(s)) => s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_space_args(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(s)) => s.split_whitespace().map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

fn parse_exec_cmd(val: &Value) -> Option<ExecCommand> {
    match val {
        Value::String(s) => Some(ExecCommand::Shell(s.clone())),
        Value::Array(arr) => {
            let args: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            if args.is_empty() {
                None
            } else {
                Some(ExecCommand::Args(args))
            }
        }
        _ => None,
    }
}

fn parse_exec_config(entry: &Value, shared: &BTreeMap<String, Value>) -> Option<ExecConfig> {
    let raw = |k: &str| entry.get(k).or_else(|| shared.get(k));
    let mut commands = Vec::new();
    if let Some(arr) = raw("commands").and_then(Value::as_array) {
        for item in arr {
            if let Some(cmd) = parse_exec_cmd(item) {
                commands.push(cmd);
            }
        }
    }
    if commands.is_empty() {
        if let Some(cmd) = raw("command").and_then(parse_exec_cmd) {
            commands.push(cmd);
        }
    }
    if commands.is_empty() {
        return None;
    }
    Some(ExecConfig {
        commands,
        async_exec: raw("async").and_then(Value::as_bool).unwrap_or(false),
        output: raw("output").and_then(Value::as_bool).unwrap_or(true),
        session: raw("session").and_then(Value::as_bool).unwrap_or(false),
        success: raw("success").and_then(Value::as_str).map(str::to_string),
        error: raw("error").and_then(Value::as_str).map(str::to_string),
        verbose: raw("verbose").and_then(Value::as_bool).unwrap_or(true),
    })
}

fn parse_metadata_config(entry: &Value, shared: &BTreeMap<String, Value>) -> MetadataConfig {
    let raw = |k: &str| entry.get(k).or_else(|| shared.get(k));
    let content_format = match raw("content-format").or_else(|| raw("format")) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Array(arr)) => {
            let lines: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            Some(format!("{}\n", lines.join("\n")))
        }
        _ => None,
    };
    let include_list = parse_string_list(raw("include"));
    let exclude: BTreeSet<String> = parse_string_list(raw("exclude")).into_iter().collect();
    let indent = match raw("indent") {
        Some(Value::Null) => None,
        Some(Value::Number(n)) => Some(n.as_u64().unwrap_or(4) as usize),
        Some(Value::Bool(false)) => None,
        _ => Some(4),
    };
    let separators = match raw("separators") {
        Some(Value::Array(arr)) if arr.len() >= 2 => match (arr[0].as_str(), arr[1].as_str()) {
            (Some(a), Some(b)) => Some((a.to_string(), b.to_string())),
            _ => None,
        },
        Some(Value::String(s)) => s
            .split_once(':')
            .map(|(a, b)| (a.to_string(), b.to_string())),
        _ => None,
    };
    let encoding = raw("encoding")
        .and_then(Value::as_str)
        .unwrap_or("utf-8")
        .to_string();
    let ascii = raw("ascii").and_then(Value::as_bool).unwrap_or(false)
        || encoding.eq_ignore_ascii_case("ascii");
    let base_directory = match raw("base-directory") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Bool(true)) => Some(".".into()),
        _ => None,
    };
    let mut modify_fields = BTreeMap::new();
    let mut delete_fields = Vec::new();
    match raw("fields") {
        Some(Value::Object(map)) => {
            for (k, v) in map {
                delete_fields.push(k.clone());
                let tmpl = match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                };
                if let Some(t) = tmpl {
                    modify_fields.insert(k.clone(), t);
                }
            }
        }
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(s) = item.as_str() {
                    if !s.is_empty() {
                        delete_fields.push(s.to_string());
                    }
                }
            }
        }
        Some(Value::String(s)) if !s.is_empty() => {
            delete_fields.push(s.clone());
        }
        _ => {}
    }
    MetadataConfig {
        content_format,
        extension: raw("extension").and_then(Value::as_str).map(str::to_string),
        extension_format: raw("extension-format")
            .and_then(Value::as_str)
            .map(str::to_string),
        metadata_path: raw("metadata-path")
            .and_then(Value::as_str)
            .map(str::to_string),
        include: if include_list.is_empty() {
            None
        } else {
            Some(include_list)
        },
        exclude,
        private: raw("private").and_then(Value::as_bool).unwrap_or(false),
        sort: raw("sort").and_then(Value::as_bool).unwrap_or(false),
        indent,
        separators,
        ascii,
        newline: raw("newline").and_then(Value::as_str).map(str::to_string),
        encoding,
        open_mode: raw("open")
            .and_then(Value::as_str)
            .unwrap_or("w")
            .to_string(),
        base_directory,
        directory: raw("directory").and_then(Value::as_str).map(str::to_string),
        skip: raw("skip").and_then(Value::as_bool).unwrap_or(false),
        modify_fields,
        delete_fields,
    }
}

fn parse_ugoira_config(entry: &Value, shared: &BTreeMap<String, Value>) -> UgoiraConfig {
    let raw = |k: &str| entry.get(k).or_else(|| shared.get(k));
    let ffmpeg_location = raw("ffmpeg-location")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(expand_user_path)
        .unwrap_or_else(|| "ffmpeg".into());
    let mkvmerge_location = raw("mkvmerge-location")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(expand_user_path)
        .unwrap_or_else(|| "mkvmerge".into());
    let framerate = if let Some(rate) = raw("framerate").and_then(Value::as_str) {
        rate.to_string()
    } else if let Some(rate_num) = raw("framerate").and_then(Value::as_f64) {
        format!("{rate_num}")
    } else {
        "auto".into()
    };
    UgoiraConfig {
        extension: raw("extension")
            .and_then(Value::as_str)
            .unwrap_or("webm")
            .to_string(),
        ffmpeg_args: parse_space_args(raw("ffmpeg-args")),
        ffmpeg_demuxer: raw("ffmpeg-demuxer")
            .or_else(|| raw("mode"))
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_string(),
        ffmpeg_location,
        ffmpeg_output: match raw("ffmpeg-output") {
            Some(Value::Bool(false)) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => Some("error".into()),
        },
        ffmpeg_twopass: raw("ffmpeg-twopass")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        mkvmerge_args: parse_space_args(raw("mkvmerge-args")),
        mkvmerge_location,
        mkvmerge_metadata: raw("mkvmerge-metadata")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        mkvmerge_mtime: raw("mkvmerge-mtime")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        mkvmerge_output: raw("mkvmerge-output")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        framerate,
        keep_files: raw("keep-files").and_then(Value::as_bool).unwrap_or(false),
        libx264_prevent_odd: raw("libx264-prevent-odd")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        repeat_last_frame: raw("repeat-last-frame")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        skip: raw("skip").and_then(Value::as_bool).unwrap_or(true),
        archive_metadata: match raw("metadata") {
            Some(Value::Bool(false)) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => Some("animation.json".into()),
        },
    }
}

fn expand_user_path(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest).to_string_lossy().into_owned();
        }
    }
    raw.to_string()
}

pub fn execute_action_specs(
    specs: &[String],
    fields: &mut BTreeMap<String, String>,
    no_input: bool,
) -> Result<ActionControl> {
    let mut control = ActionControl::default();
    run_action_specs_with_control(specs, fields, &mut control, no_input)?;
    Ok(control)
}

fn run_action_specs(specs: &[String], fields: &mut BTreeMap<String, String>) -> Result<()> {
    let mut control = ActionControl::default();
    run_action_specs_with_control(specs, fields, &mut control, false)?;
    if control.terminate {
        anyhow::bail!("terminated by action");
    }
    Ok(())
}

fn apply_status_op(current: i32, expr: &str) -> Option<i32> {
    let trimmed = expr.trim();
    let (op, rest) = if let Some(r) = trimmed.strip_prefix("&=").or_else(|| trimmed.strip_prefix('&')) {
        ('&', r)
    } else if let Some(r) = trimmed.strip_prefix("|=").or_else(|| trimmed.strip_prefix('|')) {
        ('|', r)
    } else if let Some(r) = trimmed.strip_prefix("^=").or_else(|| trimmed.strip_prefix('^')) {
        ('^', r)
    } else if let Some(r) = trimmed.strip_prefix('=') {
        ('=', r)
    } else {
        ('=', trimmed)
    };
    let val = rest.trim().parse::<i32>().ok()?;
    Some(match op {
        '&' => current & val,
        '|' => current | val,
        '^' => current ^ val,
        _ => val,
    })
}

fn run_action_specs_with_control(
    specs: &[String],
    fields: &mut BTreeMap<String, String>,
    control: &mut ActionControl,
    no_input: bool,
) -> Result<()> {
    for action in specs {
        let trimmed = action.trim();
        let (kind, rest) = trimmed
            .split_once(' ')
            .map(|(a, b)| (a.trim(), b.trim()))
            .unwrap_or((trimmed, ""));
        match kind {
            "print" => println!("{}", template::render(rest, fields)),
            "set" => {
                if let Some((k, v)) = rest.split_once('=') {
                    let val = template::render(v.trim(), fields);
                    fields.insert(k.trim().to_string(), val);
                }
            }
            "keyword" => {
                let (k, raw_v) = rest.split_once(' ').unwrap_or((rest, ""));
                let key = k.trim();
                if !key.is_empty() {
                    let val_trimmed = raw_v.trim();
                    let val = serde_json::from_str::<Value>(val_trimmed)
                        .ok()
                        .map(|v| match v {
                            Value::Null => String::new(),
                            Value::Bool(b) => b.to_string(),
                            Value::Number(n) => n.to_string(),
                            Value::String(s) => s,
                            other => other.to_string(),
                        })
                        .unwrap_or_else(|| template::render(val_trimmed, fields));
                    fields.insert(key.to_string(), val);
                }
            }
            "wait" => {
                if rest.is_empty() {
                    if !no_input {
                        eprint!("Press Enter to continue");
                        let mut buf = String::new();
                        let _ = std::io::stdin().read_line(&mut buf);
                    }
                } else if let Ok(secs) = rest.parse::<f64>() {
                    if secs > 0.0 {
                        std::thread::sleep(std::time::Duration::from_secs_f64(secs));
                    }
                }
            }
            "exec" => {
                if !rest.is_empty() {
                    let rendered = template::render(rest, fields);
                    let status = Command::new("sh").arg("-c").arg(&rendered).status()?;
                    if !status.success() {
                        anyhow::bail!("action exec failed with {status}");
                    }
                }
            }
            "status" => {
                if let Some(next) = apply_status_op(control.status, rest) {
                    control.status = next;
                }
            }
            "level" => {
                let lvl = rest.trim_start_matches([' ', '~', '=']).trim();
                if !lvl.is_empty() {
                    control.log_level_override = Some(lvl.to_ascii_lowercase());
                }
            }
            "flag" => {
                let (flag_raw, val_raw) = rest
                    .split_once('=')
                    .or_else(|| rest.split_once(' '))
                    .unwrap_or((rest, "stop"));
                let is_skip = val_raw.trim().eq_ignore_ascii_case("skip")
                    || val_raw.trim().eq_ignore_ascii_case("false");
                match flag_raw.trim().to_ascii_lowercase().as_str() {
                    "file" => {
                        if is_skip {
                            control.skip_item = true;
                        } else {
                            control.stop_file = true;
                        }
                    }
                    "post" => {
                        if is_skip {
                            control.skip_item = true;
                        } else {
                            control.stop_post = true;
                        }
                    }
                    "child" => control.stop_child = true,
                    "download" => {
                        if is_skip {
                            control.skip_item = true;
                        } else {
                            control.stop_download = true;
                        }
                    }
                    _ => {}
                }
            }
            "terminate" => {
                control.terminate = true;
                if !rest.is_empty() {
                    eprintln!("{rest}");
                }
            }
            "restart" => {
                control.restart = true;
            }
            "raise" => {
                anyhow::bail!("{}", if rest.is_empty() { "raised by action" } else { rest });
            }
            "exit" => {
                let code = rest.trim().parse::<i32>().unwrap_or(0);
                if code == 0 && !rest.trim().is_empty() && rest.trim().parse::<i32>().is_err() {
                    eprintln!("{rest}");
                }
                control.exit_code = Some(code);
                control.terminate = true;
                return Ok(());
            }
            "error" | "abort" => {
                anyhow::bail!("{}", if rest.is_empty() { "aborted by action" } else { rest });
            }
            _ => {}
        }
    }
    Ok(())
}

fn run_exec_op(cfg: &ExecConfig, dest: &Path, fields: &mut BTreeMap<String, String>) -> Result<()> {
    let mut f = fields.clone();
    fill_path_fields(&mut f, dest);
    let quoted_path = shell_quote(&dest.to_string_lossy());
    let dir_str = dest
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".into());
    let fname_str = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    f.entry("_directory".into()).or_insert_with(|| dir_str.clone());
    f.entry("_filename".into()).or_insert_with(|| fname_str.clone());
    f.entry("_path".into())
        .or_insert_with(|| dest.to_string_lossy().into_owned());

    let mut failed_msg: Option<String> = None;
    for command in &cfg.commands {
        let (mut cmd, label) = match command {
            ExecCommand::Shell(raw_cmd) => {
                let rendered = raw_cmd
                    .replace("{}", &quoted_path)
                    .replace("{_path}", &quoted_path)
                    .replace("{_directory}", &shell_quote(&dir_str))
                    .replace("{_filename}", &shell_quote(&fname_str));
                let mut c = Command::new("sh");
                c.arg("-c").arg(&rendered);
                let short = if cfg.verbose {
                    rendered
                } else {
                    raw_cmd.split_whitespace().next().unwrap_or("sh").into()
                };
                (c, short)
            }
            ExecCommand::Args(raw_args) => {
                let args: Vec<String> = raw_args
                    .iter()
                    .map(|a| {
                        if a == "{}" {
                            dest.to_string_lossy().into_owned()
                        } else {
                            template::render(a, &f)
                        }
                    })
                    .collect();
                let prog = expand_user_path(&args[0]);
                let mut c = Command::new(&prog);
                c.args(&args[1..]);
                let short = if cfg.verbose { args.join(" ") } else { prog };
                (c, short)
            }
        };
        if !cfg.output {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
        if cfg.session {
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0000_0200);
            }
        }
        if cfg.async_exec {
            cmd.spawn()
                .with_context(|| format!("failed to spawn postprocessor command: {label}"))?;
            continue;
        }
        let status = cmd
            .status()
            .with_context(|| format!("failed to run postprocessor command: {label}"))?;
        if !status.success() {
            failed_msg = Some(format!("postprocessor command failed ({status}): {label}"));
            break;
        }
    }

    if let Some(msg) = failed_msg {
        if let Some(ref err_act) = cfg.error {
            run_action_specs(std::slice::from_ref(err_act), fields)?;
            eprintln!("warning: {msg}");
            return Ok(());
        }
        anyhow::bail!("{msg}");
    }
    if !cfg.async_exec {
        if let Some(ref ok_act) = cfg.success {
            run_action_specs(std::slice::from_ref(ok_act), fields)?;
        }
    }
    Ok(())
}

fn run_metadata_op(
    filename: &str,
    mode: MetadataMode,
    cfg: &MetadataConfig,
    dest: &Path,
    fields: &mut BTreeMap<String, String>,
    url: &str,
) -> Result<()> {
    if mode == MetadataMode::Modify {
        let mut f = fields.clone();
        fill_path_fields(&mut f, dest);
        f.entry("url".into()).or_insert_with(|| url.to_string());
        for (key, tmpl) in &cfg.modify_fields {
            let rendered = template::render(tmpl, &f);
            fields.insert(key.clone(), rendered.clone());
            f.insert(key.clone(), rendered);
        }
        return Ok(());
    }
    if mode == MetadataMode::Delete {
        for key in &cfg.delete_fields {
            fields.remove(key);
        }
        return Ok(());
    }

    let mut f = fields.clone();
    fill_path_fields(&mut f, dest);
    f.entry("url".into()).or_insert_with(|| url.to_string());

    let mut base_dir = match cfg.base_directory.as_deref() {
        Some(b) => PathBuf::from(expand_user_path(b)),
        None => dest
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
    };
    if let Some(ref sub) = cfg.directory {
        let rendered_dir = template::render(sub, &f);
        if !rendered_dir.is_empty() {
            base_dir = base_dir.join(rendered_dir);
        }
    }

    let resolved_name = if filename == "-" {
        "-".to_string()
    } else if let Some(ref ext_fmt) = cfg.extension_format {
        let ext = template::render(ext_fmt, &f);
        let stem = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        format!("{stem}.{ext}")
    } else if let Some(ref ext) = cfg.extension {
        let mut rendered = template::render(filename, &f);
        if mode == MetadataMode::Json && filename == "{filename}.{extension}.json" {
            let orig_ext = f.get("extension").cloned().unwrap_or_default();
            let stem = f.get("filename").cloned().unwrap_or_default();
            rendered = if orig_ext.is_empty() {
                format!("{stem}.{ext}")
            } else {
                format!("{stem}.{orig_ext}.{ext}")
            };
        }
        rendered
    } else {
        template::render(filename, &f)
    };

    if resolved_name == "-" {
        let body = render_metadata_body(mode, cfg, &f)?;
        print!("{body}");
        return Ok(());
    }

    let target = base_dir.join(&resolved_name);
    if let Some(ref meta_key) = cfg.metadata_path {
        fields.insert(meta_key.clone(), target.display().to_string());
    }
    if cfg.skip && target.exists() {
        return Ok(());
    }
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let mut body = render_metadata_body(mode, cfg, &f)?;
    if let Some(ref nl) = cfg.newline {
        body = body.replace('\n', nl);
    }
    if cfg.encoding.eq_ignore_ascii_case("utf-8-sig") && !body.starts_with('\u{FEFF}') {
        body.insert(0, '\u{FEFF}');
    }

    let mut file = match cfg.open_mode.as_str() {
        "a" => OpenOptions::new().create(true).append(true).open(&target),
        "x" => OpenOptions::new().write(true).create_new(true).open(&target),
        _ => OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&target),
    }
    .with_context(|| format!("failed to open metadata {}", target.display()))?;
    file.write_all(body.as_bytes())
        .with_context(|| format!("failed to write metadata {}", target.display()))?;
    Ok(())
}

fn render_metadata_body(
    mode: MetadataMode,
    cfg: &MetadataConfig,
    fields: &BTreeMap<String, String>,
) -> Result<String> {
    match mode {
        MetadataMode::Tags => {
            let raw = fields
                .get("tags")
                .or_else(|| fields.get("tag_string"))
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
            Ok(out)
        }
        MetadataMode::Modify | MetadataMode::Delete => Ok(String::new()),
        MetadataMode::Custom | MetadataMode::Print => {
            let tmpl = cfg.content_format.as_deref().unwrap_or("");
            let mut out = template::render(tmpl, fields);
            if mode == MetadataMode::Print && !out.ends_with('\n') {
                out.push('\n');
            }
            Ok(out)
        }
        MetadataMode::Json | MetadataMode::InfoJson | MetadataMode::Jsonl => {
            let mut map = serde_json::Map::new();
            if let Some(ref inc) = cfg.include {
                for key in inc {
                    if let Some(val) = fields.get(key) {
                        map.insert(key.clone(), Value::String(val.clone()));
                    }
                }
            } else {
                let mut keys: Vec<(&String, &String)> = fields.iter().collect();
                if cfg.sort {
                    keys.sort_by(|a, b| a.0.cmp(b.0));
                }
                for (key, value) in keys {
                    if !cfg.private && key.starts_with('_') {
                        continue;
                    }
                    if cfg.exclude.contains(key) {
                        continue;
                    }
                    map.insert(key.clone(), Value::String(value.clone()));
                }
            }
            let val = Value::Object(map);
            let indent = if mode == MetadataMode::Jsonl {
                None
            } else {
                cfg.indent
            };
            let mut s = format_json_value(&val, indent, cfg.separators.as_ref(), cfg.ascii)?;
            s.push('\n');
            Ok(s)
        }
    }
}

fn format_json_value(
    val: &Value,
    indent: Option<usize>,
    separators: Option<&(String, String)>,
    ascii: bool,
) -> Result<String> {
    let raw = if let Some((item_sep, kv_sep)) = separators {
        serialize_custom_json(val, indent, 0, item_sep, kv_sep)
    } else if let Some(n) = indent.filter(|&n| n > 0) {
        if n == 4 {
            serde_json::to_string_pretty(val)?
        } else {
            let pad = vec![b' '; n];
            let fmt = serde_json::ser::PrettyFormatter::with_indent(&pad);
            let mut buf = Vec::new();
            let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
            serde::Serialize::serialize(val, &mut ser)?;
            String::from_utf8(buf)?
        }
    } else {
        serde_json::to_string(val)?
    };
    if ascii {
        Ok(escape_json_non_ascii(&raw))
    } else {
        Ok(raw)
    }
}

fn serialize_custom_json(
    val: &Value,
    indent: Option<usize>,
    depth: usize,
    item_sep: &str,
    kv_sep: &str,
) -> String {
    match val {
        Value::Object(map) => {
            if map.is_empty() {
                return "{}".into();
            }
            let step = indent.unwrap_or(0);
            let child_pad = " ".repeat((depth + 1) * step);
            let close_pad = " ".repeat(depth * step);
            let mut parts = Vec::with_capacity(map.len());
            for (k, v) in map {
                let key_s = serde_json::to_string(k).unwrap_or_default();
                let val_s = serialize_custom_json(v, indent, depth + 1, item_sep, kv_sep);
                if step > 0 {
                    parts.push(format!("{child_pad}{key_s}{kv_sep}{val_s}"));
                } else {
                    parts.push(format!("{key_s}{kv_sep}{val_s}"));
                }
            }
            if step > 0 {
                format!("{{\n{}\n{close_pad}}}", parts.join(&format!("{item_sep}\n")))
            } else {
                format!("{{{}}}", parts.join(item_sep))
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                return "[]".into();
            }
            let step = indent.unwrap_or(0);
            let parts: Vec<String> = arr
                .iter()
                .map(|v| serialize_custom_json(v, indent, depth + 1, item_sep, kv_sep))
                .collect();
            if step > 0 {
                let child_pad = " ".repeat((depth + 1) * step);
                let close_pad = " ".repeat(depth * step);
                let joined = parts
                    .into_iter()
                    .map(|p| format!("{child_pad}{p}"))
                    .collect::<Vec<_>>()
                    .join(&format!("{item_sep}\n"));
                format!("[\n{joined}\n{close_pad}]")
            } else {
                format!("[{}]", parts.join(item_sep))
            }
        }
        _ => serde_json::to_string(val).unwrap_or_else(|_| "null".into()),
    }
}

fn escape_json_non_ascii(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        let code = ch as u32;
        if code <= 0x7F {
            out.push(ch);
        } else if code <= 0xFFFF {
            out.push_str(&format!("\\u{code:04x}"));
        } else {
            let adj = code - 0x10000;
            let hi = 0xD800 + (adj >> 10);
            let lo = 0xDC00 + (adj & 0x3FF);
            out.push_str(&format!("\\u{hi:04x}\\u{lo:04x}"));
        }
    }
    out
}

fn run_zip_op(cfg: &ZipConfig, dest: &Path, fields: &BTreeMap<String, String>) -> Result<PathBuf> {
    let archive_path = dest.with_extension(&cfg.extension);
    let method = match cfg.compression {
        ZipCompression::Deflate => zip::CompressionMethod::Deflated,
        ZipCompression::Store => zip::CompressionMethod::Stored,
    };
    let mut sources = vec![dest.to_path_buf()];
    let base_dir = dest
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    for extra in &cfg.files {
        let rendered = expand_user_path(&template::render(extra, fields));
        let path = PathBuf::from(&rendered);
        let full = if path.is_absolute() {
            path
        } else {
            base_dir.join(path)
        };
        if full.exists() {
            sources.push(full);
        }
    }
    create_zip_multi(&sources, &archive_path, method, cfg.safe_mode)?;
    if !cfg.keep_files {
        for src in &sources {
            let _ = std::fs::remove_file(src);
        }
        return Ok(archive_path);
    }
    Ok(dest.to_path_buf())
}

fn run_ugoira_op(
    cfg: &UgoiraConfig,
    dest: &Path,
    fields: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    let spec = fields.get("ugoira_frames").cloned().unwrap_or_default();
    if spec.is_empty() {
        anyhow::bail!("ugoira postprocessor requires ugoira_frames metadata");
    }
    let mut frames = parse_frames_spec(&spec);
    if frames.is_empty() {
        anyhow::bail!("ugoira postprocessor found no frames in metadata");
    }
    if cfg.extension.eq_ignore_ascii_case("zip") || cfg.ffmpeg_demuxer == "archive" {
        let out_zip = if cfg.extension.eq_ignore_ascii_case("zip") {
            dest.to_path_buf()
        } else {
            dest.with_extension(&cfg.extension)
        };
        if out_zip != dest {
            std::fs::copy(dest, &out_zip)?;
            if !cfg.keep_files {
                let _ = std::fs::remove_file(dest);
            }
        }
        if let Some(ref meta_name) = cfg.archive_metadata {
            let framedata: Vec<Value> = frames
                .iter()
                .map(|(file, delay)| serde_json::json!({"file": file, "delay": delay}))
                .collect();
            let json_bytes = serde_json::to_vec(&framedata)?;
            let file = OpenOptions::new().read(true).write(true).open(&out_zip)?;
            let mut writer = zip::ZipWriter::new_append(file)?;
            let opts = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer.start_file(meta_name, opts)?;
            writer.write_all(&json_bytes)?;
            writer.finish()?;
        }
        return Ok(out_zip);
    }

    let (out_ext, preset_args) = resolve_ugoira_preset(&cfg.extension);
    let output = dest.with_extension(out_ext);
    if cfg.skip && output.exists() {
        if !cfg.keep_files && output != dest {
            let _ = std::fs::remove_file(dest);
        }
        return Ok(if cfg.keep_files {
            dest.to_path_buf()
        } else {
            output
        });
    }

    let tmpdir = dest.with_extension("ugoira-tmp");
    if tmpdir.exists() {
        let _ = std::fs::remove_dir_all(&tmpdir);
    }
    std::fs::create_dir_all(&tmpdir)?;
    let extract_res = (|| -> Result<()> {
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

        let demuxer = if cfg.ffmpeg_demuxer == "auto" {
            "concat"
        } else {
            cfg.ffmpeg_demuxer.as_str()
        };
        let list_path = tmpdir.join("concat.txt");
        let base_args = if demuxer == "image2" {
            prepare_image2_frames(Some(&tmpdir), &mut frames, cfg.repeat_last_frame)?;
            let frame_ext = frames
                .first()
                .and_then(|(f, _)| f.rsplit_once('.').map(|(_, e)| e))
                .unwrap_or("jpg");
            let pattern = format!(
                "{}/%06d.{frame_ext}",
                tmpdir.to_string_lossy().replace('%', "%%")
            );
            build_ugoira_image2_args(cfg, &pattern, out_ext, preset_args)
        } else {
            let use_duration = demuxer != "mkvmerge";
            std::fs::write(
                &list_path,
                build_concat_list_opts(&frames, use_duration, cfg.repeat_last_frame),
            )?;
            build_ugoira_ffmpeg_args(cfg, &frames, &list_path, out_ext, preset_args)
        };

        if cfg.ffmpeg_twopass {
            let passlog_s = tmpdir.join("ffmpeg2pass").to_string_lossy().into_owned();
            let mut pass1 = Command::new(&cfg.ffmpeg_location);
            pass1.args(&base_args);
            if !cfg.ffmpeg_args.iter().any(|a| a == "-f") {
                pass1.args(["-f", out_ext]);
            }
            pass1.args(["-passlogfile", passlog_s.as_str(), "-pass", "1", "-y"]);
            #[cfg(windows)]
            pass1.arg("NUL");
            #[cfg(not(windows))]
            pass1.arg("/dev/null");
            if cfg.ffmpeg_output.is_none() {
                pass1.stdout(Stdio::null()).stderr(Stdio::null());
            }
            let s1 = pass1
                .status()
                .context("failed to run ffmpeg pass 1 (is it installed?)")?;
            if !s1.success() {
                anyhow::bail!("ffmpeg pass 1 failed ({s1})");
            }
            let mut pass2 = Command::new(&cfg.ffmpeg_location);
            pass2.args(&base_args);
            if !cfg.ffmpeg_args.iter().any(|a| a == "-f") {
                pass2.args(["-f", out_ext]);
            }
            pass2.args(["-passlogfile", passlog_s.as_str(), "-pass", "2"]);
            pass2.arg(&output);
            if cfg.ffmpeg_output.is_none() {
                pass2.stdout(Stdio::null()).stderr(Stdio::null());
            }
            let s2 = pass2.status().context("failed to run ffmpeg pass 2")?;
            if !s2.success() {
                anyhow::bail!("ffmpeg pass 2 failed ({s2})");
            }
        } else {
            let final_out = if demuxer == "mkvmerge" {
                tmpdir.join(format!("temp.{out_ext}"))
            } else {
                output.clone()
            };
            let mut cmd = Command::new(&cfg.ffmpeg_location);
            cmd.args(&base_args).arg(&final_out);
            if cfg.ffmpeg_output.is_none() {
                cmd.stdout(Stdio::null()).stderr(Stdio::null());
            }
            let st = cmd
                .status()
                .context("failed to run ffmpeg (is it installed?)")?;
            if !st.success() {
                anyhow::bail!("ffmpeg ugoira conversion failed ({st})");
            }
            if demuxer == "mkvmerge" {
                let tc_path = tmpdir.join("timecodes.tc");
                std::fs::write(&tc_path, build_mkvmerge_timecodes(&frames))?;
                let mkv_args = build_mkvmerge_args(cfg, &tc_path, &final_out, &output, fields);
                let mut mcmd = Command::new(&cfg.mkvmerge_location);
                mcmd.args(&mkv_args);
                let mst = mcmd
                    .status()
                    .context("failed to run mkvmerge (is it installed?)")?;
                if !mst.success() {
                    anyhow::bail!("mkvmerge ugoira conversion failed ({mst})");
                }
            }
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&tmpdir);
    extract_res?;

    if !cfg.keep_files {
        let _ = std::fs::remove_file(dest);
        Ok(output)
    } else {
        Ok(dest.to_path_buf())
    }
}

fn resolve_ugoira_preset(ext: &str) -> (&str, &'static [&'static str]) {
    match ext {
        "vp8" => ("webm", &["-c:v", "libvpx", "-crf", "4", "-b:v", "5000k", "-pix_fmt", "yuv420p"]),
        "vp9" => ("webm", &["-c:v", "libvpx-vp9", "-crf", "12", "-b:v", "0", "-pix_fmt", "yuv420p"]),
        "vp9-lossless" => ("webm", &["-c:v", "libvpx-vp9", "-lossless", "1", "-pix_fmt", "yuv420p"]),
        "copy" => ("mkv", &["-c", "copy"]),
        other => (other, &["-pix_fmt", "yuv420p"]),
    }
}

fn build_ugoira_ffmpeg_args(
    cfg: &UgoiraConfig,
    frames: &[(String, u64)],
    list_path: &Path,
    out_ext: &str,
    preset_args: &[&str],
) -> Vec<String> {
    let mut args = vec!["-y".to_string()];
    let (rate_in, rate_out) = calculate_ugoira_framerate(frames, &cfg.framerate);
    if cfg.ffmpeg_demuxer == "mkvmerge" {
        args.extend(["-r".into(), "25".into()]);
    } else if let Some(rin) = rate_in {
        args.extend(["-r".into(), rin]);
    }
    args.extend([
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        list_path.to_string_lossy().into_owned(),
    ]);
    if cfg.ffmpeg_demuxer != "mkvmerge" {
        if let Some(rout) = rate_out {
            args.extend(["-r".into(), rout]);
        } else {
            args.extend(["-vsync".into(), "vfr".into()]);
        }
    }
    append_ugoira_common_ffmpeg_args(cfg, out_ext, preset_args, &mut args);
    args
}

fn build_ugoira_image2_args(
    cfg: &UgoiraConfig,
    pattern: &str,
    out_ext: &str,
    preset_args: &[&str],
) -> Vec<String> {
    let mut args = vec![
        "-y".to_string(),
        "-f".into(),
        "image2".into(),
        "-ts_from_file".into(),
        "2".into(),
        "-pattern_type".into(),
        "sequence".into(),
        "-i".into(),
        pattern.to_string(),
    ];
    append_ugoira_common_ffmpeg_args(cfg, out_ext, preset_args, &mut args);
    args
}

fn append_ugoira_common_ffmpeg_args(
    cfg: &UgoiraConfig,
    out_ext: &str,
    preset_args: &[&str],
    args: &mut Vec<String>,
) {
    if let Some(ref level) = cfg.ffmpeg_output {
        args.extend(["-hide_banner".into(), "-loglevel".into(), level.clone()]);
    }
    let is_copy = cfg.extension == "copy"
        || cfg
            .ffmpeg_args
            .windows(2)
            .any(|w| (w[0] == "-c" || w[0] == "-c:v" || w[0] == "-vcodec") && w[1] == "copy");
    if cfg.libx264_prevent_odd && !is_copy && (out_ext == "mp4" || out_ext == "mkv") {
        args.extend(["-vf".into(), "crop=iw-mod(iw\\,2):ih-mod(ih\\,2)".into()]);
    }
    if cfg.ffmpeg_args.is_empty() {
        args.extend(preset_args.iter().map(|s| (*s).to_string()));
    } else {
        args.extend(cfg.ffmpeg_args.iter().cloned());
    }
}

fn prepare_image2_frames(
    tmpdir: Option<&Path>,
    frames: &mut Vec<(String, u64)>,
    repeat_last_frame: bool,
) -> Result<()> {
    if repeat_last_frame && frames.len() > 1 {
        let first = frames[0].1;
        if !frames.iter().all(|(_, d)| *d == first) {
            let g = frames.iter().fold(first, |acc, (_, d)| gcd_u64(acc, *d));
            let last_idx = frames.len() - 1;
            if frames[last_idx].1 > g {
                frames[last_idx].1 -= g;
                let last_file = frames[last_idx].0.clone();
                let (stem, ext) = last_file.rsplit_once('.').unwrap_or((&last_file, "jpg"));
                let next_file = match stem.parse::<u64>() {
                    Ok(n) => format!("{:06}.{ext}", n + 1),
                    Err(_) => format!("{stem}_last.{ext}"),
                };
                if let Some(dir) = tmpdir {
                    std::fs::copy(dir.join(&last_file), dir.join(&next_file))?;
                }
                frames.push((next_file, g));
            }
        }
    }
    if let Some(dir) = tmpdir {
        let mut ts_ms = 0u64;
        for (file, delay_ms) in frames.iter() {
            let path = dir.join(file);
            if path.exists() {
                let ts = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ts_ms);
                let times = std::fs::FileTimes::new().set_modified(ts);
                OpenOptions::new()
                    .write(true)
                    .open(&path)?
                    .set_times(times)?;
            }
            ts_ms = ts_ms.saturating_add(*delay_ms);
        }
    }
    Ok(())
}

fn build_mkvmerge_args(
    cfg: &UgoiraConfig,
    tc_path: &Path,
    temp_video: &Path,
    output: &Path,
    fields: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut args = vec![
        "-o".into(),
        output.to_string_lossy().into_owned(),
        "--timecodes".into(),
        format!("0:{}", tc_path.display()),
    ];
    if cfg.mkvmerge_mtime {
        if let Some(dt) = fields.get("date_url").or_else(|| fields.get("date")) {
            args.extend(["--date".into(), dt.clone()]);
        }
    }
    if !cfg.mkvmerge_metadata {
        args.push("--disable-track-statistics-tags".into());
    }
    if !cfg.mkvmerge_output {
        args.push("--quiet".into());
    }
    if cfg.extension == "webm" {
        args.push("--webm".into());
    }
    args.extend(cfg.mkvmerge_args.iter().cloned());
    args.push("=".into());
    args.push(temp_video.to_string_lossy().into_owned());
    args
}

fn calculate_ugoira_framerate(
    frames: &[(String, u64)],
    framerate: &str,
) -> (Option<String>, Option<String>) {
    if frames.is_empty() {
        return (None, None);
    }
    if framerate == "uniform" {
        return (Some(format!("1000/{}", frames[0].1.max(1))), None);
    }
    if framerate != "auto" && !framerate.is_empty() {
        return (None, Some(framerate.to_string()));
    }
    let first = frames[0].1;
    if frames.iter().all(|(_, d)| *d == first) {
        return (Some(format!("1000/{}", first.max(1))), None);
    }
    let g = frames.iter().fold(first, |acc, (_, d)| gcd_u64(acc, *d));
    if g >= 10 {
        (None, Some(format!("1000/{g}")))
    } else {
        (None, None)
    }
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn build_mkvmerge_timecodes(frames: &[(String, u64)]) -> String {
    let mut out = String::from("# timecode format v2\n");
    let mut sum = 0u64;
    for (_, delay) in frames {
        out.push_str(&format!("{sum}\n"));
        sum = sum.saturating_add(*delay);
    }
    out.push_str(&format!("{sum}\n"));
    out
}

fn compute_hashes(
    path: &Path,
    specs: &[(String, String)],
    chunk_size: usize,
) -> Result<Vec<(String, String)>> {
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
    let mut buf = vec![0u8; chunk_size.max(1024)];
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

fn build_concat_list_opts(
    frames: &[(String, u64)],
    with_duration: bool,
    repeat_last: bool,
) -> String {
    let mut out = String::new();
    for (file, delay_ms) in frames {
        out.push_str(&format!("file '{file}'\n"));
        if with_duration {
            out.push_str(&format!("duration {:.3}\n", *delay_ms as f64 / 1000.0));
        }
    }
    if repeat_last {
        if let Some((last, _)) = frames.last() {
            out.push_str(&format!("file '{last}'\n"));
        }
    }
    out
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn create_zip_multi(
    sources: &[PathBuf],
    archive_path: &Path,
    method: zip::CompressionMethod,
    safe_mode: bool,
) -> Result<()> {
    if safe_mode {
        let file_name = archive_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("archive.zip");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_path = archive_path.with_file_name(format!(".{file_name}.{nanos}.tmp"));
        if archive_path.exists() {
            std::fs::copy(archive_path, &tmp_path).with_context(|| {
                format!(
                    "failed to copy {} to {}",
                    archive_path.display(),
                    tmp_path.display()
                )
            })?;
        }
        if let Err(err) = write_zip_entries(sources, &tmp_path, method) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(err) = std::fs::rename(&tmp_path, archive_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!(
                    "failed to replace zip archive {}",
                    archive_path.display()
                )
            });
        }
        return Ok(());
    }
    write_zip_entries(sources, archive_path, method)
}

fn write_zip_entries(
    sources: &[PathBuf],
    archive_path: &Path,
    method: zip::CompressionMethod,
) -> Result<()> {
    let existing_names: std::collections::HashSet<String> = if archive_path.exists() {
        let file = std::fs::File::open(archive_path)
            .with_context(|| format!("failed to open {}", archive_path.display()))?;
        let archive = zip::ZipArchive::new(file)?;
        archive.file_names().map(str::to_string).collect()
    } else {
        std::collections::HashSet::new()
    };

    let pending: Vec<(&PathBuf, &str)> = sources
        .iter()
        .filter_map(|source| {
            let name = source
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file");
            if existing_names.contains(name) {
                None
            } else {
                Some((source, name))
            }
        })
        .collect();
    if pending.is_empty() && archive_path.exists() {
        return Ok(());
    }

    let mut writer = if archive_path.exists() {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(archive_path)
            .with_context(|| format!("failed to open {}", archive_path.display()))?;
        zip::ZipWriter::new_append(file)?
    } else {
        let file = std::fs::File::create(archive_path)
            .with_context(|| format!("failed to create {}", archive_path.display()))?;
        zip::ZipWriter::new(file)
    };
    let options = zip::write::FileOptions::default().compression_method(method);
    for (source, name) in pending {
        writer.start_file(name, options)?;
        let mut data = std::fs::read(source)
            .with_context(|| format!("failed to read {}", source.display()))?;
        writer.write_all(&data)?;
        data.clear();
    }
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
                    chunk_size: 4096,
                },
                filter: None,
                event: PostEvent::File,
                archive: None,
            },
            PostOpSpec {
                op: PostOp::Metadata {
                    filename: "{filename}.{extension}.tags".into(),
                    mode: MetadataMode::Tags,
                    cfg: Box::default(),
                },
                filter: None,
                event: PostEvent::File,
                archive: None,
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
            archive: None,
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
        let frames = parse_frames_spec("000001.jpg:100,000002.jpg:250");
        let list = build_concat_list_opts(&frames, true, true);
        assert!(list.contains("file '000001.jpg'\nduration 0.100\n"));
        assert!(list.ends_with("file '000002.jpg'\n"));

        let list_no_repeat = build_concat_list_opts(&frames, true, false);
        assert!(list_no_repeat.ends_with("duration 0.250\n"));

        let cfg = UgoiraConfig {
            extension: "mp4".into(),
            ffmpeg_demuxer: "concat".into(),
            ffmpeg_twopass: true,
            libx264_prevent_odd: true,
            ..Default::default()
        };
        let args = build_ugoira_ffmpeg_args(&cfg, &frames, Path::new("/tmp/concat.txt"), "mp4", &[]);
        assert!(args.windows(2).any(|w| w == ["-vf", "crop=iw-mod(iw\\,2):ih-mod(ih\\,2)"]));
        assert!(args.windows(2).any(|w| w == ["-r", "1000/50"]));
    }

    #[test]
    fn metadata_and_zip_and_rename_advanced_options() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ald-adv-pp-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("pic.jpg");
        let extra = dir.join("sidecar.txt");
        std::fs::write(&img, b"imgdata").unwrap();
        std::fs::write(&extra, b"note").unwrap();

        let cfg = json!({
            "postprocessors": [
                {
                    "name": "metadata",
                    "include": ["title", "_priv"],
                    "private": true,
                    "indent": 2,
                    "ascii": true,
                    "metadata-path": "_meta_out",
                    "extension-format": "custom.json"
                },
                {
                    "name": "zip",
                    "compression": "zip",
                    "files": ["sidecar.txt"],
                    "keep-files": true
                },
                {
                    "name": "rename",
                    "to": "renamed.{extension}",
                    "skip": true
                }
            ]
        });
        let ops = build_ops_with_cli(&cfg, &CliPostOptions::default());
        let mut fields = BTreeMap::from([
            ("title".into(), "Café".into()),
            ("_priv".into(), "secret".into()),
            ("ignored".into(), "x".into()),
        ]);
        let final_path = apply_all(&ops, &img, &mut fields, "https://example.test/1").unwrap();
        let meta_file = dir.join("pic.jpg.custom.json");
        assert_eq!(fields.get("_meta_out").map(String::as_str), Some(meta_file.to_string_lossy().as_ref()));
        let meta_text = std::fs::read_to_string(&meta_file).unwrap();
        assert!(meta_text.contains("\\u00e9"));
        assert!(meta_text.contains("_priv"));
        assert!(!meta_text.contains("ignored"));

        let zfile = zip::ZipArchive::new(std::fs::File::open(dir.join("pic.zip")).unwrap()).unwrap();
        assert_eq!(zfile.len(), 2);
        assert!(extra.exists());
        assert!(!img.exists());
        assert_eq!(final_path, dir.join("renamed.jpg"));
        assert!(dir.join("renamed.jpg").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exec_commands_mtime_value_and_jsonl_metadata() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ald-adv-pp2-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let item = dir.join("file.txt");
        std::fs::write(&item, b"hello").unwrap();

        let cfg = json!({
            "postprocessors": [
                {
                    "name": "metadata",
                    "mode": "jsonl",
                    "filename": "log.jsonl",
                    "exclude": ["secret"]
                },
                {
                    "name": "mtime",
                    "value": "{ts_override}"
                },
                {
                    "name": "exec",
                    "commands": ["true", "sh -c 'exit 0'"],
                    "output": false,
                    "verbose": false,
                    "success": "set ran=yes"
                }
            ]
        });
        let ops = build_ops_with_cli(&cfg, &CliPostOptions::default());
        let mut fields = BTreeMap::from([
            ("id".into(), "99".into()),
            ("secret".into(), "hide".into()),
            ("ts_override".into(), "1700000000".into()),
        ]);
        apply_all(&ops, &item, &mut fields, "https://example.test/99").unwrap();
        assert_eq!(fields.get("ran").map(String::as_str), Some("yes"));
        let jsonl = std::fs::read_to_string(dir.join("log.jsonl")).unwrap();
        assert!(jsonl.contains("\"id\":\"99\""));
        assert!(!jsonl.contains("secret"));
        let modified = std::fs::metadata(&item)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(modified, 1_700_000_000);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metadata_modify_delete_safe_zip_image2_and_op_archive() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ald-pp-batch2-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let item1 = dir.join("one.jpg");
        let item2 = dir.join("two.jpg");
        std::fs::write(&item1, b"first").unwrap();
        std::fs::write(&item2, b"second").unwrap();
        let pp_archive = dir.join("pp.sqlite3");

        let cfg = json!({
            "postprocessors": [
                {
                    "name": "metadata",
                    "mode": "modify",
                    "fields": {"computed": "{category}-{id}"}
                },
                {
                    "name": "metadata",
                    "mode": "delete",
                    "fields": ["drop_me"]
                },
                {
                    "name": "metadata",
                    "filename": "{id}.json",
                    "archive": pp_archive.to_string_lossy(),
                    "archive-table": "meta_seen",
                    "archive-prefix": "M_",
                    "archive-format": "{id}",
                    "archive-pragma": ["synchronous=NORMAL"]
                },
                {
                    "name": "zip",
                    "mode": "safe",
                    "keep-files": true
                }
            ]
        });
        let ops = build_ops_with_cli(&cfg, &CliPostOptions::default());
        let mut fields = BTreeMap::from([
            ("category".into(), "demo".into()),
            ("id".into(), "42".into()),
            ("drop_me".into(), "secret".into()),
        ]);
        apply_all(&ops, &item1, &mut fields, "https://example.test/42").unwrap();
        assert_eq!(fields.get("computed").map(String::as_str), Some("demo-42"));
        assert!(!fields.contains_key("drop_me"));

        let meta_out = dir.join("42.json");
        assert!(meta_out.exists());
        std::fs::remove_file(&meta_out).unwrap();
        // Second call with same id should skip metadata write via per-op archive.
        apply_all(&ops, &item1, &mut fields, "https://example.test/42").unwrap();
        assert!(!meta_out.exists());

        // Safe zip wrote one.zip; verify archive is readable and non-empty.
        let zfile = zip::ZipArchive::new(std::fs::File::open(dir.join("one.zip")).unwrap()).unwrap();
        assert_eq!(zfile.len(), 1);

        // Append into safe zip cleanly on second file.
        create_zip_multi(std::slice::from_ref(&item2), &dir.join("one.zip"), zip::CompressionMethod::Deflated, true).unwrap();
        let zfile2 = zip::ZipArchive::new(std::fs::File::open(dir.join("one.zip")).unwrap()).unwrap();
        assert_eq!(zfile2.len(), 2);

        // Verify ugoira image2 demuxer frame prep, mtimes, and args.
        let frame_dir = dir.join("frames");
        std::fs::create_dir_all(&frame_dir).unwrap();
        std::fs::write(frame_dir.join("000001.jpg"), b"f1").unwrap();
        std::fs::write(frame_dir.join("000002.jpg"), b"f2").unwrap();
        let mut frames = vec![("000001.jpg".into(), 100), ("000002.jpg".into(), 250)];
        prepare_image2_frames(Some(&frame_dir), &mut frames, true).unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1].1, 200);
        assert_eq!(frames[2], ("000003.jpg".into(), 50));
        assert!(frame_dir.join("000003.jpg").exists());
        let t2 = std::fs::metadata(frame_dir.join("000003.jpg"))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        assert_eq!(t2, 300);

        let ucfg = UgoiraConfig {
            extension: "mp4".into(),
            ffmpeg_demuxer: "image2".into(),
            libx264_prevent_odd: true,
            ..Default::default()
        };
        let i2_args = build_ugoira_image2_args(&ucfg, "/tmp/x/%06d.jpg", "mp4", &[]);
        assert!(i2_args.windows(2).any(|w| w == ["-f", "image2"]));
        assert!(i2_args.windows(2).any(|w| w == ["-ts_from_file", "2"]));
        assert!(i2_args.windows(2).any(|w| w == ["-pattern_type", "sequence"]));

        let mut act_fields = BTreeMap::new();
        let ctrl = execute_action_specs(
            &[
                "keyword tag \"anime\"".into(),
                "status |= 4".into(),
                "level warning".into(),
                "flag file=skip".into(),
                "restart".into(),
            ],
            &mut act_fields,
            true,
        )
        .unwrap();
        assert_eq!(act_fields.get("tag").map(String::as_str), Some("anime"));
        assert_eq!(ctrl.status, 4);
        assert_eq!(ctrl.log_level_override.as_deref(), Some("warning"));
        assert!(ctrl.skip_item);
        assert!(ctrl.restart);

        let mut exit_fields = BTreeMap::new();
        let exit_ctrl = execute_action_specs(&["exit 7".into()], &mut exit_fields, true).unwrap();
        assert_eq!(exit_ctrl.exit_code, Some(7));
        assert!(exit_ctrl.terminate);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
