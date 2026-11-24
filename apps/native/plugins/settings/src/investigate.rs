//! Settings › Access: what agents may investigate (design annotation a4).
//!
//! The targets users approved (a computer, an app on one, a live system
//! through a grant, the control plane, or one of their logins) and the
//! permission rules, each with its reach, which can be changed or revoked;
//! a rule can be added, and each project's mode chosen. Reading and wording
//! live in `autopilot_shared::investigate`.

use std::collections::HashMap;

use autopilot_kit::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::investigate::{
    behavior_pill, mode_at, mode_options, notes, reach_at, reach_index, reach_options, InvestigationBehavior, InvestigationOverview,
    InvestigationReach, NewRule, INVESTIGATION_BEHAVIORS,
};
use autopilot_shared::present::now_seconds;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, mono, Banner, Button, EmptyNote, Pill, Select, Tag, TextInput};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, FontWeight, SharedString, Window};

pub struct InvestigatePanel {
    client: ApiClient,
    overview: InvestigationOverview,
    loaded: bool,
    error: Option<String>,
    note: Option<String>,
    busy: bool,
    /// A reach picked on a row and not saved yet, by target or rule id.
    picked: HashMap<String, InvestigationReach>,
    pattern: Entity<TextInput>,
    new_behavior: usize,
    /// 0 is every project; then the projects in order.
    new_project: usize,
    new_reach: InvestigationReach,
    new_computer: usize,
}

