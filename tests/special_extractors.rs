use ald::cli::Cli;
use ald::config::RuntimeConfig;
use ald::extractor::{self, Ctx};
use ald::http::{Client, HttpOptions, ReplayResponse, ReplayTransport};
use clap::Parser;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_base_dir() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir()
        .join(format!("ald-special-{}-{nanos}", std::process::id()))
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
        "ald-special-config-{}-{nanos}.json",
        std::process::id()
    ));
    std::fs::write(&path, body).expect("write temp config");
    let config = RuntimeConfig::from_cli(&Cli::parse_from([
        "ald",
        "--ignore-config",
        "--no-input",
        "--config",
        path.to_str().unwrap(),
        "-d",
        "/tmp/ald-special-config-output",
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

#[tokio::test]
async fn directlink_fields_and_output_formats_match_gallery_dl() {
    let url = "https://en.wikipedia.org/static/images/project-logos/enwiki.png?key=1#frag";
    let resolved = extractor::resolve_input(url).unwrap().expect("directlink route");
    assert_eq!(resolved.category, "directlink");
    assert_eq!(
        resolved.extractor.directory_format(),
        "{category}"
    );
    assert_eq!(
        resolved.extractor.filename_format(),
        "{domain}/{path}/{filename}.{extension}"
    );
    assert_eq!(
        resolved.extractor.archive_format(),
        "{domain}/{path}/{filename}.{extension}"
    );
    let client = replay_client(ReplayTransport::new());
    let config = test_config();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let extraction = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect("directlink extraction");
    assert_eq!(extraction.items.len(), 1);
    let item = &extraction.items[0];
    assert_eq!(item.url, url);
    assert_eq!(item.fields.get("domain").map(String::as_str), Some("en.wikipedia.org"));
    assert_eq!(item.fields.get("subcategory").map(String::as_str), Some("wikipedia.org"));
    assert_eq!(item.fields.get("path").map(String::as_str), Some("static/images/project-logos"));
    assert_eq!(item.fields.get("filename").map(String::as_str), Some("enwiki"));
    assert_eq!(item.fields.get("extension").map(String::as_str), Some("png"));
    assert_eq!(item.fields.get("query").map(String::as_str), Some("key=1"));
    assert_eq!(item.fields.get("fragment").map(String::as_str), Some("frag"));

    let encoded = extractor::resolve_input(
        "https://example.org/%27%3C%23/%23%3E%27.jpg?key=%3C%26%3E#frag%20x",
    )
    .unwrap()
    .expect("encoded directlink route");
    let extraction = encoded
        .extractor
        .extract(&ctx, encoded.url)
        .await
        .expect("encoded directlink extraction");
    let item = &extraction.items[0];
    assert_eq!(item.fields.get("path").map(String::as_str), Some("'<#"));
    assert_eq!(item.fields.get("filename").map(String::as_str), Some("#>'"));
    assert_eq!(item.fields.get("extension").map(String::as_str), Some("jpg"));
    assert_eq!(item.fields.get("query").map(String::as_str), Some("key=<&>"));
    assert_eq!(item.fields.get("fragment").map(String::as_str), Some("frag x"));
}

#[tokio::test]
async fn generic_prefix_extracts_metadata_and_all_images_through_replay() {
    let page_url = "https://example.org/page.html";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        page_url,
        ReplayResponse::new(
            200,
            r#"<html><head><title>My Page</title>
               <meta name="description" content="A desc">
               <meta property="og:site_name" content="Example">
               <base href="https://cdn.example/assets/">
               </head><body>
               <img src="one.jpg"><a href="two.png">two</a>
               </body></html>"#,
        ),
    );
    let client = replay_client(transport);
    let config = test_config();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let resolved = extractor::resolve_input(&format!("g:{page_url}")).unwrap().unwrap();
    assert_eq!(resolved.category, "generic");
    assert_eq!(resolved.url.as_str(), page_url);
    assert_eq!(
        resolved.extractor.directory_format(),
        "{category}/{subcategory}/{path}"
    );
    assert_eq!(resolved.extractor.archive_format(), "{imageurl}");
    let extraction = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect("generic extraction");
    assert_eq!(extraction.items.len(), 2);
    let first = &extraction.items[0];
    assert_eq!(first.url, "https://cdn.example/assets/one.jpg");
    assert_eq!(first.fields.get("title").map(String::as_str), Some("My Page"));
    assert_eq!(first.fields.get("description").map(String::as_str), Some("A desc"));
    assert_eq!(first.fields.get("og_site_name").map(String::as_str), Some("Example"));
    assert_eq!(first.fields.get("subcategory").map(String::as_str), Some("example.org"));
    assert_eq!(first.fields.get("pageurl").map(String::as_str), Some(page_url));
    assert_eq!(first.fields.get("path").map(String::as_str), Some("page.html"));
    assert_eq!(first.fields.get("count").map(String::as_str), Some("2"));
    assert_eq!(first.fields.get("num").map(String::as_str), Some("1"));
    assert_eq!(first.fields.get("imageurl").map(String::as_str), Some(first.url.as_str()));
    assert_eq!(second_item_url(&extraction), "https://cdn.example/assets/two.png");
}

fn second_item_url(extraction: &extractor::Extraction) -> &str {
    extraction.items[1].url.as_str()
}

#[tokio::test]
async fn urlshortener_resolves_location_and_meta_refresh_through_replay() {
    let bitly = "https://bit.ly/abc123";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "HEAD",
        bitly,
        ReplayResponse::new(301, "").with_header("Location", "https://example.com/target"),
    );
    let client = replay_client(transport);
    let config = test_config();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let resolved = extractor::resolve_input(bitly).unwrap().unwrap();
    assert_eq!(resolved.category, "urlshortener");
    let extraction = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect("bitly extraction");
    assert!(extraction.items.is_empty());
    assert_eq!(extraction.queue, vec!["https://example.com/target"]);

    let tco = "https://t.co/abc123";
    let mut transport = ReplayTransport::new();
    transport.insert("HEAD", tco, ReplayResponse::new(200, ""));
    transport.insert(
        "GET",
        tco,
        ReplayResponse::new(
            200,
            r#"<html><head><meta http-equiv="refresh" content="0; url=https://example.com/tco-target"></head></html>"#,
        ),
    );
    let client = replay_client(transport);
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let resolved = extractor::resolve_input(tco).unwrap().unwrap();
    let extraction = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect("t.co extraction");
    assert_eq!(extraction.queue, vec!["https://example.com/tco-target"]);
}

#[tokio::test]
async fn recursive_defaults_missing_scheme_to_https_and_dedupes_links() {
    let target = "https://example.com/list";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        target,
        ReplayResponse::new(
            200,
            "https://example.com/a.jpg\nhttps://example.com/a.jpg\nhttps://example.com/b.png",
        ),
    );
    let observed = transport.clone();
    let client = replay_client(transport);
    let config = test_config();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let resolved = extractor::resolve_input("recursive:example.com/list").unwrap().unwrap();
    assert_eq!(resolved.category, "recursive");
    let extraction = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect("recursive extraction");
    assert_eq!(
        extraction.queue,
        vec!["https://example.com/a.jpg", "https://example.com/b.png"]
    );
    let requests = observed.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url(), target);
}

