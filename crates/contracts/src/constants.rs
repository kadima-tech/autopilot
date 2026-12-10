//! Long constants read from `data/fixtures/constants.json`; small ones live in their modules, checked by `tests/constants.rs`.

use std::sync::OnceLock;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

const CONSTANTS_JSON: &str = include_str!("../data/fixtures/constants.json");

/// Every frozen constant, by its wire name.
pub fn all() -> &'static Map<String, Value> {
    static ALL: OnceLock<Map<String, Value>> = OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(CONSTANTS_JSON).expect("constants.json parses"))
}

/// Panics on an unknown name.
pub fn value(name: &str) -> &'static Value {
    all().get(name).unwrap_or_else(|| panic!("constants.json has no {name}; regenerate the fixtures"))
}

pub fn text(name: &str) -> &'static str {
    value(name).as_str().unwrap_or_else(|| panic!("{name} is not a string"))
}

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
    serde_json::from_value(value(name).clone()).unwrap_or_else(|err| panic!("{name} does not match its Rust type: {err}"))
}
