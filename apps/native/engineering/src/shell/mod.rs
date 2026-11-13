//! The native app shell around a screen, mirroring the former workbench: the
//! top bar (project tabs, views toggle), the sidebar (status groups,
//! runtimes, harnesses) and the status bar. Each part is a small component
//! fed plain data; the screen owns the state and decides what to show.

pub mod nav;
pub mod sidebar;
pub mod status_bar;
pub mod top_bar;

pub use sidebar::Sidebar;
pub use status_bar::{Connection, StatusBar};
pub use top_bar::{OpenTab, TopBar, TopBarActions};
