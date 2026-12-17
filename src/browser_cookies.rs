//! Universal automatic browser cookie extraction.
//!
//! The loaded cookies go into the shared HTTP cookie jar, so they apply to
//! *every* extractor/site, not just a specific platform.
//!
//! Supported engines:
//! - Chromium-family (Chrome, Chromium, Brave, Edge, Vivaldi, Opera, Helium,
//!   Arc): SQLite `Cookies` databases, `v10` AES-128-GCM values decrypted
//!   with a key derived via PBKDF2-HMAC-SHA1 from the OS-keyring
//!   "Safe Storage" password (`secret-tool` when available, else Chrome's
//!   `peanuts` fallback). All profiles under a user-data dir are merged.
//! - Gecko-family (Firefox, Zen, LibreWolf, Waterfox, Floorp, Mullvad
//!   Browser, Tor Browser): plain `cookies.sqlite`, read from a temporary
//!   copy (with WAL sidecar) so a running browser's lock does not block it.
//!   All profiles from `profiles.ini` are merged.
//! - Safari (macOS): `Cookies.binarycookies` parser.
//!
//! Install locations cover native installs, Flatpaks, and Snaps on Linux,
//! plus standard macOS and Windows profile locations.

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

/// Merge cookie groups, de-duplicating by (domain, path, name); first wins.
pub fn merge_cookies(groups: Vec<Vec<LoadedCookie>>) -> Vec<LoadedCookie> {
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut out = Vec::new();
    for group in groups {
        for cookie in group {
            if seen.insert((cookie.domain.clone(), cookie.path.clone(), cookie.name.clone())) {
                out.push(cookie);
            }
        }
    }
    out
}

