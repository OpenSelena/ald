use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::{form_urlencoded, Url};

use crate::config::RuntimeConfig;
use crate::http::Client;

pub const REDIRECT_URI_LOCALHOST: &str = "http://localhost:6414/";
pub const REDIRECT_URI_HTTPS: &str = "https://mikf.github.io/gallery-dl/oauth-redirect.html";

const OAUTH1_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy)]
pub struct OAuth1Creds<'a> {
    pub consumer_key: &'a str,
    pub consumer_secret: &'a str,
    pub token: Option<&'a str>,
    pub token_secret: Option<&'a str>,
}

pub fn cache_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".cache"))
        })?;
    Some(base.join("ald").join("tokens.json"))
}

pub fn load_cache_from(path: &Path) -> BTreeMap<String, Value> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    serde_json::from_str::<BTreeMap<String, Value>>(&raw).unwrap_or_default()
}

pub fn save_cache_to(path: &Path, map: &BTreeMap<String, Value>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create token cache dir {}", parent.display()))?;
    }
    let body = serde_json::to_string_pretty(map)?;
    std::fs::write(path, format!("{body}\n"))
        .with_context(|| format!("failed to write token cache {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn cache_get(key: &str) -> Option<Value> {
    if let Some(path) = cache_path() {
        if let Some(val) = load_cache_from(&path).remove(key) {
            return Some(val);
        }
    }
    if let Ok(db) = crate::cache::Cache::open(None) {
        if let Ok(Some(raw)) = db.get(&format!("oauth:{key}")) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                return Some(val);
            }
            return Some(Value::String(raw));
        }
    }
    None
}

pub fn cache_get_str(key: &str) -> Option<String> {
    cache_get(key)
        .and_then(|v| v.as_str().map(str::to_string))
        .filter(|s| !s.is_empty())
}

pub fn cache_set(key: &str, value: Value) -> Result<()> {
    let path = cache_path().ok_or_else(|| anyhow!("unable to locate cache directory"))?;
    let mut map = load_cache_from(&path);
    map.insert(key.to_string(), value.clone());
    save_cache_to(&path, &map)?;
    if let Ok(db) = crate::cache::Cache::open(None) {
        let serialized = match value {
            Value::String(s) => s,
            other => serde_json::to_string(&other)?,
        };
        let _ = db.set(&format!("oauth:{key}"), &serialized, None);
    }
    Ok(())
}

pub fn resolve_token_value(
    config: &RuntimeConfig,
    category: &str,
    cfg_key: &str,
    cache_key: &str,
) -> Option<String> {
    if let Some(val) = config
        .extractor_value(category, cfg_key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "cache")
    {
        return Some(val.to_string());
    }
    cache_get_str(cache_key)
}

