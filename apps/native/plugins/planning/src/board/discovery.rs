//! Discovery on the ticket page, inside the Now section: what the engineering
//! agent inspected, why it stopped (missing access, a split to decide, or
//! approaches to choose among) and what the user can do about it. For a split:
//! split as suggested, adjust the split, or accept the risk and proceed. For
//! options: choose one, or write your own, which reaches the run waiting on it
//! just as the workstream's card does. The decision is recorded on the ticket
//! with who and when, and stays visible. Wording and rules come from the
//! server and `autopilot_shared::planning::discovery`; this only draws them.

use super::{field, read};
use crate::PlanningScreen;
use autopilot_chat::widgets::choice_option;
use autopilot_kit::screen;
use autopilot_shared::api::command_outcome;
use autopilot_shared::design::{ProjectTask, TaskDiscovery};
use autopilot_shared::planning::board::move_outcome;
use autopilot_shared::chat::choice::{choose_label, constraints_line};
use autopilot_shared::planning::discovery::{
    accept_payload, accept_summary, can_choose, can_decide, can_proceed_anyway, choose_payload,
    discovery_of, drafts, evidence, needs_person_line, options_line, receipt, split_payload,
    PackageDraft, CHOOSE_FAILED, DECIDE_FAILED,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, TextInput};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, FontWeight, SharedString};

/// The most packages a split can have (the server's limit), and their labels.
const PACKAGE_LABELS: [&str; 8] = [
    "Package 1",
    "Package 2",
    "Package 3",
    "Package 4",
    "Package 5",
    "Package 6",
    "Package 7",
    "Package 8",
];

/// Where the user is in deciding an open split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DiscoveryStep {
    /// Reviewing the suggested packages before recording them.
    Split,
    /// Editing the packages before recording them.
    Adjust,
    /// Reviewing the risk that would be accepted.
    Accept,
    /// Writing their own approach instead of one of the options.
    Own,
}

/// The discovery form's state on the open ticket.
pub(super) struct DiscoveryForm {
    pub(super) step: Option<DiscoveryStep>,
    pub(super) busy: bool,
    pub(super) error: Option<String>,
    pub(super) evidence_open: bool,
    /// The adjust step's title and risk inputs, one pair per package.
    pub(super) edits: Vec<(Entity<TextInput>, Entity<TextInput>)>,
    /// The user's own approach, while they write it.
    pub(super) own: Option<Entity<TextInput>>,
}

impl DiscoveryForm {
    pub(super) fn new() -> Self {
        Self {
            step: None,
            busy: false,
            error: None,
            evidence_open: false,
            edits: Vec::new(),
            own: None,
        }
    }
}

pub(super) fn panel(tone: u32) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(color(tone))
}

pub(super) fn heading(label: &str, tone: u32) -> gpui::Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(tone))
        .child(label.to_owned())
}

pub(super) fn subheading(label: &str) -> gpui::Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme().base.text))
        .child(label.to_owned())
}

pub(super) fn dim(text_: String) -> gpui::Div {
    div().text_color(color(theme().base.dim)).child(text_)
}

/// The packages as cards that wrap: two across at desktop, one at 900px.
fn package_cards(packages: &[PackageDraft]) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .flex_wrap()
        .gap(px(8.))
        .children(packages.iter().enumerate().map(|(index, package)| {
            div()
                .id(SharedString::from(format!("discovery-package-{index}")))
                .flex()
                .flex_col()
                .gap(px(4.))
                .min_w(px(240.))
                .flex_1()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(color(base.line))
                .bg(color(base.panel_2))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(base.text))
                        .child(package.title.clone()),
                )
                .child(div().text_color(color(base.dim)).child(package.risk.clone()))
        }))
        .into_any_element()
}

impl PlanningScreen {
    /// A fresh form for the ticket that was just opened.
    pub(super) fn reset_discovery(&mut self) {
        self.board.discovery = DiscoveryForm::new();
    }

    /// Open the adjust step with the proposed packages as editable fields.
    fn begin_adjust(&mut self, proposed: Vec<PackageDraft>, cx: &mut Context<Self>) {
        self.board.discovery.edits = proposed
            .iter()
            .take(PACKAGE_LABELS.len())
            .map(|package| {
                let title = cx.new(|cx| TextInput::new("Work package", cx));
                let risk = cx.new(|cx| TextInput::new("The risk this package removes", cx));
                let (t, r) = (package.title.clone(), package.risk.clone());
                title.update(cx, |input, cx| input.set_text(t, cx));
                risk.update(cx, |input, cx| input.set_text(r, cx));
                (title, risk)
            })
            .collect();
        self.set_discovery_step(Some(DiscoveryStep::Adjust), cx);
    }

