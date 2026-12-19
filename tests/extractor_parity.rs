use ald::extractor;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

const FIXTURE: &str = include_str!("fixtures/gallerydl-1.32.22-parity.json");
const DEFERRED: &str = include_str!("fixtures/parity_deferred_routing.txt");

#[derive(Debug, Deserialize)]
struct Fixture {
    schema_version: u32,
    gallery_dl_version: String,
    provenance: Provenance,
    routing_cases: Vec<RoutingCase>,
    config_options: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct Provenance {
    generator: String,
    routing_cases: String,
    config_options: String,
}

#[derive(Debug, Deserialize)]
struct RoutingCase {
    suite: String,
    url: String,
    python_class: Option<String>,
    python_category: Option<PythonCategory>,
    expected_ald_category: String,
    source: String,
    line: usize,
}

#[derive(Debug, Deserialize)]
struct PythonCategory {
    base: String,
    category: String,
    subcategory: String,
}

fn fixture() -> Fixture {
    serde_json::from_str(FIXTURE).expect("fixture JSON is valid")
}

fn deferred_suites() -> BTreeSet<String> {
    DEFERRED
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            line.split_whitespace()
                .next()
                .expect("deferred line has suite")
                .to_string()
        })
        .collect()
}

fn registered_categories() -> BTreeSet<&'static str> {
    extractor::list()
        .into_iter()
        .map(|(category, _)| category)
        .collect()
}

fn category_prefix<'a>(url: &'a str, categories: &BTreeSet<&str>) -> Option<&'a str> {
    url.split_once(':')
        .and_then(|(prefix, _)| categories.contains(prefix).then_some(prefix))
}

#[test]
fn resolves_explicit_category_prefix_to_chosen_extractor() {
    let resolved = extractor::resolve_input("twitter:https://x.com/alice/status/123")
        .expect("valid input")
        .expect("matching extractor");

    assert_eq!(resolved.category, "twitter");
    assert_eq!(resolved.extractor.category(), "twitter");
    assert_eq!(resolved.url.as_str(), "https://x.com/alice/status/123");
    assert_eq!(resolved.normalized_url.as_str(), "https://x.com/alice/status/123");
}

#[test]
fn resolves_scheme_less_prefixed_urls_and_preserves_special_schemes() {
    let smugmug = extractor::resolve_input("smugmug:www.sitkapics.com/TREES-and-TRAILS/")
        .unwrap()
        .expect("smugmug prefix resolves");
    assert_eq!(smugmug.category, "smugmug");
    assert_eq!(
        smugmug.url.as_str(),
        "https://www.sitkapics.com/TREES-and-TRAILS/"
    );
    assert_eq!(
        smugmug.normalized_url.as_str(),
        "https://www.sitkapics.com/TREES-and-TRAILS/"
    );

    let oauth = extractor::resolve_input("oauth:pixiv").unwrap().unwrap();
    assert_eq!(oauth.category, "oauth");
    assert_eq!(oauth.url.as_str(), "oauth:pixiv");
    assert_eq!(oauth.normalized_url.as_str(), "oauth:pixiv");

    let recursive = extractor::resolve_input("recursive:https://example.com/list")
        .unwrap()
        .unwrap();
    assert_eq!(recursive.category, "recursive");
    assert_eq!(recursive.url.as_str(), "recursive:https://example.com/list");
    assert_eq!(recursive.normalized_url.as_str(), "https://example.com/list");

    let noop = extractor::resolve_input("noop").unwrap().unwrap();
    assert_eq!(noop.category, "noop");
    assert_eq!(noop.normalized_url.as_str(), "noop://");

    let album = extractor::resolve_input("smugmug:album:6VRT8G").unwrap().unwrap();
    assert_eq!(album.category, "smugmug");
    assert_eq!(album.url.as_str(), "smugmug:album:6VRT8G");
    assert_eq!(album.normalized_url.as_str(), "smugmug:album:6VRT8G");
}

#[test]
fn category_prefix_dispatch_works_for_every_registered_category() {
    for (category, _) in extractor::list() {
        let input = format!("{category}:https://example.com/path");
        let resolved = extractor::resolve_input(&input)
            .unwrap_or_else(|err| panic!("failed to resolve {input}: {err}"))
            .unwrap_or_else(|| panic!("no extractor resolved for {input}"));
        assert_eq!(resolved.category, category, "input: {input}");
        assert_eq!(resolved.extractor.category(), category, "input: {input}");
        assert_eq!(
            resolved.normalized_url.as_str(),
            "https://example.com/path",
            "input: {input}"
        );
        let actual_url = resolved.url.as_str();
        if matches!(
            category,
            "noop" | "recursive" | "jschan" | "lynxchan" | "myportfolio"
        ) {
            assert_eq!(actual_url, input, "input: {input}");
        } else {
            assert_eq!(actual_url, "https://example.com/path", "input: {input}");
        }
    }
}