#[tokio::test]
async fn ytdl_prefix_supports_explicit_urls_and_gallery_dl_formats() {
    let resolved = extractor::resolve_input("ytdl:https://media.example/clip.mp4")
        .unwrap()
        .expect("ytdl prefix route");
    assert_eq!(resolved.category, "ytdl");
    assert_eq!(resolved.extractor.directory_format(), "{category}/{subcategory}");
    assert_eq!(
        resolved.extractor.filename_format(),
        "{title}-{id}.{extension}"
    );
    assert_eq!(resolved.extractor.archive_format(), "{extractor_key} {id}");
    let client = replay_client(ReplayTransport::new());
    let config = test_config();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let extraction = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect("ytdl extraction");
    assert_eq!(extraction.items.len(), 1);
    let item = &extraction.items[0];
    assert_eq!(item.url, "ytdl:https://media.example/clip.mp4");
    assert_eq!(item.fields.get("extractor_key").map(String::as_str), Some("Generic"));
    assert_eq!(item.fields.get("category").map(String::as_str), Some("ytdl-generic"));
    assert_eq!(item.fields.get("subcategory").map(String::as_str), Some("media.example"));
    assert_eq!(item.fields.get("id").map(String::as_str), Some("clip"));
    assert_eq!(item.fields.get("extension").map(String::as_str), Some("mp4"));

    let youtube = extractor::resolve_input("https://www.youtube.com/watch?v=abc123")
        .unwrap()
        .unwrap();
    assert_eq!(youtube.category, "ytdl");
    let extraction = youtube
        .extractor
        .extract(&ctx, youtube.url)
        .await
        .expect("youtube extraction");
    assert_eq!(
        extraction.items[0].fields.get("extractor_key").map(String::as_str),
        Some("Youtube")
    );
    assert_eq!(
        extraction.items[0].fields.get("subcategory").map(String::as_str),
        Some("Youtube")
    );
    assert_eq!(
        extraction.items[0].fields.get("id").map(String::as_str),
        Some("abc123")
    );
}

