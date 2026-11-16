//! Exported constants of `packages/contracts`, as generated data.
//!
//! `packages/contracts/src/fixtures/constants.json` is generated from every
//! exported constant. Long texts and tables (prompts, skill packs, rules) are
//! read from it here so they exist once; small values are declared in their
//! modules and checked against it by `tests/constants.rs`.

use std::sync::OnceLock;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

const CONSTANTS_JSON: &str =
    include_str!("../../../packages/contracts/src/fixtures/constants.json");

/// Every generated constant, by its TypeScript name.
pub fn all() -> &'static Map<String, Value> {
    static ALL: OnceLock<Map<String, Value>> = OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(CONSTANTS_JSON).expect("constants.json parses"))
}

/// One constant's value. Panics on an unknown name: the name is a compile-time
/// reference into the generated file, so a miss is a stale port.
pub fn value(name: &str) -> &'static Value {
    all()
        .get(name)
        .unwrap_or_else(|| panic!("constants.json has no {name}; regenerate the fixtures"))
}

/// A text constant (a prompt or rule block).
pub fn text(name: &str) -> &'static str {
    value(name)
        .as_str()
        .unwrap_or_else(|| panic!("{name} is not a string"))
}

/// A table constant read into its Rust type once.
#[macro_export]
#[doc(hidden)]
macro_rules! constant_table {
    ($name:literal, $ty:ty) => {{
        static TABLE: ::std::sync::OnceLock<$ty> = ::std::sync::OnceLock::new();
        TABLE.get_or_init(|| $crate::constants::decode::<$ty>($name))
    }};
}

#[doc(hidden)]
pub fn decode<T: DeserializeOwned>(name: &str) -> T {
    serde_json::from_value(value(name).clone())
        .unwrap_or_else(|err| panic!("{name} does not match its Rust type: {err}"))
}
