//! The one shape behind `EventPayloads` and `CommandPayloads`, declared by [`payloads!`].

use crate::schema::ContractError;

/// Why a typed payload could not be read.
#[derive(Debug, Clone, PartialEq)]
pub enum PayloadError {
    /// The `type` names nothing in the table (`Unknown command: …`).
    Unknown(String),
    /// The payload failed its schema.
    Invalid(ContractError),
}

impl PayloadError {
    /// The sentence the API answers with.
    pub fn message(&self) -> &str {
        match self {
            PayloadError::Unknown(message) => message,
            PayloadError::Invalid(err) => err.message(),
        }
    }
}

impl std::fmt::Display for PayloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for PayloadError {}

impl From<ContractError> for PayloadError {
    fn from(err: ContractError) -> Self {
        PayloadError::Invalid(err)
    }
}

/// Declare a payload table: the adjacently tagged enum (`{ type, payload }`),
/// a schema lookup by type and a parser (a missing payload is `{}`).
#[macro_export]
#[doc(hidden)]
macro_rules! payloads {
    (
        $(#[$meta:meta])*
        $enum:ident, schema: $schema_fn:ident, parse: $parse_fn:ident, unknown: $unknown:literal,
        { $($(#[doc = $doc:literal])* $wire:literal => $variant:ident($ty:ty)),* $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, ::serde::Serialize, ::serde::Deserialize)]
        #[serde(tag = "type", content = "payload")]
        pub enum $enum {
            $(#[serde(rename = $wire)] $variant($ty),)*
        }

        impl $enum {
            /// Every type, in declaration order.
            pub const TYPES: &'static [&'static str] = &[$($wire),*];

            /// Each type's doc comment, in declaration order.
            pub const DOCS: &'static [&'static str] = &[$(::core::concat!("" $(, $doc, "\n")*)),*];

            /// The wire `type` of this payload.
            pub fn kind(&self) -> &'static str {
                match self { $(Self::$variant(_) => $wire,)* }
            }
        }

        /// The schema for one payload type.
        pub fn $schema_fn(kind: &str) -> ::core::option::Option<&'static $crate::schema::Schema> {
            match kind {
                $($wire => ::core::option::Option::Some(<$ty as $crate::schema::Contract>::schema()),)*
                _ => ::core::option::Option::None,
            }
        }

        /// Validate and type one payload (`payload ?? {}`).
        pub fn $parse_fn(kind: &str, payload: ::core::option::Option<&::serde_json::Value>) -> ::core::result::Result<$enum, $crate::payloads::PayloadError> {
            match kind {
                $($wire => ::core::result::Result::Ok($enum::$variant($crate::schema::parse_or_empty::<$ty>(payload)?)),)*
                other => ::core::result::Result::Err($crate::payloads::PayloadError::Unknown(format!($unknown, other))),
            }
        }
    };
}
