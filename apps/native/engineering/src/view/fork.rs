//! "Continue in new workstream" on the detail: the header button, the
//! "This run stopped." banner and the dialog they open.

use super::EngineeringView;
use crate::fork::{ForkDialog, ForkEvent};
use autopilot_shared::api::Workstream;
use autopilot_shared::projects::fork::{self as rules, BUTTON, BUTTON_TITLE};
use autopilot_shared::surface::Screen;
use autopilot_ui::{Banner, Button};
use gpui::{div, prelude::*, AnyElement, AppContext, ClickEvent, Context, Window};

impl EngineeringView {
    fn open_fork(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.fork.is_some() {
            return;
        }
        let Some(ws) = self.selected_workstream().cloned() else {
            return;
        };
        let project = self.projects.get(&ws.project_id).cloned();
        let (client, harnesses) = (self.client.clone(), self.harnesses.clone());
        let dialog = cx.new(|_| ForkDialog::new(client, ws, project.as_ref(), harnesses));
        let subscription = cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &ForkEvent, window, cx| match event {
                ForkEvent::Close => {
                    this.overlays.fork = None;
                    window.focus(&this.focus);
                    cx.notify();
                }
                ForkEvent::Refresh => this.load_machines(cx),
                ForkEvent::Forked(workstream) => {
                    this.overlays.fork = None;
                    window.focus(&this.focus);
                    this.load_snapshot(cx);
                    if let Some(id) = workstream.clone() {
                        this.navigate(Screen::Engineering, cx);
                        this.select(id, cx);
                    }
                    cx.notify();
                }
            },
        );
        self.overlays.fork = Some((dialog, subscription));
        cx.notify();
    }

    pub(super) fn render_fork_button(
        &self,
        ws: &Workstream,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        rules::offered(ws).then(|| {
            div()
                .id("fork-button")
                .tooltip(autopilot_ui::tooltip(BUTTON_TITLE))
                .child(Button::new("fork", BUTTON).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.open_fork(window, cx)),
                ))
                .into_any_element()
        })
    }

    pub(super) fn render_stopped_banner(
        &self,
        ws: &Workstream,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        (rules::stopped(ws) && self.overlays.fork.is_none()).then(|| {
            Banner::error(format!("{} {}", rules::STOPPED_TITLE, rules::STOPPED_BODY))
                .action(Button::new("fork-stopped", BUTTON).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.open_fork(window, cx)),
                ))
                .into_any_element()
        })
    }
}
