//! What a native screen inside the shell (Planning, Design) asks of the
//! window that hosts it, and the layout pieces they share.

use autopilot_shared::api::{ApiClient, ApiResult};
use autopilot_shared::surface::Screen;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Panel;
use gpui::{div, prelude::*, px, AnyElement, Context, Div, FontWeight, SharedString, Window};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenEvent {
    /// Select this project tab (the planning project picker).
    PickProject(String),
    /// Reuse Planning's existing board for a portfolio drill-down.
    OpenBoard(String),
    /// Show the Head of Product (Planning, all projects).
    OpenSupervisor,
    /// Open the originating PM, including when its project is already selected.
    OpenPm {
        project: String,
        conversation: Option<String>,
    },
    /// Show this workstream on the Engineering screen.
    OpenWorkstream(String),
    /// The selection changed; the host saves its state.
    Changed,
    /// Show another screen scoped to a project, optionally on a workstream.
    Open {
        screen: Screen,
        project: Option<String>,
        workstream: Option<String>,
    },
    /// A write succeeded; re-read the snapshot and the machines.
    Refresh,
}

/// A re-read that keeps one request in flight. A refresh asked for while one
/// runs is queued rather than dropped or sent alongside, so a burst of change
/// hints costs at most two requests and the latest state still lands.
#[derive(Debug, Default)]
pub struct Coalesced {
    busy: bool,
    again: bool,
}

impl Coalesced {
    /// Whether to send the request now; otherwise one more is queued.
    pub fn start(&mut self) -> bool {
        self.again = self.busy;
        !std::mem::replace(&mut self.busy, true)
    }

    /// The request landed; whether to send the queued one.
    pub fn finish(&mut self) -> bool {
        self.busy = false;
        std::mem::take(&mut self.again)
    }
}

/// Run `request` off the UI thread and apply its result to the screen.
pub fn fetch<V: 'static, T: Send + 'static>(
    client: &ApiClient,
    cx: &mut Context<V>,
    request: impl FnOnce(ApiClient) -> ApiResult<T> + Send + 'static,
    apply: impl FnOnce(&mut V, ApiResult<T>, &mut Context<V>) + 'static,
) {
    let client = client.clone();
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { request(client) })
            .await;
        let _ = this.update(cx, |this, cx| {
            apply(this, result, cx);
            cx.notify();
        });
    })
    .detach();
}

/// [`fetch`], with the window for moving focus once the result is applied.
pub fn fetch_in<V: 'static, T: Send + 'static>(
    client: &ApiClient,
    window: &mut Window,
    cx: &mut Context<V>,
    request: impl FnOnce(ApiClient) -> ApiResult<T> + Send + 'static,
    apply: impl FnOnce(&mut V, ApiResult<T>, &mut Window, &mut Context<V>) + 'static,
) {
    let client = client.clone();
    cx.spawn_in(window, async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { request(client) })
            .await;
        let _ = this.update_in(cx, |this, window, cx| {
            apply(this, result, window, cx);
            cx.notify();
        });
    })
    .detach();
}

/// The screen's list column, the sidebar's width and surface: a fixed head
/// (search and create) over the scrolling list.
pub fn list_column(head: AnyElement, children: Vec<AnyElement>) -> impl IntoElement {
    Panel::new()
        .w(px(320.))
        .flex_none()
        .h_full()
        .border_r_1()
        .child(head)
        .child(
            div()
                .id("screen-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(children),
        )
}

/// A detail header: title, a line of facts, and actions on the right.
pub fn header(
    title: impl Into<SharedString>,
    sub: Div,
    actions: Vec<AnyElement>,
    below: Option<AnyElement>,
) -> Div {
    let base = theme().base;
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(20.))
        .py(px(12.))
        .border_b_1()
        .border_color(color(base.line))
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title.into()),
                        )
                        .child(
                            sub.flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.))
                                .text_size(text::control())
                                .text_color(color(base.dim)),
                        ),
                )
                .child(div().flex_none().flex().gap(px(6.)).children(actions)),
        )
        .children(below)
}

/// A tab's scrolling body between the header and the composer.
pub fn tab_body(id: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(10.))
        .px(px(20.))
        .py(px(14.))
}

/// A section title with an optional count and hint, as the web's
/// `task-page-panel-head`.
pub fn section_head(label: impl Into<SharedString>, hint: Option<&str>) -> Div {
    let base = theme().base;
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.text))
                .child(label.into()),
        )
        .when_some(hint, |el, hint| {
            el.child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(hint.to_owned()),
            )
        })
}

/// A short list header inside the list column ("Conversations").
pub fn list_note(text_: impl Into<SharedString>) -> AnyElement {
    div()
        .px(px(12.))
        .py(px(8.))
        .text_size(text::small())
        .text_color(color(theme().base.faint))
        .child(text_.into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::Coalesced;

    #[test]
    fn a_burst_of_refreshes_sends_one_more_request() {
        let mut read = Coalesced::default();
        assert!(read.start());
        assert!(!read.start());
        assert!(!read.start());
        assert!(read.finish(), "the refreshes asked for meanwhile run once");
        assert!(read.start());
        assert!(!read.finish(), "nothing was asked for meanwhile");
        assert!(read.start());
    }
}
