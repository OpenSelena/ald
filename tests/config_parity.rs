use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const FIXTURE: &str = include_str!("fixtures/gallerydl-1.32.22-parity.json");
const DOC: &str = include_str!("../docs/config-parity.md");

#[derive(Deserialize)]
struct Fixture {
    config_options: BTreeMap<String, Vec<String>>,
}

fn documented_options() -> BTreeMap<(String, String), String> {
    let mut entries = BTreeMap::new();
    for line in DOC.lines() {
        if !line.starts_with("| ") || line.starts_with("| Module ") || line.starts_with("| ---") {
            continue;
        }
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if cells.len() < 5 {
            continue;
        }
        let module = cells[1].to_string();
        let option = cells[2].to_string();
        let status = cells[3].to_string();
        entries.insert((module, option), status);
    }
    entries
}

#[test]
fn every_fixture_config_option_has_an_explicit_handled_or_excluded_policy() {
    let fixture: Fixture = serde_json::from_str(FIXTURE).expect("fixture JSON");
    let documented = documented_options();
    let allowed: BTreeSet<&str> = ["handled", "excluded"].into_iter().collect();
    let mut missing = Vec::new();
    for (module, options) in &fixture.config_options {
        for option in options {
            match documented.get(&(module.clone(), option.clone())) {
                Some(status) if allowed.contains(status.as_str()) => {}
                Some(status) => missing.push(format!("{module}.{option}: invalid status {status}")),
                None => missing.push(format!("{module}.{option}: not documented")),
            }
        }
    }
    assert!(
        missing.is_empty(),
        "configuration parity policy gaps:\n{}",
        missing.join("\n")
    );
    assert!(
        documented.values().any(|status| status == "handled"),
        "inventory must record handled options"
    );
    assert!(
        documented.values().any(|status| status == "excluded"),
        "inventory must record explicit exclusions"
    );
}
