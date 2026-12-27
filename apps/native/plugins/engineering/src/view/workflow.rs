use super::{EngineeringScreen, Tab};
use autopilot_chat::PolicyControl;
use autopilot_kit::cards::{dim, hint, title};
use autopilot_kit::screen::{self, Coalesced};
use autopilot_kit::update_pm::{UpdatePm, UpdatePmEvent, UPDATE_PM};
use autopilot_shared::actions::{ActionKind, Command};
use autopilot_shared::api::Workstream;
use autopilot_shared::branch::{BranchMarks, ButtonTone};
use autopilot_shared::ci;
use autopilot_shared::live_work::{self, RunStep, RunStepState, WorkstreamAgent, WorkstreamAgents};
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_shared::present::{self, awaiting_review, count_noun, status_label, workstream_tone};
use autopilot_shared::shell::ShellKind;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{icons, Banner, Button, ButtonVariant, Disclosure, Resizable, StatusDot};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Div, Entity, SharedString, Stateful, Subscription, Window};
use std::collections::BTreeMap;
use std::rc::Rc;

const UPDATE_HINT: &str = "The project manager gets this in its conversation and acts on it. The agent keeps working.";
const RECIPIENT_HINT: &str = "Which agent gets your message";
const MESSAGE_AGENT: &str = "Message agent";

/// The agents of the open workstream's group and what the pane shows of them.
#[derive(Default)]
pub(super) struct Workflow {
    workstream_id: String,
    group: Option<Result<WorkstreamAgents, String>>,
    reads: Coalesced,
    due: bool,
    /// The steps the user opened or closed, by agent and name; the others follow the run.
    toggled: BTreeMap<(String, String), bool>,
    pub(super) hidden: bool,
    recipient: Option<String>,
    update: Option<(Entity<UpdatePm>, Subscription)>,
}

impl Workflow {
    fn agents(&self) -> &[WorkstreamAgent] {
        match &self.group {
            Some(Ok(group)) => &group.agents,
            _ => &[],
        }
    }
}

impl EngineeringScreen {
    pub(super) fn is_tree(&self) -> bool {
        self.app.shell == ShellKind::Tree && self.app.scope.project_id().is_some()
    }

    /// In the tree the conversation has the page to itself, and the rest is behind the run details.
    pub(super) fn on_conversation(&self) -> bool {
        self.is_tree() && self.current_tab() == Tab::Activity && self.others.element().is_none()
    }

    pub(super) fn load_workflow(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone().filter(|_| self.is_tree()) else { return };
        if self.workflow.workstream_id != id {
            self.workflow = Workflow { workstream_id: id.clone(), hidden: self.workflow.hidden, reads: std::mem::take(&mut self.workflow.reads), due: self.workflow.due, ..Workflow::default() };
        }
        if !self.workflow.reads.start() {
            return;
        }
        let read = id.clone();
        self.fetch(
            cx,
            move |client| client.workstream_agents(&read),
            move |this, result, cx| {
                if this.workflow.workstream_id == id {
                    this.workflow.group = Some(result.map_err(|error| error.to_string()));
                    this.sync_recipients(cx);
                }
                if this.workflow.reads.finish() {
                    this.load_workflow(cx);
                }
            },
        );
    }

    pub(super) fn work_changed(&mut self, id: &str, cx: &mut Context<Self>) {
        let ours = self.workflow.workstream_id == id || self.workflow.agents().iter().any(|agent| agent.workstream_id == id);
        if ours && self.is_tree() {
            screen::within_a_second(self, |this| &mut this.workflow.due, cx, |this, cx| this.load_workflow(cx));
        }
    }

