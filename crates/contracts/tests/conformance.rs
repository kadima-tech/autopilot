//! Replays `packages/contracts/src/fixtures/conformance.json`: every input zod
//! was given, with zod's exact answer. Each Rust schema must accept, normalise
//! and reject the same way, with the same issue codes, paths and messages.

use autopilot_contracts::registry::named_schema;
use serde_json::Value;

const FIXTURE: &str = include_str!("../../../packages/contracts/src/fixtures/conformance.json");
/// The built-in plugins' harness definitions, registered as the TypeScript test setup does.
const DEFINITIONS: &str =
    include_str!("../../../packages/contracts/src/fixtures/harness-definitions.json");

/// Expand the fixture's run-length forms (`$str`, `$list`).
fn decode(value: &Value) -> Value {
    match value {
        Value::Object(map) if map.len() == 1 && map.contains_key("$str") => {
            let spec = &map["$str"];
            let unit = spec["unit"].as_str().unwrap();
            let count = spec["count"].as_u64().unwrap() as usize;
            Value::String(format!(
                "{}{}{}",
                spec["lead"].as_str().unwrap(),
                unit.repeat(count),
                spec["trail"].as_str().unwrap()
            ))
        }
        Value::Object(map) if map.len() == 1 && map.contains_key("$list") => {
            let spec = &map["$list"];
            let item = decode(&spec["item"]);
            Value::Array(vec![item; spec["count"].as_u64().unwrap() as usize])
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), decode(item)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(decode).collect()),
        other => other.clone(),
    }
}

fn pointer_mut<'a>(value: &'a mut Value, at: &[Value]) -> Option<&'a mut Value> {
    let mut cursor = value;
    for part in at {
        cursor = match part {
            Value::String(key) => cursor.as_object_mut()?.get_mut(key)?,
            Value::Number(index) => cursor.as_array_mut()?.get_mut(index.as_u64()? as usize)?,
            _ => return None,
        };
    }
    Some(cursor)
}

/// Set (or with `None`, remove) the value at `at`.
fn patch(value: &Value, at: &[Value], replacement: Option<Value>) -> Value {
    let mut out = value.clone();
    let (last, parent_path) = at.split_last().expect("a patch has a path");
    let parent = pointer_mut(&mut out, parent_path).expect("patch parent exists");
    match (parent, last) {
        (Value::Object(map), Value::String(key)) => match replacement {
            Some(replacement) => {
                map.insert(key.clone(), replacement);
            }
            None => {
                map.shift_remove(key);
            }
        },
        (Value::Array(items), Value::Number(index)) => {
            let index = index.as_u64().unwrap() as usize;
            match replacement {
                Some(replacement) => items[index] = replacement,
                None => {
                    items.remove(index);
                }
            }
        }
        _ => panic!("patch path does not match the value"),
    }
    out
}

/// Apply a patched output: the full output with `at` replaced or removed.
/// zod builds objects in shape order, so a re-inserted key keeps its slot.
fn expected_output(full: &Value, at: &[Value], output_at: Option<Value>) -> Value {
    let mut out = full.clone();
    let (last, parent_path) = at.split_last().unwrap();
    let Some(parent) = pointer_mut(&mut out, parent_path) else {
        return out;
    };
    match (parent, last) {
        (Value::Object(map), Value::String(key)) => match output_at {
            Some(value) => {
                if let Some(slot) = map.get_mut(key) {
                    *slot = value;
                } else {
                    map.insert(key.clone(), value);
                }
            }
            None => {
                map.shift_remove(key);
            }
        },
        (Value::Array(items), Value::Number(index)) => {
            if let Some(value) = output_at {
                items[index.as_u64().unwrap() as usize] = value;
            }
        }
        _ => {}
    }
    out
}