    /// Open the "write your own approach" step with an empty field.
    fn begin_own(&mut self, cx: &mut Context<Self>) {
        self.board.discovery.own =
            Some(cx.new(|cx| TextInput::new("How should the agent solve it?", cx)));
        self.set_discovery_step(Some(DiscoveryStep::Own), cx);
    }

    fn set_discovery_step(&mut self, step: Option<DiscoveryStep>, cx: &mut Context<Self>) {
        self.board.discovery.step = step;
        self.board.discovery.error = None;
        cx.notify();
    }

    /// Send the user's decision. The server records who and when, creates the
    /// packages for a split and, for an accepted risk, starts the work through
    /// the board's own start path (so worker-start approval still applies).
    fn decide_discovery(
        &mut self,
        payload: Result<serde_json::Value, &'static str>,
        cx: &mut Context<Self>,
    ) {
        self.send_discovery("projectTask.decideDiscovery", DECIDE_FAILED, payload, cx);
    }

    /// Send the user's choice of approach. The server hands it to the run
    /// waiting on it, as the workstream's card would; when no run waits (the
    /// separate Discovery step) the ticket starts with it.
    fn choose_discovery(
        &mut self,
        payload: Result<serde_json::Value, &'static str>,
        cx: &mut Context<Self>,
    ) {
        self.send_discovery("projectTask.chooseDiscoveryOption", CHOOSE_FAILED, payload, cx);
    }

