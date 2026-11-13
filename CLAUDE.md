# Claude instructions

`AGENTS.md` is the canonical agent guide for this repository. Read and follow
it, including the pull-request skill it points to.

## Client direction

The native Rust app in `apps/native` (`pnpm native`) is the only client. The
TypeScript workbench has been removed. The Electron desktop shell
(`apps/desktop`) and the Tauri shell (`apps/tauri`) are deprecated and kept
only for a separate removal decision; they depended on the removed workbench.
Do not add new user-facing functionality there; new screens, controls and
client behaviour belong in the native Rust app. The API, worker and
`packages/contracts` remain shared.