#[test]
fn fixture_matches_pinned_baseline() {
    let fixture = fixture();
    assert_eq!(fixture.schema_version, 1);
    assert_eq!(fixture.gallery_dl_version, "1.32.22");
    assert_eq!(
        fixture.provenance.generator,
        "scripts/generate_gallerydl_parity_fixture.py"
    );
    assert_eq!(fixture.provenance.routing_cases, "test/results/*.py");
    assert_eq!(
        fixture.provenance.config_options,
        "gallery_dl/extractor/*.py"
    );
    assert!(fixture.routing_cases.len() >= 3000);
    assert!(fixture.routing_cases.iter().any(|case| case.url.starts_with("blogger:")));
    assert!(fixture.routing_cases.iter().all(|case| {
        !case.suite.is_empty()
            && !case.url.is_empty()
            && !case.expected_ald_category.is_empty()
            && case.source.starts_with("test/results/")
            && case.line > 0
    }));
    assert!(fixture.routing_cases.iter().any(|case| {
        case.python_class.is_some() && case.python_category.is_some()
    }));
    let instagram_user = fixture
        .routing_cases
        .iter()
        .find(|case| {
            case.python_class
                .as_deref()
                .is_some_and(|class| class.ends_with("InstagramUserExtractor"))
        })
        .expect("fixture includes Instagram user cases");
    let python_category = instagram_user
        .python_category
        .as_ref()
        .expect("Instagram user case has category metadata");
    assert_eq!(python_category.base, "");
    assert_eq!(python_category.category, "instagram");
    assert_eq!(python_category.subcategory, "user");
    assert!(fixture
        .config_options
        .get("twitter")
        .is_some_and(|options| options.iter().any(|option| option == "retweets")));
    assert!(fixture
        .config_options
        .get("instagram")
        .is_some_and(|options| options.iter().any(|option| option == "videos")));
    for (module, option) in [
        ("mangadex", "ratings"),
        ("mangadex", "api-parameters"),
        ("reddit", "comments"),
        ("reddit", "morecomments"),
        ("bunkr", "tlds"),
        ("oauth", "api-key"),
        ("oauth", "api-secret"),
    ] {
        assert!(
            fixture
                .config_options
                .get(module)
                .is_some_and(|options| options.iter().any(|item| item == option)),
            "missing config option {module}.{option}"
        );
    }
    assert!(fixture.routing_cases.iter().all(|case| {
        case.python_class
            .as_deref()
            .is_none_or(|class| class.contains('.') && class.ends_with("Extractor"))
    }));
}

#[test]
fn gallery_dl_prefixed_cases_resolve_to_intended_category() {
    let fixture = fixture();
    let categories = registered_categories();
    let mut checked = 0;
    for case in &fixture.routing_cases {
        if category_prefix(&case.url, &categories).is_none() {
            continue;
        }
        let resolved = extractor::resolve_input(&case.url)
            .unwrap_or_else(|err| panic!("{}:{} failed: {err}", case.source, case.line))
            .unwrap_or_else(|| panic!("{}:{} did not resolve", case.source, case.line));
        assert_eq!(
            resolved.category, case.expected_ald_category,
            "{}:{} url {}",
            case.source, case.line, case.url
        );
        assert_eq!(
            resolved.extractor.category(),
            case.expected_ald_category,
            "{}:{} url {}",
            case.source,
            case.line,
            case.url
        );
        assert!(
            !resolved.extractor.name().is_empty(),
            "{}:{} url {} selected unnamed extractor",
            case.source,
            case.line,
            case.url
        );
        checked += 1;
    }
    assert!(checked >= 39, "expected fixture prefix cases, checked {checked}");
}

