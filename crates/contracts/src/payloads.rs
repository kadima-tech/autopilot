use crate::schema::ContractError;

#[derive(Debug, Clone, PartialEq)]
pub enum PayloadError {
    Unknown(String),
    Invalid(ContractError),
}

impl PayloadError {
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
            pub const TYPES: &'static [&'static str] = &[$($wire),*];

            pub const DOCS: &'static [&'static str] = &[$(::core::concat!("" $(, $doc, "\n")*)),*];

            pub fn kind(&self) -> &'static str {
                match self { $(Self::$variant(_) => $wire,)* }
            }
        }

        pub fn $schema_fn(kind: &str) -> ::core::option::Option<&'static $crate::schema::Schema> {
            match kind {
                $($wire => ::core::option::Option::Some(<$ty as $crate::schema::Contract>::schema()),)*
                _ => ::core::option::Option::None,
            }
        }

        pub fn $parse_fn(kind: &str, payload: ::core::option::Option<&::serde_json::Value>) -> ::core::result::Result<$enum, $crate::payloads::PayloadError> {
            match kind {
                $($wire => ::core::result::Result::Ok($enum::$variant($crate::schema::parse_or_empty::<$ty>(payload)?)),)*
                other => ::core::result::Result::Err($crate::payloads::PayloadError::Unknown(format!($unknown, other))),
            }
        }
    };
}
