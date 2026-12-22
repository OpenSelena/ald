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

#[tokio::test]
async fn artstation_uses_no_cache_8k_urls_and_fallbacks() {
    let project_url = "https://www.artstation.com/projects/abc123.json";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        project_url,
        ReplayResponse::new(
            200,
            json!({
                "hash_id": "abc123",
                "title": "Concept",
                "description": "<p>Desc</p>",
                "created_at": "2024-01-02T03:04:05Z",
                "user": {"username": "alice"},
                "assets": [{
                    "id": 999,
                    "has_image": true,
                    "image_url": "https://cdna.artstation.com/p/assets/images/images/000/111/222/large/art.jpg?123"
                }]
            })
            .to_string(),
        ),
    );
    let config = test_config();
    let (extraction, requests) = extract(
        "https://www.artstation.com/artwork/abc123",
        &config,
        transport,
    )
    .await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("Cache-Control"), Some("max-age=0"));
    assert_eq!(extraction.items.len(), 1);
    let parsed = url::Url::parse(&extraction.items[0].url).unwrap();
    assert!(parsed.path().contains("/8k/art.jpg"));
    assert_eq!(parsed.query_pairs().count(), 2);
    let fallback = extraction.items[0].fields.get("_fallback").unwrap();
    assert!(fallback.contains("/4k/art.jpg"));
    assert!(fallback.contains("/small/art.jpg"));
}

#[tokio::test]
async fn imhentai_parses_metadata_and_fallback_image_extensions() {
    let page_url = "https://imhentai.xxx/gallery/42/";
    let html = r#"
        <h1>Elf &amp; Knight</h1>
        <span class="subtitle">Alt Title</span>
        <ul class="galleries_info">
        <li>Parodies<a href="/parody/1">Elf</a></li>
        <li>Tags<a href="/tag/1">Fantasy</a></li>
        <li>Artists<a href="/artist/1">Alice</a></li>
        <li>Languages<a href="/language/1">English</a></li>
        </ul>
        <a href='/category/doujinshi/'>Doujinshi</a>
        <img data-src="https://m7.imhentai.xxx/021/abc/cover.jpg">
        <script>var g_th = $.parseJSON('{"1":"j,1200,1800","2":"p,1000,1500"}');</script>
    "#;
    let mut transport = ReplayTransport::new();
    transport.insert("GET", page_url, ReplayResponse::new(200, html));
    let config = test_config();
    let (extraction, _) =
        extract("https://imhentai.xxx/gallery/42/", &config, transport).await;
    assert_eq!(extraction.items.len(), 2);
    let fields = &extraction.items[0].fields;
    assert_eq!(fields.get("title").map(String::as_str), Some("Elf & Knight"));
    assert_eq!(fields.get("title_alt").map(String::as_str), Some("Alt Title"));
    assert_eq!(fields.get("parody").map(String::as_str), Some("Elf"));
    assert_eq!(fields.get("tags").map(String::as_str), Some("Fantasy"));
    assert_eq!(fields.get("artist").map(String::as_str), Some("Alice"));
    assert_eq!(fields.get("language").map(String::as_str), Some("English"));
    assert_eq!(fields.get("lang").map(String::as_str), Some("en"));
    assert_eq!(fields.get("type").map(String::as_str), Some("doujinshi"));
    assert_eq!(fields.get("width").map(String::as_str), Some("1200"));
    assert_eq!(extraction.items[1].url, "https://m7.imhentai.xxx/021/abc/2.png");

    let fallback_html = r#"
        <h1>Fallback</h1>
        <img data-src="https://m7.imhentai.xxx/022/def/cover.jpg">
        <input id="load_pages" value="2">
    "#;
    let mut transport = ReplayTransport::new();
    transport.insert("GET", page_url, ReplayResponse::new(200, fallback_html));
    let (extraction, _) =
        extract("https://imhentai.xxx/gallery/42/", &config, transport).await;
    assert_eq!(extraction.items.len(), 2);
    assert_eq!(extraction.items[0].url, "https://m7.imhentai.xxx/022/def/1.jpg");
    let fallback = extraction.items[0].fields.get("_fallback").unwrap();
    assert!(fallback.contains("1.png"));
    assert!(fallback.contains("1.avif"));
}

