//! Automatic browser cookie extraction (Chromium-family and Gecko-family).
//!
//! Chromium-based browsers (Chrome, Chromium, Brave, Edge, Vivaldi, Opera)
//! store cookies in a SQLite database with values encrypted using
//! AES-128-GCM (`v10` prefix on Linux). The key is derived with
//! PBKDF2-HMAC-SHA1 (salt `saltysalt`, 1 iteration) from the "Safe Storage"
//! password kept in the OS keyring (via `secret-tool` when available),
//! falling back to Chrome's default password `peanuts`.
//!
//! Gecko-based browsers (Firefox, Zen, LibreWolf, Waterfox) store plain
//! cookies in `cookies.sqlite`; the database is copied (including the WAL
//! file) to a temporary location first so a running browser's lock does not
//! block reads.

use anyhow::{Context, Result};
use reqwest::cookie::Jar;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

#[derive(Debug, Clone)]
pub struct LoadedCookie {
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub name: String,
    pub value: String,
}

pub fn add_to_jar(jar: &Jar, cookie: &LoadedCookie) {
    let domain = cookie.domain.trim_start_matches('.');
    let scheme = if cookie.secure { "https" } else { "http" };
    let path = if cookie.path.is_empty() { "/" } else { &cookie.path };
    let Ok(url) = Url::parse(&format!("{scheme}://{domain}{path}")) else {
        return;
    };
    let mut header = format!("{}={}; Domain={domain}; Path={path}", cookie.name, cookie.value);
    if cookie.secure {
        header.push_str("; Secure");
    }
    jar.add_cookie_str(&header, &url);
}

struct Candidate {
    id: &'static str,
    engine: &'static str, // "chrome" | "firefox"
    dirs: Vec<PathBuf>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn j(parts: &[&str]) -> PathBuf {
    let mut p = PathBuf::new();
    for part in parts {
        p.push(part);
    }
    p
}

fn candidates() -> Vec<Candidate> {
    let h = home();
    let hs = h.to_string_lossy().into_owned();
    let hh = hs.as_str();
    vec![
        Candidate {
            id: "chrome",
            engine: "chrome",
            dirs: vec![
                j(&[hh, ".config", "google-chrome"]),
                j(&[hh, ".var", "app", "com.google.Chrome", "config", "google-chrome"]),
                j(&[hh, ".var", "app", "com.google.Chrome", ".config", "google-chrome"]),
            ],
        },
        Candidate {
            id: "chromium",
            engine: "chrome",
            dirs: vec![
                j(&[hh, ".config", "chromium"]),
                j(&[hh, ".var", "app", "org.chromium.Chromium", "config", "chromium"]),
            ],
        },
        Candidate {
            id: "brave",
            engine: "chrome",
            dirs: vec![
                j(&[hh, ".config", "BraveSoftware", "Brave-Browser"]),
                j(&[hh, ".var", "app", "com.brave.Browser", "config", "BraveSoftware", "Brave-Browser"]),
            ],
        },
        Candidate {
            id: "edge",
            engine: "chrome",
            dirs: vec![
                j(&[hh, ".config", "microsoft-edge"]),
                j(&[hh, ".var", "app", "com.microsoft.Edge", "config", "microsoft-edge"]),
            ],
        },
        Candidate {
            id: "vivaldi",
            engine: "chrome",
            dirs: vec![j(&[hh, ".config", "vivaldi"])],
        },
        Candidate {
            id: "opera",
            engine: "chrome",
            dirs: vec![j(&[hh, ".config", "opera"])],
        },
        Candidate {
            id: "firefox",
            engine: "firefox",
            dirs: vec![
                j(&[hh, ".config", "mozilla", "firefox"]),
                j(&[hh, ".mozilla", "firefox"]),
                j(&[hh, ".var", "app", "org.mozilla.firefox", ".mozilla", "firefox"]),
                j(&[hh, ".var", "app", "org.mozilla.firefox", "config", "mozilla", "firefox"]),
            ],
        },
        Candidate {
            id: "zen",
            engine: "firefox",
            dirs: vec![
                j(&[hh, ".zen"]),
                j(&[hh, ".var", "app", "app.zen_browser.zen", ".zen"]),
            ],
        },
        Candidate {
            id: "librewolf",
            engine: "firefox",
            dirs: vec![
                j(&[hh, ".librewolf"]),
                j(&[hh, ".var", "app", "io.gitlab.librewolf-community", ".librewolf"]),
            ],
        },
    ]
}

fn engine_for_token(token: &str) -> Option<(&'static str, &'static str)> {
    let lower = token.trim().to_ascii_lowercase();
    let l = lower.as_str();
    if l.contains("zen") {
        Some(("zen", "firefox"))
    } else if l.contains("librewolf") || l.contains("waterfox") {
        Some(("librewolf", "firefox"))
    } else if l.contains("firefox") || l.contains("mozilla") {
        Some(("firefox", "firefox"))
    } else if l.contains("brave") {
        Some(("brave", "chrome"))
    } else if l.contains("edge") {
        Some(("edge", "chrome"))
    } else if l.contains("chromium") {
        Some(("chromium", "chrome"))
    } else if l.contains("vivaldi") {
        Some(("vivaldi", "chrome"))
    } else if l.contains("opera") {
        Some(("opera", "chrome"))
    } else if l.contains("chrome") || l.contains("helium") {
        Some(("chrome", "chrome"))
    } else {
        None
    }
}

fn temp_copy(src: &Path, suffix: &str) -> Result<PathBuf> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dst = std::env::temp_dir().join(format!(
        "ald-cookies-{}-{}{suffix}",
        std::process::id(),
        millis
    ));
    std::fs::copy(src, &dst)
        .with_context(|| format!("failed to copy {} to {}", src.display(), dst.display()))?;
    // Copy the WAL sidecar as well so recent cookies are visible.
    let wal = PathBuf::from(format!("{}-wal", src.to_string_lossy()));
    if wal.exists() {
        let _ = std::fs::copy(&wal, format!("{}-wal", dst.to_string_lossy()));
    }
    Ok(dst)
}