struct Candidate {
    id: &'static str,
    engine: &'static str, // "chrome" | "firefox" | "safari"
    dirs: Vec<PathBuf>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn j(parts: &[&str]) -> PathBuf {
    let mut p = PathBuf::new();
    for part in parts {
        p.push(part);
    }
    p
}

#[cfg(target_os = "linux")]
fn candidates() -> Vec<Candidate> {
    let h = home();
    let hs = h.to_string_lossy().into_owned();
    let x = hs.as_str();
    vec![
        Candidate { id: "chrome", engine: "chrome", dirs: vec![
            j(&[x, ".config", "google-chrome"]),
            j(&[x, ".var", "app", "com.google.Chrome", "config", "google-chrome"]),
            j(&[x, ".var", "app", "com.google.Chrome", ".config", "google-chrome"]),
        ]},
        Candidate { id: "chromium", engine: "chrome", dirs: vec![
            j(&[x, ".config", "chromium"]),
            j(&[x, ".var", "app", "org.chromium.Chromium", "config", "chromium"]),
            j(&[x, "snap", "chromium", "common", "chromium"]),
        ]},
        Candidate { id: "brave", engine: "chrome", dirs: vec![
            j(&[x, ".config", "BraveSoftware", "Brave-Browser"]),
            j(&[x, ".var", "app", "com.brave.Browser", "config", "BraveSoftware", "Brave-Browser"]),
            j(&[x, "snap", "brave", "common", "BraveSoftware", "Brave-Browser"]),
        ]},
        Candidate { id: "edge", engine: "chrome", dirs: vec![
            j(&[x, ".config", "microsoft-edge"]),
            j(&[x, ".var", "app", "com.microsoft.Edge", "config", "microsoft-edge"]),
        ]},
        Candidate { id: "vivaldi", engine: "chrome", dirs: vec![
            j(&[x, ".config", "vivaldi"]),
            j(&[x, ".var", "app", "com.vivaldi.Vivaldi", "config", "vivaldi"]),
        ]},
        Candidate { id: "opera", engine: "chrome", dirs: vec![
            j(&[x, ".config", "opera"]),
        ]},
        Candidate { id: "helium", engine: "chrome", dirs: vec![
            j(&[x, ".config", "helium"]),
            j(&[x, ".var", "app", "net.imput.helium", "config", "helium"]),
        ]},
        Candidate { id: "arc", engine: "chrome", dirs: vec![
            j(&[x, ".config", "Arc", "User Data"]),
            j(&[x, ".config", "arc", "User Data"]),
        ]},
        Candidate { id: "firefox", engine: "firefox", dirs: vec![
            j(&[x, ".config", "mozilla", "firefox"]),
            j(&[x, ".mozilla", "firefox"]),
            j(&[x, ".var", "app", "org.mozilla.firefox", ".mozilla", "firefox"]),
            j(&[x, ".var", "app", "org.mozilla.firefox", "config", "mozilla", "firefox"]),
            j(&[x, "snap", "firefox", "common", ".mozilla", "firefox"]),
        ]},
        Candidate { id: "zen", engine: "firefox", dirs: vec![
            j(&[x, ".zen"]),
            j(&[x, ".var", "app", "app.zen_browser.zen", ".zen"]),
        ]},
        Candidate { id: "librewolf", engine: "firefox", dirs: vec![
            j(&[x, ".librewolf"]),
            j(&[x, ".var", "app", "io.gitlab.librewolf-community", ".librewolf"]),
        ]},
        Candidate { id: "waterfox", engine: "firefox", dirs: vec![
            j(&[x, ".waterfox"]),
            j(&[x, ".config", "waterfox"]),
        ]},
        Candidate { id: "floorp", engine: "firefox", dirs: vec![
            j(&[x, ".floorp"]),
            j(&[x, ".var", "app", "one.ablaze.floorp", ".floorp"]),
        ]},
        Candidate { id: "mullvad", engine: "firefox", dirs: vec![
            j(&[x, ".mullvad-browser"]),
            j(&[x, ".var", "app", "net.mullvad.MullvadBrowser", ".mullvad-browser"]),
        ]},
        Candidate { id: "tor", engine: "firefox", dirs: vec![
            j(&[x, ".tor-browser", "Browser", "TorBrowser", "Data", "Browser"]),
            j(&[x, "snap", "tor-browser", "common", "Browser", "TorBrowser", "Data", "Browser"]),
        ]},
        Candidate { id: "safari", engine: "safari", dirs: vec![] },
    ]
}

#[cfg(target_os = "macos")]
fn candidates() -> Vec<Candidate> {
    let h = home();
    let hs = h.to_string_lossy().into_owned();
    let x = hs.as_str();
    let app_support = |parts: &[&str]| -> PathBuf {
        let mut p = j(&[x, "Library", "Application Support"]);
        for part in parts {
            p.push(part);
        }
        p
    };
    vec![
        Candidate { id: "chrome", engine: "chrome", dirs: vec![app_support(&["Google", "Chrome"])] },
        Candidate { id: "chromium", engine: "chrome", dirs: vec![app_support(&["Chromium"])] },
        Candidate { id: "brave", engine: "chrome", dirs: vec![app_support(&["BraveSoftware", "Brave-Browser"])] },
        Candidate { id: "edge", engine: "chrome", dirs: vec![app_support(&["Microsoft Edge"])] },
        Candidate { id: "arc", engine: "chrome", dirs: vec![app_support(&["Arc", "User Data"])] },
        Candidate { id: "vivaldi", engine: "chrome", dirs: vec![app_support(&["Vivaldi"])] },
        Candidate { id: "opera", engine: "chrome", dirs: vec![app_support(&["com.operasoftware.Opera"])] },
        Candidate { id: "helium", engine: "chrome", dirs: vec![app_support(&["Helium"])] },
        Candidate { id: "safari", engine: "safari", dirs: vec![j(&[x, "Library", "Cookies"])] },
        Candidate { id: "firefox", engine: "firefox", dirs: vec![app_support(&["Firefox", "Profiles"])] },
        Candidate { id: "zen", engine: "firefox", dirs: vec![app_support(&["zen", "Profiles"]), j(&[x, ".zen"])] },
        Candidate { id: "librewolf", engine: "firefox", dirs: vec![j(&[x, ".librewolf"]), app_support(&["librewolf"])] },
        Candidate { id: "waterfox", engine: "firefox", dirs: vec![app_support(&["Waterfox", "Profiles"])] },
        Candidate { id: "floorp", engine: "firefox", dirs: vec![app_support(&["Floorp", "Profiles"])] },
        Candidate { id: "tor", engine: "firefox", dirs: vec![] },
    ]
}

#[cfg(target_os = "windows")]
fn candidates() -> Vec<Candidate> {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("AppData").join("Local"));
    let roaming = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("AppData").join("Roaming"));
    vec![
        Candidate { id: "chrome", engine: "chrome", dirs: vec![local.join("Google").join("Chrome").join("User Data")] },
        Candidate { id: "chromium", engine: "chrome", dirs: vec![local.join("Chromium").join("User Data")] },
        Candidate { id: "brave", engine: "chrome", dirs: vec![local.join("BraveSoftware").join("Brave-Browser").join("User Data")] },
        Candidate { id: "edge", engine: "chrome", dirs: vec![local.join("Microsoft").join("Edge").join("User Data")] },
        Candidate { id: "opera", engine: "chrome", dirs: vec![roaming.join("Opera Software").join("Opera Stable")] },
        Candidate { id: "helium", engine: "chrome", dirs: vec![local.join("Helium").join("User Data")] },
        Candidate { id: "arc", engine: "chrome", dirs: vec![local.join("Arc").join("User Data")] },
        Candidate { id: "firefox", engine: "firefox", dirs: vec![roaming.join("Mozilla").join("Firefox").join("Profiles")] },
        Candidate { id: "zen", engine: "firefox", dirs: vec![roaming.join("zen").join("Profiles")] },
        Candidate { id: "librewolf", engine: "firefox", dirs: vec![roaming.join("LibreWolf").join("Profiles")] },
        Candidate { id: "safari", engine: "safari", dirs: vec![] },
    ]
}

