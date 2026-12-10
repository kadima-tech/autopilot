//! One implementation of the OS services the native app and the worker share, so the two clients cannot drift.

pub mod machine;
pub mod screenshot;
pub mod secret_store;
