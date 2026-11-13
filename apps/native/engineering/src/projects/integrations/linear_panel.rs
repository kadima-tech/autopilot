//! The Linear connection (`LinearIntegrationPanel.tsx`): its form and save.

use super::{field_row, footer, hint_row, IntegrationsPanel};
use crate::projects::{panel, prose};
use autopilot_shared::projects::integrations::{
    last_synced, linear_saved, task_delivery, LinearDraft, LINEAR,
};
use autopilot_shared::projects::linear_status;
use autopilot_ui::{Banner, Button, Field, Pill};
use gpui::{prelude::*, AnyElement, ClickEvent, Context};

impl IntegrationsPanel {
    pub(super) fn save_linear(&mut self, cx: &mut Context<Self>) {
        let mut draft = LinearDraft::read(None);
        draft.team_id = self.linear.team.read(cx).text().to_owned();
        draft.assignee_id = self.linear.assignee.read(cx).text().to_owned();
        draft.api_key = self.linear.key.read(cx).text().to_owned();
        draft.toggles = self.linear.toggles;
        let existing = self.linear_row().is_some();
        match draft.save_payload(&self.project.id, self.linear_row()) {
            Err(error) => {
                self.linear.status.error = Some(error);
                cx.notify();
            }
            Ok(payload) => self.write(
                LINEAR,
                "project.integration.save",
                payload,
                "Could not save the Linear connection.",
                move |this, _, cx| {
                    this.linear.key.update(cx, |input, cx| input.clear(cx));
                    linear_saved(existing).to_owned()
                },
                cx,
            ),
        }
    }

    pub(super) fn render_linear(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = self.linear_row();
        let busy = self.linear.status.busy;
        let (pill, label) = linear_status(&self.project);
        let delivery = task_delivery(Some(LINEAR), &self.project.integrations);
        let mut left = Vec::new();
        let mut right = Vec::new();
        if row.is_some() {
            left.push(self.remove_button(LINEAR, busy, cx));
            right.push(self.sync_button(LINEAR, busy, cx));
        }
        right.push(
            Button::new(
                "linear-save",
                if row.is_some() {
                    "Save connection"
                } else {
                    "Connect Linear"
                },
            )
            .primary()
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_linear(cx)))
            .into_any_element(),
        );
        let confirm = self
            .linear
            .confirm_remove
            .then(|| self.confirm_remove(LINEAR, cx));
        let toggles = self.toggles(LINEAR, self.linear.toggles, busy, cx);
        panel("Linear", None, vec![Pill::new(pill, label).into_any_element()])
            .child(prose("Two-way ticket sync: Linear issues appear on this project's board, and edits here push back. Moving a card to In Progress in our planner claims the ticket and starts an agent; a status change made in Linear updates the card but never starts one."))
            .child(hint_row(delivery.line()))
            .child(field_row(
                Field::new("Linear team UUID", self.linear.team.clone())
                    .hint("The team's id from Linear settings, not its short key (for example ENG)."),
                Field::new("Claim as (user id)", self.linear.assignee.clone()),
            ))
            .child(Field::new("Linear API key", self.linear.key.clone()))
            .child(toggles)
            .children(row.and_then(last_synced).map(hint_row))
            .children(
                row.and_then(|r| r.status.message.clone())
                    .map(|m| Banner::error(m).into_any_element()),
            )
            .children(confirm)
            .children(self.linear.status.banners())
            .child(footer(left, right))
            .into_any_element()
    }
}
