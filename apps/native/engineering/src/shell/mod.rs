pub mod project_rail;
pub mod sidebar;
pub mod status_bar;
pub mod top_bar;
pub mod tree_bar;

pub use project_rail::{ProjectRail, RailActions, RailProject};
pub use status_bar::{Connection, StatusBar};
pub use top_bar::{TopBar, TopBarActions};

use autopilot_ui::theme::{color, theme};
use gpui::{div, prelude::*, px, AnyElement, IntoElement};

pub const CONTENT_MARGIN: f32 = 14.;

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
