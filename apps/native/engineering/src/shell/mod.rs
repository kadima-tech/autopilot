//! The host's chrome around the view on show: the project rail, the top
//! navbar (views as tabs, search) and the status bar. Each part is a small
//! component fed plain data; the host owns the state and decides what to show.

pub mod project_rail;
pub mod status_bar;
pub mod top_bar;

pub use project_rail::{ProjectRail, RailActions, RailProject};
pub use status_bar::{Connection, StatusBar};
pub use top_bar::{TopBar, TopBarActions};

use autopilot_ui::theme::{color, theme};
use gpui::{div, prelude::*, px, AnyElement, IntoElement};

/// The space between the view and the window's chrome on each side.
pub const CONTENT_MARGIN: f32 = 14.;

/// The view on show, inset from the rail, navbar and status bar on a card of
/// its own so the content has room around it.
pub fn content_frame(view: Option<AnyElement>) -> impl IntoElement {
    let base = theme().base;
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .pt(px(2.))
        .pr(px(CONTENT_MARGIN))
        .pb(px(CONTENT_MARGIN))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .rounded(px(12.))
                .border_1()
                .border_color(color(base.line_soft))
                .bg(color(base.bg))
                .overflow_hidden()
                .children(view),
        )
}
