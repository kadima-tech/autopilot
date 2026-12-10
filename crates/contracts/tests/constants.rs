//! Every frozen constant in `data/fixtures/constants.json` has a Rust value that serialises to the same JSON;
//! tables are decoded into their Rust types and serialised again, so a field the type drops or renames fails.

use autopilot_contracts::constants;
use autopilot_contracts::registry::constant;

#[test]
fn every_constant_has_the_same_rust_value() {
    let mut problems = Vec::new();
    for (name, expected) in constants::all() {
        match constant(name) {
            None => problems.push(format!("{name}: no Rust value")),
            Some(actual) if actual != *expected => problems.push(format!("{name}:\n    ts:   {expected}\n    rust: {actual}")),
            Some(_) => {}
        }
    }
    assert!(problems.is_empty(), "{} constants differ:\n{}", problems.len(), problems.join("\n"));
}
