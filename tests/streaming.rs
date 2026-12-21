use ald::cli::Cli;
use ald::config::RuntimeConfig;
use ald::extractor::{self, Ctx, MediaItem};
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
        .join(format!("ald-streaming-{}-{nanos}", std::process::id()))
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

fn object_html(id: &str, url: &str) -> String {
    let payload = json!({
        "id_encoded": id,
        "title": format!("Item {id}"),
        "image": {"name": id, "extension": "jpg", "url": url}
    })
    .to_string();
    let encoded = percent_encoding::utf8_percent_encode(
        &payload,
        percent_encoding::NON_ALPHANUMERIC,
    );
    format!("<div data-object='{encoded}'></div>")
}

fn album_html(first_html: &str) -> String {
    format!(
        r#"<html><head><meta property="og:title" content="Album"></head><body>
           {first_html}
           <div data-seek="seek-1"></div>
           <div class="pagination-next"></div>
           <script>PF.obj.config.auth_token="token-1";</script>
           </body></html>"#
    )
}

async fn stream_album(
    transport: ReplayTransport,
) -> (
    Result<Vec<String>, String>,
    Vec<MediaItem>,
    ReplayTransport,
) {
    let observed = transport.clone();
    let resolved = extractor::resolve_input("https://ibb.co/album/abc123")
        .expect("valid URL")
        .expect("imgbb extractor");
    let client = Client::with_replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    )
    .expect("replay client");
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
    (result, items, observed)
}

#[tokio::test]
async fn imgbb_album_preserves_page_one_items_when_page_two_fails() {
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://ibb.co/album/abc123",
        ReplayResponse::new(
            200,
            album_html(&object_html("img1", "https://i.ibb.co/img1/one.jpg")),
        ),
    );
    transport.insert(
        "POST",
        "https://ibb.co/json",
        ReplayResponse::new(503, "page two unavailable"),
    );

    let (result, items, observed) = stream_album(transport).await;
    let err = result.expect_err("later page failure must propagate");
    assert!(err.contains("503"), "error: {err}");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].url, "https://i.ibb.co/img1/one.jpg");
    assert_eq!(
        items[0].fields.get("category").map(String::as_str),
        Some("imgbb")
    );

    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method(), "GET");
    assert_eq!(requests[0].url(), "https://ibb.co/album/abc123");
    assert_eq!(requests[1].method(), "POST");
    assert_eq!(requests[1].url(), "https://ibb.co/json");
}

#[tokio::test]
async fn imgbb_album_streams_multiple_pages_in_order() {
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://ibb.co/album/abc123",
        ReplayResponse::new(
            200,
            album_html(&object_html("img1", "https://i.ibb.co/img1/one.jpg")),
        ),
    );
    let page_two = format!(
        "{{\"html\":\"{}\",\"seekEnd\":\"\"}}",
        object_html("img2", "https://i.ibb.co/img2/two.jpg").replace('"', "\\\"")
    );
    transport.insert(
        "POST",
        "https://ibb.co/json",
        ReplayResponse::new(200, page_two),
    );

    let (result, items, observed) = stream_album(transport).await;
    let queue = result.expect("album extraction succeeds");
    assert!(queue.is_empty());
    let urls: Vec<&str> = items.iter().map(|item| item.url.as_str()).collect();
    assert_eq!(
        urls,
        vec![
            "https://i.ibb.co/img1/one.jpg",
            "https://i.ibb.co/img2/two.jpg"
        ]
    );
    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].method(), "POST");
    assert_eq!(requests[1].url(), "https://ibb.co/json");
    assert!(requests[1].body_text().contains("seek=seek-1"));
}

#[tokio::test]
async fn imgbb_album_non_streaming_extract_still_returns_all_pages() {
    let resolved = extractor::resolve_input("https://ibb.co/album/abc123")
        .expect("valid URL")
        .expect("imgbb extractor");
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://ibb.co/album/abc123",
        ReplayResponse::new(
            200,
            album_html(&object_html("img1", "https://i.ibb.co/img1/one.jpg")),
        ),
    );
    let page_two = format!(
        "{{\"html\":\"{}\",\"seekEnd\":\"\"}}",
        object_html("img2", "https://i.ibb.co/img2/two.jpg").replace('"', "\\\"")
    );
    transport.insert(
        "POST",
        "https://ibb.co/json",
        ReplayResponse::new(200, page_two),
    );
    let client = Client::with_replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    )
    .expect("replay client");
    let config = test_config();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let extraction = resolved
        .extractor
        .extract(&ctx, resolved.url)
        .await
        .expect("extract succeeds");
    assert_eq!(extraction.items.len(), 2);
    assert_eq!(extraction.items[0].url, "https://i.ibb.co/img1/one.jpg");
    assert_eq!(extraction.items[1].url, "https://i.ibb.co/img2/two.jpg");
}

