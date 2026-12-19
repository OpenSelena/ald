use ald::extractor;
use serde_json::Value;
use std::collections::BTreeSet;

const MANIFEST: &str = include_str!("live/platform_manifest.json");
const SMOKE_WORKFLOW: &str = include_str!("../.github/workflows/smoke.yml");
const CI_WORKFLOW: &str = include_str!("../.github/workflows/ci.yml");
const SMOKE_SCRIPT: &str = include_str!("../scripts/live_smoke.py");

#[test]
fn live_manifest_covers_every_registered_category_with_valid_reviewed_state() {
    let manifest: Value = serde_json::from_str(MANIFEST).expect("manifest is valid JSON");
    assert_eq!(manifest["schema_version"], 1);
    let states: BTreeSet<&str> = manifest["states"]
        .as_array()
        .expect("states array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        states,
        BTreeSet::from(["working", "auth-required", "upstream-blocked", "dead"])
    );

    let platforms = manifest["platforms"].as_object().expect("platforms object");
    let registered: BTreeSet<String> = extractor::list()
        .into_iter()
        .map(|(category, _)| category.to_string())
        .collect();
    let manifest_categories: BTreeSet<String> = platforms.keys().cloned().collect();
    assert_eq!(manifest_categories, registered);

    let mut with_smoke_url = 0;
    for (category, entry) in platforms {
        let status = entry["status"].as_str().expect("status string");
        assert!(
            states.contains(status),
            "{category}: invalid status {status}"
        );
        let rationale = entry["rationale"].as_str().unwrap_or("");
        if status != "working" {
            assert!(
                !rationale.trim().is_empty(),
                "{category}: non-working platform needs rationale"
            );
        }
        match entry.get("smoke_url") {
            None | Some(Value::Null) => {}
            Some(Value::String(url)) => {
                let prefixed = url.starts_with(&format!("{category}:"));
                assert!(
                    url.starts_with("http://") || url.starts_with("https://") || prefixed,
                    "{category}: invalid smoke_url {url}"
                );
                with_smoke_url += 1;
            }
            Some(other) => panic!("{category}: unexpected smoke_url {other}"),
        }
    }
    assert!(with_smoke_url >= 245, "too few smoke URLs: {with_smoke_url}");
}

#[test]
fn live_smoke_workflow_is_separate_from_required_pull_request_ci() {
    assert!(SMOKE_SCRIPT.contains("--manifest"));
    assert!(SMOKE_SCRIPT.contains("--report"));
    assert!(SMOKE_WORKFLOW.contains("workflow_dispatch"));
    assert!(SMOKE_WORKFLOW.contains("schedule"));
    assert!(SMOKE_WORKFLOW.contains("scripts/live_smoke.py"));
    assert!(SMOKE_WORKFLOW.contains("tests/live/platform_manifest.json"));
    assert!(SMOKE_WORKFLOW.contains("upload-artifact"));
    assert!(!SMOKE_WORKFLOW.contains("pull_request"));
    assert!(!CI_WORKFLOW.contains("live_smoke"));
    assert!(!CI_WORKFLOW.contains("smoke"));
}
