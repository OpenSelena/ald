use ald::cli::Cli;
use ald::config::RuntimeConfig;
use ald::extractor::{self, Ctx, Extraction};
use ald::http::{Client, HttpOptions, ReplayResponse, ReplayTransport};
use clap::Parser;
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_base_dir() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir()
        .join(format!("ald-live-regression-{}-{nanos}", std::process::id()))
        .display()
        .to_string()
}

fn test_config() -> RuntimeConfig {
    let base_dir = temp_base_dir();
    RuntimeConfig::from_cli(&Cli::parse_from([
        "ald",
        "--ignore-config",
        "--no-input",
        "-d",
        base_dir.as_str(),
    ]))
    .expect("test configuration")
}

fn config_from_json(body: &str) -> RuntimeConfig {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "ald-live-regression-config-{}-{nanos}.json",
        std::process::id()
    ));
    std::fs::write(&path, body).expect("write temp config");
    let base_dir = temp_base_dir();
    let config = RuntimeConfig::from_cli(&Cli::parse_from([
        "ald",
        "--ignore-config",
        "--no-input",
        "--config",
        path.to_str().unwrap(),
        "-d",
        base_dir.as_str(),
    ]))
    .expect("test configuration");
    let _ = std::fs::remove_file(&path);
    config
}

fn replay_client(transport: ReplayTransport) -> Client {
    Client::with_replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    )
    .expect("replay client")
}

async fn extract(
    input: &str,
    config: &RuntimeConfig,
    transport: ReplayTransport,
) -> (Extraction, Vec<ald::http::ReplayRequest>) {
    let observed = transport.clone();
    let resolved = extractor::resolve_input(input)
        .expect("valid input")
        .expect("matching extractor");
    let client = replay_client(transport);
    let ctx = Ctx {
        client: &client,
        config,
    };
    let extraction = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect("extraction");
    (extraction, observed.requests())
}

#[tokio::test]
async fn xfolio_work_page_yields_fullsize_and_fallback_media_with_metadata() {
    let work_url = "https://xfolio.jp/portfolio/alice/works/87495";
    let html = r#"<html><head>
        <meta property="og:title" content="Test Work - Alice">
        <meta property="og:description" content="Work desc">
        </head><body
            data-creator-id="42"
            data-creator-user-id="u42"
            data-creator-name="Alice"
            data-creator-profile="Profile">
        <a href="/series/77">Series</a>
        <div class="article__wrap_img"><a href="/fullscale_image?image_id=555&work_id=87495">zoom</a></div>
        <div class="article__wrap_img extra"><img src="https://cdn.xfolio.jp/path/cd123/name.png"></div>
        </body></html>"#;
    let mut transport = ReplayTransport::new();
    transport.insert("GET", work_url, ReplayResponse::new(200, html));
    let config = test_config();
    let (extraction, requests) = extract(
        "https://xfolio.jp/en/portfolio/alice/works/87495",
        &config,
        transport,
    )
    .await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url(), work_url);
    assert_eq!(extraction.items.len(), 2);
    let first = &extraction.items[0];
    assert_eq!(
        first.url,
        "https://xfolio.jp/user_asset.php?id=555&work_id=87495&work_image_id=555&type=work_image"
    );
    assert_eq!(first.fields.get("title").map(String::as_str), Some("Test Work"));
    assert_eq!(first.fields.get("description").map(String::as_str), Some("Work desc"));
    assert_eq!(first.fields.get("creator_id").map(String::as_str), Some("42"));
    assert_eq!(first.fields.get("creator_name").map(String::as_str), Some("Alice"));
    assert_eq!(first.fields.get("series_id").map(String::as_str), Some("77"));
    assert_eq!(first.fields.get("image_id").map(String::as_str), Some("555"));
    assert_eq!(first.fields.get("extension").map(String::as_str), Some("jpg"));
    assert_eq!(first.fields.get("count").map(String::as_str), Some("2"));
    assert_eq!(first.fields.get("num").map(String::as_str), Some("1"));
    let second = &extraction.items[1];
    assert_eq!(second.url, "https://cdn.xfolio.jp/path/cd123/name.png");
    assert_eq!(second.fields.get("image_id").map(String::as_str), Some("cd123"));
    assert_eq!(second.fields.get("extension").map(String::as_str), Some("png"));
    assert_eq!(second.fields.get("filename").map(String::as_str), Some("87495_cd123"));
    assert!(second
        .fields
        .get("_http_headers")
        .is_some_and(|headers| headers.contains("Sec-Fetch-Dest")));
}

