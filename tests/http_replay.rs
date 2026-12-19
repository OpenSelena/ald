use ald::cli::Cli;
use ald::config::RuntimeConfig;
use ald::extractor::{self, Ctx, MediaItem};
use ald::http::{Client, HttpOptions, ReplayResponse, ReplayTransport};
use clap::Parser;
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};

const FIXTURE: &str = include_str!("fixtures/http_replay.json");

#[derive(Debug, Deserialize)]
struct ReplayFixture {
    schema_version: u32,
    provenance: FixtureProvenance,
    responses: Vec<RecordedResponse>,
    cases: Vec<ReplayCase>,
}

#[derive(Debug, Deserialize)]
struct FixtureProvenance {
    description: String,
    source: String,
    recorded_at: String,
}

#[derive(Debug, Deserialize)]
struct RecordedResponse {
    method: String,
    url: String,
    status: u16,
    headers: Vec<RecordedHeader>,
    body: String,
    #[serde(default)]
    synthetic: bool,
}

#[derive(Debug, Deserialize)]
struct RecordedHeader {
    name: String,
    value: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ReplayCase {
    name: String,
    input: String,
    expected_category: String,
    expectation: Expectation,
    #[serde(default)]
    error_contains: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Expectation {
    Populated,
    Empty,
    Error,
}

#[derive(Debug)]
struct CollectedExtraction {
    items: Vec<MediaItem>,
    queue: Vec<String>,
}

#[derive(Debug)]
enum ExtractionOutcome {
    Populated(CollectedExtraction),
    Empty,
    Failed(String),
}

fn load_fixture() -> ReplayFixture {
    serde_json::from_str(FIXTURE).expect("replay fixture is valid JSON")
}

fn replay_transport(responses: &[RecordedResponse]) -> ReplayTransport {
    let mut transport = ReplayTransport::new();
    for response in responses {
        let mut recorded = ReplayResponse::new(response.status, response.body.clone());
        for header in &response.headers {
            recorded = recorded.with_header(header.name.clone(), header.value.clone());
        }
        let previous = transport.insert(&response.method, &response.url, recorded);
        assert!(
            previous.is_none(),
            "duplicate replay response for {} {}",
            response.method,
            response.url
        );
    }
    transport
}

fn temp_base_dir(tag: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir()
        .join(format!("ald-http-replay-{tag}-{}-{nanos}", std::process::id()))
        .display()
        .to_string()
}

fn test_config() -> RuntimeConfig {
    let base_dir = temp_base_dir("extract");
    RuntimeConfig::from_cli(&Cli::parse_from([
        "ald",
        "--ignore-config",
        "--no-input",
        "-d",
        base_dir.as_str(),
    ]))
    .expect("test configuration")
}

fn cli_with_mode(mode: &[&str], url: &str, base_dir: &str) -> Cli {
    let mut args = vec![
        "ald".to_string(),
        "--ignore-config".to_string(),
        "--no-input".to_string(),
        "--retries".to_string(),
        "0".to_string(),
    ];
    args.extend(mode.iter().map(|flag| (*flag).to_string()));
    args.extend(["-d".to_string(), base_dir.to_string(), url.to_string()]);
    Cli::parse_from(args)
}

async fn extract_case(
    case: &ReplayCase,
    transport: ReplayTransport,
) -> Result<ExtractionOutcome, String> {
    let resolved = extractor::resolve_input(&case.input)
        .map_err(|err| format!("{}: failed to resolve {}: {err:#}", case.name, case.input))?
        .ok_or_else(|| format!("{}: no extractor for {}", case.name, case.input))?;
    if resolved.category != case.expected_category {
        return Err(format!(
            "{}: wrong fallback or extractor for {}: expected {}, actual {}",
            case.name, case.input, case.expected_category, resolved.category
        ));
    }
    if resolved.extractor.category() != case.expected_category {
        return Err(format!(
            "{}: resolved extractor category {} does not match dispatcher category {}",
            case.name,
            resolved.extractor.category(),
            case.expected_category
        ));
    }

    let client = Client::with_replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    )
    .map_err(|err| format!("{}: failed to build replay client: {err:#}", case.name))?;
    let config = test_config();
    let ctx = Ctx {
        client: &client,
        config: &config,
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = resolved
        .extractor
        .extract_stream(&ctx, resolved.url.clone(), tx)
        .await;
    let mut items = Vec::new();
    while let Ok(item) = rx.try_recv() {
        items.push(item);
    }

    let outcome = match result {
        Err(err) => ExtractionOutcome::Failed(format!("{err:#}")),
        Ok(queue) => {
            if items.is_empty() && queue.is_empty() {
                ExtractionOutcome::Empty
            } else {
                ExtractionOutcome::Populated(CollectedExtraction { items, queue })
            }
        }
    };

    match (case.expectation, &outcome) {
        (Expectation::Populated, ExtractionOutcome::Populated(collected)) => {
            if collected.items.is_empty() {
                Err(format!(
                    "{}: populated fixture returned zero items ({} queued)",
                    case.name,
                    collected.queue.len()
                ))
            } else {
                Ok(outcome)
            }
        }
        (Expectation::Populated, ExtractionOutcome::Empty) => Err(format!(
            "{}: populated fixture returned zero items",
            case.name
        )),
        (Expectation::Populated, ExtractionOutcome::Failed(err)) => Err(format!(
            "{}: populated fixture failed extraction: {err}",
            case.name
        )),
        (Expectation::Empty, ExtractionOutcome::Empty) => Ok(outcome),
        (Expectation::Empty, ExtractionOutcome::Populated(collected)) => Err(format!(
            "{}: expected explicit empty outcome, got {} item(s) and {} queued URL(s)",
            case.name,
            collected.items.len(),
            collected.queue.len()
        )),
        (Expectation::Empty, ExtractionOutcome::Failed(err)) => Err(format!(
            "{}: expected explicit empty outcome, extraction failed: {err}",
            case.name
        )),
        (Expectation::Error, ExtractionOutcome::Failed(err)) => {
            if let Some(fragment) = case.error_contains.as_deref() {
                if !err.contains(fragment) {
                    return Err(format!(
                        "{}: extraction error '{err}' did not contain '{fragment}'",
                        case.name
                    ));
                }
            }
            Ok(outcome)
        }
        (Expectation::Error, ExtractionOutcome::Empty) => Err(format!(
            "{}: expected extraction error but extractor swallowed it and returned empty",
            case.name
        )),
        (Expectation::Error, ExtractionOutcome::Populated(_)) => Err(format!(
            "{}: expected extraction error but extractor returned items",
            case.name
        )),
    }
}

#[test]
fn replay_fixture_is_public_and_covers_required_outcomes() {
    let fixture = load_fixture();
    assert_eq!(fixture.schema_version, 1);
    assert_eq!(fixture.provenance.source, "https://e621.net");
    assert!(!fixture.provenance.recorded_at.is_empty());
    assert!(fixture.provenance.description.contains("no cookies"));
    assert!(fixture.provenance.description.contains("synthetic"));
    assert!(!fixture.responses.is_empty());
    let synthetic: Vec<_> = fixture
        .responses
        .iter()
        .filter(|response| response.synthetic)
        .collect();
    assert_eq!(synthetic.len(), 1);
    assert!(synthetic[0].url.contains("tags=emsibap"));
    for response in &fixture.responses {
        for header in &response.headers {
            assert!(
                header.name.eq_ignore_ascii_case("content-type"),
                "unexpected recorded header {}",
                header.name
            );
        }
    }
    for expectation in [Expectation::Populated, Expectation::Empty, Expectation::Error] {
        assert!(
            fixture.cases.iter().any(|case| case.expectation == expectation),
            "missing fixture case for {expectation:?}"
        );
    }
}

#[tokio::test]
async fn recorded_http_fixture_runs_through_streaming_extraction_seam() {
    let fixture = load_fixture();
    let transport = replay_transport(&fixture.responses);
    let mut entries = 0;
    for case in &fixture.cases {
        let outcome = extract_case(case, transport.clone())
            .await
            .unwrap_or_else(|err| panic!("{err}"));
        match (case.expectation, &outcome) {
            (Expectation::Populated, ExtractionOutcome::Populated(collected)) => {
                assert_eq!(collected.items.len(), 1);
                assert_eq!(
                    collected.items[0].url,
                    "https://static1.e621.net/data/15/17/1517d432fedcd82421170f538b4a8679.jpg"
                );
                assert_eq!(
                    collected.items[0]
                        .fields
                        .get("category")
                        .map(String::as_str),
                    Some("e621")
                );
                entries += collected.items.len();
            }
            (Expectation::Empty, ExtractionOutcome::Empty) => {}
            (Expectation::Error, ExtractionOutcome::Failed(err)) => {
                assert!(err.contains("404"), "unexpected error: {err}");
                entries += 1;
            }
            other => panic!("unexpected validated outcome for {}: {other:?}", case.name),
        }
    }
    assert_eq!(entries, 2);
}

#[tokio::test]
async fn populated_fixture_yielding_zero_items_fails_test_semantics() {
    let case = ReplayCase {
        name: "populated but empty".into(),
        input: "https://e621.net/posts/6933322".into(),
        expected_category: "e621".into(),
        expectation: Expectation::Populated,
        error_contains: None,
    };
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://e621.net/posts/6933322.json",
        ReplayResponse::new(200, "[]"),
    );
    let err = extract_case(&case, transport)
        .await
        .expect_err("populated fixture yielding zero items must fail");
    assert!(err.contains("zero items"), "unexpected error: {err}");
}

#[tokio::test]
async fn wrong_fallback_fails_test_semantics() {
    let case = ReplayCase {
        name: "misrouted fallback".into(),
        input: "https://example.com/gallery/page".into(),
        expected_category: "e621".into(),
        expectation: Expectation::Empty,
        error_contains: None,
    };
    let err = extract_case(&case, ReplayTransport::new())
        .await
        .expect_err("wrong fallback category must fail");
    assert!(err.contains("wrong fallback"), "unexpected error: {err}");
    assert!(err.contains("actual generic"), "unexpected error: {err}");
}

#[tokio::test]
async fn swallowed_extraction_error_fails_test_semantics() {
    let case = ReplayCase {
        name: "swallowed error".into(),
        input: "https://e621.net/posts/6933322".into(),
        expected_category: "e621".into(),
        expectation: Expectation::Error,
        error_contains: None,
    };
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://e621.net/posts/6933322.json",
        ReplayResponse::new(200, "[]"),
    );
    let err = extract_case(&case, transport)
        .await
        .expect_err("extractor swallowing an error into an empty result must fail");
    assert!(err.contains("swallowed"), "unexpected error: {err}");
}

