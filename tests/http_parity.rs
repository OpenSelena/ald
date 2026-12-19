use ald::cli::Cli;
use ald::config::RuntimeConfig;
use ald::extractor::{self, Ctx, MediaItem};
use ald::http::{Client, HttpOptions, ReplayRequest, ReplayResponse, ReplayTransport};
use ald::path_utils::RetrySleepMode;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use clap::Parser;
use serde_json::json;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn replay(options: HttpOptions, transport: ReplayTransport) -> Client {
    Client::with_replay(options, transport).expect("replay client")
}

fn fast_retry_options() -> HttpOptions {
    HttpOptions {
        sleep_retries: Some(RetrySleepMode::Fixed((0, 0))),
        sleep_429: Some(RetrySleepMode::Fixed((0, 0))),
        ..Default::default()
    }
}

fn expected_gallery_dl_firefox_ua() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        / 86_400;
    let ordinal = 719_163 + days;
    let version = ((ordinal - 735_513).div_euclid(28)).max(1);
    format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:{version}.0) Gecko/20100101 Firefox/{version}.0"
    )
}

fn header<'a>(request: &'a ReplayRequest, name: &str) -> &'a str {
    request
        .header(name)
        .unwrap_or_else(|| panic!("missing header {name}: {:?}", request.headers()))
}

fn temp_path(tag: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir()
        .join(format!("ald-http-parity-{tag}-{}-{nanos}", std::process::id()))
        .display()
        .to_string()
}

fn test_config() -> RuntimeConfig {
    let base_dir = temp_path("extract");
    RuntimeConfig::from_cli(&Cli::parse_from([
        "ald",
        "--ignore-config",
        "--no-input",
        "-d",
        base_dir.as_str(),
    ]))
    .expect("test configuration")
}

async fn run_extractor(
    input: &str,
    transport: ReplayTransport,
) -> (
    Result<(Vec<MediaItem>, Vec<String>), String>,
    ReplayTransport,
) {
    let observed = transport.clone();
    let resolved = extractor::resolve_input(input)
        .expect("valid input")
        .expect("matching extractor");
    let client = replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    );
    let config = test_config();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = resolved
        .extractor
        .extract_stream(&ctx, resolved.url, tx)
        .await
        .map_err(|err| format!("{err:#}"));
    let mut items = Vec::new();
    while let Ok(item) = rx.try_recv() {
        items.push(item);
    }
    let result = result.map(|queue| (items, queue));
    (result, observed)
}

#[tokio::test]
async fn default_request_headers_match_gallery_dl_baseline() {
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://example.com/page",
        ReplayResponse::new(200, "ok"),
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    );
    client
        .get_text("https://example.com/page", &[])
        .await
        .expect("replay success");
    let requests = observed.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method(), "GET");
    assert_eq!(request.url(), "https://example.com/page");
    assert_eq!(header(request, "User-Agent"), expected_gallery_dl_firefox_ua());
    assert!(header(request, "User-Agent").starts_with("Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:"));
    assert_eq!(header(request, "Accept"), "*/*");
    assert_eq!(header(request, "Accept-Language"), "en-US,en;q=0.5");
    assert_eq!(header(request, "Accept-Encoding"), "gzip, deflate, br");
}

#[tokio::test]
async fn custom_and_per_request_headers_override_defaults() {
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://example.com/page",
        ReplayResponse::new(200, "ok"),
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 0,
            user_agent: Some("CustomUA/1.0".into()),
            default_headers: vec![
                ("Accept".into(), "application/json".into()),
                ("X-Global".into(), "1".into()),
            ],
            ..Default::default()
        },
        transport,
    );
    client
        .get_text(
            "https://example.com/page",
            &[("Accept", "text/plain"), ("X-Call", "2")],
        )
        .await
        .expect("replay success");
    let requests = observed.requests();
    let request = &requests[0];
    assert_eq!(header(request, "User-Agent"), "CustomUA/1.0");
    assert_eq!(header(request, "Accept"), "text/plain");
    assert_eq!(header(request, "X-Global"), "1");
    assert_eq!(header(request, "X-Call"), "2");
    assert_eq!(header(request, "Accept-Language"), "en-US,en;q=0.5");
    assert_eq!(
        request
            .headers()
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("Accept"))
            .count(),
        1
    );
}