#[tokio::test]
async fn noop_and_oauth_prefixes_resolve_without_network() {
    let noop = extractor::resolve_input("NOOP").unwrap().unwrap();
    assert_eq!(noop.category, "noop");
    assert_eq!(noop.url.as_str(), "noop://");
    let client = replay_client(ReplayTransport::new());
    let config = test_config();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let extraction = noop.extractor.extract(&ctx, noop.url).await.unwrap();
    assert!(extraction.items.is_empty());
    assert!(extraction.queue.is_empty());

    let oauth = extractor::resolve_input("oauth:pixiv").unwrap().unwrap();
    assert_eq!(oauth.category, "oauth");
    assert_eq!(oauth.url.as_str(), "oauth:pixiv");
}

#[test]
fn generic_and_ytdl_enabled_options_control_fallback_routing() {
    let disabled = config_from_json(
        r#"{"extractor":{"generic":{"enabled":false},"ytdl":{"enabled":false}}}"#,
    );
    assert!(extractor::resolve_input_with_config(
        "https://static.example.com/gallery/page",
        &disabled
    )
    .unwrap()
    .is_none());
    assert!(extractor::resolve_input_with_config(
        "https://www.youtube.com/watch?v=abc123",
        &disabled
    )
    .unwrap()
    .is_none());
    assert_eq!(
        extractor::resolve_input_with_config(
            "generic:https://static.example.com/gallery/page",
            &disabled
        )
        .unwrap()
        .unwrap()
        .category,
        "generic"
    );
    assert_eq!(
        extractor::resolve_input_with_config(
            "ytdl:https://www.youtube.com/watch?v=abc123",
            &disabled
        )
        .unwrap()
        .unwrap()
        .category,
        "ytdl"
    );

    let enabled = config_from_json(
        r#"{"extractor":{"generic":{"enabled":true},"ytdl":{"enabled":true}}}"#,
    );
    assert_eq!(
        extractor::resolve_input_with_config(
            "https://static.example.com/gallery/page",
            &enabled
        )
        .unwrap()
        .unwrap()
        .category,
        "generic"
    );
    assert_eq!(
        extractor::resolve_input_with_config(
            "https://www.youtube.com/watch?v=abc123",
            &enabled
        )
        .unwrap()
        .unwrap()
        .category,
        "ytdl"
    );
}

#[tokio::test]
async fn ytdl_generic_and_module_options_are_observed() {
    let config = config_from_json(
        r#"{"extractor":{"ytdl":{"module":"/opt/yt-dlp","generic":false,"generic-category":false}}}"#,
    );
    assert_eq!(config.ytdl_module.as_deref(), Some("/opt/yt-dlp"));
    let client = replay_client(ReplayTransport::new());
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let generic = extractor::resolve_input("ytdl:https://media.example/clip.mp4")
        .unwrap()
        .unwrap();
    let err = generic
        .extractor
        .extract(&ctx, generic.url)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("generic extractor is disabled"));

    let force = config_from_json(r#"{"extractor":{"ytdl":{"generic":"force"}}}"#);
    let ctx = Ctx {
        client: &client,
        config: &force,
    };
    let youtube = extractor::resolve_input("https://www.youtube.com/watch?v=abc123")
        .unwrap()
        .unwrap();
    let extraction = youtube
        .extractor
        .extract(&ctx, youtube.url)
        .await
        .unwrap();
    let fields = &extraction.items[0].fields;
    assert_eq!(fields.get("extractor_key").map(String::as_str), Some("Generic"));
    assert_eq!(fields.get("category").map(String::as_str), Some("ytdl-generic"));
    assert_eq!(fields.get("subcategory").map(String::as_str), Some("www.youtube.com"));
}
