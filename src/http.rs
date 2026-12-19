use anyhow::{anyhow, bail, Context, Result};
use reqwest::cookie::{CookieStore, Jar};
use std::collections::BTreeMap;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

use crate::browser_cookies::LoadedCookie;
use crate::config::IpFamily;
use crate::path_utils::RetrySleepMode;
use crate::template::days_from_civil;

pub const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:131.0) Gecko/20100101 Firefox/131.0";

#[derive(Debug, Clone)]
pub struct HttpOptions {
    pub user_agent: Option<String>,
    pub cookie_file: Option<PathBuf>,
    pub browser_cookies: Option<String>,
    pub retries: u32,
    pub proxy: Option<String>,
    pub proxy_env: bool,
    pub xff: Option<String>,
    pub timeout_secs: f64,
    pub verify_tls: bool,
    pub tls12: bool,
    pub truststore: Option<PathBuf>,
    pub default_headers: Vec<(String, String)>,
    pub retry_codes: Vec<u16>,
    pub ip_family: Option<IpFamily>,
    pub sleep_request_ms: Option<(u64, u64)>,
    pub sleep_retries: Option<RetrySleepMode>,
    pub sleep_429: Option<RetrySleepMode>,
    pub write_pages: bool,
    pub print_traffic: bool,
}

impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            user_agent: None,
            cookie_file: None,
            browser_cookies: None,
            retries: 3,
            proxy: None,
            proxy_env: true,
            xff: None,
            timeout_secs: 30.0,
            verify_tls: true,
            tls12: false,
            truststore: None,
            default_headers: Vec::new(),
            retry_codes: Vec::new(),
            ip_family: None,
            sleep_request_ms: None,
            sleep_retries: None,
            sleep_429: None,
            write_pages: false,
            print_traffic: false,
        }
    }
}

pub struct Client {
    http: reqwest::Client,
    replay: Option<ReplayTransport>,
    jar: Arc<Jar>,
    tracked_cookies: Mutex<Vec<TrackedCookie>>,
    pub user_agent: String,
    pub retries: u32,
    proxy: Option<String>,
    proxy_env: bool,
    xff_ip: Option<String>,
    timeout_secs: f64,
    verify_tls: bool,
    tls12: bool,
    truststore: Option<PathBuf>,
    default_headers: Vec<(String, String)>,
    retry_codes: Vec<u16>,
    ip_family: Option<IpFamily>,
    sleep_request_ms: Option<(u64, u64)>,
    sleep_retries: Option<RetrySleepMode>,
    sleep_429: Option<RetrySleepMode>,
    write_pages: bool,
    print_traffic: bool,
    page_counter: AtomicU64,
    ig_www_claim: Mutex<Option<String>>,
}

#[derive(Debug, Clone)]
struct TrackedCookie {
    domain: String,
    path: String,
    secure: bool,
    expires: u64,
    name: String,
    value: String,
}

#[derive(Debug, Clone)]
pub struct HeadResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

impl HeadResponse {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A recorded HTTP response used by the offline replay transport.
#[derive(Debug, Clone)]
pub struct ReplayResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl ReplayResponse {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

/// In-memory HTTP responses keyed by request method and URL.
#[derive(Debug, Clone, Default)]
pub struct ReplayTransport {
    responses: BTreeMap<(String, String), ReplayResponse>,
}

impl ReplayTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(
        &mut self,
        method: &str,
        url: &str,
        response: ReplayResponse,
    ) -> Option<ReplayResponse> {
        self.responses.insert(
            (method.to_ascii_uppercase(), url.to_string()),
            response,
        )
    }

    fn lookup(&self, method: &str, url: &str) -> Option<&ReplayResponse> {
        self.responses
            .get(&(method.to_ascii_uppercase(), url.to_string()))
    }

}

enum ClientResponse {
    Network(reqwest::Response),
    Replay {
        status: reqwest::StatusCode,
        headers: reqwest::header::HeaderMap,
        body: Vec<u8>,
        url: Url,
    },
}

impl ClientResponse {
    fn status(&self) -> reqwest::StatusCode {
        match self {
            Self::Network(resp) => resp.status(),
            Self::Replay { status, .. } => *status,
        }
    }

    fn headers(&self) -> &reqwest::header::HeaderMap {
        match self {
            Self::Network(resp) => resp.headers(),
            Self::Replay { headers, .. } => headers,
        }
    }

    fn url(&self) -> &Url {
        match self {
            Self::Network(resp) => resp.url(),
            Self::Replay { url, .. } => url,
        }
    }

    async fn bytes(self) -> Result<Vec<u8>> {
        match self {
            Self::Network(resp) => Ok(resp.bytes().await?.to_vec()),
            Self::Replay { body, .. } => Ok(body),
        }
    }