async fn stream_input(
    input: &str,
    transport: ReplayTransport,
) -> (
    Result<Vec<String>, String>,
    Vec<MediaItem>,
    ReplayTransport,
) {
    let observed = transport.clone();
    let resolved = extractor::resolve_input(input)
        .expect("valid URL")
        .expect("matching extractor");
    let client = Client::with_replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    )
    .expect("replay client");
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
    (result, items, observed)
}

#[tokio::test]
async fn danbooru_tag_search_streams_page_one_before_later_page_failure() {
    let mut transport = ReplayTransport::new();
    let page_one: Vec<serde_json::Value> = (1..=180)
        .map(|i| {
            json!({
                "id": i,
                "file_url": format!("https://cdn.donmai.us/{i}.jpg"),
                "md5": format!("md5{i}"),
                "created_at": "2026-01-01T00:00:00Z",
                "rating": "s",
                "tag_string": "wolf",
                "image_width": 100,
                "image_height": 200
            })
        })
        .collect();
    transport.insert(
        "GET",
        "https://danbooru.donmai.us/posts.json?tags=wolf&limit=200",
        ReplayResponse::new(200, serde_json::Value::Array(page_one).to_string()),
    );
    transport.insert(
        "GET",
        "https://danbooru.donmai.us/posts.json?tags=wolf&limit=200&page=b180",
        ReplayResponse::new(503, "page two down"),
    );
    let (result, items, observed) = stream_input(
        "https://danbooru.donmai.us/posts?tags=wolf",
        transport,
    )
    .await;
    assert!(result.is_ok(), "later page failure should warn and stop: {:?}", result.err());
    assert_eq!(items.len(), 180);
    assert_eq!(items[0].fields.get("_directory_format").map(String::as_str), Some("{category}/{search_tags}"));
    assert_eq!(items[0].fields.get("_archive_format").map(String::as_str), Some("t_{search_tags}_{id}"));
    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].url().ends_with("page=b180"));
}

#[tokio::test]
async fn moebooru_tag_search_streams_page_one_before_later_page_failure() {
    let mut transport = ReplayTransport::new();
    let page_one: Vec<serde_json::Value> = (1..=100)
        .map(|i| {
            json!({
                "id": i,
                "file_url": format!("https://files.yande.re/{i}.jpg"),
                "md5": format!("md5{i}"),
                "created_at": 1700000000,
                "rating": "s",
                "tags": "wolf",
                "width": 100,
                "height": 200,
                "source": ""
            })
        })
        .collect();
    transport.insert(
        "GET",
        "https://yande.re/post.json?tags=wolf&page=1&limit=100",
        ReplayResponse::new(200, serde_json::Value::Array(page_one).to_string()),
    );
    transport.insert(
        "GET",
        "https://yande.re/post.json?tags=wolf&page=2&limit=100",
        ReplayResponse::new(503, "page two down"),
    );
    let (result, items, observed) =
        stream_input("https://yande.re/post?tags=wolf", transport).await;
    assert!(result.is_ok(), "later page failure should warn and stop: {:?}", result.err());
    assert_eq!(items.len(), 100);
    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].url().contains("page=2"));
}

#[tokio::test]
async fn szurubooru_search_streams_page_one_before_later_page_failure() {
    let mut transport = ReplayTransport::new();
    let page_one: Vec<serde_json::Value> = (1..=100)
        .map(|i| {
            json!({
                "postId": i,
                "version": 1,
                "contentUrl": format!("/content/{i}.jpg"),
                "creationTime": "2026-01-01T00:00:00Z",
                "checksumMD5": format!("md5{i}"),
                "tags": []
            })
        })
        .collect();
    transport.insert(
        "GET",
        "https://booru.bcbnsfw.space/api/posts/?query=wolf&offset=0&limit=100",
        ReplayResponse::new(
            200,
            json!({"results": page_one}).to_string(),
        ),
    );
    transport.insert(
        "GET",
        "https://booru.bcbnsfw.space/api/posts/?query=wolf&offset=100&limit=100",
        ReplayResponse::new(503, "page two down"),
    );
    let (result, items, observed) = stream_input(
        "https://booru.bcbnsfw.space/posts?query=wolf",
        transport,
    )
    .await;
    assert!(result.is_ok(), "later page failure should warn and stop: {:?}", result.err());
    assert_eq!(items.len(), 100);
    let requests = observed.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].url().contains("offset=100"));
}
