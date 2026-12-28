use super::sidebar::{HEAD_HEIGHT, TRAFFIC_LIGHTS};
use crate::shell::status_bar::OnPress;
use autopilot_shared::shell::{Crumb, Page};
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme, translucent};
use autopilot_ui::{icons, popover, tooltip, web_preview, Count, Select, Tabs};
use gpui::{div, prelude::*, px, AnyElement, App, FontWeight, MouseButton, SharedString, Window};
use std::rc::Rc;

type OnIndex = Rc<dyn Fn(usize, &mut Window, &mut App)>;

pub const MANAGER: &str = "Project manager";

fn icon_button(id: &'static str, icon: &str, tip: &'static str, on: OnPress) -> AnyElement {
    let base = theme().base;
    div()
        .id(id)
        .flex_none()
        .p(px(5.))
        .rounded(px(5.))
        .cursor_pointer()
        .hover(move |el| el.bg(color(base.panel_3)))
        .tooltip(tooltip(tip))
        .on_click(move |_, window, cx| on(window, cx))
        .child(icons::line(icon, 15., base.dim))
        .into_any_element()
}

/// Opens the sidebar while the window has no room for it beside the page.
pub struct SidebarButton {
    pub pending: usize,
    /// The drawer covers the button, whose tooltip would stay on top.
    pub covered: bool,
    pub on_open: OnPress,
}

impl SidebarButton {
    fn render(self) -> impl IntoElement {
        div()
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(match self.covered {
                true => div().size(px(25.)).into_any_element(),
                false => icon_button("shell-sidebar", "sidebar", "Show the sidebar", self.on_open),
            })
            .when(self.pending > 0, |el| el.child(Count::new(self.pending)))
    }
}

/// The sidebar over the page, until the user picks something in it, presses beside it or presses Escape.
pub fn drawer(sidebar: AnyElement, on_close: OnPress, window: &mut Window, cx: &mut App) -> AnyElement {
    let escape = on_close.clone();
    popover::closes_on_escape("shell-drawer", window, cx, move |window, cx| escape(window, cx));
    div()
        .id("shell-drawer")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .bg(translucent(theme().backdrop))
        .child(web_preview::cover())
        .child(div().h_full().flex_none().occlude().child(sidebar))
        .child(div().id("shell-drawer-beside").h_full().flex_1().on_mouse_down(MouseButton::Left, move |_, window, cx| on_close(window, cx)))
        .into_any_element()
}

#[derive(IntoElement)]
pub struct TreeBar {
    pub sidebar: Option<SidebarButton>,
    pub title: SharedString,
    pub tabs: Vec<SharedString>,
    pub selected: Option<usize>,
    pub on_tab: OnIndex,
    pub on_settings: OnPress,
    pub capture: AnyElement,
}

impl RenderOnce for TreeBar {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let base = theme().base;
        let on_tab = self.on_tab;
        let tabs = (!self.tabs.is_empty()).then(|| {
            let tabs = Tabs::new("shell-tabs").items(self.tabs).reselect(true).on_select(move |ix, window, cx| on_tab(*ix, window, cx));
            match self.selected {
                Some(ix) => tabs.selected(ix),
                None => tabs,
            }
        });
        div()
            .h(px(HEAD_HEIGHT))
            .flex_none()
            .pl(px(if self.sidebar.is_some() { TRAFFIC_LIGHTS } else { 18. }))
            .pr(px(14.))
            .flex()
            .items_end()
            .gap(px(14.))
            .bg(color(base.panel))
            .border_b_1()
            .border_color(color(base.line_soft))
            .children(self.sidebar.map(SidebarButton::render))
            .child(
                div()
                    .h_full()
                    .flex_none()
                    .max_w(px(260.))
                    .flex()
                    .items_center()
                    .text_size(text::body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().truncate().child(self.title)),
            )
            .child(div().flex_1().min_w_0().overflow_hidden().children(tabs))
            .child(
                div()
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(self.capture)
                    .child(icon_button("shell-settings", "gear", "Settings (⌘,)", self.on_settings)),
            )
    }
}

#[derive(IntoElement)]
pub struct CrumbRow {
    pub crumb: Crumb,
    pub pages: Vec<Page>,
    pub on_back: OnPress,
    pub on_page: OnIndex,
    pub actions: Vec<AnyElement>,
}

impl RenderOnce for CrumbRow {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let base = theme().base;
        let on_page = self.on_page;
        let away = self.crumb.title.is_some();
        let lead = if away {
            icon_button("crumb-back", "arrow-left", "Back to the project manager", self.on_back)
        } else {
            div().flex_none().p(px(5.)).child(icons::line("layers", 15., base.accent)).into_any_element()
        };
        let menu = Select::new("crumb-pages")
            .title()
            .placeholder(MANAGER)
            .options(self.pages.into_iter().map(|page| page.title))
            .on_select(move |ix, window, cx| on_page(*ix, window, cx));
        div()
            .h(px(44.))
            .flex_none()
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_b_1()
            .border_color(color(base.line_soft))
            .child(lead)
            .child(menu)
            .children(self.crumb.title.map(|title| {
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icons::line("chevron-right", 12., base.faint))
                    .child(div().truncate().text_size(text::body()).child(title))
            }))
            .child(div().flex_1())
            .child(div().flex_none().flex().items_center().gap(px(6.)).children(self.actions))
    }
}