#[tokio::test]
async fn browser_preset_sends_browser_like_headers() {
    for (preset, user_agent_part, accept_part) in [
        ("firefox", "Firefox/140.0", "text/html,application/xhtml+xml"),
        ("firefox/140", "Firefox/140.0", "text/html,application/xhtml+xml"),
        ("firefox/128", "Firefox/128.0", "image/avif"),
        ("chrome", "Chrome/138.0.0.0", "image/avif"),
        ("chrome/138", "Chrome/138.0.0.0", "image/avif"),
        ("chrome/111", "Chrome/111.0.0.0", "image/avif"),
    ] {
        let mut transport = ReplayTransport::new();
        transport.insert(
            "GET",
            "https://example.com/page",
            ReplayResponse::new(200, "ok"),
        );
        let observed = transport.clone();
        let client = replay(
            HttpOptions {
                retries: 0,
                browser: Some(preset.into()),
                ..Default::default()
            },
            transport,
        );
        client
            .get_text("https://example.com/page", &[])
            .await
            .expect("replay success");
        let requests = observed.requests();
        let request = &requests[0];
        assert!(
            header(request, "User-Agent").contains(user_agent_part),
            "preset {preset}: {:?}",
            request.headers()
        );
        assert!(header(request, "Accept").contains(accept_part));
        assert_eq!(header(request, "Sec-Fetch-Dest"), "empty");
        assert_eq!(header(request, "Sec-Fetch-Site"), "same-origin");
        assert_eq!(header(request, "Connection"), "keep-alive");
        assert_eq!(header(request, "Accept-Encoding"), "gzip, deflate, br");
        if preset == "firefox/128" {
            assert_eq!(header(request, "Sec-Fetch-Mode"), "no-cors");
            assert_eq!(header(request, "Upgrade-Insecure-Requests"), "1");
        } else if preset.starts_with("firefox") {
            assert_eq!(header(request, "Sec-Fetch-Mode"), "cors");
        } else {
            assert_eq!(header(request, "Sec-Fetch-Mode"), "no-cors");
            if preset != "chrome/111" {
                assert!(header(request, "sec-ch-ua").contains("Chromium"));
            }
        }
        if preset.starts_with("firefox") {
            assert_eq!(header(request, "TE"), "trailers");
        }
    }

    for (preset, expected_platform) in [
        ("firefox:macos", "Macintosh; Intel Mac OS X 15.5"),
        ("chrome:macos", "Macintosh; Intel Mac OS X 15_5"),
        ("firefox:plan9", "plan9"),
    ] {
        let mut transport = ReplayTransport::new();
        transport.insert(
            "GET",
            "https://example.com/page",
            ReplayResponse::new(200, "ok"),
        );
        let observed = transport.clone();
        let client = replay(
            HttpOptions {
                retries: 0,
                browser: Some(preset.into()),
                ..Default::default()
            },
            transport,
        );
        client
            .get_text("https://example.com/page", &[])
            .await
            .expect("replay success");
        let requests = observed.requests();
        assert!(
            header(&requests[0], "User-Agent").contains(expected_platform),
            "preset {preset}: {}",
            header(&requests[0], "User-Agent")
        );
    }
}