fn cleanup_temp(db: &Path) {
    let _ = std::fs::remove_file(db);
    let _ = std::fs::remove_file(format!("{}-wal", db.to_string_lossy()));
    let _ = std::fs::remove_file(format!("{}-shm", db.to_string_lossy()));
}

// ---------- Gecko (Firefox family) ----------

fn find_gecko_profile(base: &Path) -> Option<PathBuf> {
    if base.join("cookies.sqlite").exists() {
        return Some(base.to_path_buf());
    }
    let ini = base.join("profiles.ini");
    if let Ok(text) = std::fs::read_to_string(&ini) {
        let mut is_relative = true;
        let mut pending: Option<PathBuf> = None;
        let mut candidates: Vec<(bool, PathBuf)> = Vec::new();
        let mut section_default = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                if section_default {
                    if let Some(p) = pending.take() {
                        candidates.push((true, p));
                    }
                }
                section_default = false;
                continue;
            }
            if let Some(val) = line.strip_prefix("IsRelative=") {
                is_relative = val.trim() == "1";
            } else if let Some(val) = line.strip_prefix("Path=") {
                let path = PathBuf::from(val.trim());
                pending = Some(if is_relative && !path.is_absolute() {
                    base.join(&path)
                } else {
                    path
                });
            } else if line.starts_with("Default=") {
                section_default = true;
            }
        }
        if section_default {
            if let Some(p) = pending.take() {
                candidates.push((true, p));
            }
        }
        if let Some(p) = pending {
            candidates.push((false, p));
        }
        candidates.sort_by_key(|(is_default, _)| !*is_default);
        for (_, path) in candidates {
            if path.join("cookies.sqlite").exists() {
                return Some(path);
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(base) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.join("cookies.sqlite").exists() {
                return Some(path);
            }
        }
    }
    None
}