#[tokio::test]
async fn replay_client_never_falls_back_to_network_for_unrecorded_requests() {
    let client = Client::with_replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        ReplayTransport::new(),
    )
    .expect("replay client");
    let url = "https://e621.net/posts/6933322.json";
    let checks: Vec<Result<(), String>> = vec![
        client.get_text(url, &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
        client.get_json(url, &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
        client.get_bytes(url, &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
        client.head(url, &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
        client.redirect_location(url, &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
        client.head_no_redirect(url, &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
        client.get_text_status(url, &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
        client.post_json(url, &serde_json::json!({}), &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
        client.post_form(url, &[], &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
        client.post_no_redirect(url, &[]).await.map(|_| ()).map_err(|e| format!("{e:#}")),
    ];
    for result in checks {
        let err = result.expect_err("unrecorded replay request must fail");
        assert!(
            err.contains("no recorded HTTP response"),
            "unexpected error: {err}"
        );
    }
    let raw_err = client.raw().expect_err("raw network client must be blocked in replay mode");
    assert!(format!("{raw_err:#}").contains("network access is disabled"));
    let verify_err = client
        .client_with_verify(false)
        .expect_err("verify client must be blocked in replay mode");
    assert!(format!("{verify_err:#}").contains("network access is disabled"));
}

#[tokio::test]
async fn replay_redirect_location_falls_back_to_get_when_head_is_missing() {
    let mut transport = ReplayTransport::new();
    transport.insert(
        "GET",
        "https://example.com/short",
        ReplayResponse::new(302, "").with_header("Location", "https://example.com/target"),
    );
    let client = Client::with_replay(
        HttpOptions {
            retries: 0,
            ..Default::default()
        },
        transport,
    )
    .expect("replay client");
    let (status, location) = client
        .redirect_location("https://example.com/short", &[])
        .await
        .expect("GET fallback replay");
    assert_eq!(status, 302);
    assert_eq!(location.as_deref(), Some("https://example.com/target"));
}

#[tokio::test]
async fn replay_blocks_download_network_access() {
    let fixture = load_fixture();
    let transport = replay_transport(&fixture.responses);
    let base_dir = temp_base_dir("download-blocked");
    let cli = cli_with_mode(&[], "https://e621.net/posts/6933322", &base_dir);
    let err = match ald::app::run_with_replay(cli, transport).await {
        Ok(()) => panic!("download must not access the network in replay mode"),
        Err(err) => err,
    };
    let code = err
        .downcast_ref::<ald::app::ExitCodeError>()
        .map(|exit| exit.0);
    assert_eq!(code, Some(1), "error: {err:#}");
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn queued_child_failure_fails_command_status() {
    let fixture = load_fixture();
    let transport = replay_transport(&fixture.responses);
    let base_dir = temp_base_dir("queued-failure");
    for mode in [Vec::<&str>::new(), vec!["-s"], vec!["-g"]] {
        let cli = cli_with_mode(&mode, "https://e621.net/artists/54632", &base_dir);
        let err = match ald::app::run_with_replay(cli, transport.clone()).await {
            Ok(()) => panic!("queued child failure must fail command in {mode:?} mode"),
            Err(err) => err,
        };
        let code = err
            .downcast_ref::<ald::app::ExitCodeError>()
            .map(|exit| exit.0);
        assert_eq!(code, Some(1), "mode {mode:?} error: {err:#}");
    }
}

#[tokio::test]
async fn legitimately_empty_resource_is_successful_command_outcome() {
    let fixture = load_fixture();
    let transport = replay_transport(&fixture.responses);
    let base_dir = temp_base_dir("empty-success");
    for mode in [Vec::<&str>::new(), vec!["-s"], vec!["-g"]] {
        let cli = cli_with_mode(
            &mode,
            "https://e621.net/posts?tags=ald_nonexistent_tag_zzzz",
            &base_dir,
        );
        ald::app::run_with_replay(cli, transport.clone())
            .await
            .unwrap_or_else(|err| panic!("empty resource failed in {mode:?} mode: {err:#}"));
    }
}
