//! Every method of the REST API reference must have a command.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn catalog() -> Vec<Value> {
    let c: Value = serde_json::from_str(include_str!("../src/data/catalog.json")).unwrap();
    c["operations"].as_array().unwrap().clone()
}

/// Whether a documented path is reachable through the path of a command, whose parameters match any segment.
fn covers(implemented: &str, documented: &str) -> bool {
    let split = |p: &str| p.trim_end_matches('/').split('/').map(str::to_lowercase).collect::<Vec<_>>();
    let (a, b) = (split(implemented), split(documented));
    a.len() == b.len() && a.iter().zip(&b).all(|(x, y)| x.starts_with('{') || x == y)
}

#[test]
fn every_documented_method_has_a_command() {
    let mut documented: BTreeMap<&str, BTreeSet<(String, String)>> = BTreeMap::new();
    for line in include_str!("../spec/documented.txt").lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        documented.entry(f[0]).or_default().insert((f[1].to_string(), f[2].to_string()));
    }
    assert!(documented.len() >= 510, "only {} documented methods", documented.len());

    let mut implemented: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for o in catalog() {
        let id = o["id"].as_str().unwrap().split('~').next().unwrap().to_string();
        implemented.entry(id).or_default().push(o);
    }
    let missing: Vec<_> = documented.keys().filter(|id| !implemented.contains_key(**id)).collect();
    assert!(missing.is_empty(), "no command for {missing:?}");
    let unknown: Vec<_> = implemented.keys().filter(|id| !documented.contains_key(id.as_str())).collect();
    assert!(unknown.is_empty(), "not in the reference: {unknown:?}");

    let mut wrong = Vec::new();
    for (id, uris) in &documented {
        let ops = &implemented[*id];
        // Where the reference is known to be wrong, the catalog says so.
        if ops.iter().any(|o| o["errata"].is_string()) {
            continue;
        }
        for (method, path) in uris {
            if !ops.iter().any(|o| o["method"] == method.as_str() && covers(o["path"].as_str().unwrap(), path)) {
                wrong.push(format!("{id}: {method} {path}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn only_harmless_methods_are_allowed_in_read_only_mode() {
    let reads: Vec<Value> = catalog().into_iter().filter(|o| o["reads"] == true).collect();
    for o in &reads {
        let name = format!("{} {}", o["group"], o["name"]);
        assert!(["GET", "POST"].contains(&o["method"].as_str().unwrap()) && o["confirm"] != true, "{name}");
    }
    // A new POST method must be checked against the reference before it is marked as reading.
    assert_eq!(reads.iter().filter(|o| o["method"] == "POST").count(), 23);
    assert!(!reads.iter().any(|o| o["group"] == "webhook" && o["name"] == "test"));
}

#[test]
fn commands_are_unique() {
    let mut seen = BTreeSet::new();
    for o in catalog() {
        assert!(seen.insert(format!("{} {}", o["group"], o["name"])), "duplicate {} {}", o["group"], o["name"]);
    }
}