fn load_gecko(base: &Path) -> Result<Vec<LoadedCookie>> {
    let profile = find_gecko_profile(base)
        .ok_or_else(|| anyhow::anyhow!("no firefox profile with cookies.sqlite under {}", base.display()))?;
    let db_src = profile.join("cookies.sqlite");
    let db = temp_copy(&db_src, ".sqlite")?;
    let result = (|| -> Result<Vec<LoadedCookie>> {
        let conn = Connection::open(&db).context("failed to open cookies database copy")?;
        let mut stmt = conn.prepare(
            "SELECT host, path, isSecure, name, value FROM moz_cookies",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(LoadedCookie {
                domain: row.get::<_, String>(0)?,
                path: row.get::<_, String>(1)?,
                secure: row.get::<_, i64>(2)? != 0,
                name: row.get::<_, String>(3)?,
                value: row.get::<_, String>(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    })();
    cleanup_temp(&db);
    result
}

// ---------- Chromium family ----------

fn find_chromium_profile(user_data: &Path) -> Option<PathBuf> {
    if user_data.join("Cookies").exists() {
        return Some(user_data.to_path_buf());
    }
    let mut names: Vec<String> = vec!["Default".to_string()];
    for i in 1..=20 {
        names.push(format!("Profile {i}"));
    }
    for name in names {
        let candidate = user_data.join(&name);
        if candidate.join("Cookies").exists() {
            return Some(candidate);
        }
    }
    if let Ok(entries) = std::fs::read_dir(user_data) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.join("Cookies").exists() {
                return Some(path);
            }
        }
    }
    None
}

fn secret_tool_passwords() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (attr, value) in [
        ("service", "Chrome Safe Storage"),
        ("service", "Chromium Safe Storage"),
        ("service", "Brave Safe Storage"),
        ("service", "Microsoft Edge Safe Storage"),
        ("service", "Vivaldi Safe Storage"),
        ("service", "Opera Safe Storage"),
    ] {
        if let Ok(output) = std::process::Command::new("secret-tool")
            .args(["lookup", attr, value])
            .output()
        {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !text.is_empty() && !out.contains(&text) {
                    out.push(text);
                }
            }
        }
    }
    out.push("peanuts".to_string());
    out
}

fn derive_key(password: &str) -> [u8; 16] {
    let mut key = [0u8; 16];
    let _ =
        pbkdf2::pbkdf2::<hmac::Hmac<sha1::Sha1>>(password.as_bytes(), b"saltysalt", 1, &mut key);
    key
}

fn decrypt_chromium_value(
    encrypted: &[u8],
    host_key: &str,
    keys: &[[u8; 16]],
) -> Option<String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::Aes128Gcm;
    if encrypted.len() < 15 || &encrypted[..3] != b"v10" {
        return None;
    }
    use aes_gcm::aead::generic_array::GenericArray;
    let ciphertext = &encrypted[15..];
    for key in keys {
        if let Ok(cipher) = Aes128Gcm::new_from_slice(key) {
            if let Ok(mut plain) =
                cipher.decrypt(GenericArray::from_slice(&encrypted[3..15]), ciphertext)
            {
                // Newer Chrome builds prefix the plaintext with
                // SHA-256(host_key); strip it when present.
                let mut hasher = Sha256::new();
                hasher.update(host_key.as_bytes());
                let host_hash = hasher.finalize();
                if plain.len() > 32 && plain[..32] == host_hash[..] {
                    plain.drain(..32);
                }
                return Some(String::from_utf8_lossy(&plain).into_owned());
            }
        }
    }
    None
}

