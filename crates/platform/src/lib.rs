//! What the native app and the worker need from the operating system: the
//! secure secret store each keeps its keys in, and this machine's identity
//! for Settings. One implementation, so the two clients cannot drift.

pub mod machine;
pub mod secret_store;
