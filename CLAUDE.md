# Claude instructions

`AGENTS.md` is the canonical agent guide for this repository. Read and follow
it, including the pull-request skill it points to.

## Client direction

The native Rust app in `apps/native` (`pnpm native`) is the only client. The
TypeScript workbench and the Electron and Tauri shells have been removed; new
screens, controls and client behaviour belong in the native Rust app. The API,
worker and contracts remain shared. The worker is Rust (`apps/worker`).

## Code structure

Never duplicate code. If the same function, rule, payload, wording or UI
pattern is used two or more times, extract it into a shared module and reuse
it; check for an existing module before writing a new one, and consolidate
duplicates you find instead of adding another. See "Code structure" in
`AGENTS.md`.