fn issues_json(err: &autopilot_contracts::ContractError) -> Value {
    serde_json::to_value(
        err.issues
            .iter()
            .map(|issue| {
                serde_json::json!({ "code": issue.code.as_str(), "path": issue.path, "message": issue.message })
            })
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn clip(text: &str) -> String {
    if text.chars().count() <= 400 {
        return text.to_string();
    }
    format!("{}…", text.chars().take(400).collect::<String>())
}

/// Compare keys and values, and the key order (JavaScript keeps insertion order).
fn same(left: &Value, right: &Value) -> bool {
    serde_json::to_string(left).unwrap() == serde_json::to_string(right).unwrap()
}

#[test]
fn rust_schemas_answer_like_zod() {
    autopilot_contracts::harnesses::set_harness_definitions(
        autopilot_contracts::harnesses::harness_definitions_from_json(DEFINITIONS)
            .expect("the definitions fixture parses"),
    );
    let fixture: Vec<Value> = serde_json::from_str(FIXTURE).expect("conformance fixture parses");
    let mut missing = Vec::new();
    let mut failures = Vec::new();
    let mut checked = 0usize;

    for entry in &fixture {
        let name = entry["schema"].as_str().unwrap();
        let Some(schema) = named_schema(name) else {
            missing.push(name.to_string());
            continue;
        };
        let full_input = decode(&entry["full"]["input"]);
        let full_output = decode(&entry["full"]["output"]);

        let mut check = |label: &str, input: Value, expected: Result<Value, Value>| {
            checked += 1;
            let actual = schema.parse(&input);
            let ok = match (&actual, &expected) {
                (Ok(actual), Ok(expected)) => same(actual, expected),
                (Err(actual), Err(expected)) => issues_json(actual) == *expected,
                _ => false,
            };
            if !ok {
                let shown = match &actual {
                    Ok(value) => format!("ok {value}"),
                    Err(err) => format!("err {}", issues_json(err)),
                };
                let wanted = match &expected {
                    Ok(value) => format!("ok {value}"),
                    Err(issues) => format!("err {issues}"),
                };
                failures.push(format!(
                    "{name} [{label}]\n    input:  {}\n    zod:    {}\n    rust:   {}",
                    clip(&input.to_string()),
                    clip(&wanted),
                    clip(&shown)
                ));
            }
        };

        for base in ["minimal", "full"] {
            let case = &entry[base];
            let expected = if case["ok"].as_bool().unwrap() {
                Ok(decode(&case["output"]))
            } else {
                Err(case["issues"].clone())
            };
            check(base, decode(&case["input"]), expected);
        }
        for case in entry["cases"].as_array().unwrap() {
            let label = case["case"].as_str().unwrap();
            let (input, at) = match case.get("at") {
                Some(Value::Array(at)) => {
                    let replacement = if case.get("unset").is_some() {
                        None
                    } else {
                        Some(decode(&case["set"]))
                    };
                    (patch(&full_input, at, replacement), Some(at.clone()))
                }
                _ => (decode(&case["input"]), None),
            };
            let expected = if case["ok"].as_bool().unwrap() {
                match &at {
                    // The full input failed, so the fixture kept this case's whole output.
                    Some(_) if case.get("output").is_some() => Ok(decode(&case["output"])),
                    Some(at) => {
                        let output_at = if case.get("outputUnset").is_some() {
                            None
                        } else {
                            Some(decode(&case["outputAt"]))
                        };
                        Ok(expected_output(&full_output, at, output_at))
                    }
                    None => Ok(decode(&case["output"])),
                }
            } else {
                Err(case["issues"].clone())
            };
            check(label, input, expected);
        }
    }

    let mut report = String::new();
    if !missing.is_empty() {
        report.push_str(&format!(
            "{} zod schemas have no Rust schema:\n  {}\n",
            missing.len(),
            missing.join("\n  ")
        ));
    }
    if !failures.is_empty() {
        let shown: Vec<_> = failures.iter().take(40).cloned().collect();
        report.push_str(&format!(
            "{} of {checked} cases differ from zod:\n{}\n",
            failures.len(),
            shown.join("\n")
        ));
    }
    assert!(report.is_empty(), "{report}");
}
