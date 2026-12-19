use ald::cli::Cli;
use ald::config::RuntimeConfig;
use ald::extractor::{self, Ctx, Extraction};
use ald::http::{Client, HttpOptions, ReplayResponse, ReplayTransport};
use clap::Parser;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

fn temp_base_dir() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir()
        .join(format!("ald-api-contract-{}-{nanos}", std::process::id()))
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
        "ald-api-contract-config-{}-{nanos}.json",
        std::process::id()
    ));
    std::fs::write(&path, body).expect("write temp config");
    let config = RuntimeConfig::from_cli(&Cli::parse_from([
        "ald",
        "--ignore-config",
        "--no-input",
        "--config",
        path.to_str().unwrap(),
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
async fn luscious_contract_uses_complete_album_queries_and_metadata() {
    let album_url = "https://members.luscious.net/graphql/nobatch/?operationName=AlbumGet";
    let pictures_url =
        "https://members.luscious.net/graphql/nobatch/?operationName=AlbumListOwnPictures";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "POST",
        album_url,
        ReplayResponse::new(
            200,
            json!({
                "data": {
                    "album": {
                        "get": {
                            "id": "12345",
                            "title": "Sample Album",
                            "description": "Desc",
                            "created": 1700000000,
                            "created_by": {"display_name": "Alice"},
                            "language": {"title": "English"},
                            "tags": [{"text": "elf"}],
                            "genres": [{"title": "Fantasy"}],
                            "audiences": [{"title": "Everyone"}],
                            "cover": {"url": "https://cdn.luscious.net/cover.jpg"},
                            "content": {"title": "Manga"},
                            "number_of_pictures": 1,
                            "url": "/albums/sample_12345/"
                        }
                    }
                }
            })
            .to_string(),
        ),
    );
    transport.insert(
        "POST",
        pictures_url,
        ReplayResponse::new(
            200,
            json!({
                "data": {
                    "picture": {
                        "list": {
                            "info": {"page": 1, "has_next_page": false, "total_pages": 1},
                            "items": [{
                                "id": "88",
                                "title": "Page 1",
                                "created": 1700000001,
                                "url_to_original": "https://cdn.luscious.net/88.gif",
                                "url_to_video": "https://cdn.luscious.net/88.mp4",
                                "thumbnails": [{"url": "https://cdn.luscious.net/thumb.jpg"}],
                                "tags": [{"text": "tag1"}, {"text": "tag2"}],
                                "width": 100,
                                "height": 200
                            }]
                        }
                    }
                }
            })
            .to_string(),
        ),
    );
    let config = test_config();
    let (extraction, requests) =
        extract("https://luscious.net/albums/sample_12345/", &config, transport).await;
    assert_eq!(extraction.items.len(), 1);
    let item = &extraction.items[0];
    assert_eq!(item.url, "https://cdn.luscious.net/88.mp4");
    assert_eq!(item.fields.get("album_title").map(String::as_str), Some("Sample Album"));
    assert_eq!(item.fields.get("album_genres").map(String::as_str), Some("Fantasy"));
    assert_eq!(item.fields.get("album_tags").map(String::as_str), Some("elf"));
    assert_eq!(item.fields.get("tags").map(String::as_str), Some("tag1, tag2"));
    assert!(item
        .fields
        .get("date")
        .is_some_and(|date| date.starts_with("2023-11-14")));

    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url(), album_url);
    let body: Value = serde_json::from_str(&requests[0].body_text()).unwrap();
    assert_eq!(body["id"], 1);
    assert_eq!(body["operationName"], "AlbumGet");
    assert_eq!(body["variables"]["id"], "12345");
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("fragment AlbumStandard"));
    assert!(query.contains("number_of_pictures"));
    assert!(query.contains("last_viewed_picture"));

    let body: Value = serde_json::from_str(&requests[1].body_text()).unwrap();
    assert_eq!(body["operationName"], "AlbumListOwnPictures");
    assert_eq!(body["variables"]["input"]["filters"][0]["name"], "album_id");
    assert_eq!(body["variables"]["input"]["filters"][0]["value"], "12345");
    assert_eq!(body["variables"]["input"]["display"], "position");
    assert_eq!(body["variables"]["input"]["page"], 1);
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("PictureStandardWithoutAlbum"));
    assert!(query.contains("total_pages"));
}