    /// Send one discovery command; its outcome shows on the ticket.
    fn send_discovery(
        &mut self,
        command: &'static str,
        failed: &'static str,
        payload: Result<serde_json::Value, &'static str>,
        cx: &mut Context<Self>,
    ) {
        if self.board.discovery.busy {
            return;
        }
        let payload = match payload {
            Ok(payload) => payload,
            Err(error) => {
                self.board.discovery.error = Some(error.to_owned());
                cx.notify();
                return;
            }
        };
        self.board.discovery.busy = true;
        self.board.discovery.error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.command(command, payload),
            move |this, result, cx| {
                this.board.discovery.busy = false;
                match command_outcome(result, failed) {
                    Ok(result) => {
                        this.board.discovery.step = None;
                        this.board.discovery.error = None;
                        this.board.notice = move_outcome(result.as_ref(), false);
                    }
                    Err(error) => this.board.discovery.error = Some(error),
                }
                this.load_tasks(cx);
            },
        );
    }

    /// The discovery block of the Now section: nothing while the agent is
    /// still inspecting (the Now line says so), else its result.
    pub(super) fn render_discovery(
        &self,
        task: &ProjectTask,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let discovery = discovery_of(task)?;
        let base = theme().base;
        let id = task.id.clone();
        let body = match discovery.status.as_str() {
            "blocked" => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    panel(base.amber)
                        .child(heading(&discovery.label, base.amber))
                        .child(dim(format!(
                            "The run waits for your answer. It needs {}. Answer its request in the run; implementation is paused until then.",
                            discovery
                                .missing_access
                                .clone()
                                .unwrap_or_else(|| "access it has not named".to_owned())
                        )))
                        .when(!discovery.asked.is_empty(), |panel| {
                            panel.child(dim(format!("Asked for: {}", discovery.asked.join("; "))))
                        }),
                )
                .child(self.render_evidence(discovery, cx)),
            "split_proposed" => {
                let packages = drafts(discovery);
                let mut block = div().flex().flex_col().gap(px(10.)).child(
                    panel(base.amber)
                        .child(heading("Needs you · Review proposed split", base.amber))
                        .child(dim(format!(
                            "Discovery recommends {} work packages to reduce risk. Implementation is paused.",
                            packages.len()
                        ))),
                );
                if !discovery.summary.is_empty() {
                    block = block
                        .child(div().text_color(color(base.text)).child(discovery.summary.clone()));
                }
                block = match self.board.discovery.step {
                    Some(DiscoveryStep::Adjust) => block.child(self.render_adjust(&id, cx)),
                    Some(DiscoveryStep::Accept) => {
                        block.child(self.render_accept(&id, discovery, cx))
                    }
                    Some(DiscoveryStep::Split) => {
                        block.child(self.render_split(&id, &packages, cx))
                    }
                    None | Some(DiscoveryStep::Own) => block
                        .child(subheading("Proposed work packages"))
                        .child(package_cards(&packages))
                        .child(self.render_evidence(discovery, cx))
                        .child(self.render_choices(discovery, packages, cx)),
                };
                block.children(self.board.discovery.error.clone().map(|error| {
                    div()
                        .text_size(text::small())
                        .text_color(color(base.red))
                        .child(error)
                }))
            }
            "proceed" => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    panel(base.line)
                        .child(heading("Discovery complete · Proceed", base.green))
                        .child(dim(if discovery.summary.is_empty() {
                            "Implementation continues in this run.".to_owned()
                        } else {
                            format!("{} Implementation continues in this run.", discovery.summary)
                        })),
                )
                .child(self.render_evidence(discovery, cx)),
            "needs_human" => {
                let block = div().flex().flex_col().gap(px(10.)).child(
                    panel(base.amber)
                        .child(heading(&discovery.label, base.amber))
                        .child(dim(needs_person_line(discovery))),
                );
                let block = match self.board.discovery.step {
                    Some(DiscoveryStep::Accept) => {
                        block.child(self.render_accept(&id, discovery, cx))
                    }
                    _ => block
                        .child(self.render_evidence(discovery, cx))
                        .child(self.render_proceed_anyway(discovery, cx)),
                };
                block.children(self.board.discovery.error.clone().map(|error| {
                    div()
                        .text_size(text::small())
                        .text_color(color(base.red))
                        .child(error)
                }))
            }
            "options_proposed" => {
                let block = div().flex().flex_col().gap(px(10.)).child(
                    panel(base.amber)
                        .child(heading(&discovery.label, base.amber))
                        .child(dim(options_line(discovery)))
                        .children(constraints_line(&discovery.constraints).map(|line| {
                            div().text_size(text::small()).text_color(color(base.amber)).child(line)
                        })),
                );
                let block = match self.board.discovery.step {
                    Some(DiscoveryStep::Own) => block.child(self.render_own(&id, cx)),
                    _ => block
                        .child(subheading("Approaches to choose from"))
                        .child(self.render_options(&id, discovery, cx))
                        .child(self.render_evidence(discovery, cx)),
                };
                block.children(self.board.discovery.error.clone().map(|error| {
                    div()
                        .text_size(text::small())
                        .text_color(color(base.red))
                        .child(error)
                }))
            }
            "option_chosen" => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    panel(base.line)
                        .child(heading(&discovery.label, base.green))
                        .children(discovery.choice_line.clone().map(|line| {
                            div().text_color(color(base.text)).child(format!("Chosen: {line}"))
                        })),
                )
                .child(self.render_evidence(discovery, cx)),
            "risk_accepted" | "split_recorded" => {
                let accepted = discovery.status == "risk_accepted";
                let recorded: Vec<PackageDraft> = discovery
                    .decision
                    .as_ref()
                    .filter(|_| !accepted)
                    .map(|decision| {
                        decision
                            .packages
                            .iter()
                            .map(|p| PackageDraft {
                                title: p.title.clone(),
                                risk: p.risk.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        panel(base.line)
                            .child(heading(
                                if accepted {
                                    "Risk accepted · Continuing implementation"
                                } else {
                                    "Split recorded · Packages remain unstarted"
                                },
                                base.green,
                            ))
                            .children(
                                receipt(discovery)
                                    .map(|line| div().text_color(color(base.text)).child(line)),
                            ),
                    )
                    .when(!recorded.is_empty(), |el| el.child(package_cards(&recorded)))
                    .child(self.render_evidence(discovery, cx))
            }
            _ => return None,
        };
        Some(body.into_any_element())
    }

    /// "Inspection evidence": what was inspected and what could not be, folded.
    fn render_evidence(&self, discovery: &TaskDiscovery, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let open = self.board.discovery.evidence_open;
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div().flex().child(
                    Button::new(
                        "task-detail-discovery-evidence",
                        if open {
                            "▾ Inspection evidence"
                        } else {
                            "▸ Inspection evidence"
                        },
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.board.discovery.evidence_open = !this.board.discovery.evidence_open;
                        cx.notify();
                    })),
                ),
            )
            .when(open, |el| {
                el.children(evidence(discovery).into_iter().map(|(label, value)| {
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            div()
                                .w(px(120.))
                                .flex_none()
                                .text_color(color(base.dim))
                                .child(label),
                        )
                        .child(div().min_w_0().flex_1().child(value))
                }))
            })
            .into_any_element()
    }

    /// The three choices of an open split.
    fn render_choices(
        &self,
        discovery: &TaskDiscovery,
        proposed: Vec<PackageDraft>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !can_decide(discovery) {
            return div().into_any_element();
        }
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(
                Button::new("task-detail-discovery-split", "Split as suggested")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.set_discovery_step(Some(DiscoveryStep::Split), cx)
                    })),
            )
            .child(
                Button::new("task-detail-discovery-adjust", "Adjust split").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| this.begin_adjust(proposed.clone(), cx),
                )),
            )
            .child(
                Button::new("task-detail-discovery-accept", "Accept risk and proceed").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.set_discovery_step(Some(DiscoveryStep::Accept), cx)
                    }),
                ),
            )
            .into_any_element()
    }

    /// Every approach with its Choose button, then "Write your own". Choosing
    /// sends at once, as on the workstream's card.
    fn render_options(&self, id: &str, discovery: &TaskDiscovery, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.board.discovery.busy;
        let enabled = can_choose(discovery) && !busy;
        let options = discovery.option_cards.iter().map(|option| {
            let (id, number) = (id.to_owned(), option.number);
            let choose = Button::new(
                SharedString::from(format!("task-detail-discovery-choose-{number}")),
                choose_label(option),
            )
            .disabled(!enabled)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.choose_discovery(choose_payload(&id, Some(number), ""), cx)
            }));
            choice_option(option, choose)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(options)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("task-detail-discovery-own", "Write your own")
                            .disabled(!enabled)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.begin_own(cx))),
                    )
                    .child(dim("Describe another approach; the agent continues with it.".to_owned()).text_size(text::small())),
            )
            .into_any_element()
    }

    /// Write your own approach, then send it.
    fn render_own(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some(own) = self.board.discovery.own.clone() else {
            return div().into_any_element();
        };
        let id = id.to_owned();
        self.confirm_step(
            "Write your own approach",
            field("Your approach", &own),
            "The agent implements this instead of the options discovery listed.",
            "Send my approach",
            move |this: &mut Self, cx: &mut Context<Self>| {
                let text = read(&own, cx);
                this.choose_discovery(choose_payload(&id, None, &text), cx)
            },
            cx,
        )
    }

    /// The way out of a discovery that needs a person: proceed without it.
    /// Starting the ticket again (the board's own start) re-runs discovery.
    fn render_proceed_anyway(&self, discovery: &TaskDiscovery, cx: &mut Context<Self>) -> AnyElement {
        if !can_proceed_anyway(discovery) {
            return div().into_any_element();
        }
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(
                Button::new("task-detail-discovery-proceed", "Proceed anyway")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.set_discovery_step(Some(DiscoveryStep::Accept), cx)
                    })),
            )
            .into_any_element()
    }

    /// Confirm a split as suggested.
    fn render_split(
        &self,
        id: &str,
        packages: &[PackageDraft],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, sent) = (id.to_owned(), packages.to_vec());
        self.confirm_step(
            "Review the proposed work packages",
            package_cards(packages),
            "The packages become ordinary tickets and remain unstarted.",
            "Record split",
            move |this: &mut Self, cx: &mut Context<Self>| {
                this.decide_discovery(split_payload(&id, &sent), cx)
            },
            cx,
        )
    }

    /// Edit the packages, then record the split.
    fn render_adjust(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let fields = div().flex().flex_col().gap(px(8.)).children(
            self.board
                .discovery
                .edits
                .iter()
                .enumerate()
                .map(|(index, (title, risk))| {
                    panel(theme().base.line)
                        .child(field(PACKAGE_LABELS[index], title))
                        .child(field("Risk reduced", risk))
                }),
        );
        let id = id.to_owned();
        self.confirm_step(
            "Adjust the work packages",
            fields.into_any_element(),
            "The packages become ordinary tickets and remain unstarted.",
            "Record split",
            move |this: &mut Self, cx: &mut Context<Self>| {
                let edited: Vec<PackageDraft> = this
                    .board
                    .discovery
                    .edits
                    .iter()
                    .map(|(title, risk)| PackageDraft {
                        title: read(title, cx),
                        risk: read(risk, cx),
                    })
                    .collect();
                this.decide_discovery(split_payload(&id, &edited), cx)
            },
            cx,
        )
    }

    /// Confirm accepting the risk.
    fn render_accept(
        &self,
        id: &str,
        discovery: &TaskDiscovery,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = id.to_owned();
        self.confirm_step(
            "Review the risk you would accept",
            div()
                .text_color(color(theme().base.text))
                .child(accept_summary(discovery))
                .into_any_element(),
            "The ticket records the risks, your name and the time. Implementation then starts through the normal worker start.",
            "Record risk and continue",
            move |this: &mut Self, cx: &mut Context<Self>| {
                this.decide_discovery(Ok(accept_payload(&id)), cx)
            },
            cx,
        )
    }

    /// One confirm step: a heading, what will be recorded, a note, Back and the record button.
    fn confirm_step(
        &self,
        title: &'static str,
        content: AnyElement,
        note: &'static str,
        record: &'static str,
        on_record: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = self.board.discovery.busy;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(subheading(title))
            .child(content)
            .child(dim(note.to_owned()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        Button::new("task-detail-discovery-back", "Back to choices")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.set_discovery_step(None, cx)
                            })),
                    )
                    .child(
                        Button::new("task-detail-discovery-record", record)
                            .primary()
                            .pending(busy)
                            .pending_label("Recording…")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                on_record(this, cx)
                            })),
                    ),
            )
            .into_any_element()
    }
}