#[tokio::test]
async fn simplyhentai_uses_pages_endpoint_and_image_metadata() {
    let gallery_url = "https://api-v3.simply-hentai.com/v3/manga/sample-slug";
    let pages_url = "https://api-v3.simply-hentai.com/v3/manga/sample-slug/pages";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        gallery_url,
        ReplayResponse::new(
            200,
            json!({
                "data": {
                    "id": 42,
                    "slug": "sample-slug",
                    "title": "Sample",
                    "series": {"title": "Series", "slug": "series-slug"},
                    "created_at": "2024-01-02T03:04:05Z",
                    "artists": [{"title": "Artist"}],
                    "tags": [{"title": "tag"}],
                    "language": {"name": "English"},
                    "preview": {"sizes": {"full": "https://img/cover.jpg"}},
                    "image_count": 13
                }
            })
            .to_string(),
        ),
    );
    transport.insert(
        "GET",
        pages_url,
        ReplayResponse::new(
            200,
            json!({
                "data": {"pages": [
                    {"id": 7, "sizes": {"full": "https://img/1.jpg"}},
                    {"id": "8", "sizes": {"full": "https://img/2.png"}}
                ]}
            })
            .to_string(),
        ),
    );
    let config = test_config();
    let resolved = extractor::resolve_input("https://www.simply-hentai.com/series-slug/sample-slug")
        .unwrap()
        .unwrap();
    let client = replay_client(transport.clone());
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let extraction = resolved.extractor.extract(&ctx, resolved.url).await.unwrap();
    assert_eq!(extraction.items.len(), 2);
    assert_eq!(extraction.items[0].url, "https://img/1.jpg");
    assert_eq!(extraction.items[0].fields.get("id").map(String::as_str), Some("7"));
    assert_eq!(
        extraction.items[0].fields.get("gallery_id").map(String::as_str),
        Some("42")
    );
    assert_eq!(extraction.items[0].fields.get("series").map(String::as_str), Some("Series"));
    assert_eq!(resolved.extractor.archive_format(), "{id}");
    let requests = transport.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url(), gallery_url);
    assert_eq!(requests[1].url(), pages_url);
    assert_eq!(requests[0].header("Origin"), Some("https://www.simply-hentai.com"));
    assert_eq!(requests[0].header("Referer"), Some("https://www.simply-hentai.com/"));
}

#[tokio::test]
async fn myhentaigallery_sends_referer_and_extracts_metadata() {
    let page_url = "https://myhentaigallery.com/g/16247";
    let html = r#"<html><body>
        <div class="comic-description">
<h1>Demo Comic</h1></div>
        <div class="tags">
        Categories:<a href="/g/category/1">Giantess</a></div>
        Artists:<a href="/g/artist/1">Alice</a></div>
        Groups:<a href="/g/group/1">Group</a></div>
        Parodies:<a href="/g/parody/1">Parody</a></div>
        <div class="comic-thumb"><img src="https://cdn.myhentaicomics.com/comics/thumbnail/16247/001.jpg"></div>
    </body></html>"#;
    let mut transport = ReplayTransport::new();
    transport.insert("GET", page_url, ReplayResponse::new(200, html));
    let config = test_config();
    let (extraction, requests) =
        extract("https://myhentaigallery.com/g/16247", &config, transport).await;
    assert_eq!(requests[0].header("Referer"), Some(page_url));
    assert_eq!(extraction.items.len(), 1);
    assert_eq!(
        extraction.items[0].url,
        "https://cdn.myhentaicomics.com/comics/original/16247/001.jpg"
    );
    let fields = &extraction.items[0].fields;
    assert_eq!(fields.get("title").map(String::as_str), Some("Demo Comic"));
    assert_eq!(fields.get("gallery_id").map(String::as_str), Some("16247"));
    assert_eq!(fields.get("tags").map(String::as_str), Some("Giantess"));
    assert_eq!(fields.get("artist").map(String::as_str), Some("Alice"));
    assert_eq!(fields.get("group").map(String::as_str), Some("Group"));
    assert_eq!(fields.get("parodies").map(String::as_str), Some("Parody"));
}

