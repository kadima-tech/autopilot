//! The native chat module. One chat UI for every surface (workstream,
//! planning, design): a feature plugs in a [`ChatSource`] for its data and
//! writes, and the widgets it renders on top of [`widgets::builtins`]. The
//! harness, tools and system prompt a chat runs with are server-side; the
//! source carries them in its `ChatSpec` for display.
//!
//! - [`ChatView`]: timeline + pinned items + composer over a source.
//! - [`ChatSource`] / [`ChatViewModel`]: the plug-in point for data and writes.
//! - [`ApiChatSource`]: a source over `/api/chat` and the stream; a surface
//!   supplies its writes and pinned items as a [`ChatBackend`].
//! - [`WidgetRegistry`] / [`ChatWidget`]: entry rendering by kind, with a
//!   fallback.
//! - [`keymap`]: Enter sends, ⇧Enter newline, ⌘Enter sends now; the composer
//!   rules shared with the web.
//! - [`pending`]: messages sent while a turn runs, queued or steering,
//!   editable until delivered.
//! - [`write`]: one write at a time, outcome inline, never optimistic.

pub mod api_source;
pub mod arrivals;
pub mod clock;
pub mod composer;
pub mod drafts;
pub mod keymap;
pub mod pending;
pub mod registry;
pub mod source;
pub mod timeline;
pub mod view;
pub mod widgets;
pub mod write;

pub use api_source::{ApiChatSource, ChatBackend, ChatIntent, Extras, SendRequest};
pub use clock::{ActivityClock, Clock, Face};
pub use keymap::{Phase, Rules, SendMode};
pub use registry::{entry_kind, kinds, ChatActions, ChatWidget, WidgetCx, WidgetRegistry};
pub use source::{ChatSource, ChatViewModel, HarnessChoice};
pub use composer::PolicyControl;
pub use view::{chat_view, ChatEvent, ChatView, Transcript};
pub use write::{decide_key, Outcome, WriteState};
