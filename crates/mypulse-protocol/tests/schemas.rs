//! Schema / fixture drift checks: every exported JSON Schema and example must
//! stay consistent with the Rust protocol types.

use std::fs;
use std::path::{Path, PathBuf};

use mypulse_protocol::events::*;
use serde_json::Value;

fn schemas_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("schemas")
        .join("v1")
}

fn type_matches(value: &Value, schema_type: &Value) -> bool {
    match schema_type {
        Value::String(t) => match t.as_str() {
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            "null" => value.is_null(),
            _ => true,
        },
        Value::Array(types) => types.iter().any(|t| type_matches(value, t)),
        _ => true,
    }
}

#[test]
fn every_event_type_has_schema_and_valid_example() {
    let dir = schemas_dir();
    let combined: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("activity-event.schema.json")).unwrap())
            .unwrap();
    let branches = combined["oneOf"].as_array().unwrap();
    assert_eq!(branches.len(), EventType::ALL.len());

    let examples_dir = dir.join("examples");
    let mut seen = std::collections::BTreeSet::new();
    for entry in fs::read_dir(&examples_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap().to_string();
        let raw = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&raw).unwrap();
        let event: ActivityEvent = serde_json::from_value(value.clone())
            .unwrap_or_else(|e| panic!("example {name} does not parse: {e}"));
        event
            .validate()
            .unwrap_or_else(|e| panic!("example {name} invalid: {e}"));
        assert_eq!(event.event_type().as_str(), name);
        assert_eq!(value["event_type"], name.as_str());
        assert_eq!(value["schema_version"], 1);

        // Per-event schema file exists and matches the example.
        let per_event: Value = serde_json::from_str(
            &fs::read_to_string(dir.join("events").join(format!("{name}.schema.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(
            per_event["properties"]["event_type"]["const"],
            name.as_str()
        );
        for req in per_event["required"].as_array().unwrap() {
            let key = req.as_str().unwrap();
            assert!(
                value.get(key).is_some(),
                "example {name} misses required field {key}"
            );
        }
        // Every property present in the example must be allowed by the schema
        // (additionalProperties: false) and have a matching basic type.
        let props = per_event["properties"].as_object().unwrap();
        for (key, v) in value.as_object().unwrap() {
            let prop_schema = props
                .get(key)
                .unwrap_or_else(|| panic!("example {name} has unknown property {key}"));
            if key == "payload" {
                let payload_schema = &prop_schema;
                let payload_props = &payload_schema["properties"];
                // Payload properties may be absent when optional; any present
                // payload key must exist in the schema.
                for (pk, pv) in v.as_object().unwrap() {
                    let ps = payload_props.get(pk).unwrap_or_else(|| {
                        panic!("example {name} payload has unknown property {pk}")
                    });
                    if let Some(t) = ps.get("type") {
                        assert!(
                            type_matches(pv, t),
                            "example {name} payload.{pk} has wrong type"
                        );
                    }
                }
            }
        }

        // The combined schema has a branch with the same const that accepts
        // the example's required fields.
        let branch = branches
            .iter()
            .find(|b| b["properties"]["event_type"]["const"] == name.as_str())
            .unwrap_or_else(|| panic!("no combined schema branch for {name}"));
        for req in branch["required"].as_array().unwrap() {
            let key = req.as_str().unwrap();
            assert!(
                value.get(key).is_some(),
                "combined schema requires {key} in {name}"
            );
        }
        let payload = &branch["properties"]["payload"];
        if let (Some(example_payload), Some(branch_payload_props)) = (
            value["payload"].as_object(),
            payload["properties"].as_object(),
        ) {
            for pk in example_payload.keys() {
                assert!(
                    branch_payload_props.contains_key(pk),
                    "combined schema for {name} misses payload property {pk}"
                );
            }
        }
        seen.insert(name);
    }
    let expected: std::collections::BTreeSet<String> = EventType::ALL
        .iter()
        .map(|t| t.as_str().to_string())
        .collect();
    assert_eq!(seen, expected, "one example per event type is required");
}

#[test]
fn schema_contains_referenced_definitions() {
    for file in [
        "activity-event.schema.json",
        "models.schema.json",
        "events/git.workspace_changed.schema.json",
    ] {
        let text = fs::read_to_string(schemas_dir().join(file)).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let defs = value
            .get("definitions")
            .and_then(|d| d.as_object())
            .cloned()
            .unwrap_or_default();
        let mut stack = vec![value];
        while let Some(v) = stack.pop() {
            match v {
                Value::Object(map) => {
                    if let Some(Value::String(r)) = map.get("$ref") {
                        if let Some(name) = r.strip_prefix("#/definitions/") {
                            assert!(defs.contains_key(name), "{file}: missing definition {name}");
                        }
                    }
                    stack.extend(map.into_values());
                }
                Value::Array(items) => stack.extend(items),
                _ => {}
            }
        }
    }
}

#[test]
fn wire_examples_cover_all_event_types() {
    // Guard against silently removing an event type from the protocol.
    let names: Vec<&str> = EventType::ALL.iter().map(|t| t.as_str()).collect();
    for required in [
        "device.heartbeat",
        "device.state_snapshot",
        "repository.discovered",
        "repository.removed",
        "worktree.discovered",
        "worktree.removed",
        "worktree.state_changed",
        "git.branch_changed",
        "git.head_changed",
        "git.workspace_changed",
        "git.commit_created",
        "session.started",
        "session.updated",
        "session.completed",
        "session.blocked",
        "test.started",
        "test.completed",
    ] {
        assert!(names.contains(&required), "missing event type {required}");
    }
}
