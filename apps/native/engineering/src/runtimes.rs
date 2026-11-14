//! The Runtimes screen: every worker machine, the key it presented, and the
//! user's approval decision.
//!
//! A runtime that presents an unknown key stays visible here as pending and
//! receives no leases. Approval records who and when; reject and remove
//! disconnect the live socket. The screen never derives a fingerprint itself:
//! it renders the value the API received from the worker's contract.

use crate::screen::{self, header, section_head, ScreenEvent};
use autopilot_shared::api::{ApiClient, ApiResult, Runtime};
use autopilot_shared::present::{
    runtime_approval_detail, runtime_approval_tone, runtime_detail, runtime_fingerprint,
    runtime_key_changed_notice,
};
use autopilot_shared::runtime_identity::RuntimeApprovalState;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    mono, Banner, Button, DotTone, EmptyNote, Panel, StatusDot, Tag,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, EventEmitter, FontWeight, Render,
    SharedString, Window,
};

pub struct RuntimesScreen {
    client: ApiClient,
    runtimes: Vec<Runtime>,
    loading: bool,
    error: Option<String>,
    note: Option<String>,
    /// The runtime whose action request is in flight.
    busy: Option<String>,
}

impl EventEmitter<ScreenEvent> for RuntimesScreen {}

impl RuntimesScreen {
    pub fn new(client: ApiClient, runtimes: Vec<Runtime>, cx: &mut Context<Self>) -> Self {
        let mut screen = Self {
            client,
            runtimes,
            loading: false,
            error: None,
            note: None,
            busy: None,
        };
        screen.refresh(cx);
        screen
    }

    /// The shell's shared runtime list changed; keep this screen in step
    /// without issuing a second read.
    pub fn set_runtimes(&mut self, runtimes: Vec<Runtime>, cx: &mut Context<Self>) {
        if signature(&self.runtimes) != signature(&runtimes) {
            self.runtimes = runtimes;
            cx.notify();
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            |client| client.runtimes(),
            |this, result, cx| {
                this.loading = false;
                match result {
                    Ok(runtimes) => {
                        this.runtimes = runtimes;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.panel_message("runtimes")),
                }
                cx.notify();
            },
        );
    }