#[test]
fn routing_fixture_enforces_non_deferred_suites() {
    let fixture = fixture();
    let deferred = deferred_suites();
    let categories = registered_categories();
    let fixture_suites: BTreeSet<&str> = fixture
        .routing_cases
        .iter()
        .map(|case| case.suite.as_str())
        .collect();
    for suite in &deferred {
        assert!(
            fixture_suites.contains(suite.as_str()),
            "deferred suite '{suite}' is not present in the fixture"
        );
    }

    let mut checked = 0;
    let mut failures = Vec::new();
    for case in &fixture.routing_cases {
        if deferred.contains(&case.suite) {
            continue;
        }
        if category_prefix(&case.url, &categories).is_some() {
            // Prefix cases are enforced unconditionally by the dedicated test.
            continue;
        }
        let context = format!(
            "{}:{} suite={} url={} expected={}",
            case.source, case.line, case.suite, case.url, case.expected_ald_category
        );
        match extractor::resolve_input(&case.url) {
            Ok(Some(resolved)) if resolved.category == case.expected_ald_category => {
                assert_eq!(
                    resolved.extractor.category(),
                    case.expected_ald_category,
                    "{context}"
                );
                assert!(
                    resolved.extractor.matches(&resolved.url),
                    "{context} selected extractor does not match normalized URL"
                );
                checked += 1;
            }
            Ok(Some(resolved)) => {
                failures.push(format!("{context} actual={}", resolved.category))
            }
            Ok(None) => failures.push(format!("{context} actual=<none>")),
            Err(err) => failures.push(format!("{context} error={err}")),
        }
    }
    assert!(
        failures.is_empty(),
        "routing mismatches for non-deferred suites ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(checked >= 2000, "checked too few fixture cases: {checked}");
}

#[test]
fn cli_extractor_info_uses_shared_raw_input_dispatcher() {
    let output = Command::new(env!("CARGO_BIN_EXE_ald"))
        .args([
            "--ignore-config",
            "-E",
            "twitter:https://x.com/alice/status/123",
            "smugmug:www.sitkapics.com/",
        ])
        .output()
        .expect("run ald");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("URL: twitter:https://x.com/alice/status/123"));
    assert!(stdout.contains("URL: smugmug:www.sitkapics.com/"));
    assert!(stdout.contains("Category:         twitter"));
    assert!(stdout.contains("Category:         smugmug"));
}

#[test]
fn routing_precedence_prefers_platform_extractor_then_fallback_chain() {
    let platform = extractor::resolve_input("https://e621.net/posts/3181052")
        .unwrap()
        .expect("platform extractor resolves");
    assert_eq!(platform.category, "e621");

    let ytdl = extractor::resolve_input("https://www.youtube.com/watch?v=abcdefghijk")
        .unwrap()
        .expect("ytdl fallback resolves");
    assert_eq!(ytdl.category, "ytdl");

    let direct = extractor::resolve_input("https://static.example.com/image.jpg")
        .unwrap()
        .expect("directlink fallback resolves");
    assert_eq!(direct.category, "directlink");

    let generic = extractor::resolve_input("https://static.example.com/gallery/page")
        .unwrap()
        .expect("generic fallback resolves");
    assert_eq!(generic.category, "generic");

    let prefix_over_platform = extractor::resolve_input("generic:https://e621.net/posts/3181052")
        .unwrap()
        .expect("explicit generic prefix resolves");
    assert_eq!(prefix_over_platform.category, "generic");

    assert!(extractor::resolve_input("ftp://example.com/image.jpg").unwrap().is_none());
}

#[test]
fn host_agnostic_lolisafe_no_longer_claims_unrelated_platforms() {
    for (url, expected) in [
        ("https://8kun.top/v/index.html", "vichan"),
        ("https://bunkr.cat/a/j1G29CnD", "bunkr"),
        ("https://jpg.fishing/a/gunggingnsk.N9OOI", "chevereto"),
        ("https://c.l3n.co/i/tyoAyM.webp", "lensdump"),
        ("https://www.pixiv.net/i/966412", "pixiv"),
        ("https://files.example.com/a/AbC123", "generic"),
    ] {
        let resolved = extractor::resolve_input(url)
            .unwrap()
            .unwrap_or_else(|| panic!("no extractor for {url}"));
        assert_eq!(resolved.category, expected, "url {url}");
    }

    let existing = extractor::resolve_input("https://8kun.top/test/res/65248.html")
        .unwrap()
        .expect("existing vichan thread route resolves");
    assert_eq!(existing.category, "vichan");

    let forced = extractor::resolve_input("lolisafe:https://files.example.com/a/AbC123")
        .unwrap()
        .expect("explicit lolisafe prefix resolves");
    assert_eq!(forced.category, "lolisafe");
}

#[test]
fn fixture_cases_never_auto_route_to_host_agnostic_lolisafe() {
    let fixture = fixture();
    for case in &fixture.routing_cases {
        if case.url.starts_with("lolisafe:") {
            continue;
        }
        if let Some(resolved) = extractor::resolve_input(&case.url).unwrap() {
            assert_ne!(
                resolved.category, "lolisafe",
                "{}:{} url {}",
                case.source, case.line, case.url
            );
        }
    }
}

#[test]
fn invalid_urlish_input_returns_error() {
    assert!(extractor::resolve_input("not a url").is_err());
}
