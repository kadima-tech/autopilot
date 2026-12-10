use super::inspector::{heading, muted, section};
use super::model::{self, Pending, STALE};
use super::CanvasScreen;
use autopilot_shared::api::{encode as path, ApiError};
use autopilot_ui::{Banner, Button};
use gpui::{prelude::*, px, ClickEvent, Context, Div};
use serde_json::json;

impl CanvasScreen {
    pub(super) fn draft(&self) -> Option<&Pending> {
        self.canvas()?.pending.as_ref().filter(|p| p.is_draft())
    }

    pub(super) fn commit_draft(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(draft)) = (self.project.clone(), self.draft()) else {
            return;
        };
        // The composer's choice, so the task doesn't run on the project default.
        let harness = match self.agent.as_ref() {
            Some(agent) => agent.chat.read(cx).selected_harness(cx),
            None => Ok(Default::default()),
        };
        let harness = match harness {
            Ok(harness) => harness,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        let task = model::draft_task(&project, &draft.summary, harness);
        self.write(
            move |client| {
                autopilot_shared::api::run_command(
                    &client,
                    "task.create",
                    task,
                    "Could not create the task.",
                )
                .map_err(ApiError::Local)?;
                client.send_json(
                    "POST",
                    &format!("/api/canvas/{}/pending/accept", path(&project)),
                    json!({}),
                )
            },
            |this, _, _| this.node = None,
            cx,
        );
    }

    pub(super) fn discard_draft(&mut self, cx: &mut Context<Self>) {
        self.decide("dismiss", cx);
    }

    /// A draft the canvas has moved past offers a refresh before it can be committed.
    pub(super) fn render_draft(&mut self, key: &'static str, cx: &mut Context<Self>) -> Div {
        let Some(draft) = self.draft().cloned() else {
            return section();
        };
        let stale = self
            .canvas()
            .is_some_and(|canvas| draft.base_revision != canvas.revision);
        let id = |suffix: &str| gpui::SharedString::from(format!("{key}-{suffix}"));
        let commit = if stale {
            Button::new(id("refresh"), "Refresh draft")
                .primary()
                .pending(self.busy)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.decide("refresh", cx)))
        } else {
            Button::new(id("commit"), "Commit")
                .primary()
                .pending(self.busy)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.commit_draft(cx)))
        };
        section()
            .child(heading("Draft proposal"))
            .child(if stale {
                Banner::error(STALE).into_any_element()
            } else {
                muted(draft.summary).into_any_element()
            })
            .child(muted(model::DRAFT_HINT))
            .child(
                gpui::div()
                    .flex()
                    .gap(px(6.))
                    .child(commit)
                    .child(
                        Button::new(id("discard"), "Discard").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.discard_draft(cx)),
                        ),
                    ),
            )
    }
}
