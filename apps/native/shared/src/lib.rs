//! The native app's (GPUI) models and logic, kept free of GPUI so it is
//! testable without a window.
//!
//! - [`actions`]: which write actions a workstream offers and their
//!   `/api/commands` payloads (a port of the web's `workspaceAction`).
//! - [`attention`]: what needs attention across workstreams, what is new
//!   since the last update, and the Dock badge and notification wording.
//! - [`bug_report`]: the bug report's context, wording and
//!   `POST /api/bug-reports`, and the recent errors it attaches.
//! - [`api`]: typed, lenient client for the Autopilot control-plane HTTP API.
//! - [`attachments`]: image attachments' limits, wording and payload.
//! - [`images`]: images on the control plane: attachment references, their
//!   fetch, prompt mentions and the viewer's stepping.
//! - [`capture`]: a rough note from anywhere: the `note.capture*` commands
//!   and the prompt, toast and resolve wording.
//! - [`chat`]: the unified chat model (`ChatSpec`, `ChatEntry`, `WidgetKind`)
//!   mirrored from `packages/contracts/src/chat.ts`, and the workstream
//!   projection.
//! - [`planning`] / [`design`]: the reads and writes of the Planning and
//!   Design chats beside `/api/chat`, and their list and card wording.
//! - [`pm_report`]: the PM's status reports (`pm.report`) as the card reads them.
//! - [`visual_evidence`]: a completed run's screenshots and whether its change
//!   was visual, as the report and the board card show them.
//! - [`harness`]: harness instances (harness × account), the live model
//!   catalog and the one harness/model selection every picker uses.
//! - [`harness_credentials`]: the contracts' harness-credential scheme and
//!   Settings views, plus the app's credential spec and rotation preparation.
//! - [`vault_store`]: the OS secure store that keeps the vault key and
//!   recovery key.
//! - [`client_identity`]: this native install's trusted-client-device key.
//! - [`environments`]: a project's declared environments, their honest state,
//!   production blockers and the guarded release payload.
//! - [`projects`]: the Projects screen's portfolio grouping and filters, the
//!   project page, the harness assignment draft, and the project dialog's
//!   payloads.
//! - [`stream`]: the `/api/stream` SSE feed the control plane serves.
//! - [`layout`]: the workspace configuration the control plane serves: the
//!   installed plugins and the layout of their contributions.
//! - [`layout_edit`]: what a layout can place and the changes the Layout
//!   settings make to it.
//! - [`navigation`]: the All Projects view and each project's sub-views,
//!   built from its stored workflow.
//! - [`surface`]: view ids, routes, the window's state file and the
//!   `--control` line protocol.
//! - [`panel_sizes`]: every resizable sidebar and panel, its bounds, and the
//!   widths the user chose per project.
//! - [`view_state`]: what each built-in view saves in the state file.
//! - [`refs`]: the ids chat text mentions (tasks, workstreams, runs, planning
//!   actions, notes) and the names they render as.
//! - [`voice`]: voice mode: the wake phrase, listening, thinking and speaking
//!   lifecycle, its wording, its settings and models, and what may be spoken.
//! - [`text`]: pointer selection in plain text (the word a double-click hits).
//! - [`theme`]: the colour tokens, checked against `theme.tokens.css`.
//! - [`usage`]: recorded run consumption and harness health, with honest
//!   wording for unknown and stale values.
//! - [`present`]: pure presentation helpers (labels, timeline rows, diff
//!   parsing, sidebar groups, project filtering) so native views stay thin
//!   and testable without a window.

pub mod access_inventory;
pub mod agent_thread;
pub mod investigate;
pub mod actions;
pub mod api;
pub mod app_update;
pub mod attachments;
pub mod attention;
pub mod branch;
pub mod broker;
pub mod checks;
pub mod ci;
pub mod bug_report;
pub mod capture;
pub mod chat;
pub mod client_identity;
pub mod de;
pub mod design;
pub mod environments;
pub mod frame_meter;
pub mod harness;
pub mod harness_credentials;
pub mod images;
pub mod kept_desktop;
pub mod initiatives;
pub mod jev_key;
pub mod layout;
pub mod layout_edit;
pub mod navigation;
pub mod local_plugins;
pub mod local_runtime;
pub mod locale;
pub use autopilot_platform::machine;
pub mod markdown;
pub mod panel_sizes;
pub mod memory;
pub mod planning;
pub mod pm_report;
pub mod present;
pub mod mcp_oauth_relay;
pub mod project_mcps;
pub mod projects;
pub mod read_cache;
pub mod refinement;
pub mod refs;
pub mod routing;
pub mod routing_canvas;
/// Runtime identity and approval: the contracts' implementation.
pub use autopilot_contracts::runtime_identity;
/// The design canvas's document model and element vocabulary: the contracts' own, which the server applies.
pub use autopilot_contracts::{canvas, canvas_design};
pub mod stages;
pub mod stream;
pub mod surface;
pub mod task_snapshot;
pub mod terminal;
pub mod text;
pub mod theme;
pub mod usage;
pub mod vault_store;
pub mod vendor_login;
pub mod verify;
pub mod view_state;
pub mod viewport;
pub mod visual_evidence;
pub mod voice;
pub mod window_capture;

pub mod supervisor;