fn engine_for_token(token: &str) -> Option<(&'static str, &'static str)> {
    let lower = token.trim().to_ascii_lowercase();
    let l = lower.as_str();
    if l.contains("zen") {
        Some(("zen", "firefox"))
    } else if l.contains("librewolf") {
        Some(("librewolf", "firefox"))
    } else if l.contains("waterfox") {
        Some(("waterfox", "firefox"))
    } else if l.contains("floorp") {
        Some(("floorp", "firefox"))
    } else if l.contains("mullvad") {
        Some(("mullvad", "firefox"))
    } else if l == "tor" || l.contains("tor-browser") || l.contains("torbrowser") {
        Some(("tor", "firefox"))
    } else if l.contains("firefox") || l.contains("mozilla") {
        Some(("firefox", "firefox"))
    } else if l.contains("safari") {
        Some(("safari", "safari"))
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
    } else if l.contains("helium") {
        Some(("helium", "chrome"))
    } else if l.contains("arc") {
        Some(("arc", "chrome"))
    } else if l.contains("chrome") {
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

fn gecko_profiles(base: &Path, selector: Option<&str>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let push = |p: PathBuf, out: &mut Vec<PathBuf>| {
        if p.join("cookies.sqlite").exists() && !out.contains(&p) {
            out.push(p);
        }
    };
    if base.join("cookies.sqlite").exists() {
        push(base.to_path_buf(), &mut out);
    }
    let ini = base.join("profiles.ini");
    if let Ok(text) = std::fs::read_to_string(&ini) {
        let mut is_relative = true;
        let mut name: Option<String> = None;
        let mut pending: Option<PathBuf> = None;
        let mut pending_name: Option<String> = None;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                if let Some(p) = pending.take() {
                    let matches = selector
                        .map(|sel| pending_name.as_deref() == Some(sel) || p.ends_with(sel))
                        .unwrap_or(true);
                    if matches {
                        push(p, &mut out);
                    }
                }
                pending_name = name.take();
                name = None;
                continue;
            }
            if let Some(val) = line.strip_prefix("Name=") {
                name = Some(val.trim().to_string());
            } else if let Some(val) = line.strip_prefix("IsRelative=") {
                is_relative = val.trim() == "1";
            } else if let Some(val) = line.strip_prefix("Path=") {
                let path = PathBuf::from(val.trim());
                pending = Some(if is_relative && !path.is_absolute() {
                    base.join(&path)
                } else {
                    path
                });
                pending_name = name.clone();
            }
        }
        if let Some(p) = pending {
            let matches = selector
                .map(|sel| pending_name.as_deref() == Some(sel) || p.ends_with(sel))
                .unwrap_or(true);
            if matches {
                push(p, &mut out);
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(base) {
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        for dir in dirs {
            let matches = selector
                .map(|sel| dir.ends_with(sel))
                .unwrap_or(true);
            if matches {
                push(dir, &mut out);
            }
        }
    }
    out
}

#[allow(dead_code)]
fn find_gecko_profile(base: &Path) -> Option<PathBuf> {
    gecko_profiles(base, None).into_iter().next()
}

fn load_gecko_profile(profile: &Path) -> Result<Vec<LoadedCookie>> {
    let db_src = profile.join("cookies.sqlite");
    let db = temp_copy(&db_src, ".sqlite")?;
    let result = (|| -> Result<Vec<LoadedCookie>> {
        let conn = Connection::open(&db).context("failed to open cookies database copy")?;
        let mut stmt =
            conn.prepare("SELECT host, path, isSecure, name, value FROM moz_cookies")?;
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

fn load_gecko(base: &Path, selector: Option<&str>) -> Result<Vec<LoadedCookie>> {
    let profiles = gecko_profiles(base, selector);
    if profiles.is_empty() {
        anyhow::bail!(
            "no firefox profile with cookies.sqlite under {}",
            base.display()
        );
    }
    let mut groups = Vec::new();
    for profile in &profiles {
        if let Ok(cookies) = load_gecko_profile(profile) {
            groups.push(cookies);
        }
    }
    Ok(merge_cookies(groups))
}

// ---------- Chromium family ----------

fn chromium_profiles(user_data: &Path, selector: Option<&str>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut wanted: Vec<String> = Vec::new();
    if let Some(sel) = selector {
        wanted.push(sel.to_string());
        // "Profile 2" / "profile2" / "2" style selectors
        let digits: String = sel.chars().filter(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            wanted.push(format!("Profile {digits}"));
            wanted.push(format!("Profile{digits}"));
        }
        if sel.eq_ignore_ascii_case("default") {
            wanted.push("Default".to_string());
        }
    } else {
        wanted.push("Default".to_string());
        for i in 1..=50 {
            wanted.push(format!("Profile {i}"));
        }
    }
    if user_data.join("Cookies").exists() {
        out.push(user_data.to_path_buf());
    }
    for name in &wanted {
        let candidate = user_data.join(name);
        if candidate.join("Cookies").exists() && !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    if selector.is_none() {
        if let Ok(entries) = std::fs::read_dir(user_data) {
            let mut dirs: Vec<PathBuf> =
                entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for dir in dirs {
                if dir.join("Cookies").exists() && !out.contains(&dir) {
                    out.push(dir);
                }
            }
        }
    }
    out
}

#[allow(dead_code)]
fn find_chromium_profile(user_data: &Path) -> Option<PathBuf> {
    chromium_profiles(user_data, None).into_iter().next()
}

fn keychain_passwords() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    #[cfg(target_os = "linux")]
    {
        for (attr, value) in [
            ("service", "Chrome Safe Storage"),
            ("service", "Chromium Safe Storage"),
            ("service", "Brave Safe Storage"),
            ("service", "Microsoft Edge Safe Storage"),
            ("service", "Vivaldi Safe Storage"),
            ("service", "Opera Safe Storage"),
            ("service", "Helium Safe Storage"),
            ("service", "Arc Safe Storage"),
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
    }
    #[cfg(target_os = "macos")]
    {
        for service in [
            "Chrome Safe Storage",
            "Chromium Safe Storage",
            "Brave Safe Storage",
            "Microsoft Edge Safe Storage",
            "Vivaldi Safe Storage",
            "Opera Safe Storage",
            "Helium Safe Storage",
            "Arc Safe Storage",
        ] {
            if let Ok(output) = std::process::Command::new("security")
                .args(["find-generic-password", "-s", service, "-w"])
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
    }
    out.push("peanuts".to_string());
    out
}

#[cfg(windows)]
fn windows_chromium_key(user_data: &Path) -> Option<Vec<u8>> {
    use base64::Engine;
    let text = std::fs::read_to_string(user_data.join("Local State")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    let encoded = json.pointer("/os_crypt/encrypted_key")?.as_str()?;
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).ok()?;
    let payload = decoded.strip_prefix(b"DPAPI")?;
    dpapi_decrypt(payload)
}

#[cfg(not(windows))]
fn windows_chromium_key(_user_data: &Path) -> Option<Vec<u8>> {
    None
}

#[cfg(windows)]
fn dpapi_decrypt(data: &[u8]) -> Option<Vec<u8>> {
    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }
    #[link(name = "crypt32")]
    extern "system" {
        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *const std::ffi::c_void,
            p_prompt_struct: *const std::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }
    extern "system" {
        fn LocalFree(mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }
    let cb_data = u32::try_from(data.len()).ok()?;
    let input = DataBlob {
        cb_data,
        pb_data: data.as_ptr() as *mut u8,
    };
    let mut output = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut output,
        )
    };
    if ok == 0 || output.pb_data.is_null() {
        return None;
    }
    let result = unsafe {
        std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec()
    };
    unsafe {
        LocalFree(output.pb_data as *mut std::ffi::c_void);
    }
    Some(result)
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
    keys: &[Vec<u8>],
) -> Option<String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes128Gcm, Aes256Gcm};
    if encrypted.len() < 15 || &encrypted[..3] != b"v10" {
        return None;
    }
    use aes_gcm::aead::generic_array::GenericArray;
    let ciphertext = &encrypted[15..];
    let nonce = GenericArray::from_slice(&encrypted[3..15]);
    for key in keys {
        let plain_result = match key.len() {
            16 => Aes128Gcm::new_from_slice(key)
                .ok()
                .and_then(|cipher| cipher.decrypt(nonce, ciphertext).ok()),
            32 => Aes256Gcm::new_from_slice(key)
                .ok()
                .and_then(|cipher| cipher.decrypt(nonce, ciphertext).ok()),
            _ => None,
        };
        if let Some(mut plain) = plain_result {
            let mut hasher = Sha256::new();
            hasher.update(host_key.as_bytes());
            let host_hash = hasher.finalize();
            if plain.len() > 32 && plain[..32] == host_hash[..] {
                plain.drain(..32);
            }
            return Some(String::from_utf8_lossy(&plain).into_owned());
        }
    }
    None
}

fn load_chromium_profile(profile: &Path, keys: &[Vec<u8>]) -> Result<Vec<LoadedCookie>> {
    let db_src = profile.join("Cookies");
    let db = temp_copy(&db_src, ".sqlite")?;
    let result = (|| -> Result<Vec<LoadedCookie>> {
        let conn = Connection::open(&db).context("failed to open cookies database copy")?;
        let mut stmt = conn.prepare(
            "SELECT host_key, path, is_secure, name, value, encrypted_value FROM cookies",
        )?;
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
        for row in rows {
            let (domain, path, secure, name, plain_value, encrypted) = row?;
            let value = if !encrypted.is_empty() {
                decrypt_chromium_value(&encrypted, &domain, keys)
                    .context("failed to decrypt chromium cookie (wrong Safe Storage password?)")?
            } else {
                plain_value
            };
            out.push(LoadedCookie {
                domain,
                path,
                secure: secure != 0,
                name,
                value,
            });
        }
        Ok(out)
    })();
    cleanup_temp(&db);
    result
}

fn load_chromium(user_data: &Path, selector: Option<&str>) -> Result<Vec<LoadedCookie>> {
    let profiles = chromium_profiles(user_data, selector);
    if profiles.is_empty() {
        anyhow::bail!(
            "no chromium profile with Cookies under {}",
            user_data.display()
        );
    }
    let passwords = keychain_passwords();
    let mut keys: Vec<Vec<u8>> = passwords.iter().map(|p| derive_key(p).to_vec()).collect();
    if let Some(windows_key) = windows_chromium_key(user_data) {
        keys.insert(0, windows_key);
    }
    let mut groups = Vec::new();
    for profile in &profiles {
        groups.push(load_chromium_profile(profile, &keys)?);
    }
    Ok(merge_cookies(groups))
}

// ---------- Safari (macOS binarycookies) ----------

fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn c_string(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

fn parse_binarycookies(data: &[u8]) -> Result<Vec<LoadedCookie>> {
    if data.len() < 8 || &data[..4] != b"cook" {
        anyhow::bail!("not a binarycookies file");
    }
    let num_pages = be_u32(data, 4).unwrap_or(0) as usize;
    let mut out = Vec::new();
    for page_index in 0..num_pages {
        let Some(page_offset) = be_u32(data, 8 + page_index * 4).map(|v| v as usize) else {
            continue;
        };
        let Some(num_cookies) = be_u32(data, page_offset + 4).map(|v| v as usize) else {
            continue;
        };
        for cookie_index in 0..num_cookies {
            let Some(rel) = be_u32(data, page_offset + 8 + cookie_index * 4).map(|v| v as usize)
            else {
                continue;
            };
            let start = page_offset + rel;
            let Some(flags) = be_u32(data, start + 4) else {
                continue;
            };
            let (Some(url_off), Some(name_off), Some(path_off), Some(value_off)) = (
                be_u32(data, start + 8).map(|v| v as usize),
                be_u32(data, start + 12).map(|v| v as usize),
                be_u32(data, start + 16).map(|v| v as usize),
                be_u32(data, start + 20).map(|v| v as usize),
            ) else {
                continue;
            };
            let get = |off: usize| -> String {
                data.get(start + off..).map(c_string).unwrap_or_default()
            };
            out.push(LoadedCookie {
                domain: get(url_off),
                path: get(path_off),
                secure: flags & 0x1 != 0,
                name: get(name_off),
                value: get(value_off),
            });
        }
    }
    Ok(out)
}

fn load_safari(dir: &Path) -> Result<Vec<LoadedCookie>> {
    let file = dir.join("Cookies.binarycookies");
    let data = std::fs::read(&file)
        .with_context(|| format!("failed to read {}", file.display()))?;
    parse_binarycookies(&data)
}

fn load_candidate(candidate: &Candidate, selector: Option<&str>) -> Result<Vec<LoadedCookie>> {
    let mut groups = Vec::new();
    let mut errors = Vec::new();
    for dir in &candidate.dirs {
        if candidate.engine == "safari" {
            if !dir.join("Cookies.binarycookies").exists() {
                continue;
            }
            match load_safari(dir) {
                Ok(cookies) => groups.push(cookies),
                Err(err) => errors.push(format!("{}: {err:#}", dir.display())),
            }
            continue;
        }
        if !dir.exists() {
            continue;
        }
        let result = match candidate.engine {
            "firefox" => load_gecko(dir, selector),
            _ => load_chromium(dir, selector),
        };
        match result {
            Ok(cookies) => groups.push(cookies),
            Err(err) => errors.push(format!("{}: {err:#}", dir.display())),
        }
    }
    if groups.is_empty() {
        anyhow::bail!(
            "no cookies from {} (tried: {})",
            candidate.id,
            if errors.is_empty() {
                "no known profile directories exist".to_string()
            } else {
                errors.join("; ")
            }
        );
    }
    Ok(merge_cookies(groups))
}

// ---------- Entry point ----------

/// Load cookies from a browser.
///
/// Accepts browser names (`chrome`, `brave`, `firefox`, `zen`, `helium`,
/// `safari`, ...), `auto` (merge cookies from *every* detected browser),
/// and `browser:selector` where the selector is a profile directory path,
/// a profile folder name (`Default`, `Profile 2`), or a Gecko profile name.
pub fn load(browser: &str) -> Result<Vec<LoadedCookie>> {
    let token = browser.trim();
    if token.is_empty() || token.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    let all = candidates();

    // Split `browser:selector` (but not Windows drive paths like `C:\...`).
    let (name_token, selector) = match token.split_once(':') {
        Some((name, rest)) if engine_for_token(name).is_some() && rest.len() > 1 => {
            (name.to_string(), Some(rest.trim().to_string()))
        }
        _ => (token.to_string(), None),
    };

    // Explicit existing directory as selector (gallery-dl style profile path).
    if let Some(sel) = &selector {
        let path = PathBuf::from(sel);
        if path.exists() {
            let (_id, engine) = engine_for_token(&name_token)
                .ok_or_else(|| anyhow::anyhow!("unknown browser '{name_token}'"))?;
            return match engine {
                "firefox" => load_gecko(&path, None),
                "safari" => load_safari(&path),
                _ => load_chromium(&path, None),
            };
        }
    }

    if name_token.eq_ignore_ascii_case("auto") {
        let mut groups = Vec::new();
        let mut errors = Vec::new();
        for candidate in &all {
            match load_candidate(candidate, selector.as_deref()) {
                Ok(cookies) if !cookies.is_empty() => groups.push(cookies),
                Ok(_) => {}
                Err(err) => errors.push(format!("{}: {err}", candidate.id)),
            }
        }
        let merged = merge_cookies(groups);
        if merged.is_empty() {
            anyhow::bail!(
                "no browser cookies found by auto-detection (tried: {})",
                if errors.is_empty() {
                    "no known browser profiles exist".to_string()
                } else {
                    errors.join("; ")
                }
            );
        }
        return Ok(merged);
    }

    let Some((id, _engine)) = engine_for_token(&name_token) else {
        anyhow::bail!("unknown browser '{name_token}' (try chrome, chromium, brave, edge, firefox, zen, safari, helium, or auto)");
    };
    let candidate = all
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| anyhow::anyhow!("unknown browser '{name_token}'"))?;
    load_candidate(candidate, selector.as_deref())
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
        assert_eq!(engine_for_token("waterfox"), Some(("waterfox", "firefox")));
        assert_eq!(engine_for_token("floorp"), Some(("floorp", "firefox")));
        assert_eq!(engine_for_token("mullvad"), Some(("mullvad", "firefox")));
        assert_eq!(engine_for_token("safari"), Some(("safari", "safari")));
        assert_eq!(engine_for_token("helium"), Some(("helium", "chrome")));
        assert_eq!(engine_for_token("arc"), Some(("arc", "chrome")));
        assert_eq!(engine_for_token("vivaldi"), Some(("vivaldi", "chrome")));
        assert_eq!(engine_for_token("opera"), Some(("opera", "chrome")));
        assert_eq!(engine_for_token("tor-browser"), Some(("tor", "firefox")));
        assert_eq!(engine_for_token("netscape"), None);
    }

    #[test]
    fn merges_and_deduplicates() {
        let cookie = |value: &str| LoadedCookie {
            domain: ".example.com".into(),
            path: "/".into(),
            secure: true,
            name: "session".into(),
            value: value.into(),
        };
        let merged = merge_cookies(vec![
            vec![cookie("first")],
            vec![cookie("second"), LoadedCookie {
                domain: ".other.com".into(),
                path: "/".into(),
                secure: false,
                name: "x".into(),
                value: "y".into(),
            }],
        ]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].value, "first");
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
        let value = decrypt_chromium_value(&stored, ".example.com", &[key.to_vec()]).unwrap();
        assert_eq!(value, "session=abc123");
        let wrong = derive_key("wrong");
        assert!(decrypt_chromium_value(&stored, ".example.com", &[wrong.to_vec()]).is_none());
        assert!(decrypt_chromium_value(b"plain", ".example.com", &[key.to_vec()]).is_none());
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
        let value = decrypt_chromium_value(&stored, host, &[key.to_vec()]).unwrap();
        assert_eq!(value, "tok123");
    }

    #[test]
    fn finds_gecko_profiles_from_ini() {
        let base = std::env::temp_dir().join(format!("ald-gecko-test-{}", std::process::id()));
        let profile = base.join("abcd.default-release");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("cookies.sqlite"), b"").unwrap();
        std::fs::write(
            base.join("profiles.ini"),
            "[Profile0]\nName=default-release\nIsRelative=1\nPath=abcd.default-release\nDefault=1\n",
        )
        .unwrap();
        assert_eq!(find_gecko_profile(&base), Some(profile.clone()));
        assert_eq!(gecko_profiles(&base, Some("default-release")), vec![profile]);
        assert!(gecko_profiles(&base, Some("nope")).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn finds_chromium_profiles_and_selector() {
        let base = std::env::temp_dir().join(format!("ald-chrome-test-{}", std::process::id()));
        for name in ["Default", "Profile 2"] {
            let dir = base.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("Cookies"), b"").unwrap();
        }
        assert_eq!(find_chromium_profile(&base), Some(base.join("Default")));
        assert_eq!(chromium_profiles(&base, None).len(), 2);
        assert_eq!(
            chromium_profiles(&base, Some("Profile 2")),
            vec![base.join("Profile 2")]
        );
        assert_eq!(
            chromium_profiles(&base, Some("2")),
            vec![base.join("Profile 2")]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    fn build_binarycookies() -> Vec<u8> {
        // One page, one cookie: domain ".example.com", path "/", name "sess",
        // value "tok", flags=1 (secure).
        let strings: [&[u8]; 4] = [b".example.com\0", b"/\0", b"sess\0", b"tok\0"];
        let header_len = 40usize;
        let total_strings: usize = strings.iter().map(|s| s.len()).sum();
        let cookie_size = header_len + total_strings;
        let mut offsets = [0u32; 4];
        let mut acc = header_len as u32;
        for (i, s) in strings.iter().enumerate() {
            offsets[i] = acc;
            acc += s.len() as u32;
        }
        let page_header_len = 8 + 4; // flags, count, one offset
        let page_offset = 8 + 4; // file header + one page offset entry
        let cookie_rel = page_header_len as u32;
        let mut data = Vec::new();
        data.extend_from_slice(b"cook");
        data.extend_from_slice(&1u32.to_be_bytes()); // num_pages
        data.extend_from_slice(&(page_offset as u32).to_be_bytes());
        debug_assert_eq!(data.len(), page_offset);
        data.extend_from_slice(&0u32.to_be_bytes()); // page flags
        data.extend_from_slice(&1u32.to_be_bytes()); // num_cookies
        data.extend_from_slice(&cookie_rel.to_be_bytes());
        debug_assert_eq!(data.len(), page_offset + page_header_len);
        data.extend_from_slice(&(cookie_size as u32).to_be_bytes());
        data.extend_from_slice(&1u32.to_be_bytes()); // flags: secure
        // Header field order is url, name, path, value (strings are laid out
        // in domain, path, name, value order above).
        for off in [offsets[0], offsets[2], offsets[1], offsets[3]] {
            data.extend_from_slice(&off.to_be_bytes());
        }
        data.extend_from_slice(&0f64.to_be_bytes()); // expiry
        data.extend_from_slice(&0f64.to_be_bytes()); // creation
        for s in strings {
            data.extend_from_slice(s);
        }
        data
    }

    #[test]
    fn parses_binarycookies() {
        let data = build_binarycookies();
        let cookies = parse_binarycookies(&data).unwrap();
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].domain, ".example.com");
        assert_eq!(cookies[0].path, "/");
        assert_eq!(cookies[0].name, "sess");
        assert_eq!(cookies[0].value, "tok");
        assert!(cookies[0].secure);
        assert!(parse_binarycookies(b"nope-nope").is_err());
    }
}
