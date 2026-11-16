//! The host's chrome around the view on show: the top bar (project tabs,
//! views toggle) and the status bar. Each part is a small component fed plain
//! data; the host owns the state and decides what to show.

pub mod status_bar;
pub mod top_bar;

pub use status_bar::{Connection, StatusBar};
pub use top_bar::{OpenTab, TopBar, TopBarActions};