    fn decide(
        &mut self,
        runtime: Runtime,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let id = runtime.id.clone();
        let name = runtime.name_or_id().to_owned();
        let id_for_request = id.clone();
        let verb = action.verb();
        self.busy = Some(id);
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| action.request(&client, &id_for_request).map(|_| ()),
            move |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(()) => {
                        this.note = Some(format!("{verb} {name}"));
                        this.refresh(cx);
                        // The sidebar/status-bar runtime list and harness rows
                        // read the same approval state; ask the shell to reload.
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.error = Some(error.message()),
                }
                cx.notify();
            },
        );
    }

    fn card(&self, runtime: &Runtime, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let state = runtime.approval();
        let tone: DotTone = runtime_approval_tone(runtime).into();
        let busy = self.busy.as_deref() == Some(runtime.id.as_str());
        let id = runtime.id.clone();
        let approve_id = id.clone();
        let reject_id = id.clone();
        let remove_id = id.clone();
        let mut actions: Vec<AnyElement> = Vec::new();
        if state == RuntimeApprovalState::Pending || state == RuntimeApprovalState::Removed {
            actions.push(
                Button::new(SharedString::from(format!("runtime-approve-{id}")), "Approve")
                    .primary()
                    .pending(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(runtime) = this.runtimes.iter().find(|r| r.id == approve_id).cloned() {
                            this.decide(runtime, Action::Approve, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        if state != RuntimeApprovalState::Rejected {
            actions.push(
                Button::new(SharedString::from(format!("runtime-reject-{id}")), "Reject")
                    .pending(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(runtime) = this.runtimes.iter().find(|r| r.id == reject_id).cloned() {
                            this.decide(runtime, Action::Reject, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        if state == RuntimeApprovalState::Approved {
            actions.push(
                Button::new(SharedString::from(format!("runtime-remove-{id}")), "Remove")
                    .danger()
                    .pending(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(runtime) = this.runtimes.iter().find(|r| r.id == remove_id).cloned() {
                            this.decide(runtime, Action::Remove, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }

        let mut card = Panel::new()
            .surface(autopilot_ui::Surface::Raised)
            .p(px(14.))
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(StatusDot::new(tone))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(runtime.name_or_id().to_owned()),
                    )
                    .child(Tag::new(state.label()))
                    .when(!runtime.is_online(), |el| el.child(Tag::new("offline")))
                    .child(div().flex_1())
                    .children(actions),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(runtime_detail(runtime)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child("Fingerprint"),
                    )
                    .child(mono(runtime_fingerprint(runtime).to_owned())),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(runtime_approval_detail(runtime)),
            );
        if let Some(notice) = runtime_key_changed_notice(runtime) {
            card = card.child(Banner::warning(notice));
        }
        card.into_any_element()
    }

    fn section(&self, title: &str, hint: Option<&str>, runtimes: &[Runtime], cx: &mut Context<Self>) -> AnyElement {
        if runtimes.is_empty() {
            return div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(section_head(title.to_owned(), hint))
                .child(EmptyNote::new("Nothing here.").compact())
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_head(title.to_owned(), hint))
            .children(runtimes.iter().map(|runtime| self.card(runtime, cx)))
            .into_any_element()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Approve,
    Reject,
    Remove,
}

impl Action {
    fn request(self, client: &ApiClient, id: &str) -> ApiResult<()> {
        match self {
            Action::Approve => client.approve_runtime(id),
            Action::Reject => client.reject_runtime(id),
            Action::Remove => client.remove_runtime(id),
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Action::Approve => "Approved",
            Action::Reject => "Rejected",
            Action::Remove => "Removed",
        }
    }
}

fn signature(runtimes: &[Runtime]) -> Vec<(String, String, Option<String>, Option<String>)> {
    runtimes
        .iter()
        .map(|runtime| {
            (
                runtime.id.clone(),
                runtime.approval_state.clone(),
                runtime.fingerprint.clone(),
                runtime.key_changed_at.clone(),
            )
        })
        .collect()
}

impl Render for RuntimesScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let pending: Vec<Runtime> = self
            .runtimes
            .iter()
            .filter(|runtime| runtime.is_pending())
            .cloned()
            .collect();
        let approved: Vec<Runtime> = self
            .runtimes
            .iter()
            .filter(|runtime| runtime.approval() == RuntimeApprovalState::Approved)
            .cloned()
            .collect();
        let other: Vec<Runtime> = self
            .runtimes
            .iter()
            .filter(|runtime| {
                !runtime.is_pending() && runtime.approval() != RuntimeApprovalState::Approved
            })
            .cloned()
            .collect();
        let refresh = Button::new("runtimes-refresh", "Refresh").on_click(
            cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx)),
        );
        let sub = div()
            .child(if self.loading {
                "Reading runtimes…".to_owned()
            } else {
                format!(
                    "{} runtime{} · {} awaiting approval",
                    self.runtimes.len(),
                    if self.runtimes.len() == 1 { "" } else { "s" },
                    pending.len()
                )
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .child(header("Runtimes", sub, vec![refresh.into_any_element()], None))
            .child(
                div()
                    .id("runtimes-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .px(px(20.))
                    .py(px(16.))
                    .when_some(self.error.clone(), |el, error| {
                        el.child(Banner::error(error))
                    })
                    .when_some(self.note.clone(), |el, note| {
                        el.child(Banner::neutral(note))
                    })
                    .child(self.section(
                        "Pending approval",
                        Some("These machines are connected but receive no leases."),
                        &pending,
                        cx,
                    ))
                    .child(self.section(
                        "Approved",
                        Some("These machines may receive leases."),
                        &approved,
                        cx,
                    ))
                    .when(!other.is_empty(), |el| {
                        el.child(self.section("Not approved", None, &other, cx))
                    })
                    .when(self.runtimes.is_empty() && !self.loading, |el| {
                        el.child(EmptyNote::new(
                            "No runtime has connected yet. Start a worker and its fingerprint will appear here for approval.",
                        ))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(state: &str) -> Runtime {
        serde_json::from_value(serde_json::json!({
            "id": "rt_1",
            "name": "MacBook",
            "status": "online",
            "fingerprint": "rtfp-E805-33A1-553B-90EF-3A88",
            "approvalState": state,
            "host": "mbp",
            "os": "darwin",
            "arch": "arm64",
        }))
        .unwrap()
    }

    #[test]
    fn actions_match_the_state() {
        assert!(runtime("pending").is_pending());
        assert_eq!(runtime("rejected").approval(), RuntimeApprovalState::Rejected);
        assert_eq!(runtime("removed").approval(), RuntimeApprovalState::Removed);
        assert_eq!(runtime("approved").approval(), RuntimeApprovalState::Approved);
        assert_eq!(runtime("pending").name_or_id(), "MacBook");
    }

    #[test]
    fn the_signature_tracks_approval_and_key_changes() {
        let before = vec![runtime("pending")];
        assert_eq!(signature(&before), signature(&before.clone()));
        let mut after = before.clone();
        after[0].approval_state = "approved".to_owned();
        assert_ne!(signature(&before), signature(&after));
        after[0].key_changed_at = Some("2025-01-01T00:00:00Z".to_owned());
        assert_ne!(signature(&before), signature(&after));
    }
}