#[tokio::test]
async fn px500_contract_sends_serialized_variables_and_full_v1_params() {
    let gql_url = "https://api.500px.com/graphql";
    let v1_url = "https://api.500px.com/v1/photos?expanded_user_info=true&include_tags=true&include_geo=true&include_equipment_info=true&vendor_photos=true&include_licensing=true&include_releases=true&liked_by=1&following_sample=100&image_size=4096&ids=12345";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "POST",
        gql_url,
        ReplayResponse::new(
            200,
            json!({
                "data": {
                    "user": {
                        "photos": {
                            "edges": [{
                                "cursor": "c1",
                                "node": {
                                    "id": "abc",
                                    "legacyId": "12345",
                                    "canonicalPath": "/photo/12345/sunset",
                                    "name": "Sunset",
                                    "width": 100,
                                    "height": 200,
                                    "images": [
                                        {"size": 33, "url": "https://img/33.jpg"},
                                        {"size": 35, "url": "https://img/35.jpg"}
                                    ],
                                    "photographer": {"id": "u1", "username": "alice"}
                                }
                            }],
                            "totalCount": 1,
                            "pageInfo": {"endCursor": "c1", "hasNextPage": false}
                        }
                    }
                }
            })
            .to_string(),
        ),
    );
    transport.insert(
        "GET",
        v1_url,
        ReplayResponse::new(
            200,
            json!({
                "photos": {
                    "12345": {
                        "id": 12345,
                        "name": "Sunset",
                        "description": "Nice",
                        "created_at": "2023-01-02T03:04:05Z",
                        "width": 100,
                        "height": 200,
                        "tags": ["sky", "sun"],
                        "user": {"id": 9, "username": "alice"},
                        "images": [
                            {"size": 35, "url": "https://img/35.jpg"},
                            {"size": 4096, "url": "https://img/4096.jpg"}
                        ]
                    }
                }
            })
            .to_string(),
        ),
    );
    let config = test_config();
    let (extraction, requests) = extract("https://500px.com/alice", &config, transport).await;
    assert_eq!(extraction.items.len(), 1);
    let item = &extraction.items[0];
    assert_eq!(item.url, "https://img/4096.jpg");
    assert_eq!(item.fields.get("description").map(String::as_str), Some("Nice"));
    assert_eq!(item.fields.get("tags").map(String::as_str), Some("sky, sun"));
    assert_eq!(item.fields.get("username").map(String::as_str), Some("alice"));
    assert_eq!(item.fields.get("date").map(String::as_str), Some("2023-01-02T03:04:05Z"));

    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url(), gql_url);
    let body: Value = serde_json::from_str(&requests[0].body_text()).unwrap();
    assert_eq!(body["operationName"], "OtherPhotosQuery");
    let variables = body["variables"].as_str().expect("variables is a JSON string");
    let variables: Value = serde_json::from_str(variables).unwrap();
    assert_eq!(variables["username"], "alice");
    assert_eq!(variables["pageSize"], 20);
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("fragment OtherPhotosPaginationContainer_user_RlXb8"));
    assert!(query.contains("followedByUsers"));
    assert_eq!(requests[1].url(), v1_url);
    assert_eq!(requests[1].header("Origin"), Some("https://500px.com"));
}

