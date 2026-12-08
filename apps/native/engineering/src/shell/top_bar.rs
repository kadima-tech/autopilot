//! The top navbar: the selected project's views as tabs, the search field
//! that opens the command palette, and the trailing controls (Capture). The
//! tabs list a project's sub-views from its workflow
//! (`autopilot_shared::navigation`), or the portfolio and All Work under All
//! Projects. The projects themselves are in the rail (`project_rail`).

use autopilot_shared::present::palette::SEARCH_PLACEHOLDER;
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{SearchField, Tabs};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};
use std::rc::Rc;

type OnPress = Rc<dyn Fn(&mut Window, &mut App)>;
type OnView = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// The navbar's height.
pub const TOP_BAR_HEIGHT: f32 = 46.;

/// What the navbar's controls do. The window owns the state.
pub struct TopBarActions {
    pub on_view: OnView,
    /// Open the command palette.
    pub on_search: OnPress,
}

#[derive(IntoElement)]
pub struct TopBar {
    /// The selected project's views, by label and route id.
    views: Vec<(SharedString, String)>,
    /// The entry of `views` on show.
    active: Option<usize>,
    actions: TopBarActions,
    trailing: Vec<AnyElement>,
}

impl TopBar {
    pub fn new(
        views: Vec<(SharedString, String)>,
        active: Option<usize>,
        actions: TopBarActions,
    ) -> Self {
        Self {
            views,
            active,
            actions,
            trailing: Vec::new(),
        }
    }

    /// A control after the search field (the Capture button).
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing.push(element.into_any_element());
        self
    }
}

impl RenderOnce for TopBar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let TopBarActions { on_view, on_search } = self.actions;
        let views = self.views.clone();
        let tabs = Tabs::new("views")
            .items(self.views.iter().map(|(label, _)| label.clone()))
            .on_select(move |ix, window, cx| {
                if let Some((_, id)) = views.get(*ix) {
                    on_view(id.clone(), window, cx);
                }
            });
        let tabs = match self.active {
            Some(ix) => tabs.selected(ix),
            None => tabs,
        };
        let search = SearchField::new("top-bar-search")
            .placeholder(SEARCH_PLACEHOLDER)
            .keycap("⌘K")
            .on_click(move |_, window, cx| on_search(window, cx));

        div()
            .h(px(TOP_BAR_HEIGHT))
            .flex_none()
            .flex()
            .items_end()
            // Room for the traffic lights of the transparent titlebar.
            .pl(px(88.))
            .pr(px(20.))
            .gap(px(16.))
            .bg(color(base.panel))
            .child(div().flex_1().min_w_0().flex().items_end().child(tabs))
            .child(
                div()
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().w(px(280.)).flex().child(search))
                    .children(self.trailing),
            )
    }
}