    async fn text(self) -> Result<String> {
        match self {
            Self::Network(resp) => Ok(resp.text().await?),
            Self::Replay { body, .. } => Ok(String::from_utf8_lossy(&body).into_owned()),
        }
    }
}

impl Client {
    pub fn new(
        user_agent: Option<String>,
        cookie_file: Option<&Path>,
        retries: u32,
        browser_cookies: Option<&str>,
    ) -> Result<Self> {
        Self::with_options(HttpOptions {
            user_agent,
            cookie_file: cookie_file.map(Path::to_path_buf),
            browser_cookies: browser_cookies.map(str::to_string),
            retries,
            ..Default::default()
        })
    }

    pub fn with_options(opts: HttpOptions) -> Result<Self> {
        let jar = Arc::new(Jar::default());
        let mut tracked = Vec::new();
        if let Some(browser) = opts.browser_cookies.as_deref().filter(|b| !b.is_empty()) {
            match crate::browser_cookies::load(browser) {
                Ok(cookies) => {
                    for cookie in &cookies {
                        crate::browser_cookies::add_to_jar(&jar, cookie);
                        tracked.push(tracked_from_loaded(cookie));
                    }
                }
                Err(err) => {
                    eprintln!("warning: failed to load browser cookies ({browser}): {err:#}");
                }
            }
        }
        if let Some(path) = opts.cookie_file.as_deref() {
            let loaded = load_netscape_cookies(path, &jar)?;
            tracked.extend(loaded);
        }
        let ua = opts
            .user_agent
            .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string());
        let timeout_secs = opts.timeout_secs.max(1.0);
        let xff_ip = opts.xff.as_deref().and_then(|spec| {
            let ip = crate::geo::random_ipv4(spec);
            if ip.is_none() && !spec.trim().is_empty() {
                eprintln!("warning: xff: invalid ISO 3166 country code or CIDR '{spec}'");
            }
            ip
        });
        let http = build_reqwest_client(ClientBuildConfig {
            ua: &ua,
            jar: jar.clone(),
            follow_redirects: true,
            proxy: opts.proxy.as_deref(),
            proxy_env: opts.proxy_env,
            xff_ip: xff_ip.as_deref(),
            default_headers: &opts.default_headers,
            timeout_secs,
            verify_tls: opts.verify_tls,
            tls12: opts.tls12,
            truststore: opts.truststore.as_deref(),
            ip_family: opts.ip_family,
        })?;
        Ok(Self {
            http,
            replay: None,
            jar,
            tracked_cookies: Mutex::new(tracked),
            user_agent: ua,
            retries: opts.retries,
            proxy: opts.proxy,
            proxy_env: opts.proxy_env,
            xff_ip,
            timeout_secs,
            verify_tls: opts.verify_tls,
            tls12: opts.tls12,
            truststore: opts.truststore,
            default_headers: opts.default_headers,
            retry_codes: opts.retry_codes,
            ip_family: opts.ip_family,
            sleep_request_ms: opts.sleep_request_ms,
            sleep_retries: opts.sleep_retries,
            sleep_429: opts.sleep_429,
            write_pages: opts.write_pages,
            print_traffic: opts.print_traffic,
            page_counter: AtomicU64::new(1),
            ig_www_claim: Mutex::new(None),
        })
    }

    pub fn with_replay(opts: HttpOptions, replay: ReplayTransport) -> Result<Self> {
        let mut client = Self::with_options(opts)?;
        client.replay = Some(replay);
        Ok(client)
    }

