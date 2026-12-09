//! What the built-in views share, so no view depends on another: the screen
//! helpers and the events a screen sends the host, the cards and panels they
//! are laid out with, the workstream sidebar, the agent-stream chat widgets,
//! the tabs other plugins contribute into a view's slot, and the dialogs more
//! than one view opens.

pub mod cards;
pub mod ci_panel;
pub mod graph_paint;
pub mod harness_editor;
pub mod kept_desktop_panel;
pub mod jev_key;
pub mod marks;
pub mod nav;
pub mod new_task;
pub mod other_tabs;
pub mod panel;
pub mod planning_chat;
pub mod pm_report;
pub mod project_ci;
pub mod release;
pub mod screen;
pub mod sidebar;
pub mod stages_panel;
pub mod terminal_panel;
pub mod tracker_panel;
pub mod verify_inspector;
pub mod verify_panel;
pub mod widgets;
mod write_status;

pub use other_tabs::OtherTabs;
pub use write_status::WriteStatus;