#[tokio::test]
async fn vsco_gallery_rewrites_cdn_urls_and_uses_expected_headers() {
    let page_url = "https://vsco.co/alice/gallery";
    let state = json!({
        "users": {"currentUser": {"tkn": "tok"}},
        "sites": {"siteByUsername": {"alice": {"site": {"id": 123}}}}
    });
    let html = format!(
        "<html><script>window.__PRELOADED_STATE__ = {};</script></html>",
        state
    );
    let api_url = "https://vsco.co/api/3.0/medias/profile?site_id=123&limit=14";
    let mut transport = ReplayTransport::new();
    transport.insert("GET", page_url, ReplayResponse::new(200, html));
    transport.insert(
        "GET",
        api_url,
        ReplayResponse::new(
            200,
            json!({
                "media": [{
                    "image": {
                        "id": "abc",
                        "isVideo": false,
                        "responsiveUrl": "im.vsco.co/aws-us-west-2/abc.jpg",
                        "gridName": "alice",
                        "uploadDate": 1540000000000u64,
                        "width": 10,
                        "height": 20,
                        "description": "hi",
                        "tags": [{"text": "tag"}]
                    }
                }],
                "next_cursor": null
            })
            .to_string(),
        ),
    );
    let config = test_config();
    let (extraction, requests) =
        extract("https://vsco.co/ALICE/gallery", &config, transport).await;
    assert_eq!(extraction.items.len(), 1);
    let item = &extraction.items[0];
    assert_eq!(item.url, "https://image-aws-us-west-2.vsco.co/abc.jpg");
    assert_eq!(item.fields.get("user").map(String::as_str), Some("alice"));
    assert_eq!(item.fields.get("grid").map(String::as_str), Some("alice"));
    assert_eq!(item.fields.get("filename").map(String::as_str), Some("abc"));
    assert!(item.fields.get("date").is_some_and(|date| date.starts_with("2018-10-20")));
    assert_eq!(requests[0].url(), page_url);
    assert_eq!(requests[1].header("Referer"), Some("https://vsco.co/alice"));
    assert_eq!(requests[1].header("Authorization"), Some("Bearer tok"));
    assert_eq!(requests[1].header("X-Client-Platform"), Some("web"));
}

#[tokio::test]
async fn vsco_avatar_resolves_location_and_collection_and_space_state() {
    let avatar_page = "https://vsco.co/alice/gallery";
    let avatar_im = "https://im.vsco.co/652d9f";
    let location = "https://image-aws-us-west-2.vsco.co/path/avatar.jpg";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        avatar_page,
        ReplayResponse::new(200, r#"<script>{"profileImageId":"652d9f"}</script>"#),
    );
    transport.insert(
        "GET",
        avatar_im,
        ReplayResponse::new(302, "").with_header("Location", location),
    );
    let config = test_config();
    let (extraction, requests) =
        extract("https://vsco.co/alice/avatar", &config, transport).await;
    assert_eq!(extraction.items.len(), 1);
    assert_eq!(extraction.items[0].url, location);
    assert_eq!(requests[1].method(), "GET");
    assert_eq!(requests[1].url(), avatar_im);

    let collection_page = "https://vsco.co/alice/collection";
    let state = json!({
        "users": {"currentUser": {"tkn": "tok"}},
        "sites": {"siteByUsername": {"alice": {"site": {"siteCollectionId": "cid1"}}}},
        "collections": {"byId": {"cid1": {"1": {"collection": [{"id": "m1"}]}}}},
        "medias": {"byId": {"m1": {"media": {
            "id": "m1",
            "isVideo": false,
            "responsiveUrl": "im.vsco.co/aws-us-west-2/m1.jpg",
            "gridName": "alice",
            "uploadDate": 1540000000000u64
        }}}}
    });
    let html = format!(
        "<script>window.__PRELOADED_STATE__ = {};</script>",
        state
    );
    let collection_api = "https://vsco.co/api/2.0/collections/cid1/medias?page=2&size=20";
    let mut transport = ReplayTransport::new();
    transport.insert("GET", collection_page, ReplayResponse::new(200, html));
    transport.insert(
        "GET",
        collection_api,
        ReplayResponse::new(200, json!({"medias": []}).to_string()),
    );
    let (extraction, requests) =
        extract("https://vsco.co/alice/collection/1", &config, transport).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].url(), collection_api);
    assert_eq!(extraction.items.len(), 1);
    assert_eq!(extraction.items[0].url, "https://image-aws-us-west-2.vsco.co/m1.jpg");

    let space_page = "https://vsco.co/spaces/space1";
    let state = json!({
        "users": {"currentUser": {"tkn": "tok"}},
        "entities": {
            "posts": {"p1": {"image": "i1"}},
            "postImages": {"i1": {
                "id": "i1",
                "isVideo": false,
                "responsiveUrl": "im.vsco.co/aws-us-west-2/s1.jpg",
                "gridName": "alice",
                "upload_date": {"sec": 1540000000u64}
            }}
        },
        "spaces": {"byId": {"space1": {"postsList": ["p1"], "cursor": {"atEnd": true}}}}
    });
    let html = format!(
        "<script>window.__PRELOADED_STATE__ = {};</script>",
        state
    );
    let mut transport = ReplayTransport::new();
    transport.insert("GET", space_page, ReplayResponse::new(200, html));
    let (extraction, requests) =
        extract("https://vsco.co/spaces/space1", &config, transport).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(extraction.items.len(), 1);
    assert_eq!(extraction.items[0].url, "https://image-aws-us-west-2.vsco.co/s1.jpg");
    assert_eq!(extraction.items[0].fields.get("user").map(String::as_str), Some("space1"));
}

