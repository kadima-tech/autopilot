//! Code shared by the Tauri shell and the native (GPUI) views.
//!
//! - [`actions`]: which write actions a workstream offers and their
//!   `/api/commands` payloads (a port of the web's `workspaceAction`).
//! - [`api`]: typed, lenient client for the Autopilot control-plane HTTP API.
//! - [`attachments`]: image attachments' limits, wording and payload.
//! - [`chat`]: the unified chat model (`ChatSpec`, `ChatEntry`, `WidgetKind`)
//!   mirrored from `packages/contracts/src/chat.ts`, and the workstream
//!   projection.
//! - [`planning`] / [`design`]: the reads and writes of the Planning and
//!   Design chats beside `/api/chat`, and their list and card wording.
//! - [`projects`]: the Projects screen's portfolio grouping and filters, the
//!   project page, the harness policy, and the project dialog's payloads.
//! - [`stream`]: the `/api/stream` SSE feed the web workbench also uses.
//! - [`surface`]: which implementation (web or native) serves each screen, and
//!   the line protocol the shell and a native surface process speak.
//! - [`theme`]: the workbench colour tokens, checked against `apps/web`.
//! - [`present`]: pure presentation helpers (labels, timeline rows, diff
//!   parsing, sidebar groups, project filtering) so native views stay thin
//!   and testable without a window.

pub mod actions;
pub mod api;
pub mod attachments;
pub mod chat;
mod de;
pub mod design;
pub mod markdown;
pub mod planning;
pub mod present;
pub mod projects;
pub mod stream;
pub mod surface;
pub mod theme;