pub fn resolve_oauth1_tokens(
    config: &RuntimeConfig,
    category: &str,
    consumer_key: &str,
) -> Option<(String, String)> {
    let token = config
        .extractor_value(category, "access-token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "cache");
    let secret = config
        .extractor_value(category, "access-token-secret")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let (Some(t), Some(s)) = (token, secret) {
        return Some((t.to_string(), s.to_string()));
    }

    let key = format!("oauth1:{category}:{consumer_key}");
    let entry = cache_get(&key).or_else(|| cache_get(&format!("oauth1:{category}")))?;
    let t = entry
        .get("access-token")
        .or_else(|| entry.get("access_token"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let s = entry
        .get("access-token-secret")
        .or_else(|| entry.get("access_token_secret"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    Some((t.to_string(), s.to_string()))
}

pub fn save_oauth1_tokens(
    category: &str,
    consumer_key: &str,
    token: &str,
    token_secret: &str,
) -> Result<()> {
    let val = serde_json::json!({
        "access-token": token,
        "access-token-secret": token_secret,
    });
    cache_set(&format!("oauth1:{category}:{consumer_key}"), val.clone())?;
    cache_set(&format!("oauth1:{category}"), val)
}

pub fn oauth1_header_for_config(
    config: &RuntimeConfig,
    category: &str,
    consumer_key: &str,
    default_key: &str,
    default_secret: &str,
    url: &str,
) -> Result<Option<String>> {
    let Some((token, token_secret)) = resolve_oauth1_tokens(config, category, consumer_key) else {
        return Ok(None);
    };
    let consumer_secret = config
        .extractor_value(category, "api-secret")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(if !default_key.is_empty() && consumer_key == default_key {
            default_secret
        } else {
            ""
        });
    if consumer_secret.is_empty() {
        return Ok(None);
    }
    let header = oauth1_authorization_header(
        "GET",
        url,
        &[],
        &[],
        &OAuth1Creds {
            consumer_key,
            consumer_secret,
            token: Some(&token),
            token_secret: Some(&token_secret),
        },
    )?;
    Ok(Some(header))
}

pub fn random_token(len: usize) -> String {
    let needed = len.max(8);
    let mut entropy = [0u8; 48];
    let mut filled = false;
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        filled = file.read_exact(&mut entropy).is_ok();
    }
    if !filled {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let mut h = Sha256::new();
        h.update(nanos.to_le_bytes());
        h.update(seq.to_le_bytes());
        h.update(pid.to_le_bytes());
        let d1 = h.finalize();
        entropy[..32].copy_from_slice(&d1);
        let mut h2 = Sha256::new();
        h2.update(d1);
        h2.update((seq + 1).to_le_bytes());
        entropy[32..48].copy_from_slice(&h2.finalize()[..16]);
    }
    let mut encoded = URL_SAFE_NO_PAD.encode(entropy);
    while encoded.len() < needed {
        encoded.push_str(&URL_SAFE_NO_PAD.encode(Sha256::digest(encoded.as_bytes())));
    }
    encoded.truncate(len);
    encoded
}

pub fn pkce_s256() -> (String, String) {
    let verifier = random_token(43);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

pub fn unix_timestamp_string() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .to_string()
}

pub fn iso_utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_unix_iso_utc(secs)
}

pub fn format_unix_iso_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;

    // Howard Hinnant civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if month <= 2 { 1 } else { 0 };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00")
}

pub fn oauth1_quote(input: &str) -> String {
    utf8_percent_encode(input, OAUTH1_ENCODE_SET).to_string()
}

pub fn oauth1_authorization_header(
    method: &str,
    url: &str,
    extra_params: &[(&str, &str)],
    oauth_extra: &[(&str, &str)],
    creds: &OAuth1Creds<'_>,
) -> Result<String> {
    let ts = unix_timestamp_string();
    let nonce = random_token(16);
    oauth1_authorization_header_with(method, url, extra_params, oauth_extra, creds, &ts, &nonce)
}

pub fn oauth1_authorization_header_with(
    method: &str,
    url: &str,
    extra_params: &[(&str, &str)],
    oauth_extra: &[(&str, &str)],
    creds: &OAuth1Creds<'_>,
    timestamp: &str,
    nonce: &str,
) -> Result<String> {
    let parsed = Url::parse(url).with_context(|| format!("invalid OAuth1 URL: {url}"))?;
    let mut base_url = parsed.clone();
    base_url.set_query(None);
    base_url.set_fragment(None);

    let mut oauth_params: Vec<(String, String)> = vec![
        ("oauth_consumer_key".into(), creds.consumer_key.into()),
        ("oauth_nonce".into(), nonce.into()),
        ("oauth_signature_method".into(), "HMAC-SHA1".into()),
        ("oauth_timestamp".into(), timestamp.into()),
        ("oauth_version".into(), "1.0".into()),
    ];
    if let Some(tok) = creds.token.filter(|t| !t.is_empty()) {
        oauth_params.push(("oauth_token".into(), tok.into()));
    }
    for (k, v) in oauth_extra {
        oauth_params.push(((*k).into(), (*v).into()));
    }

    let mut all_params: Vec<(String, String)> = Vec::new();
    for (k, v) in &oauth_params {
        all_params.push((oauth1_quote(k), oauth1_quote(v)));
    }
    for (k, v) in parsed.query_pairs() {
        all_params.push((oauth1_quote(&k), oauth1_quote(&v)));
    }
    for (k, v) in extra_params {
        all_params.push((oauth1_quote(k), oauth1_quote(v)));
    }
    all_params.sort();

    let param_string = all_params
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let base_string = format!(
        "{}&{}&{}",
        method.to_ascii_uppercase(),
        oauth1_quote(base_url.as_str()),
        oauth1_quote(&param_string)
    );
    let signing_key = format!(
        "{}&{}",
        oauth1_quote(creds.consumer_secret),
        oauth1_quote(creds.token_secret.unwrap_or(""))
    );

    let mut mac = Hmac::<Sha1>::new_from_slice(signing_key.as_bytes())
        .map_err(|e| anyhow!("invalid HMAC-SHA1 key: {e}"))?;
    mac.update(base_string.as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());

    oauth_params.push(("oauth_signature".into(), signature));
    let header = oauth_params
        .iter()
        .map(|(k, v)| format!(r#"{}="{}""#, oauth1_quote(k), oauth1_quote(v)))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!("OAuth {header}"))
}

pub fn open_browser(url: &str) -> bool {
    #[cfg(target_os = "macos")]
    let (prog, args): (&str, &[&str]) = ("open", &[url]);
    #[cfg(target_os = "windows")]
    let (prog, args): (&str, &[&str]) = ("cmd", &["/C", "start", "", url]);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let (prog, args): (&str, &[&str]) = ("xdg-open", &[url]);

    Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

pub fn parse_http_callback_request(request_text: &str) -> Option<(String, BTreeMap<String, String>)> {
    let first_line = request_text.lines().next()?;
    let target = first_line.split_whitespace().nth(1)?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q),
        None => (target.to_string(), ""),
    };
    let params = form_urlencoded::parse(query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    Some((path, params))
}

pub fn parse_pasted_params(input: &str, default_key: &str) -> BTreeMap<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return BTreeMap::new();
    }
    if let Ok(url) = Url::parse(trimmed) {
        if url.query().is_some() {
            return url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
        }
    }
    let query_part = trimmed
        .split_once('?')
        .map(|(_, q)| q)
        .unwrap_or(trimmed)
        .trim_start_matches('?');
    if query_part.contains('=') {
        return form_urlencoded::parse(query_part.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
    }
    let mut map = BTreeMap::new();
    map.insert(default_key.to_string(), trimmed.to_string());
    map
}

pub async fn prompt_stdin(prompt: &str) -> Result<String> {
    let prompt = prompt.to_string();
    tokio::task::spawn_blocking(move || {
        let mut stderr = std::io::stderr();
        write!(stderr, "{prompt}")?;
        stderr.flush()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        Ok(line.trim().to_string())
    })
    .await?
}

pub async fn recv_localhost_callback(host: &str, port: u16) -> Result<BTreeMap<String, String>> {
    let addr = format!("{host}:{port}");
    let listener = tokio::task::spawn_blocking(move || TcpListener::bind(&addr)).await??;
    tokio::task::spawn_blocking(move || -> Result<BTreeMap<String, String>> {
        loop {
            let (mut stream, _) = listener.accept()?;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            let mut buf = [0u8; 4096];
            let read_len = stream.read(&mut buf)?;
            if read_len == 0 {
                continue;
            }
            let req = String::from_utf8_lossy(&buf[..read_len]);
            let Some((path, params)) = parse_http_callback_request(&req) else {
                let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
                return Err(anyhow!("received invalid OAuth HTTP callback"));
            };
            if path == "/favicon.ico" && params.is_empty() {
                let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
                continue;
            }
            let body = "<html><body><h2>Authorization received</h2><p>You may close this tab and return to ald.</p></body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            return Ok(params);
        }
    })
    .await?
}

pub fn basic_auth_header(user: &str, pass: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{user}:{pass}")))
}

pub async fn post_form_json(
    client: &Client,
    url: &str,
    form: &[(&str, &str)],
    basic_auth: Option<(&str, &str)>,
    user_agent: Option<&str>,
) -> Result<(u16, Value)> {
    let mut owned_headers: Vec<(String, String)> =
        vec![("Accept".into(), "application/json".into())];
    if let Some((user, pass)) = basic_auth {
        owned_headers.push(("Authorization".into(), basic_auth_header(user, pass)));
    }
    if let Some(ua) = user_agent {
        owned_headers.push(("User-Agent".into(), ua.to_string()));
    }
    let headers: Vec<(&str, &str)> = owned_headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let (status, bytes) = client.post_form_status(url, form, &headers).await?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_str::<Value>(&text)
        .with_context(|| format!("expected JSON from {url} (HTTP {status}): {text}"))?;
    Ok((status, json))
}

pub async fn oauth2_refresh_bearer(
    client: &Client,
    token_url: &str,
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
    user_agent: Option<&str>,
) -> Result<String> {
    let (status, data) = post_form_json(
        client,
        token_url,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ],
        Some((client_id, client_secret)),
        user_agent,
    )
    .await?;
    if status >= 400 || data.get("error").is_some() {
        return Err(anyhow!("OAuth2 token refresh failed: {data}"));
    }
    let access = data
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("OAuth2 refresh response missing access_token: {data}"))?;
    Ok(format!("Bearer {access}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth1_signature_matches_rfc5849_vector() {
        // RFC 5849 Section 3.4 / Twitter/OAuth test vector
        let creds = OAuth1Creds {
            consumer_key: "dpf43f3p2l4k3l03",
            consumer_secret: "kd94hf93k423kf44",
            token: Some("nnch734d00sl2jdk"),
            token_secret: Some("pfkkdhi9sl3r4s00"),
        };
        let header = oauth1_authorization_header_with(
            "GET",
            "http://photos.example.net/photos?file=vacation.jpg&size=original",
            &[],
            &[],
            &creds,
            "1191242096",
            "kllo9940pd9333jh",
        )
        .unwrap();
        assert!(header.starts_with("OAuth "));
        assert!(header.contains(r#"oauth_signature="tR3%2BTy81lMeYAr%2FFid0kMTYa%2FWM%3D""#));
    }

    #[test]
    fn generates_valid_pkce_s256_pair() {
        let (verifier, challenge) = pkce_s256();
        assert_eq!(verifier.len(), 43);
        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        assert_eq!(challenge, expected);
    }

    #[test]
    fn parses_http_callback_and_pasted_inputs() {
        let raw_http = "GET /?code=abc123&state=st_1 HTTP/1.1\r\nHost: localhost:6414\r\n\r\n";
        let (path, params) = parse_http_callback_request(raw_http).unwrap();
        assert_eq!(path, "/");
        assert_eq!(params.get("code").map(String::as_str), Some("abc123"));
        assert_eq!(params.get("state").map(String::as_str), Some("st_1"));

        let pasted_url = parse_pasted_params(
            "https://app-api.pixiv.net/web/v1/users/auth/pixiv/callback?state=s&code=xyz999",
            "code",
        );
        assert_eq!(pasted_url.get("code").map(String::as_str), Some("xyz999"));

        let pasted_bare = parse_pasted_params("  xyz999  ", "code");
        assert_eq!(pasted_bare.get("code").map(String::as_str), Some("xyz999"));
    }

    #[test]
    fn formats_iso_utc_and_roundtrips_token_cache() {
        assert_eq!(format_unix_iso_utc(0), "1970-01-01T00:00:00+00:00");
        assert_eq!(format_unix_iso_utc(1_700_000_000), "2023-11-14T22:13:20+00:00");

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ald-oauth-cache-{nanos}.json"));
        let mut map = BTreeMap::new();
        map.insert("pixiv:refresh-token".into(), Value::String("tok123".into()));
        save_cache_to(&path, &map).unwrap();
        let loaded = load_cache_from(&path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            loaded.get("pixiv:refresh-token").and_then(Value::as_str),
            Some("tok123")
        );
    }
}