fn replay_client_with_instagram_cookies(transport: ReplayTransport) -> Client {
    let client = replay_client(transport);
    client.set_cookie("https://www.instagram.com", "sessionid=session-1");
    client.set_cookie("https://www.instagram.com", "csrftoken=csrf-1");
    client.set_cookie("https://www.instagram.com", "ds_user_id=42");
    client
}

#[tokio::test]
async fn instagram_cookie_post_uses_rest_headers_and_extracts_media() {
    let page_url = "https://www.instagram.com/api/v1/media/0/info/";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        page_url,
        ReplayResponse::new(
            200,
            json!({
                "items": [{
                    "code": "A",
                    "pk": "1",
                    "taken_at": 1700000000i64,
                    "caption": {"text": "hello"},
                    "user": {"username": "alice"},
                    "image_versions2": {
                        "candidates": [{"url": "https://cdn.instagram.com/a.jpg"}]
                    }
                }]
            })
            .to_string(),
        ),
    );
    let observed = transport.clone();
    let client = replay_client_with_instagram_cookies(transport);
    let config = test_config();
    let resolved = extractor::resolve_input("https://www.instagram.com/p/A/")
        .unwrap()
        .unwrap();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let extraction = resolved.extractor.extract(&ctx, resolved.url).await.unwrap();
    assert_eq!(extraction.items.len(), 1);
    assert_eq!(extraction.items[0].url, "https://cdn.instagram.com/a.jpg");
    assert_eq!(extraction.items[0].fields.get("user").map(String::as_str), Some("alice"));
    assert_eq!(extraction.items[0].fields.get("description").map(String::as_str), Some("hello"));
    let requests = observed.requests();
    assert_eq!(requests[0].url(), page_url);
    assert_eq!(requests[0].header("X-CSRFToken"), Some("csrf-1"));
    assert_eq!(requests[0].header("X-IG-App-ID"), Some("936619743392459"));
    assert_eq!(requests[0].header("X-IG-WWW-Claim"), Some("0"));
    assert!(requests[0].header("Cookie").unwrap_or("").contains("sessionid=session-1"));
}

#[tokio::test]
async fn instagram_unauthenticated_post_reports_auth_required() {
    let api_url = "https://www.instagram.com/api/v1/media/0/info/";
    let embed_url = "https://www.instagram.com/p/A/embed/captioned/";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        api_url,
        ReplayResponse::new(
            401,
            json!({"message": "login_required", "require_login": true}).to_string(),
        ),
    );
    transport.insert(
        "GET",
        embed_url,
        ReplayResponse::new(200, "<html><body>login required</body></html>"),
    );
    let config = test_config();
    let resolved = extractor::resolve_input("https://www.instagram.com/p/A/")
        .unwrap()
        .unwrap();
    let client = replay_client(transport);
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let err = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect_err("unauthenticated post must fail clearly");
    let message = err.to_string();
    assert!(message.contains("authentication required"), "{message}");
    assert!(message.contains("--cookies"), "{message}");
}

