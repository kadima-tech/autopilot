# Claude instructions

`AGENTS.md` is the canonical agent guide for this repository. Read and follow
it, including the pull-request skill it points to.

## Client direction

The native Rust app in `apps/native` (`pnpm native`) is the only active client.
The TypeScript workbench (`apps/web`), the Electron desktop shell
(`apps/desktop`) and the Tauri shell (`apps/tauri`) are deprecated and kept
only for compatibility. Do not add new user-facing functionality there; new
screens, controls and client behaviour belong in the native Rust app. The API,
worker and `packages/contracts` remain shared.