#[tokio::test]
async fn xfolio_creator_and_series_listings_queue_work_pages() {
    let works_url = "https://xfolio.jp/portfolio/alice/works";
    let page2_url = "https://xfolio.jp/portfolio/alice/works?page=2";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        works_url,
        ReplayResponse::new(
            200,
            r#"<div class="postItem"><a href="/portfolio/alice/works/1">One</a></div>
               <li class="pager__list_next"><a href="/portfolio/alice/works?page=2">Next</a></li>"#,
        ),
    );
    transport.insert(
        "GET",
        page2_url,
        ReplayResponse::new(
            200,
            r#"<div class="postItem"><a href="/portfolio/alice/works/2">Two</a></div>"#,
        ),
    );
    let config = test_config();
    let (extraction, requests) = extract(
        "https://xfolio.jp/portfolio/alice/works",
        &config,
        transport,
    )
    .await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].url(), page2_url);
    assert_eq!(
        extraction.queue,
        vec![
            "https://xfolio.jp/portfolio/alice/works/1",
            "https://xfolio.jp/portfolio/alice/works/2"
        ]
    );

    let series_url = "https://xfolio.jp/portfolio/alice/series/77";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        series_url,
        ReplayResponse::new(
            200,
            r#"<div class="listWrap--title"><a href="/portfolio/alice/works/3">Three</a></div>"#,
        ),
    );
    let (extraction, _) =
        extract("https://xfolio.jp/portfolio/alice/series/77", &config, transport).await;
    assert_eq!(extraction.queue, vec!["https://xfolio.jp/portfolio/alice/works/3"]);
}

