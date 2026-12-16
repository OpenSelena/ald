use anyhow::{anyhow, bail, Context, Result};
use reqwest::cookie::{CookieStore, Jar};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

pub const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:131.0) Gecko/20100101 Firefox/131.0";

pub struct Client {
    http: reqwest::Client,
    #[allow(dead_code)]
    jar: Arc<Jar>,
    pub user_agent: String,
    pub retries: u32,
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

impl Client {
    pub fn new(
        user_agent: Option<String>,
        cookie_file: Option<&Path>,
        retries: u32,
        browser_cookies: Option<&str>,
    ) -> Result<Self> {
        let jar = Arc::new(Jar::default());
        if let Some(browser) = browser_cookies.filter(|b| !b.is_empty()) {
            match crate::browser_cookies::load(browser) {
                Ok(cookies) => {
                    for cookie in &cookies {
                        crate::browser_cookies::add_to_jar(&jar, cookie);
                    }
                }
                Err(err) => {
                    eprintln!("warning: failed to load browser cookies ({browser}): {err:#}");
                }
            }
        }
        if let Some(path) = cookie_file {
            load_netscape_cookies(path, &jar)?;
        }
        let ua = user_agent.unwrap_or_else(|| DEFAULT_USER_AGENT.to_string());
        let http = reqwest::Client::builder()
            .user_agent(ua.clone())
            .cookie_provider(jar.clone())
            .connect_timeout(Duration::from_secs(30))
            .build()
            .context("failed to build HTTP client")?;
        Ok(Self {
            http,
            jar,
            user_agent: ua,
            retries,
        })
    }

    pub fn raw(&self) -> &reqwest::Client {
        &self.http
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
        }
    }

    /// HEAD request returning status and headers without failing on 4xx
    /// (some gallery endpoints, e.g. Aryion `data.php`, signal folders and
    /// missing posts through HEAD responses).
    pub async fn head(&self, url: &str, headers: &[(&str, &str)]) -> Result<HeadResponse> {
        let mut last_err = None;
        for attempt in 0..=self.retries {
            let mut req = self.http.head(url);
            for (name, value) in headers {
                req = req.header(*name, *value);
            }
            match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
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
                    } else {
                        return Ok(head);
                    }
                }
                Err(err) => {
                    last_err = Some(anyhow!(err).context(format!("HEAD {url}")));
                }
            }
            if attempt < self.retries {
                let wait = 1000 * (attempt as u64 + 1);
                tokio::time::sleep(Duration::from_millis(wait)).await;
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
        let client = reqwest::Client::builder()
            .user_agent(self.user_agent.clone())
            .cookie_provider(self.jar.clone())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .build()
            .context("failed to build no-redirect client")?;

        for method in [reqwest::Method::HEAD, reqwest::Method::GET] {
            let mut req = client.request(method.clone(), url);
            for (name, value) in headers {
                req = req.header(*name, *value);
            }
            let resp = req
                .send()
                .await
                .with_context(|| format!("{method} {url}"))?;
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
        let client = reqwest::Client::builder()
            .user_agent(self.user_agent.clone())
            .cookie_provider(self.jar.clone())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .build()
            .context("failed to build no-redirect client")?;

        let mut req = client.head(url);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req.send().await.with_context(|| format!("HEAD {url}"))?;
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
        let mut req = self.http.get(url);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req.send().await.with_context(|| format!("GET {url}"))?;
        let status = resp.status().as_u16();
        let body = resp
            .text()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        Ok((status, body))
    }

    pub async fn get_bytes(&self, url: &str, headers: &[(&str, &str)]) -> Result<Vec<u8>> {
        let resp = self.get_response(url, headers).await?;
        let bytes = resp
            .bytes()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        Ok(bytes.to_vec())
    }

    pub async fn get_text(&self, url: &str, headers: &[(&str, &str)]) -> Result<String> {
        let resp = self.get_response(url, headers).await?;
        resp.text()
            .await
            .with_context(|| format!("failed to read body of {url}"))
    }

    /// GET text and also return the final URL after redirects.
    pub async fn get_text_final(&self, url: &str, headers: &[(&str, &str)]) -> Result<(String, Url)> {
        let resp = self.get_response(url, headers).await?;
        let final_url = resp.url().clone();
        let text = resp
            .text()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        Ok((text, final_url))
    }

    pub async fn get_json(&self, url: &str, headers: &[(&str, &str)]) -> Result<serde_json::Value> {
        let resp = self.get_response(url, headers).await?;
        let bytes = resp
            .bytes()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        serde_json::from_slice(&bytes).with_context(|| format!("invalid JSON from {url}"))
    }

    /// POST a JSON body and parse the JSON response.
    pub async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        headers: &[(&str, &str)],
    ) -> Result<serde_json::Value> {
        let mut req = self.http.post(url).json(body);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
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

    /// POST form-urlencoded key-value pairs and return the raw response body.
    pub async fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Result<Vec<u8>> {
        let mut req = self.http.post(url).form(form);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .with_context(|| format!("failed to read body of {url}"))?;
        if !status.is_success() {
            let snippet: String = String::from_utf8_lossy(&bytes).chars().take(200).collect();
            bail!("POST {url} failed with {status}: {snippet}");
        }
        Ok(bytes.to_vec())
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
        let client = reqwest::Client::builder()
            .user_agent(self.user_agent.clone())
            .cookie_provider(self.jar.clone())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .build()
            .context("failed to build no-redirect client")?;

        let mut req = client.post(url);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req.send().await.with_context(|| format!("POST {url}"))?;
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

    async fn get_response(&self, url: &str, headers: &[(&str, &str)]) -> Result<reqwest::Response> {
        let mut last_err = None;
        for attempt in 0..=self.retries {
            let mut req = self.http.get(url);
            for (name, value) in headers {
                req = req.header(*name, *value);
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => return Ok(resp),
                Ok(resp) => {
                    let status = resp.status();
                    let retryable =
                        status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS;
                    let body = resp.text().await.unwrap_or_default();
                    let snippet: String = body.chars().take(200).collect();
                    if !retryable {
                        bail!("GET {url} failed with {status}: {snippet}");
                    }
                    last_err = Some(anyhow!("GET {url} returned {status}: {snippet}"));
                }
                Err(err) => {
                    last_err = Some(anyhow!(err).context(format!("GET {url}")));
                }
            }
            if attempt < self.retries {
                let wait = 1000 * (attempt as u64 + 1);
                tokio::time::sleep(Duration::from_millis(wait)).await;
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("GET {url} failed")))
    }
}

/// Load cookies from a Netscape `cookies.txt` file into the shared jar.
fn load_netscape_cookies(path: &Path, jar: &Jar) -> Result<()> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read cookies file {}", path.display()))?;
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
        let domain = parts[0].trim_start_matches('.');
        let cookie_path = parts[2];
        let secure = parts[3].eq_ignore_ascii_case("TRUE");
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
    }
    Ok(())
}