#[tokio::test]
async fn instagram_profile_uses_dynamic_polaris_doc_id_and_cookie_session() {
    let page_url = "https://www.instagram.com/alice/";
    let html = r#"<html><head>
        ["LSD",[],{"token":"lsdTok123"}]
        ["DTSGInitialData",[],{"token":"dtsgTok456"}]
        "profile_id":"52148654650"
        <script>
        __d("PolarisProfilePostsTabContentQuery_connection_instagramRelayOperation",[],(function(a,b,c,d,e,f){e.exports="99001122"}),null);
        var q={params:{id:n("PolarisProfilePostsTabContentQuery_connection_instagramRelayOperation"),metadata:{is_fully_www_executable:!0},name:"PolarisProfilePostsTabContentQuery_connection",operationKind:"query",text:null,providedVariables:{__relay_internal__pv__PolarisIsLoggedInrelayprovider:n("x"),__relay_internal__pv__PolarisShortDramaEnabledrelayprovider:n("y")}}};
        </script></head><body></body></html>"#;
    let graphql_url = "https://www.instagram.com/graphql/query";
    let mut transport = ReplayTransport::new();
    transport.insert("GET", page_url, ReplayResponse::new(200, html));
    transport.insert(
        "POST",
        graphql_url,
        ReplayResponse::new(
            200,
            json!({
                "data": {
                    "xdt_api__v1__feed__user_timeline_graphql_connection": {
                        "edges": [{
                            "node": {
                                "pk": "4053457689850304014",
                                "code": "DhAxkrzmlYO",
                                "taken_at": 1700000000i64,
                                "caption": {"text": "polaris post"},
                                "user": {"username": "alice"},
                                "image_versions2": {
                                    "candidates": [{"url": "https://cdn.instagram.com/polaris.jpg"}]
                                }
                            }
                        }],
                        "page_info": {"has_next_page": false, "end_cursor": null}
                    }
                }
            })
            .to_string(),
        ),
    );
    let observed = transport.clone();
    let client = replay_client_with_instagram_cookies(transport);
    let config = config_from_json(r#"{"extractor":{"instagram":{"api":"graphql"}}}"#);
    let resolved = extractor::resolve_input("https://www.instagram.com/alice/")
        .unwrap()
        .unwrap();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let extraction = resolved.extractor.extract(&ctx, resolved.url).await.unwrap();
    assert_eq!(extraction.items.len(), 1);
    assert_eq!(extraction.items[0].url, "https://cdn.instagram.com/polaris.jpg");
    assert_eq!(extraction.items[0].fields.get("user").map(String::as_str), Some("alice"));
    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url(), page_url);
    assert_eq!(requests[0].header("Sec-Fetch-Dest"), Some("document"));
    assert_eq!(requests[1].url(), graphql_url);
    assert_eq!(requests[1].method(), "POST");
    let body = requests[1].body_text();
    assert!(body.contains("doc_id=99001122"), "{body}");
    assert!(
        body.contains("fb_api_req_friendly_name=PolarisProfilePostsTabContentQuery_connection"),
        "{body}"
    );
    assert!(body.contains("variables="), "{body}");
    assert!(body.contains("alice"), "{body}");
    assert_eq!(requests[1].header("X-CSRFToken"), Some("csrf-1"));
    assert_eq!(requests[1].header("X-FB-LSD"), Some("lsdTok123"));
}

#[tokio::test]
async fn instagram_unauthenticated_profile_reports_auth_required() {
    let page_url = "https://www.instagram.com/alice/";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        page_url,
        ReplayResponse::new(
            200,
            r#"<html><body><form action="/accounts/login/">Log in to Instagram</form></body></html>"#,
        ),
    );
    let config = test_config();
    let resolved = extractor::resolve_input("https://www.instagram.com/alice/")
        .unwrap()
        .unwrap();
    let client = replay_client(transport);
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let err = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect_err("unauthenticated profile must fail clearly");
    let message = err.to_string();
    assert!(message.contains("authentication required"), "{message}");
    assert!(message.contains("--cookies"), "{message}");
}

#[tokio::test]
async fn instagram_cookie_avatar_extracts_profile_picture() {
    let api_url =
        "https://www.instagram.com/api/v1/users/web_profile_info/?username=alice";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        api_url,
        ReplayResponse::new(
            200,
            json!({
                "data": {
                    "user": {
                        "id": "42",
                        "username": "alice",
                        "hd_profile_pic_url_info": {
                            "url": "https://cdn.instagram.com/avatar.jpg"
                        }
                    }
                }
            })
            .to_string(),
        ),
    );
    let observed = transport.clone();
    let client = replay_client_with_instagram_cookies(transport);
    let config = test_config();
    let resolved = extractor::resolve_input("https://www.instagram.com/alice/avatar/")
        .unwrap()
        .unwrap();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let extraction = resolved.extractor.extract(&ctx, resolved.url).await.unwrap();
    assert_eq!(extraction.items.len(), 1);
    assert_eq!(extraction.items[0].url, "https://cdn.instagram.com/avatar.jpg");
    assert_eq!(extraction.items[0].fields.get("user").map(String::as_str), Some("alice"));
    let requests = observed.requests();
    assert!(requests
        .iter()
        .any(|r| r.url() == api_url && r.header("X-IG-App-ID") == Some("936619743392459")));
}