#[tokio::test]
async fn xfolio_fullsize_option_and_session_cookie_control_zip_download() {
    let work_url = "https://xfolio.jp/portfolio/alice/works/99";
    let html = r#"<html><head><meta property="og:title" content="Zip Work - Alice"></head>
        <body><a href="-fullscale_download_abc" data-is-purchased="1">download</a></body></html>"#;
    let resolved = extractor::resolve_input("https://xfolio.jp/portfolio/alice/works/99")
        .unwrap()
        .unwrap();
    let config = test_config();
    for (with_cookie, fullsize, expect_zip) in [(false, true, false), (true, false, false), (true, true, true)] {
        let mut transport = ReplayTransport::new();
        transport.insert("GET", work_url, ReplayResponse::new(200, html));
        let client = replay_client(transport);
        if with_cookie {
            client.set_cookie("https://xfolio.jp", "xfolio_session=abc");
        }
        let cfg = if fullsize {
            config.clone()
        } else {
            config_from_json(r#"{"extractor":{"xfolio":{"fullsize":false}}}"#)
        };
        let ctx = Ctx {
            client: &client,
            config: &cfg,
        };
        let extraction = resolved
            .extractor
            .extract(&ctx, resolved.url.clone())
            .await
            .unwrap();
        if expect_zip {
            assert_eq!(extraction.items.len(), 1);
            assert_eq!(extraction.items[0].fields.get("extension").map(String::as_str), Some("zip"));
        } else {
            assert!(extraction
                .items
                .iter()
                .all(|item| item.fields.get("extension").map(String::as_str) != Some("zip")));
        }
    }
}

#[tokio::test]
async fn bilibili_article_retries_risk_control_and_preserves_livephoto_metadata() {
    let page_url = "https://www.bilibili.com/opus/100";
    let valid_state = json!({
        "isClient": false,
        "isPreview": false,
        "theme": "light",
        "themeMode": "light",
        "detail": {
            "modules": [
                {"module_author": {"name": "alice", "mid": 42}},
                {"module_top": {"display": {"album": {"pics": [
                    {"url": "//i0.hdslb.com/a.jpg", "live_url": "https://i0.hdslb.com/a.mp4", "width": 800, "height": 600, "size": 12.5, "isPreview": false}
                ]}}}},
                {"module_content": {"paragraphs": [
                    {"pic": {"pics": [{"url": "https://i0.hdslb.com/b.png", "width": 100, "height": 200, "size": 3.5}]}}
                ]}}
            ]
        }
    });
    let valid_html = format!(
        r#"<html><script>window.__INITIAL_STATE__ = {};</script></html>"#,
        valid_state
    );
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "GET",
        page_url,
        [
            ReplayResponse::new(200, "<html>window._riskdata_={};</html>"),
            ReplayResponse::new(200, valid_html),
        ],
    );
    let config = config_from_json(r#"{"extractor":{"bilibili":{"risk-wait":0}}}"#);
    let (extraction, requests) =
        extract("https://www.bilibili.com/opus/100", &config, transport).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(extraction.items.len(), 3);
    let first = &extraction.items[0];
    assert_eq!(first.url, "https://i0.hdslb.com/a.jpg");
    assert_eq!(first.fields.get("id").map(String::as_str), Some("100"));
    assert_eq!(first.fields.get("username").map(String::as_str), Some("alice"));
    assert_eq!(first.fields.get("user_id").map(String::as_str), Some("42"));
    assert_eq!(first.fields.get("count").map(String::as_str), Some("2"));
    assert_eq!(first.fields.get("num").map(String::as_str), Some("1"));
    assert_eq!(first.fields.get("filename").map(String::as_str), Some("a"));
    assert_eq!(first.fields.get("extension").map(String::as_str), Some("jpg"));
    assert_eq!(first.fields.get("suffix").map(String::as_str), Some(""));
    assert_eq!(first.fields.get("width").map(String::as_str), Some("800"));
    assert_eq!(first.fields.get("themeMode").map(String::as_str), Some("light"));
    let live = &extraction.items[1];
    assert_eq!(live.url, "https://i0.hdslb.com/a.mp4");
    assert_eq!(live.fields.get("suffix").map(String::as_str), Some("l"));
    assert_eq!(live.fields.get("filename").map(String::as_str), Some("a"));
    assert_eq!(live.fields.get("extension").map(String::as_str), Some("mp4"));
    let second = &extraction.items[2];
    assert_eq!(second.url, "https://i0.hdslb.com/b.png");
    assert_eq!(second.fields.get("num").map(String::as_str), Some("2"));
}

#[tokio::test]
async fn bilibili_user_articles_and_blocked_article_failure_modes() {
    let feed_url = "https://api.bilibili.com/x/polymer/web-dynamic/v1/opus/feed/space?host_mid=42";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        feed_url,
        ReplayResponse::new(
            200,
            json!({
                "code": 0,
                "data": {
                    "items": [{"opus_id": "111"}, {"opus_id": "222"}],
                    "has_more": false
                }
            })
            .to_string(),
        ),
    );
    let config = test_config();
    let (extraction, _) =
        extract("https://space.bilibili.com/42/article", &config, transport).await;
    assert_eq!(
        extraction.queue,
        vec![
            "https://www.bilibili.com/opus/111",
            "https://www.bilibili.com/opus/222"
        ]
    );

    let page_url = "https://www.bilibili.com/opus/200";
    let state = json!({"detail": {"modules": [
        {"module_type": "MODULE_TYPE_BLOCKED", "module_blocked": {"hint_message": "paid"}}
    ]}});
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        page_url,
        ReplayResponse::new(
            200,
            format!(
                "<html><script>window.__INITIAL_STATE__={};</script></html>",
                state
            ),
        ),
    );
    let (extraction, _) =
        extract("https://www.bilibili.com/opus/200", &config, transport).await;
    assert!(extraction.items.is_empty());
    assert!(extraction.queue.is_empty());
}