#[tokio::test]
async fn behance_contract_uses_complete_graphql_and_project_metadata() {
    let gql_url = "https://www.behance.net/v3/graphql";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "POST",
        gql_url,
        ReplayResponse::new(
            200,
            json!({
                "data": {
                    "user": {
                        "profileProjects": {
                            "pageInfo": {"endCursor": "c1", "hasNextPage": false},
                            "nodes": [{"url": "https://www.behance.net/gallery/555/demo"}]
                        }
                    }
                }
            })
            .to_string(),
        ),
    );
    let config = test_config();
    let (extraction, requests) = extract("https://www.behance.net/alice", &config, transport).await;
    assert_eq!(extraction.queue, vec!["https://www.behance.net/gallery/555/demo"]);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("X-BCP"), Some("4c34489d-914c-46cd-b44c-dfd0e661136d"));
    assert_eq!(requests[0].header("X-Requested-With"), Some("XMLHttpRequest"));
    let body: Value = serde_json::from_str(&requests[0].body_text()).unwrap();
    assert_eq!(body["variables"]["username"], "alice");
    assert_eq!(body["variables"]["after"], "MAo=");
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("fragment sourceFileFields"));
    assert!(query.contains("isPinnedToSubscriptionOverview"));
    assert!(query.contains("fragment OwnerFields"));

    let page_url = "https://www.behance.net/gallery/555/a";
    let store = json!({
        "project": {
            "project": {
                "id": 555,
                "name": "Demo",
                "description": "Desc",
                "publishedOn": 1700000000,
                "owners": [{"displayName": "Alice"}],
                "tags": [{"title": "tag"}],
                "modules": [
                    {
                        "__typename": "ImageModule",
                        "imageSizes": {"allAvailable": [
                            {"url": "https://mir.behance.net/project_modules/disp/1.jpg"},
                            {"url": "https://mir.behance.net/project_modules/source/1.png"}
                        ]}
                    },
                    {
                        "__typename": "TextModule",
                        "text": "ignored by default"
                    }
                ]
            }
        }
    });
    let html = format!(
        r#"<html><body><script id="beconfig-store_state">{}</script></body></html>"#,
        store
    );
    let mut transport = ReplayTransport::new();
    transport.insert("GET", page_url, ReplayResponse::new(200, html));
    let (extraction, _) = extract(
        "https://www.behance.net/gallery/555/Demo",
        &config,
        transport,
    )
    .await;
    assert_eq!(extraction.items.len(), 1);
    let item = &extraction.items[0];
    assert_eq!(item.url, "https://mir.behance.net/project_modules/source/1.png");
    assert_eq!(item.fields.get("owners").map(String::as_str), Some("Alice"));
    assert_eq!(item.fields.get("tags").map(String::as_str), Some("tag"));
    assert_eq!(item.fields.get("module").map(String::as_str), Some("image"));
    assert!(item.fields.get("date").is_some_and(|date| date.starts_with("2023-11-14")));

    let text_config = config_from_json(r#"{"extractor":{"behance":{"modules":["image","text"]}}}"#);
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        page_url,
        ReplayResponse::new(
            200,
            format!(
                r#"<html><body><script id="beconfig-store_state">{}</script></body></html>"#,
                store
            ),
        ),
    );
    let (extraction, _) = extract(
        "https://www.behance.net/gallery/555/Demo",
        &text_config,
        transport,
    )
    .await;
    assert_eq!(extraction.items.len(), 2);
    assert_eq!(extraction.items[1].url, "text:ignored by default");
    assert_eq!(extraction.items[1].fields.get("module").map(String::as_str), Some("text"));
}

#[tokio::test]
async fn scrolller_contract_uses_admin_headers_and_is_nsfw_variables() {
    let admin = "https://api.scrolller.com/admin";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "POST",
        admin,
        ReplayResponse::new(
            200,
            json!({
                "data": {
                    "getPost": {
                        "id": 999,
                        "url": "/mountain-vista-a1b2c3d4e5",
                        "title": "Vista",
                        "subredditTitle": "Landscapes",
                        "username": "alice",
                        "isNsfw": false,
                        "blurredMediaSources": [],
                        "mediaSources": [
                            {"url": "https://cdn.scrolller.com/opt.jpg", "width": 1920, "height": 1080, "isOptimized": true},
                            {"url": "https://cdn.scrolller.com/orig.jpg", "width": 1920, "height": 1080, "isOptimized": false}
                        ]
                    }
                }
            })
            .to_string(),
        ),
    );
    let config = test_config();
    let (extraction, requests) = extract(
        "https://scrolller.com/mountain-vista-a1b2c3d4e5",
        &config,
        transport,
    )
    .await;
    assert_eq!(extraction.items.len(), 1);
    let item = &extraction.items[0];
    assert_eq!(item.url, "https://cdn.scrolller.com/orig.jpg");
    assert_eq!(item.fields.get("subredditTitle").map(String::as_str), Some("Landscapes"));
    assert_eq!(item.fields.get("user").map(String::as_str), Some("alice"));
    assert_eq!(item.fields.get("isNsfw").map(String::as_str), Some("false"));
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.header("Content-Type"), Some("application/json"));
    assert_eq!(request.header("Origin"), Some("https://scrolller.com"));
    assert_eq!(request.header("Sec-Fetch-Dest"), Some("empty"));
    assert_eq!(request.header("Sec-Fetch-Mode"), Some("cors"));
    assert_eq!(request.header("Sec-Fetch-Site"), Some("same-site"));
    let body: Value = serde_json::from_str(&request.body_text()).unwrap();
    assert!(body.get("operationName").is_none());
    assert_eq!(body["variables"]["url"], "/mountain-vista-a1b2c3d4e5");
    assert!(body["authorization"].is_null());
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("blurredMediaSources"));
    assert!(query.contains("isNsfw"));
    assert!(!query.contains("$nsfw"));

    let subreddit_url = "https://scrolller.com/r/Landscapes?filter=pictures";
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "POST",
        admin,
        [
            ReplayResponse::new(
                200,
                json!({
                    "data": {
                        "getSubreddit": {
                            "id": 7,
                            "isNsfw": false,
                            "children": {
                                "iterator": "next-page",
                                "items": [{
                                    "id": 42,
                                    "title": "Post",
                                    "subredditTitle": "Landscapes",
                                    "mediaSources": [
                                        {"url": "https://cdn.scrolller.com/a.jpg", "width": 100, "isOptimized": false}
                                    ]
                                }]
                            }
                        }
                    }
                })
                .to_string(),
            ),
            ReplayResponse::new(
                200,
                json!({
                    "data": {
                        "getSubredditChildren": {
                            "iterator": "",
                            "items": []
                        }
                    }
                })
                .to_string(),
            ),
        ],
    );
    let (extraction, requests) = extract(subreddit_url, &config, transport).await;
    assert_eq!(extraction.items.len(), 1);
    assert_eq!(requests.len(), 2);
    let first_body: Value = serde_json::from_str(&requests[0].body_text()).unwrap();
    assert_eq!(first_body["variables"]["url"], "/r/Landscapes");
    assert_eq!(first_body["variables"]["filter"], "PICTURE");
    assert_eq!(first_body["variables"]["limit"], 50);
    let body: Value = serde_json::from_str(&requests[1].body_text()).unwrap();
    assert_eq!(body["variables"]["iterator"], "next-page");
    assert_eq!(body["variables"]["isNsfw"], false);
    assert_eq!(body["variables"]["limit"], 50);
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("$isNsfw: Boolean"));
    assert!(query.contains("isNsfw: $isNsfw"));
}

