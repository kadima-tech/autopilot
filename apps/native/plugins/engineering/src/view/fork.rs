//! "Continue in new workstream" on the detail: the header button, the
//! "This run stopped." banner and the dialog they open.

use super::EngineeringScreen;
use crate::fork::{ForkDialog, ForkEvent};
use autopilot_shared::api::Workstream;
use autopilot_shared::projects::fork::{self as rules, BUTTON, BUTTON_TITLE};
use autopilot_ui::{Banner, Button};
use gpui::{div, prelude::*, AnyElement, AppContext, ClickEvent, Context, Window};

impl EngineeringScreen {
    fn open_fork(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fork.is_some() {
            return;
        }
        let Some(ws) = self.selected_workstream().cloned() else {
            return;
        };
        let project = self.app.project(&ws.project_id).cloned();
        let client = self.client.clone();
        let dialog = cx.new(|cx| ForkDialog::new(client, ws, project.as_ref(), cx));
        let subscription = cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &ForkEvent, window, cx| match event {
                ForkEvent::Close => {
                    this.fork = None;
                    window.focus(&this.focus);
                    cx.notify();
                }
                ForkEvent::Forked(workstream) => {
                    this.fork = None;
                    window.focus(&this.focus);
                    this.host.refresh();
                    if let Some(id) = workstream.clone() {
                        this.select(id, cx);
                    }
                    cx.notify();
                }
            },
        );
        self.fork = Some((dialog, subscription));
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
        (rules::stopped(ws) && self.fork.is_none()).then(|| {
            Banner::error(format!("{} {}", rules::STOPPED_TITLE, rules::STOPPED_BODY))
                .action(Button::new("fork-stopped", BUTTON).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.open_fork(window, cx)),
                ))
                .into_any_element()
        })
    }
}