#[test]
fn config_browser_and_retry_options_are_loaded_from_extractor_base() {
    let config = RuntimeConfig::from_cli(&Cli::parse_from([
        "ald",
        "--ignore-config",
        "-o",
        "extractor.base.browser=firefox",
        "-o",
        "extractor.base.retries=7",
        "-o",
        "extractor.base.sleep-retries=1-2",
        "-o",
        "extractor.base.sleep-429=3-4",
        "-o",
        "extractor.base.headers=firefox/128",
        "-o",
        "extractor.booth.browser=chrome",
        "-o",
        "extractor.booth.retries=2",
        "-o",
        "extractor.booth.headers.X-Booth=1",
    ]))
    .expect("config");
    assert_eq!(config.browser.as_deref(), Some("firefox"));
    assert_eq!(config.retries, 7);
    assert!(config.sleep_retries.is_some());
    assert!(config.sleep_429.is_some());
    assert!(config
        .default_headers
        .iter()
        .any(|(name, value)| name.eq_ignore_ascii_case("User-Agent") && value.contains("Firefox/128.0")));
    assert_eq!(
        config.extractor_value("booth", "browser").and_then(|v| v.as_str()),
        Some("chrome")
    );
    assert_eq!(config.extractor_retries("booth"), 2);
    assert!(config
        .extractor_http_headers("booth")
        .iter()
        .any(|(name, value)| name.eq_ignore_ascii_case("X-Booth") && value == "1"));
}

#[tokio::test]
async fn cookies_and_session_state_are_replayed_and_exported() {
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://example.com/login",
        ReplayResponse::new(200, "ok")
            .with_header("Set-Cookie", "session=abc123; Path=/; HttpOnly")
            .with_header("Set-Cookie", "csrftoken=csrf456; Path=/")
            .with_header("X-IG-WWW-Claim", "claim789"),
    );
    transport.insert(
        "GET",
        "https://example.com/next",
        ReplayResponse::new(200, "ok"),
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    );
    client
        .get_text("https://example.com/login", &[])
        .await
        .expect("login response");
    assert_eq!(
        client.cookie_value("https://example.com/", "session").as_deref(),
        Some("abc123")
    );
    assert_eq!(
        client.cookie_value("https://example.com/", "csrftoken").as_deref(),
        Some("csrf456")
    );
    assert_eq!(client.ig_www_claim().as_deref(), Some("claim789"));
    client.set_cookie("https://example.com/", "manual=xyz; Path=/");

    client
        .get_text("https://example.com/next", &[])
        .await
        .expect("next response");
    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].header("Cookie").is_none());
    let cookie = header(&requests[1], "Cookie");
    assert!(cookie.contains("session=abc123"), "cookie: {cookie}");
    assert!(cookie.contains("csrftoken=csrf456"), "cookie: {cookie}");
    assert!(cookie.contains("manual=xyz"), "cookie: {cookie}");

    let (exported, count) = client.export_netscape_cookies_string();
    assert_eq!(count, 3);
    assert!(exported.contains("session\tabc123"));
    assert!(exported.contains("csrftoken\tcsrf456"));
    assert!(exported.contains("manual\txyz"));
}

#[tokio::test]
async fn cookie_file_entries_are_sent_with_replayed_requests() {
    let cookie_file = temp_path("cookies.txt");
    std::fs::write(
        &cookie_file,
        "# Netscape HTTP Cookie File\n.example.com\tTRUE\t/\tFALSE\t0\tfilecookie\tfilevalue\n",
    )
    .unwrap();
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://example.com/page",
        ReplayResponse::new(200, "ok"),
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 0,
            cookie_file: Some(cookie_file.clone().into()),
            ..Default::default()
        },
        transport,
    );
    client
        .get_text("https://example.com/page", &[])
        .await
        .expect("replay success");
    let requests = observed.requests();
    assert!(
        header(&requests[0], "Cookie").contains("filecookie=filevalue"),
        "headers: {:?}",
        requests[0].headers()
    );
    let (exported, _) = client.export_netscape_cookies_string();
    assert!(exported.contains("filecookie\tfilevalue"));
    let _ = std::fs::remove_file(cookie_file);
}

