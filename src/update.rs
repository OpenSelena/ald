use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::http::{gallery_dl_default_user_agent, Client};

const REPO_SLUG: &str = "OpenSelena/ald";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateMode {
    Check,
    Latest,
    Target(String),
}

pub fn parse_update_mode(check: bool, update: bool, to: Option<&str>) -> Option<UpdateMode> {
    if let Some(target) = to.map(str::trim).filter(|s| !s.is_empty()) {
        if target.eq_ignore_ascii_case("check") {
            return Some(UpdateMode::Check);
        }
        if target.eq_ignore_ascii_case("latest") || target.eq_ignore_ascii_case("stable") {
            return Some(UpdateMode::Latest);
        }
        let normalized = target.strip_prefix("stable@").unwrap_or(target);
        return Some(UpdateMode::Target(normalize_tag(normalized)));
    }
    if check {
        return Some(UpdateMode::Check);
    }
    if update {
        return Some(UpdateMode::Latest);
    }
    None
}

pub fn normalize_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('v') {
        trimmed.to_string()
    } else if trimmed
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
    {
        format!("v{trimmed}")
    } else {
        trimmed.to_string()
    }
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let stripped = raw.trim().trim_start_matches('v');
    let (core, has_suffix) = match stripped.split_once('-') {
        Some((c, _)) => (c, true),
        None => (stripped, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    Some((major, minor, patch, has_suffix))
}

pub fn is_newer_tag(current_ver: &str, remote_tag: &str) -> bool {
    match (parse_semver(current_ver), parse_semver(remote_tag)) {
        (Some((c0, c1, c2, c_dev)), Some((r0, r1, r2, r_dev))) => {
            ((r0, r1, r2), !r_dev) > ((c0, c1, c2), !c_dev)
        }
        _ => remote_tag.trim_start_matches('v') != current_ver.trim_start_matches('v'),
    }
}

pub fn release_target() -> Result<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("x86_64-unknown-linux-gnu", "tar.gz")),
        ("linux", "aarch64") => Ok(("aarch64-unknown-linux-gnu", "tar.gz")),
        ("macos", "x86_64") => Ok(("x86_64-apple-darwin", "tar.gz")),
        ("macos", "aarch64") => Ok(("aarch64-apple-darwin", "tar.gz")),
        ("windows", "x86_64") => Ok(("x86_64-pc-windows-msvc", "zip")),
        (os, arch) => Err(anyhow!("unsupported self-update platform: {os}/{arch}")),
    }
}

