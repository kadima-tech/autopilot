//! The Linear plugin's client half: the connection panel in a project's
//! Integrations tab.

use autopilot_kit::panel::{panel, prose};
use autopilot_kit::tracker_panel::{
    self, confirm_remove, field_row, follow_project, footer, hint_row, remove_button, row,
    sync_button, sync_toggles, ToggleText, TrackerPanel, Wording,
};
use autopilot_kit::WriteStatus;
use autopilot_plugin::{Host, Plugin, Registrar, View, ViewContext};
use autopilot_shared::api::{ApiClient, Project};
use autopilot_shared::projects::integrations::{
    last_synced, linear_key_placeholder, linear_saved, remove_question, task_delivery,
    LinearDraft, SyncToggles, LINEAR,
};
use autopilot_shared::projects::linear_status;
use autopilot_ui::{Banner, Button, Field, Pill, TextInput};
use gpui::{
    prelude::*, AnyView, App, AppContext, ClickEvent, Context, Entity, Subscription, Window,
};

pub const PLUGIN: &str = "autopilot.linear";

pub struct LinearPlugin;

impl Plugin for LinearPlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.panel("connection", |context, subject, _, cx| {
            let project = tracker_panel::project(&context, &subject, cx);
            Box::new(Panel(cx.new(|cx| LinearPanel::new(&context, project, cx))))
        });
    }
}

struct Panel(Entity<LinearPanel>);

impl View for Panel {
    fn element(&self) -> AnyView {
        self.0.clone().into()
    }
}

struct LinearPanel {
    client: ApiClient,
    host: Host,
    project: Project,
    /// The connection the form was read from.
    read_from: Option<String>,
    team: Entity<TextInput>,
    assignee: Entity<TextInput>,
    key: Entity<TextInput>,
    toggles: SyncToggles,
    status: WriteStatus,
    confirming: bool,
    _project: Subscription,
}

impl TrackerPanel for LinearPanel {
    fn provider(&self) -> &str {
        LINEAR
    }
    fn client(&self) -> &ApiClient {
        &self.client
    }
    fn host(&self) -> &Host {
        &self.host
    }
    fn project(&self) -> &Project {
        &self.project
    }
    fn status(&mut self) -> &mut WriteStatus {
        &mut self.status
    }
    fn confirming(&mut self) -> &mut bool {
        &mut self.confirming
    }
}

fn wording() -> Wording {
    Wording {
        sync_failed: "Could not sync with Linear.".into(),
        synced: "Linear sync complete.".into(),
        remove_failed: "Could not remove the Linear connection.".into(),
        removed: "Linear connection removed.".into(),
        remove_question: remove_question(LINEAR).into(),
    }
}

fn input(placeholder: &str, value: &str, cx: &mut Context<LinearPanel>) -> Entity<TextInput> {
    let (placeholder, value) = (placeholder.to_owned(), value.to_owned());
    cx.new(|cx| {
        let mut input = TextInput::new(placeholder, cx);
        input.set_text(value, cx);
        input
    })
}

fn set_input(input: &Entity<TextInput>, value: &str, cx: &mut App) {
    let value = value.to_owned();
    input.update(cx, |input, cx| input.set_text(value, cx));
}

impl LinearPanel {
    /// `project` is absent only when the panel is asked for a project the
    /// workspace no longer has; the form is then empty and inert.
    fn new(context: &ViewContext, project: Option<Project>, cx: &mut Context<Self>) -> Self {
        let project = project.unwrap_or_default();
        let existing = project.integration(LINEAR);
        let draft = LinearDraft::read(existing);
        let key_placeholder = linear_key_placeholder(existing);
        Self {
            client: context.client.clone(),
            host: context.host.clone(),
            read_from: existing.map(|i| i.id.clone()),
            team: input("00000000-0000-0000-0000-000000000000", &draft.team_id, cx),
            assignee: input(
                "Optional — defaults to the API token owner",
                &draft.assignee_id,
                cx,
            ),
            key: cx.new(|cx| TextInput::new(key_placeholder, cx).secret()),
            toggles: draft.toggles,
            status: WriteStatus::default(),
            confirming: false,
            _project: follow_project(context, cx, Self::set_project),
            project,
        }
    }