#[tokio::test]
async fn mangapark_contract_and_chapter_metadata() {
    let apo = "https://mangapark.net/apo/";
    let mut transport = ReplayTransport::new();
    transport.insert(
        "POST",
        apo,
        ReplayResponse::new(
            200,
            json!({
                "data": {
                    "get_comicChapterList": [{
                        "data": {
                            "id": "98765",
                            "dname": "Ch. 1",
                            "title": "",
                            "lang": "en",
                            "urlPath": "/title/12345-aria/98765-en-ch.1",
                            "srcTitle": "src",
                            "sourceId": 1,
                            "dateCreate": 1700000000000u64
                        }
                    }]
                }
            })
            .to_string(),
        ),
    );
    let config = test_config();
    let (extraction, requests) = extract("https://mangapark.net/title/12345-aria", &config, transport).await;
    assert_eq!(
        extraction.queue,
        vec!["https://mangapark.net/title/12345-aria/98765-en-ch.1"]
    );
    let body: Value = serde_json::from_str(&requests[0].body_text()).unwrap();
    assert_eq!(body["operationName"], "Get_comicChapterList");
    assert_eq!(body["variables"]["comicId"], "12345");
    assert!(body["query"].as_str().unwrap().contains("get_comicChapterList"));
    assert_eq!(requests[0].header("Referer"), Some("https://mangapark.net"));

    let chapter_url = "https://mangapark.net/title/12345-aria/98765-en-ch.1";
    let mut transport = ReplayTransport::new();
    transport.insert_sequence(
        "POST",
        apo,
        [
            ReplayResponse::new(
                200,
                json!({
                    "data": {
                        "get_chapterNode": {
                            "data": {
                                "id": "98765",
                                "dname": "Vol.2 Ch.15.5: The Finale",
                                "lang": "en",
                                "sourceId": 1,
                                "srcTitle": "Source",
                                "dateCreate": 1700000000000u64,
                                "comicNode": {"id": "12345"},
                                "imageFile": {"urlList": [
                                    "https://cdn.mangapark.net/1.jpg",
                                    "https://cdn.mangapark.net/2.png"
                                ]}
                            }
                        }
                    }
                })
                .to_string(),
            ),
            ReplayResponse::new(
                200,
                json!({
                    "data": {
                        "get_comicNode": {
                            "data": {
                                "id": "12345",
                                "name": "Aria",
                                "artists": ["Artist"],
                                "authors": ["Author"],
                                "genres": ["Fantasy"]
                            }
                        }
                    }
                })
                .to_string(),
            ),
        ],
    );
    let (extraction, requests) = extract(chapter_url, &config, transport).await;
    assert_eq!(extraction.items.len(), 2);
    let item = &extraction.items[0];
    assert_eq!(item.url, "https://cdn.mangapark.net/1.jpg");
    assert_eq!(item.fields.get("manga").map(String::as_str), Some("Aria"));
    assert_eq!(item.fields.get("artist").map(String::as_str), Some("Artist"));
    assert_eq!(item.fields.get("author").map(String::as_str), Some("Author"));
    assert_eq!(item.fields.get("genre").map(String::as_str), Some("Fantasy"));
    assert_eq!(item.fields.get("volume").map(String::as_str), Some("2"));
    assert_eq!(item.fields.get("chapter").map(String::as_str), Some("15"));
    assert_eq!(item.fields.get("chapter_minor").map(String::as_str), Some(".5"));
    assert_eq!(item.fields.get("title").map(String::as_str), Some("The Finale"));
    assert_eq!(item.fields.get("language").map(String::as_str), Some("English"));
    assert!(item.fields.get("date").is_some_and(|date| date.starts_with("2023-11-14")));
    assert_eq!(item.fields.get("source").map(String::as_str), Some("Source"));
    assert_eq!(item.fields.get("source_id").map(String::as_str), Some("1"));
    assert!(requests[0].body_text().contains("Get_chapterNode"));
    assert!(requests[0].body_text().contains("imageFile"));
    assert!(requests[1].body_text().contains("Get_comicNode"));
}

