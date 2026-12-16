use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::template;

#[derive(Clone, Debug)]
pub enum PostOp {
    Rename { filename: String },
    Exec { command: String },
    Metadata { filename: String },
    Mtime { field: String },
    Zip { extension: String },
    Ugoira { extension: String },
    Classify { mapping: BTreeMap<String, String> },
    Directory { directory: String },
}

/// Build the postprocessor list from the config file plus CLI shortcuts.
pub fn build_ops(
    config_file: &Value,
    write_metadata: bool,
    zip: bool,
    cbz: bool,
) -> Vec<PostOp> {
    let mut ops = Vec::new();
    if let Some(list) = config_file.get("postprocessors").and_then(Value::as_array) {
        for entry in list {
            if let Some(op) = parse_op(entry) {
                ops.push(op);
            }
        }
    }
    if write_metadata {
        ops.push(PostOp::Metadata {
            filename: "{filename}.{extension}.json".into(),
        });
    }
    if zip {
        ops.push(PostOp::Zip { extension: "zip".into() });
    }
    if cbz {
        ops.push(PostOp::Zip { extension: "cbz".into() });
    }
    ops
}

fn parse_op(entry: &Value) -> Option<PostOp> {
    let name = entry.get("name").and_then(Value::as_str)?;
    let get = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_string);
    Some(match name {
        "rename" => PostOp::Rename {
            filename: get("filename").unwrap_or_else(|| "{filename}.{extension}".into()),
        },
        "exec" => PostOp::Exec {
            command: get("command")?,
        },
        "metadata" => PostOp::Metadata {
            filename: get("filename")
                .unwrap_or_else(|| "{filename}.{extension}.json".into()),
        },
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
        _ => return None,
    })
}

/// Apply postprocessors to a downloaded file, returning its final path.
pub fn apply_all(
    ops: &[PostOp],
    dest: &Path,
    fields: &BTreeMap<String, String>,
    url: &str,
) -> Result<PathBuf> {
    let mut current = dest.to_path_buf();
    for op in ops {
        current = apply_one(op, &current, fields, url)?;
    }
    Ok(current)
}

fn apply_one(
    op: &PostOp,
    dest: &Path,
    fields: &BTreeMap<String, String>,
    url: &str,
) -> Result<PathBuf> {
    match op {
        PostOp::Rename { filename } => {
            let mut f = fields.clone();
            fill_path_fields(&mut f, dest);
            let name = template::render(filename, &f);
            let target = dest.with_file_name(&name);
            if target != dest {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::rename(dest, &target)
                    .with_context(|| format!("failed to rename {} to {}", dest.display(), target.display()))?;
                return Ok(target);
            }
            Ok(dest.to_path_buf())
        }
        PostOp::Exec { command } => {
            let quoted = shell_quote(&dest.to_string_lossy());
            let cmd = command.replace("{}", &quoted);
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
        PostOp::Metadata { filename } => {
            let mut f = fields.clone();
            fill_path_fields(&mut f, dest);
            f.entry("url".into()).or_insert_with(|| url.to_string());
            let name = template::render(filename, &f);
            let target = dest.with_file_name(&name);
            let mut map = serde_json::Map::new();
            for (key, value) in &f {
                if key.starts_with('_') {
                    continue;
                }
                map.insert(key.clone(), Value::String(value.clone()));
            }
            let text = serde_json::to_string_pretty(&Value::Object(map))?;
            std::fs::write(&target, text)
                .with_context(|| format!("failed to write metadata {}", target.display()))?;
            Ok(dest.to_path_buf())
        }
        PostOp::Mtime { field } => {
            if let Some(stamp) = fields.get(field).and_then(|s| parse_iso_epoch(s)) {
                if stamp >= 0 {
                    let modified =
                        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(stamp as u64);
                    let times = std::fs::FileTimes::new().set_modified(modified);
                    let _ = std::fs::set_times(dest, times);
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
            let output = dest.with_extension(extension);
            let status = std::process::Command::new("ffmpeg")
                .args([
                    "-y",
                    "-f",
                    "concat",
                    "-safe",
                    "0",
                    "-i",
                    &list_path.to_string_lossy(),
                    "-vsync",
                    "vfr",
                    "-pix_fmt",
                    "yuv420p",
                    &output.to_string_lossy(),
                ])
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
            // Relative to the current directory's parent, like a path component.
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
    }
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

/// Parse a `file1:delay1,file2:delay2` ugoira frame specification
/// (delays in milliseconds, as reported by the Pixiv ugoira metadata API).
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

/// Build an ffmpeg concat-demuxer list from ugoira frames. The last frame
/// is repeated without a duration, as required by the demuxer.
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
    let options = zip::write::FileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    writer.start_file(name, options)?;
    let mut data = std::fs::read(source)
        .with_context(|| format!("failed to read {}", source.display()))?;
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
    // timezone offset: look for trailing Z or +HH:MM / -HH:MM after the time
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
    fn parses_ops_from_config() {
        let cfg = json!({
            "postprocessors": [
                {"name": "metadata"},
                {"name": "exec", "command": "echo {}"},
                {"name": "unknown-thing"}
            ]
        });
        let ops = build_ops(&cfg, false, true, false);
        assert_eq!(ops.len(), 3);
        assert!(matches!(ops[0], PostOp::Metadata { .. }));
        assert!(matches!(ops[1], PostOp::Exec { .. }));
        assert!(matches!(ops[2], PostOp::Zip { .. }));
    }

    #[test]
    fn parses_iso_timestamps() {
        // 2026-12-16T10:11:12+01:00 == 2026-12-16T09:11:12Z
        let zoned = parse_iso_epoch("2026-12-16T10:11:12+01:00");
        let utc = parse_iso_epoch("2026-12-16T09:11:12Z");
        assert_eq!(zoned, utc);
        assert_eq!(
            parse_iso_epoch("2026-12-16T10:11:12+01:00"),
            parse_iso_epoch("2026-12-16T10:11:12+01:00")
        );
        // epoch sanity: 1970-01-01T00:00:00Z
        assert_eq!(parse_iso_epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_epoch("1970-01-01"), Some(0));
        assert_eq!(parse_iso_epoch("not a date"), None);
        // one hour after UTC midnight
        assert_eq!(parse_iso_epoch("1970-01-01T01:00:00Z"), Some(3600));
        assert_eq!(parse_iso_epoch("1970-01-01T02:00:00+01:00"), Some(3600));
    }

    #[test]
    fn builds_ugoira_concat_list() {
        let frames = parse_frames_spec("000001.jpg:100,000002.jpg:250");
        assert_eq!(frames, vec![("000001.jpg".to_string(), 100), ("000002.jpg".to_string(), 250)]);
        let list = build_concat_list(&frames);
        assert!(list.contains("file '000001.jpg'\nduration 0.100\n"));
        assert!(list.contains("file '000002.jpg'\nduration 0.250\n"));
        assert!(list.ends_with("file '000002.jpg'\n"));
        assert!(parse_frames_spec("").is_empty());
        assert!(parse_frames_spec("garbage").is_empty());
    }
}