fn load_chromium(user_data: &Path) -> Result<Vec<LoadedCookie>> {
    let profile = find_chromium_profile(user_data)
        .ok_or_else(|| anyhow::anyhow!("no chromium profile with Cookies under {}", user_data.display()))?;
    let db_src = profile.join("Cookies");
    let db = temp_copy(&db_src, ".sqlite")?;
    let result = (|| -> Result<Vec<LoadedCookie>> {
        let conn = Connection::open(&db).context("failed to open cookies database copy")?;
        let mut stmt = conn.prepare(
            "SELECT host_key, path, is_secure, name, value, encrypted_value FROM cookies",
        )?;
        let passwords = secret_tool_passwords();
        let keys: Vec<[u8; 16]> = passwords.iter().map(|p| derive_key(p)).collect();
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1).unwrap_or_else(|_| "/".into()),
                row.get::<_, i64>(2).unwrap_or(0),
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                row.get::<_, Vec<u8>>(5).unwrap_or_default(),
            ))
        })?;
        let mut out = Vec::new();
        let mut seen: HashSet<(String, String, String)> = HashSet::new();
        for row in rows {
            let (domain, path, secure, name, plain_value, encrypted) = row?;
            let value = if !encrypted.is_empty() {
                decrypt_chromium_value(&encrypted, &domain, &keys)
                    .context("failed to decrypt chromium cookie (wrong Safe Storage password?)")?
            } else {
                plain_value
            };
            if seen.insert((domain.clone(), path.clone(), name.clone())) {
                out.push(LoadedCookie {
                    domain,
                    path,
                    secure: secure != 0,
                    name,
                    value,
                });
            }
        }
        Ok(out)
    })();
    cleanup_temp(&db);
    result
}

// ---------- Entry point ----------