    /// A fresh snapshot of the same project. The form is re-read only when
    /// the connection appears, disappears or is replaced, so a background
    /// sync never wipes what the user is typing.
    fn set_project(&mut self, project: Project, cx: &mut Context<Self>) {
        self.project = project;
        let current = row(self).map(|i| i.id.clone());
        if current != self.read_from {
            self.read_from = current;
            let draft = LinearDraft::read(row(self));
            let placeholder = linear_key_placeholder(row(self));
            set_input(&self.team, &draft.team_id, cx);
            set_input(&self.assignee, &draft.assignee_id, cx);
            self.key.update(cx, |input, cx| {
                input.set_placeholder(placeholder);
                input.clear(cx);
            });
            self.toggles = draft.toggles;
            self.confirming = false;
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let mut draft = LinearDraft::read(None);
        draft.team_id = self.team.read(cx).text().to_owned();
        draft.assignee_id = self.assignee.read(cx).text().to_owned();
        draft.api_key = self.key.read(cx).text().to_owned();
        draft.toggles = self.toggles;
        let existing = row(self).is_some();
        match draft.save_payload(&self.project.id, row(self)) {
            Err(error) => {
                self.status.error = Some(error);
                cx.notify();
            }
            Ok(payload) => tracker_panel::write(
                self,
                "project.integration.save",
                payload,
                "Could not save the Linear connection.",
                move |this, _, cx| {
                    this.key.update(cx, |input, cx| input.clear(cx));
                    linear_saved(existing).to_owned()
                },
                cx,
            ),
        }
    }
}

impl Render for LinearPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wording = wording();
        let connected = row(self).is_some();
        let busy = self.status.busy;
        let (pill, label) = linear_status(&self.project);
        let delivery = task_delivery(Some(LINEAR), &self.project.integrations);
        let mut left = Vec::new();
        let mut right = Vec::new();
        if connected {
            left.push(remove_button(self, busy, cx));
            right.push(sync_button(self, &wording, busy, cx));
        }
        right.push(
            Button::new(
                "linear-save",
                if connected {
                    "Save connection"
                } else {
                    "Connect Linear"
                },
            )
            .primary()
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx)))
            .into_any_element(),
        );
        let confirm = confirm_remove(self, self.confirming, &wording, cx);
        let toggles = sync_toggles(
            self,
            ToggleText {
                import: "Import Linear issues",
                import_hint: "Every issue in the team is imported, across all pages.",
                export: "Create Linear issues for local tasks",
                start_hint: "Only a move in this planner starts work, after claiming the ticket.",
            },
            self.toggles,
            busy,
            |this| &mut this.toggles,
            cx,
        );
        let existing = row(self);
        panel("Linear", None, vec![Pill::new(pill, label).into_any_element()])
            .child(prose("Two-way ticket sync: Linear issues appear on this project's board, and edits here push back. Moving a card to In Progress in our planner claims the ticket and starts an agent; a status change made in Linear updates the card but never starts one."))
            .child(hint_row(delivery.line()))
            .child(field_row(
                Field::new("Linear team UUID", self.team.clone())
                    .hint("The team's id from Linear settings, not its short key (for example ENG)."),
                Field::new("Claim as (user id)", self.assignee.clone()),
            ))
            .child(Field::new("Linear API key", self.key.clone()))
            .child(toggles)
            .children(existing.and_then(last_synced).map(hint_row))
            .children(
                existing
                    .and_then(|r| r.status.message.clone())
                    .map(|m| Banner::error(m).into_any_element()),
            )
            .children(confirm)
            .children(self.status.banners())
            .child(footer(left, right))
    }
}