impl InvestigatePanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        let pattern = cx.new(|cx| TextInput::new("Run(appctl restart:*) or Read(~/Library/Logs/MyApp/**)", cx));
        cx.observe(&pattern, |_, _, cx| cx.notify()).detach();
        let mut panel = Self {
            client,
            overview: InvestigationOverview::default(),
            loaded: false,
            error: None,
            note: None,
            busy: false,
            picked: HashMap::new(),
            pattern,
            new_behavior: 0,
            new_project: 0,
            new_reach: InvestigationReach::Project,
            new_computer: 0,
        };
        panel.refresh(cx);
        panel
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        screen::fetch(
            &self.client,
            cx,
            |client| client.investigations(),
            |this, result, _| {
                this.loaded = true;
                match result {
                    Ok(overview) => {
                        this.overview = overview;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.message()),
                }
            },
        );
    }

    /// Send one change, then read everything again and say what changed.
    fn change(&mut self, note: &'static str, call: impl FnOnce(ApiClient) -> autopilot_shared::api::ApiResult<()> + Send + 'static, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        screen::fetch(&self.client, cx, call, move |this, result, cx| {
            this.busy = false;
            match result {
                Ok(()) => {
                    this.note = Some(note.to_owned());
                    this.error = None;
                }
                Err(error) => this.error = Some(error.message()),
            }
            this.refresh(cx);
        });
        cx.notify();
    }

    fn reach_select(&self, id: &str, saved: InvestigationReach, cx: &mut Context<Self>) -> impl IntoElement {
        let key = id.to_owned();
        let current = self.picked.get(id).copied().unwrap_or(saved);
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().text_size(text::small()).text_color(color(theme().base.dim)).child("Reach"))
            .child(
                Select::new(SharedString::from(format!("reach-{id}")))
                    .compact()
                    .options(reach_options())
                    .selected(Some(reach_index(current)))
                    .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                        this.picked.insert(key.clone(), reach_at(*ix));
                        cx.notify();
                    })),
            )
    }

    fn row(body: impl IntoElement) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .py(px(10.))
            .border_b_1()
            .border_color(color(theme().base.line_soft))
            .child(body)
    }

    fn targets(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let now = now_seconds();
        let mut list = div().flex().flex_col();
        for target in &self.overview.targets {
            let id = target.id.clone();
            let saved = target.reach();
            let (save_id, revoke_id) = (id.clone(), id.clone());
            list = list.child(
                Self::row(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(target.name.clone()))
                        .child(Tag::new(target.kind_label()))
                        .child(Pill::new(if target.state == "approved" { "done" } else { "attention" }, target.state_label())),
                )
                .child(div().text_size(text::small()).text_color(color(base.dim)).child(format!("{} · {}", target.where_line(), target.project_name)))
                .when(!target.scope.is_empty(), |el| el.child(hint_text(target.scope.clone())))
                .child(hint_text(target.last_used_line(now)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .when(target.has_reach(), |el| {
                            el.child(self.reach_select(&id, saved, cx)).child(
                                Button::new(SharedString::from(format!("target-save-{id}")), "Save reach").disabled(self.busy).on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        let reach = this.picked.remove(&save_id).unwrap_or(saved);
                                        let id = save_id.clone();
                                        this.change(notes::TARGET_REACH, move |client| client.set_target_reach(&id, reach), cx);
                                    },
                                )),
                            )
                        })
                        .child(Button::new(SharedString::from(format!("target-revoke-{id}")), "Revoke").danger().disabled(self.busy).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                let id = revoke_id.clone();
                                this.change(notes::TARGET_REVOKED, move |client| client.revoke_target(&id), cx);
                            },
                        ))),
                ),
            );
        }
        if self.overview.targets.is_empty() {
            list = list.child(EmptyNote::new(
                "No targets yet. An agent proposes one when it needs to look at your computer, an app on it, a live system or the control plane, or the first time it uses one of your logins.",
            ));
        }
        list.into_any_element()
    }

    fn rules(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col();
        for rule in &self.overview.rules {
            let id = rule.id.clone();
            let saved = rule.reach();
            let (save_id, revoke_id) = (id.clone(), id.clone());
            list = list.child(
                Self::row(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Pill::new(behavior_pill(rule.behavior()), rule.behavior().label()))
                        .child(mono(rule.label())),
                )
                .child(hint_text(rule.line()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.reach_select(&id, saved, cx))
                        .child(Button::new(SharedString::from(format!("rule-save-{id}")), "Save reach").disabled(self.busy).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                let reach = this.picked.remove(&save_id).unwrap_or(saved);
                                let id = save_id.clone();
                                this.change(notes::RULE_REACH, move |client| client.set_rule_reach(&id, reach), cx);
                            },
                        )))
                        .child(Button::new(SharedString::from(format!("rule-revoke-{id}")), "Revoke").danger().disabled(self.busy).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                let id = revoke_id.clone();
                                this.change(notes::RULE_REVOKED, move |client| client.revoke_rule(&id), cx);
                            },
                        ))),
                ),
            );
        }
        if self.overview.rules.is_empty() {
            list = list.child(EmptyNote::new("No rules yet. \"Yes, don’t ask again\" on a command adds one here."));
        }
        list.into_any_element()
    }

    fn add_rule(&self, cx: &mut Context<Self>) -> AnyElement {
        let projects: Vec<String> = std::iter::once("Every project".to_owned()).chain(self.overview.projects.iter().map(|p| p.name.clone())).collect();
        let computers: Vec<String> = self.overview.computers.iter().map(|c| c.name.clone()).collect();
        let this_computer = self.new_reach == InvestigationReach::Computer;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .pt(px(10.))
            .child(
                Select::new("rule-new-behavior")
                    .compact()
                    .options(INVESTIGATION_BEHAVIORS.iter().map(|b| b.label()))
                    .selected(Some(self.new_behavior))
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.new_behavior = *ix;
                        cx.notify();
                    })),
            )
            .child(div().w(px(320.)).child(self.pattern.clone()))
            .child(
                Select::new("rule-new-project")
                    .compact()
                    .options(projects)
                    .selected(Some(self.new_project))
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.new_project = *ix;
                        cx.notify();
                    })),
            )
            .child(
                Select::new("rule-new-reach")
                    .compact()
                    .options(reach_options())
                    .selected(Some(reach_index(self.new_reach)))
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.new_reach = reach_at(*ix);
                        cx.notify();
                    })),
            )
            .when(this_computer && !computers.is_empty(), |el| {
                el.child(
                    Select::new("rule-new-computer")
                        .compact()
                        .options(computers)
                        .selected(Some(self.new_computer))
                        .on_select(cx.listener(|this, ix: &usize, _, cx| {
                            this.new_computer = *ix;
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("rule-new-add", "Add rule")
                    .disabled(self.busy || self.pattern.read(cx).text().trim().is_empty())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let rule = NewRule {
                            behavior: INVESTIGATION_BEHAVIORS.get(this.new_behavior).copied().unwrap_or(InvestigationBehavior::Allow),
                            pattern: this.pattern.read(cx).text().to_owned(),
                            project_id: this.new_project.checked_sub(1).and_then(|ix| this.overview.projects.get(ix)).map(|p| p.id.clone()),
                            runtime_id: (this.new_reach == InvestigationReach::Computer)
                                .then(|| this.overview.computers.get(this.new_computer).map(|c| c.runtime_id.clone()))
                                .flatten(),
                        };
                        this.pattern.update(cx, |input, cx| input.clear(cx));
                        this.change(notes::RULE_ADDED, move |client| client.add_investigation_rule(&rule), cx);
                    })),
            )
            .into_any_element()
    }

    fn modes(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().gap(px(6.));
        for project in &self.overview.projects {
            let id = project.id.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().w(px(180.)).text_size(text::small()).child(project.name.clone()))
                    .child(
                        Select::new(SharedString::from(format!("mode-{id}")))
                            .compact()
                            .options(mode_options())
                            .selected(Some(project.mode_index()))
                            .disabled(self.busy)
                            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                let (id, mode) = (id.clone(), mode_at(*ix));
                                this.change(notes::MODE, move |client| client.set_investigation_mode(&id, mode), cx);
                            })),
                    ),
            );
        }
        list.into_any_element()
    }
}

fn heading(title: &str) -> gpui::Div {
    div().pt(px(6.)).text_size(text::small()).font_weight(FontWeight::SEMIBOLD).text_color(color(theme().base.dim)).child(title.to_owned())
}

impl Render for InvestigatePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(6.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Investigation"))
            .child(hint_text(
                "What agents may look at: your computers and apps, live systems through a grant, the control plane, and your logins. Reads inside an approved target never ask; other commands follow these rules, and a write to a live system always asks. Deny beats ask, and ask beats allow.",
            ));
        if !self.loaded {
            return panel.child(EmptyNote::new("Reading investigation access…"));
        }
        panel = panel
            .children(self.error.clone().map(Banner::error))
            .child(heading("Targets"))
            .child(self.targets(cx))
            .child(heading("Rules"))
            .child(self.rules(cx))
            .child(self.add_rule(cx))
            .child(heading("Mode per project"))
            .child(self.modes(cx))
            .children(self.note.clone().map(|note| div().text_size(text::small()).text_color(color(base.dim)).child(note)));
        panel
    }
}
