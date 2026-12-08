//! Every kind of workstream in the Engineering view, from fixtures: the
//! selector with engineering, discovery, review, tech-debt and investigation
//! workstreams side by side (each step's tag before its second line), and a
//! review's header with its kind and the chain of hand-offs it sits in
//! (Discovery → Engineering → Review, the review returning control to
//! engineering). Rows and chain come from the same functions the view uses
//! (`autopilot_plugin_engineering::marks`); nothing is fetched.
//!
//!   cargo run -p autopilot-plugin-engineering --example workstream_kinds [-- --capture out.png --capture-hidden]

use autopilot_kit::nav;
use autopilot_kit::sidebar::{Group, Sidebar};
use autopilot_plugin_engineering::marks::{chain_line, sidebar_row};
use autopilot_shared::api::{Workstream, WorkstreamLink};
use autopilot_shared::branch::kind_badge;
use autopilot_shared::present::sidebar_groups;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use autopilot_ui::Pill;
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, FontWeight, TitlebarOptions,
    Window, WindowBounds, WindowOptions,
};
use std::collections::BTreeMap;
use std::rc::Rc;

fn link(id: &str, relation: &str) -> WorkstreamLink {
    WorkstreamLink { workstream_id: id.into(), relation: relation.into() }
}

fn workstreams() -> Vec<Workstream> {
    let ws = |id: &str, kind: Option<&str>, title: &str, status: &str| Workstream {
        id: id.into(),
        project_id: "proj_1".into(),
        kind: kind.map(str::to_owned),
        title: title.into(),
        status: status.into(),
        ..Default::default()
    };
    vec![
        Workstream {
            next: vec![link("ws_eng", "next")],
            ..ws("ws_disc", Some("discovery"), "Retry the render client", "done")
        },
        Workstream {
            branch: "agent/retry-render-client".into(),
            pr_number: Some(412),
            previous: vec![link("ws_disc", "next"), link("ws_rev", "return")],
            next: vec![link("ws_rev", "next")],
            ..ws("ws_eng", None, "Retry the render client", "running")
        },
        Workstream {
            previous: vec![link("ws_eng", "next")],
            next: vec![link("ws_eng", "return")],
            ..ws("ws_rev", Some("review"), "Retry the render client", "done")
        },
        ws("ws_debt", Some("debt"), "Tech debt after #398", "running"),
        ws("ws_inv", Some("investigation"), "Render errors in production since Monday?", "running"),
        Workstream {
            branch: "agent/cache-thumbnails".into(),
            pr_number: Some(409),
            ..ws("ws_work", None, "Cache thumbnails between sessions", "ready_for_review")
        },
        ws("ws_disc2", Some("discovery"), "Offline mode", "queued"),
    ]
}

struct Root(Vec<Workstream>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let list = &self.0;
        let groups = sidebar_groups(list, &[], None);
        // Every group open, so each kind's row shows.
        let saved: BTreeMap<String, bool> = groups.iter().map(|group| (group.key.key().to_owned(), true)).collect();
        let project = |_: &str| "Render pipeline".to_owned();
        let mut offset = 0;
        let groups: Vec<Group> = groups
            .iter()
            .map(|group| {
                let open = nav::is_open(group.key.key(), &saved);
                let rows: Vec<_> = group.rows.iter().map(|row| sidebar_row(group.key, row, &project)).collect();
                let model = Group { key: group.key, open, selected: None, offset, loading: false, rows: Rc::new(rows) };
                if open {
                    offset += model.rows.len();
                }
                model
            })
            .collect();
        let review = &list[2];
        let listed = |id: &str| list.iter().find(|ws| ws.id == id);
        div()
            .size_full()
            .flex()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .child(
                div().w(px(340.)).h_full().child(Sidebar {
                    groups,
                    on_toggle: Rc::new(|_, _, _, _| {}),
                    on_select: Rc::new(|_, _, _| {}),
                    on_search: Rc::new(|_, _| {}),
                    on_new_task: Rc::new(|_, _| {}),
                }),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(20.))
                    .pt(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(review.title.clone()))
                            .children(kind_badge(review).map(|badge| Pill::new("kind", badge))),
                    )
                    .children(chain_line(review, listed, |_, _, _| {}))
                    .child(div().h(px(18.)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(list[1].title.clone()))
                            .children(kind_badge(&list[1]).map(|badge| Pill::new("kind", badge))),
                    )
                    .children(chain_line(&list[1], listed, |_, _, _| {})),
            )
    }
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Workstream kinds".into()), ..Default::default() }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Root(workstreams())
            })
        });
        if window.is_err() {
            cx.quit();
        }
        if !capture.hide_window() {
            cx.activate(true);
        }
    });
}
