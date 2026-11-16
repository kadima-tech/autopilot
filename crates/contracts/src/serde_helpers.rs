//! Serde helpers the `#[contract]` attribute refers to.

/// `Option<Option<T>>` for a `.nullable().optional()` field whose two absences
/// mean different things: omitted leaves a value alone, `null` clears it.
///
/// Serde reads a missing field as the outer `None` (through `#[serde(default)]`)
/// and `null` as `Some(None)`; this module keeps `null` from collapsing into the
/// outer `None`.
pub mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(
        value: &Option<Option<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

/// Serialise a float the way `JSON.stringify` writes a JavaScript number:
/// `2`, not `2.0`. `#[contract]` and `#[view]` apply it to every `f64` field so
/// an integral `z.number()` value round-trips byte-for-byte.
pub fn js_number<S: serde::Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// [`js_number`] for an optional field.
pub fn js_number_opt<S: serde::Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => js_number(value, serializer),
        None => serializer.serialize_none(),
    }
}