#[tokio::test]
async fn booth_extractor_sends_csrf_token_referer_and_cookie_through_replay() {
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://booth.pm/ja/items/123456",
        ReplayResponse::new(
            200,
            r#"<html><head><meta name="csrf-token" content="csrf-token-123"></head></html>"#,
        ),
    );
    transport.insert(
        "GET",
        "https://booth.pm/ja/items/123456.json",
        ReplayResponse::new(
            200,
            json!({
                "name": "Sample Item",
                "shop": {"name": "Sample Shop"},
                "published_at": "2024-01-01T00:00:00+09:00",
                "images": [{"original": "https://img.booth.pm/sample.jpg"}]
            })
            .to_string(),
        ),
    );
    let (result, observed) =
        run_extractor("https://booth.pm/ja/items/123456", transport).await;
    let (items, _) = result.expect("booth extraction");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].url, "https://img.booth.pm/sample.jpg");

    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url(), "https://booth.pm/ja/items/123456");
    assert_eq!(header(&requests[0], "Cookie"), "adult=t");
    let json_request = &requests[1];
    assert_eq!(json_request.url(), "https://booth.pm/ja/items/123456.json");
    assert_eq!(header(json_request, "X-CSRF-Token"), "csrf-token-123");
    assert_eq!(
        header(json_request, "Referer"),
        "https://booth.pm/ja/items/123456"
    );
    assert_eq!(header(json_request, "Accept"), "application/json");
    assert_eq!(header(json_request, "Cookie"), "adult=t");
    assert_eq!(header(json_request, "User-Agent"), expected_gallery_dl_firefox_ua());
}

#[tokio::test]
async fn gofile_guest_token_and_auth_headers_are_replayed() {
    let mut transport = ReplayTransport::new();
    transport.insert(
        "POST",
        "https://api.gofile.io/accounts",
        ReplayResponse::new(200, r#"{"status":"ok","data":{"token":"guest-token-1"}}"#)
            .with_header("Content-Type", "application/json"),
    );
    transport.insert(
        "GET",
        "https://api.gofile.io/contents/AbCdEf?contentFilter=&page=1&pageSize=1000&sortField=name&sortDirection=1",
        ReplayResponse::new(
            200,
            json!({
                "status": "ok",
                "data": {
                    "name": "Sample Folder",
                    "code": "AbCdEf",
                    "children": {
                        "file1": {
                            "type": "file",
                            "id": "file1",
                            "name": "pic.jpg",
                            "link": "https://store.gofile.io/pic.jpg"
                        }
                    }
                }
            })
            .to_string(),
        ),
    );
    let (result, observed) = run_extractor("https://gofile.io/d/AbCdEf", transport).await;
    let (items, _) = result.expect("gofile extraction");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].url, "https://store.gofile.io/pic.jpg");

    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    let create = &requests[0];
    assert_eq!(create.method(), "POST");
    assert_eq!(create.url(), "https://api.gofile.io/accounts");
    assert!(header(create, "Content-Type").starts_with("application/json"));
    assert_eq!(create.body_text(), "{}");
    assert_eq!(header(create, "Referer"), "https://gofile.io/");
    assert_eq!(header(create, "Origin"), "https://gofile.io");

    let contents = &requests[1];
    assert_eq!(contents.method(), "GET");
    assert!(contents.url().starts_with("https://api.gofile.io/contents/AbCdEf?"));
    assert_eq!(header(contents, "Authorization"), "Bearer guest-token-1");
    assert_eq!(header(contents, "Cookie"), "accountToken=guest-token-1");
    let website_token = header(contents, "X-Website-Token");
    assert_eq!(website_token.len(), 64);
    assert!(website_token.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(header(contents, "X-BL"), "en-US");
    assert_eq!(header(contents, "Referer"), "https://gofile.io/");
    assert_eq!(header(contents, "Origin"), "https://gofile.io");
}