#[tokio::test]
async fn civitai_contract_matches_trpc_defaults_and_payloads() {
    let image_url = {
        let mut url = Url::parse("https://civitai.com/api/trpc/image.get").unwrap();
        let input = json!({"json": {"id": 777}});
        url.query_pairs_mut().append_pair("input", &input.to_string());
        url.to_string()
    };
    let image = json!({
        "id": 777,
        "url": "11111111-2222-3333-4444-555555555555",
        "mimeType": "image/jpeg",
        "type": "image",
        "width": 100,
        "height": 200,
        "createdAt": "2024-01-02T03:04:05Z",
        "user": {"id": 55, "username": "alice"},
        "stats": {"likeCount": 5}
    });
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        &image_url,
        ReplayResponse::new(
            200,
            json!({"result": {"data": {"json": image}}}).to_string(),
        ),
    );
    let config = test_config();
    let (extraction, requests) = extract("https://civitai.com/images/777", &config, transport).await;
    assert_eq!(extraction.items.len(), 1);
    let item = &extraction.items[0];
    assert_eq!(
        item.url,
        "https://image.civitai.com/xG1nkqKTMzGDvpLrqFT7WA/11111111-2222-3333-4444-555555555555/original=true/777.jpeg"
    );
    assert_eq!(item.fields.get("username").map(String::as_str), Some("alice"));
    assert_eq!(item.fields.get("width").map(String::as_str), Some("100"));
    assert_eq!(item.fields.get("createdAt").map(String::as_str), Some("2024-01-02T03:04:05Z"));
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    assert_eq!(requests[0].header("x-client-version"), Some("5.0.1386"));
    assert_eq!(requests[0].header("x-client"), Some("web"));
    assert_eq!(requests[0].header("x-fingerprint"), Some("undefined"));
    assert!(requests[0]
        .header("x-client-date")
        .is_some_and(|value| value.chars().all(|c| c.is_ascii_digit())));

    let user_params = json!({
        "json": {
            "useIndex": true,
            "period": "AllTime",
            "sort": "Newest",
            "withMeta": false,
            "fromPlatform": false,
            "browsingLevel": 31,
            "include": ["cosmetics"],
            "username": "alice",
            "types": ["image"],
            "tags": [1, 2],
            "cursor": null
        },
        "meta": {"values": {"cursor": ["undefined"]}}
    });
    let user_url = {
        let mut url = Url::parse("https://civitai.com/api/trpc/image.getInfinite").unwrap();
        url.query_pairs_mut().append_pair("input", &user_params.to_string());
        url.to_string()
    };
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        &user_url,
        ReplayResponse::new(
            200,
            json!({"result": {"data": {"json": {"items": [image], "nextCursor": null}}}}).to_string(),
        ),
    );
    let (extraction, requests) = extract(
        "https://civitai.com/user/alice/images?tags=1&tags=2",
        &config,
        transport,
    )
    .await;
    assert_eq!(extraction.items.len(), 1);
    assert_eq!(requests.len(), 1);
    let actual_url = Url::parse(requests[0].url()).unwrap();
    let actual_input: Value = serde_json::from_str(
        actual_url
            .query_pairs()
            .find(|(key, _)| key == "input")
            .map(|(_, value)| value.into_owned())
            .unwrap()
            .as_str(),
    )
    .unwrap();
    assert_eq!(actual_input, user_params);
}