/// Load cookies from a browser profile.
///
/// `browser` accepts names like `chrome`, `chromium`, `brave`, `edge`,
/// `firefox`, `zen`, `auto`, and gallery-dl-style `chrome:<profile-dir>` /
/// `firefox:<profile-dir>` overrides.
pub fn load(browser: &str) -> Result<Vec<LoadedCookie>> {
    let token = browser.trim();
    if token.is_empty() || token.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    if let Some((engine_token, path)) = token.split_once(':') {
        // Avoid treating Windows-style paths oddly; on Linux a ':' separates
        // the browser name from an explicit profile directory.
        if let Some((_id, engine)) = engine_for_token(engine_token) {
            let base = PathBuf::from(path.trim());
            return if engine == "firefox" {
                load_gecko(&base)
            } else {
                load_chromium(&base)
            };
        }
    }
    if token.eq_ignore_ascii_case("auto") {
        let mut errors = Vec::new();
        for candidate in candidates() {
            for dir in &candidate.dirs {
                if !dir.exists() {
                    continue;
                }
                let result = if candidate.engine == "firefox" {
                    load_gecko(dir)
                } else {
                    load_chromium(dir)
                };
                match result {
                    Ok(cookies) if !cookies.is_empty() => return Ok(cookies),
                    Ok(_) => continue,
                    Err(err) => errors.push(format!("{}: {err:#}", candidate.id)),
                }
            }
        }
        anyhow::bail!(
            "no browser cookies found for auto-detection (tried: {})",
            if errors.is_empty() {
                "no known browser profiles exist".to_string()
            } else {
                errors.join("; ")
            }
        );
    }
    let Some((id, engine)) = engine_for_token(token) else {
        anyhow::bail!("unknown browser '{token}' (try chrome, chromium, brave, edge, firefox, zen, or auto)");
    };
    let candidate = candidates()
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| anyhow::anyhow!("unknown browser '{token}'"))?;
    let mut errors = Vec::new();
    for dir in &candidate.dirs {
        if !dir.exists() {
            continue;
        }
        let result = if engine == "firefox" {
            load_gecko(dir)
        } else {
            load_chromium(dir)
        };
        match result {
            Ok(cookies) => return Ok(cookies),
            Err(err) => errors.push(format!("{}: {err:#}", dir.display())),
        }
    }
    anyhow::bail!(
        "no cookies found for browser '{token}' (tried: {})",
        if errors.is_empty() {
            "no known profile directories exist".to_string()
        } else {
            errors.join("; ")
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::Aes128Gcm;

    #[test]
    fn maps_browser_tokens() {
        assert_eq!(engine_for_token("chrome"), Some(("chrome", "chrome")));
        assert_eq!(engine_for_token("google-chrome"), Some(("chrome", "chrome")));
        assert_eq!(engine_for_token("Chromium"), Some(("chromium", "chrome")));
        assert_eq!(engine_for_token("brave"), Some(("brave", "chrome")));
        assert_eq!(engine_for_token("microsoft-edge"), Some(("edge", "chrome")));
        assert_eq!(engine_for_token("firefox"), Some(("firefox", "firefox")));
        assert_eq!(engine_for_token("zen"), Some(("zen", "firefox")));
        assert_eq!(engine_for_token("librewolf"), Some(("librewolf", "firefox")));
        assert_eq!(engine_for_token("safari"), None);
    }

    #[test]
    fn derives_peanuts_key() {
        let key = derive_key("peanuts");
        assert_eq!(key.len(), 16);
        assert_ne!(key, [0u8; 16]);
        assert_eq!(key, derive_key("peanuts"));
        assert_ne!(key, derive_key("other-password"));
    }

    #[test]
    fn decrypts_v10_cookie_values() {
        let key = derive_key("peanuts");
        let cipher = Aes128Gcm::new_from_slice(&key).unwrap();
        let nonce_bytes: [u8; 12] = *b"123456789012";
        let ciphertext = cipher
            .encrypt(
                aes_gcm::aead::generic_array::GenericArray::from_slice(&nonce_bytes),
                b"session=abc123".as_slice(),
            )
            .unwrap();
        let mut stored = b"v10".to_vec();
        stored.extend_from_slice(&nonce_bytes);
        stored.extend_from_slice(&ciphertext);
        let value = decrypt_chromium_value(&stored, ".example.com", &[key]).unwrap();
        assert_eq!(value, "session=abc123");
        // Wrong key must fail.
        let wrong = derive_key("wrong");
        assert!(decrypt_chromium_value(&stored, ".example.com", &[wrong]).is_none());
        // Non-v10 data is rejected.
        assert!(decrypt_chromium_value(b"plain", ".example.com", &[key]).is_none());
    }

    #[test]
    fn strips_host_hash_prefix() {
        let host = ".example.com";
        let mut hasher = Sha256::new();
        hasher.update(host.as_bytes());
        let hash = hasher.finalize();
        let key = derive_key("peanuts");
        let cipher = Aes128Gcm::new_from_slice(&key).unwrap();
        let nonce_bytes: [u8; 12] = *b"nonce-nonce!";
        let mut plain = hash.to_vec();
        plain.extend_from_slice(b"tok123");
        let ciphertext = cipher
            .encrypt(
                aes_gcm::aead::generic_array::GenericArray::from_slice(&nonce_bytes),
                plain.as_slice(),
            )
            .unwrap();
        let mut stored = b"v10".to_vec();
        stored.extend_from_slice(&nonce_bytes);
        stored.extend_from_slice(&ciphertext);
        let value = decrypt_chromium_value(&stored, host, &[key]).unwrap();
        assert_eq!(value, "tok123");
    }

    #[test]
    fn finds_gecko_profile_from_ini() {
        let base = std::env::temp_dir().join(format!("ald-gecko-test-{}", std::process::id()));
        let profile = base.join("abcd.default-release");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("cookies.sqlite"), b"").unwrap();
        std::fs::write(
            base.join("profiles.ini"),
            "[Profile0]\nName=default-release\nIsRelative=1\nPath=abcd.default-release\nDefault=1\n",
        )
        .unwrap();
        let found = find_gecko_profile(&base).unwrap();
        assert_eq!(found, profile);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn finds_chromium_default_profile() {
        let base = std::env::temp_dir().join(format!("ald-chrome-test-{}", std::process::id()));
        let default_dir = base.join("Default");
        std::fs::create_dir_all(&default_dir).unwrap();
        std::fs::write(default_dir.join("Cookies"), b"").unwrap();
        let found = find_chromium_profile(&base).unwrap();
        assert_eq!(found, default_dir);
        let _ = std::fs::remove_dir_all(&base);
    }
}