#[tokio::test]
async fn oauth_refresh_uses_replayed_form_and_basic_auth_headers() {
    let mut transport = ReplayTransport::new();
    transport.insert(
        "POST",
        "https://example.com/token",
        ReplayResponse::new(200, r#"{"access_token":"tok123"}"#),
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    );
    let bearer = ald::oauth::oauth2_refresh_bearer(
        &client,
        "https://example.com/token",
        "client-id",
        "client-secret",
        "refresh-token",
        Some("MyAgent/1.0"),
    )
    .await
    .expect("oauth refresh");
    assert_eq!(bearer, "Bearer tok123");
    let requests = observed.requests();
    let request = &requests[0];
    assert_eq!(request.method(), "POST");
    assert_eq!(header(request, "Accept"), "application/json");
    assert_eq!(header(request, "User-Agent"), "MyAgent/1.0");
    assert_eq!(
        header(request, "Content-Type"),
        "application/x-www-form-urlencoded"
    );
    let expected_auth = format!("Basic {}", STANDARD.encode("client-id:client-secret"));
    assert_eq!(header(request, "Authorization"), expected_auth);
    let body = request.body_text();
    assert!(body.contains("grant_type=refresh_token"), "body: {body}");
    assert!(body.contains("refresh_token=refresh-token"), "body: {body}");
}

#[tokio::test]
async fn get_retries_server_errors_and_configured_retry_codes() {
    let url = "https://example.com/flaky";
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "GET",
        url,
        vec![ReplayResponse::new(503, "down"), ReplayResponse::new(200, "ok")],
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 1,
            ..fast_retry_options()
        },
        transport,
    );
    assert_eq!(client.get_text(url, &[]).await.unwrap(), "ok");
    assert_eq!(observed.requests().len(), 2);

    let custom_url = "https://example.com/custom";
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "GET",
        custom_url,
        vec![
            ReplayResponse::new(418, "teapot"),
            ReplayResponse::new(200, r#"{"ok":true}"#),
        ],
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 1,
            retry_codes: vec![418],
            ..fast_retry_options()
        },
        transport,
    );
    assert_eq!(client.get_json(custom_url, &[]).await.unwrap(), json!({"ok": true}));
    assert_eq!(observed.requests().len(), 2);
}

#[tokio::test]
async fn retry_exhaustion_returns_error_after_configured_attempts() {
    let url = "https://example.com/down";
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "GET",
        url,
        vec![ReplayResponse::new(503, "down"), ReplayResponse::new(503, "still down")],
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 1,
            ..fast_retry_options()
        },
        transport,
    );
    let err = client.get_text(url, &[]).await.expect_err("must fail");
    assert!(format!("{err:#}").contains("503"), "{err:#}");
    assert_eq!(observed.requests().len(), 2);
}

#[tokio::test]
async fn post_json_and_form_retry_transient_errors_and_preserve_body() {
    let json_url = "https://example.com/api";
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "POST",
        json_url,
        vec![
            ReplayResponse::new(503, "down"),
            ReplayResponse::new(200, r#"{"ok":true}"#),
        ],
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 1,
            ..fast_retry_options()
        },
        transport,
    );
    let body = json!({"hello": "world"});
    assert_eq!(
        client.post_json(json_url, &body, &[]).await.unwrap(),
        json!({"ok": true})
    );
    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.method(), "POST");
        assert!(header(request, "Content-Type").starts_with("application/json"));
        assert_eq!(request.body_text(), body.to_string());
    }

    let form_url = "https://example.com/form";
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "POST",
        form_url,
        vec![
            ReplayResponse::new(429, "slow down").with_header("Retry-After", "0"),
            ReplayResponse::new(200, "ok"),
        ],
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 1,
            ..fast_retry_options()
        },
        transport,
    );
    let bytes = client
        .post_form(form_url, &[("a", "1"), ("b", "two words")], &[])
        .await
        .expect("form retry");
    assert_eq!(bytes, b"ok");
    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(
            header(request, "Content-Type"),
            "application/x-www-form-urlencoded"
        );
        assert_eq!(request.body_text(), "a=1&b=two+words");
    }
}

#[tokio::test]
async fn retry_after_header_controls_get_retry_wait_in_loop() {
    let url = "https://example.com/limited";
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "GET",
        url,
        vec![
            ReplayResponse::new(429, "slow").with_header("Retry-After", "0"),
            ReplayResponse::new(200, "ok"),
        ],
    );
    let observed = transport.clone();
    let client = replay(
        HttpOptions {
            retries: 1,
            sleep_429: Some(RetrySleepMode::Fixed((5_000, 5_000))),
            ..Default::default()
        },
        transport,
    );
    let started = Instant::now();
    assert_eq!(client.get_text(url, &[]).await.unwrap(), "ok");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "Retry-After should override long configured 429 sleep"
    );
    assert_eq!(observed.requests().len(), 2);
}

