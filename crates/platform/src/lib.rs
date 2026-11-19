//! What the native app and the worker need from the operating system: the
//! secure secret store each keeps its keys in, and this machine's identity
//! for Settings; and the one test of whether a screenshot shows anything.
//! One implementation, so the two clients cannot drift.

pub mod machine;
pub mod screenshot;
pub mod secret_store;