    fn sync_recipients(&mut self, cx: &mut Context<Self>) {
        let (Some(Ok(group)), Some(detail)) = (&self.workflow.group, &self.detail) else { return };
        let choices = live_work::recipients(group);
        if !choices.iter().any(|choice| Some(&choice.workstream_id) == self.workflow.recipient.as_ref()) {
            self.workflow.recipient = None;
        }
        let to = self.workflow.recipient.clone();
        let selected = to.as_ref().and_then(|id| choices.iter().position(|choice| &choice.workstream_id == id)).unwrap_or(0);
        detail.backend.set_recipient(choices.get(selected).filter(|_| to.is_some()).cloned());
        let this = cx.entity().downgrade();
        let labels = choices.iter().map(|choice| SharedString::from(format!("To {}", choice.label))).collect();
        let control = (choices.len() > 1).then(|| PolicyControl {
            labels,
            tooltip: RECIPIENT_HINT.into(),
            selected: Some(selected),
            on_select: Rc::new(move |ix, _, cx| {
                let to = choices.get(ix).filter(|_| ix > 0).map(|choice| choice.workstream_id.clone());
                let _ = this.update(cx, |this, cx| {
                    this.workflow.recipient = to;
                    this.sync_recipients(cx);
                    cx.notify();
                });
            }),
        });
        detail.chat.update(cx, |chat, cx| chat.set_policy(control, cx));
    }