#[test]
fn retry_wait_respects_retry_after_and_configured_backoff() {
    let client = replay(
        HttpOptions {
            sleep_retries: Some(RetrySleepMode::Fixed((4_000, 4_000))),
            sleep_429: Some(RetrySleepMode::Fixed((9_000, 9_000))),
            ..Default::default()
        },
        ReplayTransport::new(),
    );
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::RETRY_AFTER,
        reqwest::header::HeaderValue::from_static("2"),
    );
    assert_eq!(client.retry_wait_ms(Some(429), 0, Some(&headers)), 2_000);
    assert_eq!(client.retry_wait_ms(Some(503), 0, Some(&headers)), 2_000);
    assert_eq!(client.retry_wait_ms(Some(429), 0, None), 9_000);
    assert_eq!(client.retry_wait_ms(Some(503), 0, None), 4_000);
    assert_eq!(client.retry_wait_ms(Some(500), 1, None), 4_000);
    assert_eq!(
        client.retry_wait_ms(Some(500), 0, None),
        4_000
    );

    let default_client = replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        ReplayTransport::new(),
    );
    assert_eq!(default_client.retry_wait_ms(Some(500), 0, None), 1_000);
    assert_eq!(default_client.retry_wait_ms(Some(500), 1, None), 2_000);
    assert_eq!(default_client.retry_wait_ms(Some(429), 0, None), 60_000);
}


#[tokio::test]
async fn per_extractor_browser_headers_and_retries_apply_through_app() {
    let page_url = "https://booth.pm/ja/items/123456";
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "GET",
        page_url,
        vec![
            ReplayResponse::new(503, "down"),
            ReplayResponse::new(
                200,
                r#"<html><head><meta name="csrf-token" content="csrf-token-123"></head></html>"#,
            ),
        ],
    );
    transport.insert(
        "GET",
        "https://booth.pm/ja/items/123456.json",
        ReplayResponse::new(
            200,
            json!({
                "name": "Sample Item",
                "shop": {"name": "Sample Shop"},
                "published_at": "2024-01-01T00:00:00+09:00",
                "images": [{"original": "https://img.booth.pm/sample.jpg"}]
            })
            .to_string(),
        ),
    );
    let observed = transport.clone();
    let base_dir = temp_path("scoped");
    let cli = Cli::parse_from([
        "ald",
        "--ignore-config",
        "--no-input",
        "--retries",
        "0",
        "-s",
        "-d",
        base_dir.as_str(),
        "-o",
        "extractor.booth.browser=firefox",
        "-o",
        "extractor.booth.retries=1",
        "-o",
        "extractor.booth.sleep-retries=0",
        "-o",
        "extractor.booth.headers.X-Booth=1",
        page_url,
    ]);
    ald::app::run_with_replay(cli, transport)
        .await
        .expect("scoped extraction succeeds");
    let requests = observed.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].url(), page_url);
    assert_eq!(requests[1].url(), page_url);
    for request in &requests[..2] {
        assert!(header(request, "User-Agent").contains("Firefox/140.0"));
        assert_eq!(header(request, "Sec-Fetch-Dest"), "empty");
        assert_eq!(header(request, "X-Booth"), "1");
        assert_eq!(header(request, "Cookie"), "adult=t");
    }
    let json_request = &requests[2];
    assert_eq!(json_request.url(), "https://booth.pm/ja/items/123456.json");
    assert_eq!(header(json_request, "X-CSRF-Token"), "csrf-token-123");
    assert_eq!(header(json_request, "X-Booth"), "1");
    assert_eq!(
        header(json_request, "User-Agent"),
        "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0"
    );
}