pub async fn run_update(client: &Client, mode: UpdateMode) -> Result<()> {
    let api_url = match &mode {
        UpdateMode::Check | UpdateMode::Latest => {
            format!("https://api.github.com/repos/{REPO_SLUG}/releases/latest")
        }
        UpdateMode::Target(tag) => {
            format!("https://api.github.com/repos/{REPO_SLUG}/releases/tags/{tag}")
        }
    };
    let ua = format!(
        "ald/{} ({})",
        env!("CARGO_PKG_VERSION"),
        gallery_dl_default_user_agent()
    );
    let release = client
        .get_json(
            &api_url,
            &[
                ("Accept", "application/vnd.github+json"),
                ("User-Agent", &ua),
                ("X-GitHub-Api-Version", "2022-11-28"),
            ],
        )
        .await
        .context("failed to query GitHub release metadata")?;

    let remote_tag = release
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("release metadata missing tag_name"))?;
    let current = env!("CARGO_PKG_VERSION");

    match mode {
        UpdateMode::Check => {
            if is_newer_tag(current, remote_tag) {
                println!("A new release is available: {current} -> {remote_tag}");
            } else {
                println!("ald is up to date ({current})");
            }
            return Ok(());
        }
        UpdateMode::Latest if !is_newer_tag(current, remote_tag) => {
            println!("ald is up to date ({current})");
            return Ok(());
        }
        UpdateMode::Target(_)
            if remote_tag.trim_start_matches('v') == current.trim_start_matches('v') =>
        {
            println!("ald is already at version {remote_tag}");
            return Ok(());
        }
        _ => {}
    }

    let (target, ext) = release_target()?;
    let expected_name = format!("ald-{target}.{ext}");
    let download_url = release
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find_map(|asset| {
                let name = asset.get("name")?.as_str()?;
                if name == expected_name {
                    asset.get("browser_download_url")?.as_str().map(str::to_string)
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| anyhow!("release {remote_tag} has no asset '{expected_name}'"))?;

    println!("Updating ald from {current} to {remote_tag} ({expected_name})...");
    let bytes = client
        .get_bytes(&download_url, &[("User-Agent", &ua)])
        .await
        .with_context(|| format!("failed to download {download_url}"))?;

    let exe_path = std::env::current_exe().context("cannot determine current executable path")?;
    let stage_dir = std::env::temp_dir().join(format!(
        "ald-update-{}",
        std::process::id()
    ));
    if stage_dir.exists() {
        let _ = std::fs::remove_dir_all(&stage_dir);
    }
    std::fs::create_dir_all(&stage_dir)?;

    let extracted_bin = if ext == "zip" {
        extract_from_zip(&bytes, &stage_dir)?
    } else {
        extract_from_targz(&bytes, &stage_dir)?
    };

    install_binary(&extracted_bin, &exe_path)?;
    let _ = std::fs::remove_dir_all(&stage_dir);
    println!("Updated {} to {remote_tag}", exe_path.display());
    Ok(())
}

fn extract_from_zip(bytes: &[u8], out_dir: &Path) -> Result<PathBuf> {
    let reader = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(reader).context("invalid update zip archive")?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = Path::new(entry.name())
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if name == "ald" || name == "ald.exe" {
            let dest = out_dir.join(name);
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf)?;
            std::fs::write(&dest, buf)?;
            return Ok(dest);
        }
    }
    Err(anyhow!("update archive does not contain ald binary"))
}

fn extract_from_targz(bytes: &[u8], out_dir: &Path) -> Result<PathBuf> {
    let archive_path = out_dir.join("release.tar.gz");
    std::fs::write(&archive_path, bytes)?;
    let status = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(&archive_path)
        .arg("-C")
        .arg(out_dir)
        .status()
        .context("failed to execute tar for self-update")?;
    if !status.success() {
        return Err(anyhow!("tar extraction failed with status {status}"));
    }
    let bin = out_dir.join("ald");
    if bin.exists() {
        return Ok(bin);
    }
    Err(anyhow!("extracted archive missing 'ald' binary"))
}

fn install_binary(new_bin: &Path, target_exe: &Path) -> Result<()> {
    let backup = target_exe.with_extension("old");
    let staging = target_exe.with_extension("new");
    std::fs::copy(new_bin, &staging)
        .with_context(|| format!("failed to stage binary at {}", staging.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(target_exe) {
            let _ = std::fs::set_permissions(&staging, meta.permissions());
        } else {
            let _ = std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755));
        }
    }
    let _ = std::fs::remove_file(&backup);
    std::fs::rename(target_exe, &backup)
        .with_context(|| format!("failed to move existing binary {}", target_exe.display()))?;
    if let Err(err) = std::fs::rename(&staging, target_exe) {
        let _ = std::fs::rename(&backup, target_exe);
        return Err(err).context("failed to replace binary");
    }
    #[cfg(not(windows))]
    {
        let _ = std::fs::remove_file(&backup);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_update_modes_and_compares_semver() {
        assert_eq!(parse_update_mode(true, false, None), Some(UpdateMode::Check));
        assert_eq!(parse_update_mode(false, true, None), Some(UpdateMode::Latest));
        assert_eq!(
            parse_update_mode(false, false, Some("0.2.0")),
            Some(UpdateMode::Target("v0.2.0".into()))
        );
        assert_eq!(
            parse_update_mode(false, false, Some("stable@v1.0.0")),
            Some(UpdateMode::Target("v1.0.0".into()))
        );
        assert!(is_newer_tag("0.1.0", "v0.1.1"));
        assert!(is_newer_tag("0.1.0-dev", "v0.1.0"));
        assert!(!is_newer_tag("0.1.0", "v0.1.0"));
        assert!(!is_newer_tag("0.2.0", "v0.1.9"));
    }
}