    fn replay_response_opt(&self, method: &str, url: &str) -> Result<Option<ClientResponse>> {
        let replay = self
            .replay
            .as_ref()
            .ok_or_else(|| anyhow!("HTTP replay transport is not configured"))?;
        let Some(recorded) = replay.lookup(method, url) else {
            return Ok(None);
        };
        let status = reqwest::StatusCode::from_u16(recorded.status)
            .with_context(|| {
                format!(
                    "invalid recorded HTTP status {} for {method} {url}",
                    recorded.status
                )
            })?;
        let mut headers = reqwest::header::HeaderMap::new();
        for (name, value) in &recorded.headers {
            let header_name =
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).with_context(|| {
                    format!("invalid recorded header name '{name}' for {method} {url}")
                })?;
            let header_value = reqwest::header::HeaderValue::from_str(value).with_context(|| {
                format!("invalid recorded header value for '{name}' on {method} {url}")
            })?;
            headers.append(header_name, header_value);
        }
        let request_url = Url::parse(url).with_context(|| format!("invalid request URL {url}"))?;
        self.record_response_cookies(url, &headers);
        for value in headers.get_all(reqwest::header::SET_COOKIE) {
            if let Ok(cookie) = value.to_str() {
                self.jar.add_cookie_str(cookie, &request_url);
            }
        }
        let status_display = status.as_u16();
        let response = ClientResponse::Replay {
            status,
            headers,
            body: recorded.body.clone(),
            url: request_url,
        };
        self.log_traffic(&format!("{status_display} {method} {url} (replay)"));
        Ok(Some(response))
    }

    fn replay_response(&self, method: &str, url: &str) -> Result<ClientResponse> {
        self.replay_response_opt(method, url)?
            .ok_or_else(|| anyhow!("no recorded HTTP response for {method} {url}"))
    }

    pub fn raw(&self) -> Result<&reqwest::Client> {
        if self.replay.is_some() {
            bail!("network access is disabled in HTTP replay mode");
        }
        Ok(&self.http)
    }

    pub fn verify_tls_enabled(&self) -> bool {
        self.verify_tls
    }

    pub fn retry_codes(&self) -> &[u16] {
        &self.retry_codes
    }

    pub fn client_with_verify(&self, verify_tls: bool) -> Result<reqwest::Client> {
        if self.replay.is_some() {
            bail!("network access is disabled in HTTP replay mode");
        }
        if verify_tls == self.verify_tls {
            return Ok(self.http.clone());
        }
        build_reqwest_client(ClientBuildConfig {
            ua: &self.user_agent,
            jar: self.jar.clone(),
            follow_redirects: true,
            proxy: self.proxy.as_deref(),
            proxy_env: self.proxy_env,
            xff_ip: self.xff_ip.as_deref(),
            default_headers: &self.default_headers,
            timeout_secs: self.timeout_secs,
            verify_tls,
            tls12: self.tls12,
            truststore: self.truststore.as_deref(),
            ip_family: self.ip_family,
        })
    }

    fn no_redirect_client(&self) -> Result<reqwest::Client> {
        build_reqwest_client(ClientBuildConfig {
            ua: &self.user_agent,
            jar: self.jar.clone(),
            follow_redirects: false,
            proxy: self.proxy.as_deref(),
            proxy_env: self.proxy_env,
            xff_ip: self.xff_ip.as_deref(),
            default_headers: &self.default_headers,
            timeout_secs: self.timeout_secs,
            verify_tls: self.verify_tls,
            tls12: self.tls12,
            truststore: self.truststore.as_deref(),
            ip_family: self.ip_family,
        })
    }

    /// Look up a cookie value from the jar (e.g. X's `ct0` CSRF cookie).
    pub fn cookie_value(&self, domain_url: &str, name: &str) -> Option<String> {
        let url = Url::parse(domain_url).ok()?;
        let header = self.jar.cookies(&url)?.to_str().ok()?.to_string();
        for part in header.split(';') {
            let part = part.trim();
            if let Some((key, value)) = part.split_once('=') {
                if key.trim() == name {
                    return Some(value.trim().to_string());
                }
            }
        }
        None
    }

    /// Add a cookie header string to the shared cookie jar for `domain_url`.
    pub fn set_cookie(&self, domain_url: &str, cookie_str: &str) {
        if let Ok(url) = Url::parse(domain_url) {
            self.jar.add_cookie_str(cookie_str, &url);
            if let Some(tracked) = parse_set_cookie_tracked(&url, cookie_str) {
                self.upsert_tracked(tracked);
            }
        }
    }

    fn upsert_tracked(&self, cookie: TrackedCookie) {
        if let Ok(mut list) = self.tracked_cookies.lock() {
            if let Some(existing) = list.iter_mut().find(|c| {
                c.domain == cookie.domain && c.path == cookie.path && c.name == cookie.name
            }) {
                *existing = cookie;
            } else {
                list.push(cookie);
            }
        }
    }

    /// Last `x-ig-www-claim` response header seen (Instagram rotates it per
    /// response; callers should echo it back on subsequent API requests).
    pub fn ig_www_claim(&self) -> Option<String> {
        self.ig_www_claim.lock().ok().and_then(|slot| slot.clone())
    }

    pub fn set_ig_www_claim(&self, value: &str) {
        let value = value.trim();
        if !value.is_empty() {
            if let Ok(mut slot) = self.ig_www_claim.lock() {
                *slot = Some(value.to_string());
            }
        }
    }

    fn record_response_cookies(&self, url_str: &str, headers: &reqwest::header::HeaderMap) {
        if let Some(value) = headers
            .get(reqwest::header::HeaderName::from_static("x-ig-www-claim"))
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.set_ig_www_claim(value);
        }
        let Ok(url) = Url::parse(url_str) else {
            return;
        };
        for val in headers.get_all(reqwest::header::SET_COOKIE) {
            if let Ok(s) = val.to_str() {
                if let Some(tracked) = parse_set_cookie_tracked(&url, s) {
                    self.upsert_tracked(tracked);
                }
            }
        }
    }

    pub fn export_netscape_cookies_string(&self) -> (String, usize) {
        let list = self
            .tracked_cookies
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut out = String::from("# Netscape HTTP Cookie File\n# Exported by ald\n\n");
        let mut count = 0usize;
        for c in &list {
            let domain = c.domain.trim();
            if domain.is_empty() {
                continue;
            }
            let include_subdomains = if domain.starts_with('.') { "TRUE" } else { "FALSE" };
            let secure = if c.secure { "TRUE" } else { "FALSE" };
            let cookie_path = if c.path.is_empty() { "/" } else { &c.path };
            out.push_str(&format!(
                "{domain}\t{include_subdomains}\t{cookie_path}\t{secure}\t{}\t{}\t{}\n",
                c.expires, c.name, c.value
            ));
            count += 1;
        }
        (out, count)
    }

    /// Export loaded and captured cookies in Netscape `cookies.txt` format.
    pub fn export_netscape_cookies(&self, path: &Path) -> Result<usize> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let (out, count) = self.export_netscape_cookies_string();
        let mut file = std::fs::File::create(path)
            .with_context(|| format!("failed to write cookies file {}", path.display()))?;
        file.write_all(out.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(count)
    }

    pub async fn pace_request(&self) {
        if let Some(range) = self.sleep_request_ms {
            sleep_range_ms(range).await;
        }
    }

    pub fn retry_wait_ms(
        &self,
        status: Option<u16>,
        attempt_zero_based: u32,
        headers: Option<&reqwest::header::HeaderMap>,
    ) -> u64 {
        let attempt = attempt_zero_based.saturating_add(1);
        if status == Some(429) {
            if let Some(hdrs) = headers {
                if let Some(ms) = retry_after_ms(hdrs) {
                    return ms;
                }
            }
            if let Some(ref s429) = self.sleep_429 {
                return s429.delay_ms(attempt);
            }
        }
        if let Some(ref sret) = self.sleep_retries {
            return sret.delay_ms(attempt);
        }
        1000 * attempt as u64
    }

    fn log_traffic(&self, msg: &str) {
        if self.print_traffic {
            eprintln!("[http] {msg}");
        }
    }

    fn maybe_dump_page(&self, url: &str, ext: &str, bytes: &[u8]) {
        if !self.write_pages {
            return;
        }
        let seq = self.page_counter.fetch_add(1, Ordering::Relaxed);
        let host = Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| "page".into())
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' })
            .take(40)
            .collect::<String>();
        let filename = format!("ald-page-{seq:04}-{host}.{ext}");
        let _ = std::fs::write(filename, bytes);
    }

    /// HEAD request returning status and headers without failing on 4xx.
    pub async fn head(&self, url: &str, headers: &[(&str, &str)]) -> Result<HeadResponse> {
        if self.replay.is_some() {
            let resp = self.replay_response("HEAD", url)?;
            let status = resp.status();
            let response_headers: Vec<(String, String)> = resp
                .headers()
                .iter()
                .map(|(key, value)| {
                    (
                        key.as_str().to_string(),
                        value.to_str().unwrap_or("").to_string(),
                    )
                })
                .collect();
            return Ok(HeadResponse {
                status: status.as_u16(),
                headers: response_headers,
            });
        }
        let mut last_err = None;
        for attempt in 0..=self.retries {
            self.pace_request().await;
            self.log_traffic(&format!("HEAD {url}"));
            let mut req = self.http.head(url);
            for (name, value) in headers {
                req = req.header(*name, *value);
            }
            match req.send().await {
                Ok(resp) => {
                    self.record_response_cookies(url, resp.headers());
                    let status = resp.status();
                    self.log_traffic(&format!("{status} HEAD {url}"));
                    let wait_ms = self.retry_wait_ms(
                        Some(status.as_u16()),
                        attempt,
                        Some(resp.headers()),
                    );
                    let headers: Vec<(String, String)> = resp
                        .headers()
                        .iter()
                        .map(|(key, value)| {
                            (
                                key.as_str().to_string(),
                                value.to_str().unwrap_or("").to_string(),
                            )
                        })
                        .collect();
                    let head = HeadResponse {
                        status: status.as_u16(),
                        headers,
                    };
                    let retryable = status.is_server_error()
                        || status == reqwest::StatusCode::TOO_MANY_REQUESTS;
                    if retryable && attempt < self.retries {
                        last_err = Some(anyhow!("HEAD {url} returned {status}"));
                        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                        continue;
                    } else {
                        return Ok(head);
                    }
                }
                Err(err) => {
                    last_err = Some(anyhow!(err).context(format!("HEAD {url}")));
                    if attempt < self.retries {
                        let wait = self.retry_wait_ms(None, attempt, None);
                        tokio::time::sleep(Duration::from_millis(wait)).await;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("HEAD {url} failed")))
    }

    /// Perform a single non-redirecting HEAD request (falling back to GET on
    /// 405) to inspect the raw status code and `Location` header.
    pub async fn redirect_location(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<(u16, Option<String>)> {
        if self.replay.is_some() {
            for method in ["HEAD", "GET"] {
                let Some(resp) = self.replay_response_opt(method, url)? else {
                    if method == "HEAD" {
                        continue;
                    }
                    bail!("no recorded HTTP response for {method} {url}");
                };
                let status = resp.status().as_u16();
                if status == 405 && method == "HEAD" {
                    continue;
                }
                let location = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                return Ok((status, location));
            }
            bail!("redirect check failed for {url}");
        }
        let client = self.no_redirect_client()?;
        for method in [reqwest::Method::HEAD, reqwest::Method::GET] {
            self.pace_request().await;
            let mut req = client.request(method.clone(), url);
            for (name, value) in headers {
                req = req.header(*name, *value);
            }
            let resp = req
                .send()
                .await
                .with_context(|| format!("{method} {url}"))?;
            self.record_response_cookies(url, resp.headers());
            let status = resp.status().as_u16();
            if status == 405 && method == reqwest::Method::HEAD {
                continue;
            }
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            return Ok((status, location));
        }
        bail!("redirect check failed for {url}")
    }

    /// Perform a single non-redirecting HEAD request and return status + all headers.
    pub async fn head_no_redirect(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<HeadResponse> {
        if self.replay.is_some() {
            let resp = self.replay_response("HEAD", url)?;
            let status = resp.status().as_u16();
            let response_headers = resp
                .headers()
                .iter()
                .map(|(key, value)| {
                    (
                        key.as_str().to_string(),
                        value.to_str().unwrap_or("").to_string(),
                    )
                })
                .collect();
            return Ok(HeadResponse {
                status,
                headers: response_headers,
            });
        }
        let client = self.no_redirect_client()?;
        self.pace_request().await;
        let mut req = client.head(url);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req.send().await.with_context(|| format!("HEAD {url}"))?;
        self.record_response_cookies(url, resp.headers());
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .map(|(key, value)| {
                (
                    key.as_str().to_string(),
                    value.to_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        Ok(HeadResponse { status, headers })
    }

    /// GET text and return `(status, body)` without failing on 4xx responses.
    pub async fn get_text_status(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<(u16, String)> {
        if self.replay.is_some() {
            let resp = self.replay_response("GET", url)?;
            let status = resp.status().as_u16();
            let body = resp
                .text()
                .await
                .with_context(|| format!("failed to read body of {url}"))?;
            self.maybe_dump_page(url, "html", body.as_bytes());
            return Ok((status, body));
        }
        self.pace_request().await;
        self.log_traffic(&format!("GET {url}"));
        let mut req = self.http.get(url);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req.send().await.with_context(|| format!("GET {url}"))?;
        self.record_response_cookies(url, resp.headers());
        let status = resp.status().as_u16();
        self.log_traffic(&format!("{status} GET {url}"));
        let body = resp
            .text()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        self.maybe_dump_page(url, "html", body.as_bytes());
        Ok((status, body))
    }

    pub async fn get_bytes(&self, url: &str, headers: &[(&str, &str)]) -> Result<Vec<u8>> {
        let resp = self.get_response(url, headers).await?;
        let bytes = resp
            .bytes()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        Ok(bytes)
    }

    pub async fn get_text(&self, url: &str, headers: &[(&str, &str)]) -> Result<String> {
        let resp = self.get_response(url, headers).await?;
        let text = resp
            .text()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        self.maybe_dump_page(url, "html", text.as_bytes());
        Ok(text)
    }

    /// GET text and also return the final URL after redirects.
    pub async fn get_text_final(&self, url: &str, headers: &[(&str, &str)]) -> Result<(String, Url)> {
        let resp = self.get_response(url, headers).await?;
        let final_url = resp.url().clone();
        let text = resp
            .text()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        self.maybe_dump_page(url, "html", text.as_bytes());
        Ok((text, final_url))
    }

    pub async fn get_json(&self, url: &str, headers: &[(&str, &str)]) -> Result<serde_json::Value> {
        let resp = self.get_response(url, headers).await?;
        let bytes = resp
            .bytes()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        self.maybe_dump_page(url, "json", &bytes);
        serde_json::from_slice(&bytes).with_context(|| format!("invalid JSON from {url}"))
    }

    pub async fn get_json_and_next_link(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<(serde_json::Value, Option<String>)> {
        let resp = self.get_response(url, headers).await?;
        let next = resp
            .headers()
            .get_all(reqwest::header::LINK)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|s| s.split(','))
            .find_map(|part| {
                let mut segs = part.split(';').map(str::trim);
                let link = segs.next()?;
                let is_next = segs.any(|p| p.eq_ignore_ascii_case("rel=\"next\"") || p == "rel=next");
                if is_next && link.starts_with('<') && link.ends_with('>') {
                    Some(link[1..link.len() - 1].to_string())
                } else {
                    None
                }
            });
        let bytes = resp
            .bytes()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        self.maybe_dump_page(url, "json", &bytes);
        let json = serde_json::from_slice(&bytes).with_context(|| format!("invalid JSON from {url}"))?;
        Ok((json, next))
    }

    /// POST a JSON body and parse the JSON response.
    pub async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        headers: &[(&str, &str)],
    ) -> Result<serde_json::Value> {
        if self.replay.is_some() {
            let resp = self.replay_response("POST", url)?;
            let status = resp.status();
            let bytes = resp
                .bytes()
                .await
                .with_context(|| format!("failed to read body of {url}"))?;
            if !status.is_success() {
                let snippet: String = String::from_utf8_lossy(&bytes).chars().take(200).collect();
                bail!("POST {url} failed with {status}: {snippet}");
            }
            return serde_json::from_slice(&bytes).with_context(|| format!("invalid JSON from {url}"));
        }
        self.pace_request().await;
        let mut req = self.http.post(url).json(body);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req.send().await.with_context(|| format!("POST {url}"))?;
        self.record_response_cookies(url, resp.headers());
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        if !status.is_success() {
            let snippet: String = String::from_utf8_lossy(&bytes).chars().take(200).collect();
            bail!("POST {url} failed with {status}: {snippet}");
        }
        serde_json::from_slice(&bytes).with_context(|| format!("invalid JSON from {url}"))
    }

    /// POST form-urlencoded key-value pairs and return status and raw body
    /// without failing on non-success responses.
    pub async fn post_form_status(
        &self,
        url: &str,
        form: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Result<(u16, Vec<u8>)> {
        if self.replay.is_some() {
            let resp = self.replay_response("POST", url)?;
            let status = resp.status().as_u16();
            let bytes = resp
                .bytes()
                .await
                .with_context(|| format!("failed to read body of {url}"))?;
            return Ok((status, bytes));
        }
        self.pace_request().await;
        let mut req = self.http.post(url).form(form);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req.send().await.with_context(|| format!("POST {url}"))?;
        self.record_response_cookies(url, resp.headers());
        let status = resp.status().as_u16();
        let bytes = resp
            .bytes()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        Ok((status, bytes.to_vec()))
    }

    /// POST form-urlencoded key-value pairs and return the raw response body.
    pub async fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Result<Vec<u8>> {
        let (status, bytes) = self.post_form_status(url, form, headers).await?;
        let status = reqwest::StatusCode::from_u16(status)
            .unwrap_or(reqwest::StatusCode::INTERNAL_SERVER_ERROR);
        if !status.is_success() {
            let snippet: String = String::from_utf8_lossy(&bytes).chars().take(200).collect();
            bail!("POST {url} failed with {status}: {snippet}");
        }
        Ok(bytes)
    }

    /// POST form-urlencoded key-value pairs and parse the JSON response.
    pub async fn post_form_json(
        &self,
        url: &str,
        form: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Result<serde_json::Value> {
        let bytes = self.post_form(url, form, headers).await?;
        serde_json::from_slice(&bytes).with_context(|| format!("invalid JSON from {url}"))
    }

    /// Perform a single non-redirecting empty POST and return `(status, Location, body)`.
    pub async fn post_no_redirect(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<(u16, Option<String>, String)> {
        if self.replay.is_some() {
            let resp = self.replay_response("POST", url)?;
            let status = resp.status().as_u16();
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let body = resp
                .text()
                .await
                .with_context(|| format!("failed to read body of {url}"))?;
            return Ok((status, location, body));
        }
        let client = self.no_redirect_client()?;
        self.pace_request().await;
        let mut req = client.post(url);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req.send().await.with_context(|| format!("POST {url}"))?;
        self.record_response_cookies(url, resp.headers());
        let status = resp.status().as_u16();
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let body = resp
            .text()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        Ok((status, location, body))
    }

    async fn get_response(&self, url: &str, headers: &[(&str, &str)]) -> Result<ClientResponse> {
        if self.replay.is_some() {
            let mut last_err = None;
            for attempt in 0..=self.retries {
                let resp = self.replay_response("GET", url)?;
                let status = resp.status();
                if status.is_success() {
                    return Ok(resp);
                }
                let wait_ms =
                    self.retry_wait_ms(Some(status.as_u16()), attempt, Some(resp.headers()));
                let retryable =
                    status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS;
                let body = resp.text().await.unwrap_or_default();
                self.maybe_dump_page(url, "err.html", body.as_bytes());
                let snippet: String = body.chars().take(200).collect();
                if !retryable {
                    bail!("GET {url} failed with {status}: {snippet}");
                }
                last_err = Some(anyhow!("GET {url} returned {status}: {snippet}"));
                if attempt < self.retries {
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                    continue;
                }
            }
            return Err(last_err.unwrap_or_else(|| anyhow!("GET {url} failed")));
        }
        let mut last_err = None;
        for attempt in 0..=self.retries {
            self.pace_request().await;
            self.log_traffic(&format!("GET {url}"));
            let mut req = self.http.get(url);
            for (name, value) in headers {
                req = req.header(*name, *value);
            }
            match req.send().await {
                Ok(resp) => {
                    let resp = ClientResponse::Network(resp);
                    if resp.status().is_success() {
                        self.record_response_cookies(url, resp.headers());
                        self.log_traffic(&format!("{} GET {url}", resp.status()));
                        return Ok(resp);
                    }
                    self.record_response_cookies(url, resp.headers());
                    let status = resp.status();
                    self.log_traffic(&format!("{status} GET {url}"));
                    let wait_ms = self.retry_wait_ms(
                        Some(status.as_u16()),
                        attempt,
                        Some(resp.headers()),
                    );
                    let retryable =
                        status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS;
                    let body = resp.text().await.unwrap_or_default();
                    self.maybe_dump_page(url, "err.html", body.as_bytes());
                    let snippet: String = body.chars().take(200).collect();
                    if !retryable {
                        bail!("GET {url} failed with {status}: {snippet}");
                    }
                    last_err = Some(anyhow!("GET {url} returned {status}: {snippet}"));
                    if attempt < self.retries {
                        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                        continue;
                    }
                }
                Err(err) => {
                    last_err = Some(anyhow!(err).context(format!("GET {url}")));
                    if attempt < self.retries {
                        let wait = self.retry_wait_ms(None, attempt, None);
                        tokio::time::sleep(Duration::from_millis(wait)).await;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("GET {url} failed")))
    }
}

struct ClientBuildConfig<'a> {
    ua: &'a str,
    jar: Arc<Jar>,
    follow_redirects: bool,
    proxy: Option<&'a str>,
    proxy_env: bool,
    xff_ip: Option<&'a str>,
    default_headers: &'a [(String, String)],
    timeout_secs: f64,
    verify_tls: bool,
    tls12: bool,
    truststore: Option<&'a Path>,
    ip_family: Option<IpFamily>,
}

fn build_reqwest_client(cfg: ClientBuildConfig<'_>) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(cfg.ua.to_string())
        .cookie_provider(cfg.jar)
        .connect_timeout(Duration::from_secs_f64(cfg.timeout_secs))
        .read_timeout(Duration::from_secs_f64(cfg.timeout_secs.max(5.0)));
    let mut header_map = reqwest::header::HeaderMap::new();
    header_map.insert(
        reqwest::header::ACCEPT_LANGUAGE,
        reqwest::header::HeaderValue::from_static("en-US,en;q=0.5"),
    );
    for (name, value) in cfg.default_headers {
        if let (Ok(k), Ok(v)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(value),
        ) {
            header_map.insert(k, v);
        }
    }
    if let Some(ip) = cfg.xff_ip {
        if let Ok(val) = reqwest::header::HeaderValue::from_str(ip) {
            header_map.insert("X-Forwarded-For", val);
        }
    }
    if !header_map.is_empty() {
        builder = builder.default_headers(header_map);
    }
    if !cfg.follow_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }
    if !cfg.verify_tls {
        builder = builder.danger_accept_invalid_certs(true);
    }
    if cfg.tls12 {
        builder = builder
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            .max_tls_version(reqwest::tls::Version::TLS_1_2);
    }
    if let Some(ca_path) = cfg.truststore {
        let pem = std::fs::read(ca_path)
            .with_context(|| format!("failed to read truststore {}", ca_path.display()))?;
        let cert = reqwest::Certificate::from_pem(&pem)
            .with_context(|| format!("invalid PEM truststore {}", ca_path.display()))?;
        builder = builder.add_root_certificate(cert);
    }
    if let Some(proxy_url) = cfg.proxy.filter(|p| !p.is_empty()) {
        let normalized = if proxy_url.contains("://") {
            proxy_url.to_string()
        } else {
            format!("http://{}", proxy_url.trim_start_matches('/'))
        };
        builder = builder.proxy(
            reqwest::Proxy::all(&normalized)
                .with_context(|| format!("invalid proxy URL: {proxy_url}"))?,
        );
    } else if !cfg.proxy_env {
        builder = builder.no_proxy();
    }
    match cfg.ip_family {
        Some(IpFamily::V4) => {
            builder = builder.local_address(Some(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
        }
        Some(IpFamily::V6) => {
            builder = builder.local_address(Some(IpAddr::V6(Ipv6Addr::UNSPECIFIED)));
        }
        Some(IpFamily::Custom(addr)) => {
            builder = builder.local_address(Some(addr));
        }
        None => {}
    }
    builder.build().context("failed to build HTTP client")
}

pub async fn sleep_range_ms((lo, hi): (u64, u64)) {
    if hi == 0 {
        return;
    }
    let ms = if lo >= hi {
        lo
    } else {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0);
        lo + (nanos % (hi - lo + 1))
    };
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

pub fn retry_after_ms(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let val = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = val.parse::<u64>() {
        return Some(secs.min(300) * 1000);
    }
    if let Some(target_epoch) = http_date_to_epoch(val) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let diff = (target_epoch - now).clamp(0, 300) as u64;
        return Some(diff * 1000);
    }
    None
}

/// Parse an HTTP-date (`Sun, 06 Nov 1994 08:49:37 GMT`) into Unix epoch seconds.
pub fn http_date_to_epoch(raw: &str) -> Option<i64> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    // Expect `[DayName,] DD Mon YYYY HH:MM:SS GMT`
    let slice = if parts.first()?.ends_with(',') && parts.len() >= 6 {
        &parts[1..]
    } else if parts.len() >= 5 {
        &parts[..]
    } else {
        return None;
    };
    let day: u32 = slice.first()?.parse().ok()?;
    let month: u32 = match slice.get(1)?.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i32 = slice.get(2)?.parse().ok()?;
    let hms: Vec<&str> = slice.get(3)?.split(':').collect();
    if hms.len() != 3 {
        return None;
    }
    let hour: i64 = hms[0].parse().ok()?;
    let minute: i64 = hms[1].parse().ok()?;
    let second: i64 = hms[2].parse().ok()?;
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

fn tracked_from_loaded(cookie: &LoadedCookie) -> TrackedCookie {
    TrackedCookie {
        domain: cookie.domain.clone(),
        path: cookie.path.clone(),
        secure: cookie.secure,
        expires: 0,
        name: cookie.name.clone(),
        value: cookie.value.clone(),
    }
}

fn parse_set_cookie_tracked(url: &Url, header: &str) -> Option<TrackedCookie> {
    let mut parts = header.split(';');
    let (name, value) = parts.next()?.trim().split_once('=')?;
    let mut domain = url.host_str()?.to_ascii_lowercase();
    let mut path = "/".to_string();
    let mut secure = false;
    for attr in parts {
        let attr = attr.trim();
        if let Some((k, v)) = attr.split_once('=') {
            if k.eq_ignore_ascii_case("domain") && !v.trim().is_empty() {
                domain = v.trim().to_string();
            } else if k.eq_ignore_ascii_case("path") && !v.trim().is_empty() {
                path = v.trim().to_string();
            }
        } else if attr.eq_ignore_ascii_case("secure") {
            secure = true;
        }
    }
    Some(TrackedCookie {
        domain,
        path,
        secure,
        expires: 0,
        name: name.trim().to_string(),
        value: value.trim().to_string(),
    })
}

/// Load cookies from a Netscape `cookies.txt` file into the shared jar.
fn load_netscape_cookies(path: &Path, jar: &Jar) -> Result<Vec<TrackedCookie>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read cookies file {}", path.display()))?;
    let mut tracked = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 7 {
            continue;
        }
        let raw_domain = parts[0];
        let domain = raw_domain.trim_start_matches('.');
        let cookie_path = parts[2];
        let secure = parts[3].eq_ignore_ascii_case("TRUE");
        let expires: u64 = parts[4].parse().unwrap_or(0);
        let name = parts[5];
        let value = parts[6..].join("\t");
        let scheme = if secure { "https" } else { "http" };
        let Ok(url) = Url::parse(&format!("{scheme}://{domain}{cookie_path}")) else {
            continue;
        };
        let mut cookie = format!("{name}={value}; Domain={domain}; Path={cookie_path}");
        if secure {
            cookie.push_str("; Secure");
        }
        jar.add_cookie_str(&cookie, &url);
        tracked.push(TrackedCookie {
            domain: raw_domain.to_string(),
            path: cookie_path.to_string(),
            secure,
            expires,
            name: name.to_string(),
            value,
        });
    }
    Ok(tracked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_dates() {
        assert_eq!(
            http_date_to_epoch("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(
            http_date_to_epoch("Thu, 01 Jan 1970 00:00:00 GMT"),
            Some(0)
        );
    }

    #[test]
    fn builds_and_exports_cookies() {
        let client = Client::with_options(HttpOptions {
            proxy: Some("http://127.0.0.1:8888".into()),
            timeout_secs: 15.0,
            verify_tls: false,
            ip_family: Some(IpFamily::V4),
            ..Default::default()
        })
        .unwrap();
        client.set_cookie("https://example.com/", "sid=abc123; Path=/; Secure");
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ald-cookies-export-{nanos}.txt"));
        let count = client.export_netscape_cookies(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(count, 1);
        assert!(text.contains("example.com\tFALSE\t/\tTRUE\t0\tsid\tabc123"));
    }

    #[test]
    fn captures_ig_www_claim_header() {
        let client = Client::new(None, None, 0, None).unwrap();
        assert_eq!(client.ig_www_claim(), None);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-ig-www-claim",
            reqwest::header::HeaderValue::from_static("pcaByxj9wOKxYzQv"),
        );
        client.record_response_cookies("https://www.instagram.com/", &headers);
        assert_eq!(
            client.ig_www_claim().as_deref(),
            Some("pcaByxj9wOKxYzQv")
        );
        client.set_ig_www_claim("  rotated123  ");
        assert_eq!(client.ig_www_claim().as_deref(), Some("rotated123"));
        client.set_ig_www_claim("   ");
        assert_eq!(client.ig_www_claim().as_deref(), Some("rotated123"));
    }
}