    fn open_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else { return };
        let dialog = cx.new(|cx| UpdatePm::new(UPDATE_HINT, None, window, cx));
        let events = cx.subscribe(&dialog, move |this, _, event: &UpdatePmEvent, cx| match event {
            UpdatePmEvent::Send { text, request_key, .. } => {
                let command = Command::report(&id, text, request_key);
                this.fetch(cx, move |client| Ok(command.run(&client)), |this, result, cx| {
                    let refused = result.map_err(|error| error.to_string()).and_then(|sent| sent).err();
                    match (refused, &this.workflow.update) {
                        (Some(error), Some((dialog, _))) => dialog.update(cx, |dialog, cx| dialog.failed(error, cx)),
                        _ => this.workflow.update = None,
                    }
                });
            }
            UpdatePmEvent::Cancel => {
                this.workflow.update = None;
                cx.notify();
            }
        });
        self.workflow.update = Some((dialog, events));
        cx.notify();
    }

    pub(super) fn update_dialog(&self) -> Option<Entity<UpdatePm>> {
        self.workflow.update.as_ref().map(|(dialog, _)| dialog.clone())
    }

    /// What the shell shows beside the title while the conversation is open.
    pub(super) fn crumb_actions(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(ws) = self.selected_workstream().cloned().filter(|_| self.on_conversation()) else {
            return Vec::new();
        };
        let toggle = Button::new("workflow-toggle", live_work::WORKFLOW)
            .variant(ButtonVariant::Plain)
            .tooltip_text(if self.workflow.hidden { "Show the workflow" } else { "Hide the workflow" })
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.workflow.hidden = !this.workflow.hidden;
                cx.notify();
            }));
        let primary = self.primary_button(&ws, cx).map(|(button, _)| button);
        primary.into_iter().chain([toggle.into_any_element()]).collect()
    }

    pub(super) fn render_conversation(&self, ws: &Workstream, body: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let status: Vec<AnyElement> = self.render_action_status().into_iter().chain(self.render_stopped_banner(ws, cx)).collect();
        let centre = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .when(!status.is_empty(), |el| el.child(div().flex_none().flex().flex_col().gap(px(8.)).px(px(20.)).py(px(8.)).children(status)))
            .children(self.detail.as_ref().and_then(|detail| self.render_watching(detail, cx)))
            .child(body);
        let pane = (!self.workflow.hidden).then(|| Resizable::new(panels::ENGINEERING_WORKFLOW, Edge::Left, self.render_workflow(ws, cx)));
        div().flex_1().min_w_0().h_full().flex().child(centre).children(pane).into_any_element()
    }

    fn render_workflow(&self, ws: &Workstream, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let agents = self.workflow.agents();
        let needs_you = !ws.attentions.is_empty();
        let tone = workstream_tone(&ws.status);
        let ticket = ws.project_task_id.as_ref().and_then(|id| self.links.task(id)).and_then(|task| task.identifier);
        let several = agents.len() > 1;
        let head = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().flex().items_center().gap(px(8.)).child(title(live_work::WORKFLOW).text_size(text::title())).child(div().flex_1()).children(ticket.map(hint)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(StatusDot::new(tone.into()))
                    .child(div().text_size(text::control()).text_color(color(theme().tone(tone))).child(status_label(&ws.status).to_owned()))
                    .when(several, |el| el.child(hint(format!("· {}", count_noun(agents.len(), "agent"))))),
            );
        let body = match &self.workflow.group {
            None => vec![hint("Loading the agents…").into_any_element()],
            Some(Err(error)) => vec![Banner::error(format!("Could not load the agents: {error}"))
                .action(Button::new("workflow-retry", "Retry").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.load_workflow(cx))))
                .into_any_element()],
            Some(Ok(_)) => agents.iter().map(|agent| self.render_agent(agent, several, needs_you && agent.workstream_id == ws.id, cx)).collect(),
        };
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(
                div()
                    .id("workflow-pane")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .px(px(16.))
                    .py(px(14.))
                    .child(head)
                    .children(body)
                    .child(self.render_ways_on(ws, cx)),
            )
            .when(!ws.archived, |el| el.child(self.render_workflow_footer(ws, cx)))
            .into_any_element()
    }

    fn render_agent(&self, agent: &WorkstreamAgent, several: bool, needs_you: bool, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let (standing, tone) = live_work::standing(agent, needs_you);
        let id = agent.workstream_id.clone();
        let other = Some(&id) != self.selected.as_ref();
        let name = div()
            .id(SharedString::from(format!("workflow-agent-{id}")))
            .flex()
            .items_center()
            .gap(px(7.))
            .child(StatusDot::new(tone.into()))
            .child(title(agent.role.clone()).text_size(text::control()))
            .child(div().flex_1().min_w_0().truncate().text_size(text::small()).text_color(color(base.faint)).child(if other { agent.title.clone() } else { String::new() }))
            .child(div().flex_none().text_size(text::small()).text_color(color(theme().tone(tone))).child(standing))
            .when(other, |el| {
                el.cursor_pointer()
                    .child(icons::line("chevron-right", 12., base.faint))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_workstream(id.clone(), None, None, cx)))
            });
        let place = live_work::harness_line(agent, &self.app.harnesses);
        let open = live_work::open_step(&agent.steps);
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .when(several, |el| el.child(name))
            .when(!place.is_empty(), |el| el.child(hint(place)))
            .children(live_work::place_note(agent).map(|(note, tone)| div().text_size(text::small()).text_color(color(theme().tone(tone))).child(note)))
            .when(agent.steps.is_empty() && agent.state.is_some(), |el| el.child(hint(live_work::NO_STEPS)))
            .children(agent.steps.iter().map(|step| self.render_step(&agent.workstream_id, step, open == Some(step.name.as_str()), cx)))
            .into_any_element()
    }

    fn render_step(&self, agent: &str, step: &RunStep, live: bool, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let tone = color(theme().tone(live_work::step_tone(step.state)));
        let key = (agent.to_owned(), step.name.clone());
        let detail = step.detail.clone().filter(|detail| !detail.trim().is_empty());
        let open = detail.is_some() && self.workflow.toggled.get(&key).copied().unwrap_or(live);
        let mark = match step.state {
            RunStepState::Done => icons::line("check", 13., base.green),
            RunStepState::Failed => icons::line("warning", 13., base.red),
            RunStepState::Running => StatusDot::new(live_work::step_tone(step.state).into()).size(px(8.)).into_any_element(),
            RunStepState::Pending | RunStepState::Skipped => div().size(px(9.)).rounded(px(5.)).border_1().border_color(tone).into_any_element(),
        };
        let quiet = matches!(step.state, RunStepState::Pending | RunStepState::Skipped);
        let summary = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_none().w(px(14.)).flex().justify_center().child(mark))
            .child(div().flex_1().min_w_0().text_color(color(if quiet { base.faint } else { base.text })).child(step.name.clone()))
            .child(div().flex_none().text_size(text::small()).text_color(color(base.faint)).child(if step.state == RunStepState::Skipped { "Skipped".to_owned() } else { live_work::step_time(step) }));
        let row = Disclosure::new(SharedString::from(format!("workflow-step-{agent}-{}", step.name)), summary).open(open);
        match detail {
            None => row.into_any_element(),
            Some(detail) => row
                .on_toggle(cx.listener(move |this, open: &bool, _, cx| {
                    this.workflow.toggled.insert(key.clone(), *open);
                    cx.notify();
                }))
                .child(dim(detail).pl(px(38.)).text_size(text::small()))
                .into_any_element(),
        }
    }

    fn render_ways_on(&self, ws: &Workstream, cx: &mut Context<Self>) -> Div {
        let base = theme().base;
        let has_ci = ws.ci.is_some() || ws.pr_url.is_some();
        let (ci_line, ci_tone) = ci::observed_line(ws.ci.as_ref(), present::now_seconds());
        let review = awaiting_review(&ws.status).then(|| {
            Button::new("workflow-review", format!("{} →", live_work::REVIEW_CHANGES))
                .variant(ButtonVariant::Warning)
                .full_width()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_tab(Tab::Changes, cx)))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .pt(px(10.))
            .border_t_1()
            .border_color(color(base.line_soft))
            .children(review)
            .when(has_ci, |el| {
                let line = div().text_color(color(theme().tone(ci_tone))).child(ci_line);
                el.child(way("workflow-ci", "CI", Some(line)).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_tab(Tab::Ci, cx))))
            })
            .child(way("workflow-terminal", "Terminal", None).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_tab(Tab::Terminal, cx))))
            .child(way("workflow-details", live_work::RUN_DETAILS, None).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_tab(Tab::Task, cx))))
    }

    fn render_workflow_footer(&self, ws: &Workstream, cx: &mut Context<Self>) -> Div {
        let update = Button::new("workflow-update-pm", format!("{UPDATE_PM} →")).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_update(window, cx)));
        div()
            .flex_none()
            .flex()
            .justify_between()
            .gap(px(8.))
            .px(px(16.))
            .py(px(10.))
            .border_t_1()
            .border_color(color(theme().base.line_soft))
            .child(Button::new("workflow-message", MESSAGE_AGENT).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                if let Some(detail) = &this.detail {
                    detail.chat.read(cx).focus_composer(window, cx);
                }
            })))
            .child(if awaiting_review(&ws.status) { update } else { update.primary() })
    }

    /// The button of the workstream's main action, and whether it ends something.
    pub(super) fn primary_button(&self, ws: &Workstream, cx: &mut Context<Self>) -> Option<(AnyElement, bool)> {
        let action = self.primary_action(ws)?;
        let busy = self.detail.as_ref().and_then(|detail| detail.busy.as_deref());
        if action.kind == ActionKind::Answer {
            return Some((self.render_answer(ws, busy.is_none(), cx), false));
        }
        let button = Button::new("primary-action", action.label.clone())
            .variant(variant(self.branch_state(ws).button_tone(action.kind)))
            .when_some(action.title.clone(), |button, title| button.tooltip_text(title))
            .pending(busy == Some("primary"))
            .disabled(busy.is_some() || action.disabled)
            .explains_when_disabled()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.primary(cx)));
        Some((button.into_any_element(), action.kind == ActionKind::Cancel))
    }
}

fn variant(tone: ButtonTone) -> ButtonVariant {
    match tone {
        ButtonTone::Plain => ButtonVariant::Plain,
        ButtonTone::Primary => ButtonVariant::Primary,
        ButtonTone::Success => ButtonVariant::Success,
        ButtonTone::Warning => ButtonVariant::Warning,
        ButtonTone::Danger => ButtonVariant::Danger,
    }
}

fn way(id: &'static str, label: &'static str, fact: Option<Div>) -> Stateful<Div> {
    let base = theme().base;
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .py(px(5.))
        .px(px(4.))
        .rounded(px(5.))
        .cursor_pointer()
        .text_size(text::control())
        .text_color(color(base.dim))
        .hover(move |el| el.bg(color(base.panel_3)))
        .child(label)
        .child(div().flex_1())
        .children(fact.map(|fact| fact.text_size(text::small())))
        .child(icons::line("chevron-right", 12., base.faint))
}
