//! What every tracker connection panel shares: sending a write and showing
//! its outcome, syncing, removing with a confirmation, the sync toggles, and
//! the generic panel for a tracker whose plugin draws none of its own.

use crate::panel::{panel, prose};
use crate::screen;
use crate::WriteStatus;
use autopilot_plugin::{Host, PanelSubject, View, ViewContext};
use autopilot_shared::api::{run_command, ApiClient, Project, ProjectIntegration};
use autopilot_shared::layout::{contribution_ref, ProvidedTracker, TrackerEntry, WorkspaceConfig};
use autopilot_shared::projects::integrations::{
    delete_payload, last_synced, sync_note, sync_payload, SyncToggles,
};
use autopilot_ui::{hint_text, Banner, Button, Checkbox, Pill, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, AppContext, ClickEvent, Context, Entity,
    SharedString, Subscription, Window,
};
use serde_json::{json, Map, Value};

/// The parts of a connection panel the shared code works on.
pub trait TrackerPanel: Sized + 'static {
    /// The provider id the connection is saved under.
    fn provider(&self) -> &str;
    fn client(&self) -> &ApiClient;
    fn host(&self) -> &Host;
    fn project(&self) -> &Project;
    fn status(&mut self) -> &mut WriteStatus;
    /// Whether the "remove this connection?" question is showing.
    fn confirming(&mut self) -> &mut bool;
    /// The snapshot is re-read after a failed sync too, for a tracker whose
    /// sync records why it failed on the connection.
    fn refresh_after_failed_sync(&self) -> bool {
        false
    }
}

/// The sentences a panel shows about its tracker.
#[derive(Clone)]
pub struct Wording {
    pub sync_failed: SharedString,
    pub synced: SharedString,
    pub remove_failed: SharedString,
    pub removed: SharedString,
    pub remove_question: SharedString,
}

/// The project's connection to the panel's tracker, when it has one.
pub fn row<T: TrackerPanel>(this: &T) -> Option<&ProjectIntegration> {
    this.project().integration(this.provider())
}

/// The project a panel is about, read from the workspace.
pub fn project(context: &ViewContext, subject: &PanelSubject, cx: &App) -> Option<Project> {
    let id = subject.project_id.as_ref()?;
    context
        .workspace
        .read(cx)
        .projects
        .iter()
        .find(|project| &project.id == id)
        .cloned()
}

/// Hand the panel each new snapshot of its project.
pub fn follow_project<T: TrackerPanel>(
    context: &ViewContext,
    cx: &mut Context<T>,
    set: fn(&mut T, Project, &mut Context<T>),
) -> Subscription {
    cx.observe(&context.workspace, move |this, workspace, cx| {
        let id = this.project().id.clone();
        let current = workspace
            .read(cx)
            .projects
            .iter()
            .find(|project| project.id == id)
            .cloned();
        if let Some(project) = current {
            set(this, project, cx);
            cx.notify();
        }
    })
}

/// Run one `/api/commands` write for a panel and apply its outcome. `done`
/// returns the note to show.
pub fn write<T: TrackerPanel>(
    this: &mut T,
    kind: &'static str,
    payload: Value,
    fallback: impl Into<SharedString>,
    done: impl FnOnce(&mut T, Option<Value>, &mut Context<T>) -> String + 'static,
    cx: &mut Context<T>,
) {
    this.status().start();
    let fallback: SharedString = fallback.into();
    let client = this.client().clone();
    screen::fetch(
        &client,
        cx,
        move |client| Ok(run_command(&client, kind, payload, &fallback)),
        move |this: &mut T, result, cx| {
            let outcome = result.map_err(|e| e.message()).and_then(|r| r);
            let refresh =
                outcome.is_ok() || (this.refresh_after_failed_sync() && kind.ends_with(".sync"));
            match outcome {
                Ok(result) => {
                    let note = done(this, result, cx);
                    let status = this.status();
                    status.busy = false;
                    status.note = Some(note);
                }
                Err(error) => {
                    let status = this.status();
                    status.busy = false;
                    status.error = Some(error);
                }
            }
            if refresh {
                this.host().refresh();
            }
        },
    );
    cx.notify();
}

pub fn sync<T: TrackerPanel>(this: &mut T, wording: &Wording, cx: &mut Context<T>) {
    let payload = sync_payload(&this.project().id, row(this));
    let complete = wording.synced.clone();
    write(
        this,
        "project.integration.sync",
        payload,
        wording.sync_failed.clone(),
        move |_, result, _| sync_note(result.as_ref(), &complete),
        cx,
    );
}

pub fn remove<T: TrackerPanel>(this: &mut T, wording: &Wording, cx: &mut Context<T>) {
    let Some(existing) = row(this) else { return };
    let payload = delete_payload(&this.project().id, existing);
    *this.confirming() = false;
    let note = wording.removed.to_string();
    write(
        this,
        "project.integration.delete",
        payload,
        wording.remove_failed.clone(),
        move |_, _, _| note,
        cx,
    );
}

pub fn hint_row(text: impl Into<SharedString>) -> AnyElement {
    hint_text(text).into_any_element()
}

/// A checkbox with its hint under the label.
pub fn toggle(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    on_toggle: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            Checkbox::new(id.into(), label.into())
                .checked(checked)
                .disabled(disabled)
                .on_toggle(on_toggle),
        )
        .child(div().pl(px(19.)).child(hint_text(hint)))
        .into_any_element()
}

pub fn field_row(left: impl IntoElement, right: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .gap(px(12.))
        .child(div().flex_1().min_w_0().child(left))
        .child(div().flex_1().min_w_0().child(right))
}

pub fn footer(left: Vec<AnyElement>, right: Vec<AnyElement>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .pt(px(4.))
        .children(left)
        .child(div().flex_1())
        .children(right)
}

/// What the three sync toggles say for one tracker.
pub struct ToggleText {
    pub import: &'static str,
    pub import_hint: &'static str,
    pub export: &'static str,
    pub start_hint: &'static str,
}

/// The import, export and auto-start toggles. `edit` reaches the panel's own
/// copy of them.
pub fn sync_toggles<T: TrackerPanel>(
    this: &T,
    text: ToggleText,
    toggles: SyncToggles,
    disabled: bool,
    edit: fn(&mut T) -> &mut SyncToggles,
    cx: &mut Context<T>,
) -> AnyElement {
    let provider = this.provider().to_owned();
    let set = |change: fn(&mut SyncToggles, bool)| {
        cx.listener(move |this: &mut T, on: &bool, _, cx| {
            change(edit(this), *on);
            cx.notify();
        })
    };
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(toggle(
            format!("{provider}-import"),
            text.import,
            text.import_hint,
            toggles.import_issues,
            disabled,
            set(|t, on| t.import_issues = on),
        ))
        .child(toggle(
            format!("{provider}-export"),
            text.export,
            "Local cards without a ticket are exported on the next sync.",
            toggles.export_tasks,
            disabled,
            set(|t, on| t.export_tasks = on),
        ))
        .child(toggle(
            format!("{provider}-autostart"),
            "Start an agent on In Progress",
            text.start_hint,
            toggles.auto_start,
            disabled,
            set(|t, on| t.auto_start = on),
        ))
        .into_any_element()
}

/// The question asked before removing, inline, when it is showing.
pub fn confirm_remove<T: TrackerPanel>(
    this: &T,
    showing: bool,
    wording: &Wording,
    cx: &mut Context<T>,
) -> Option<AnyElement> {
    if !showing {
        return None;
    }
    let provider = this.provider().to_owned();
    let wording = wording.clone();
    Some(
        Banner::warning(wording.remove_question.clone())
            .action(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        Button::new(
                            SharedString::from(format!("{provider}-remove-yes")),
                            "Remove",
                        )
                        .danger()
                        .on_click(cx.listener(
                            move |this: &mut T, _: &ClickEvent, _, cx| remove(this, &wording, cx),
                        )),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{provider}-remove-no")), "Keep")
                            .on_click(cx.listener(|this: &mut T, _: &ClickEvent, _, cx| {
                                *this.confirming() = false;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element(),
    )
}

pub fn remove_button<T: TrackerPanel>(this: &T, busy: bool, cx: &mut Context<T>) -> AnyElement {
    Button::new(
        SharedString::from(format!("{}-remove", this.provider())),
        "Remove connection",
    )
    .danger()
    .disabled(busy)
    .on_click(cx.listener(|this: &mut T, _: &ClickEvent, _, cx| {
        *this.confirming() = true;
        cx.notify();
    }))
    .into_any_element()
}

pub fn sync_button<T: TrackerPanel>(
    this: &T,
    wording: &Wording,
    busy: bool,
    cx: &mut Context<T>,
) -> AnyElement {
    let wording = wording.clone();
    Button::new(
        SharedString::from(format!("{}-sync", this.provider())),
        "↻ Sync now",
    )
    .pending(busy)
    .pending_label("Working…")
    .on_click(cx.listener(move |this: &mut T, _: &ClickEvent, _, cx| sync(this, &wording, cx)))
    .into_any_element()
}

/* -------------------------------------------------------------------- */
/* The generic panel                                                     */
/* -------------------------------------------------------------------- */

/// The connection panel for a tracker whose plugin contributes none: the
/// connection's settings as JSON, which is all the control plane knows about
/// them, with save, sync and remove.
pub struct GenericTrackerPanel {
    client: ApiClient,
    host: Host,
    project: Project,
    tracker: ProvidedTracker,
    /// The connection the settings were read from.
    read_from: Option<String>,
    settings: Entity<TextInput>,
    status: WriteStatus,
    confirming: bool,
    _project: Subscription,
}

impl TrackerPanel for GenericTrackerPanel {
    fn provider(&self) -> &str {
        &self.tracker.id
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

/// A connection's settings as the text the generic panel edits.
pub fn settings_text(existing: Option<&ProjectIntegration>) -> String {
    existing
        .filter(|row| !row.config.is_empty())
        .and_then(|row| serde_json::to_string_pretty(&row.config).ok())
        .unwrap_or_default()
}

/// The typed settings as a connection's config: empty text is no settings,
/// anything else must be a JSON object.
pub fn parse_settings(text: &str) -> Result<Map<String, Value>, String> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(settings)) => Ok(settings),
        Ok(_) => Err("Settings are a JSON object, such as {\"token\": \"…\"}.".to_owned()),
        Err(error) => Err(format!("That is not valid JSON: {error}")),
    }
}

impl GenericTrackerPanel {
    pub fn new(
        context: &ViewContext,
        project: Project,
        tracker: ProvidedTracker,
        cx: &mut Context<Self>,
    ) -> Self {
        let existing = project.integration(&tracker.id);
        let text = settings_text(existing);
        let settings = cx.new(|cx| {
            let mut input = TextInput::new("{ \"token\": \"…\" }", cx)
                .multiline(12)
                .min_rows(3);
            input.set_text(text, cx);
            input
        });
        Self {
            client: context.client.clone(),
            host: context.host.clone(),
            read_from: existing.map(|row| row.id.clone()),
            project,
            tracker,
            settings,
            status: WriteStatus::default(),
            confirming: false,
            _project: follow_project(context, cx, Self::set_project),
        }
    }

    /// The settings are re-read only when the connection appears, goes or is
    /// replaced, so a background sync never wipes what is being typed.
    fn set_project(&mut self, project: Project, cx: &mut Context<Self>) {
        self.project = project;
        let current = row(self).map(|row| row.id.clone());
        if current != self.read_from {
            self.read_from = current;
            let text = settings_text(row(self));
            self.settings
                .update(cx, |input, cx| input.set_text(text, cx));
            self.confirming = false;
        }
    }

    fn wording(&self) -> Wording {
        let name = &self.tracker.label;
        Wording {
            sync_failed: format!("Could not sync with {name}.").into(),
            synced: format!("{name} sync complete.").into(),
            remove_failed: format!("Could not remove the {name} connection.").into(),
            removed: format!("{name} connection removed.").into(),
            remove_question: format!(
                "Remove this project's {name} connection? Existing tickets stay on the board."
            )
            .into(),
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let settings = match parse_settings(self.settings.read(cx).text()) {
            Ok(settings) => settings,
            Err(error) => {
                self.status.error = Some(error);
                cx.notify();
                return;
            }
        };
        let existing = row(self).map(|row| row.id.clone());
        let name = self.tracker.label.clone();
        let mut payload = json!({
            "projectId": self.project.id,
            "provider": self.tracker.id,
            "config": settings,
        });
        if let Some(id) = &existing {
            payload["integrationId"] = json!(id);
        }
        let note = if existing.is_some() {
            format!("{name} connection saved.")
        } else {
            format!("{name} connected.")
        };
        write(
            self,
            "project.integration.save",
            payload,
            format!("Could not save the {name} connection."),
            move |_, _, _| note,
            cx,
        );
    }
}

impl Render for GenericTrackerPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wording = self.wording();
        let busy = self.status.busy;
        let connected = row(self).is_some();
        let mut left = Vec::new();
        let mut right = Vec::new();
        if connected {
            left.push(remove_button(self, busy, cx));
            right.push(sync_button(self, &wording, busy, cx));
        }
        right.push(
            Button::new(
                SharedString::from(format!("{}-save", self.tracker.id)),
                if connected {
                    "Save connection"
                } else {
                    "Connect"
                },
            )
            .primary()
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx)))
            .into_any_element(),
        );
        let state = match row(self) {
            None => Pill::new("backlog", "Not connected"),
            Some(existing) if existing.status.state == "error" => Pill::new("failed", "Sync error"),
            Some(_) => Pill::new("done", "Connected"),
        };
        let confirm = confirm_remove(self, self.confirming, &wording, cx);
        let existing = row(self);
        panel(
            self.tracker.label.clone(),
            None,
            vec![state.into_any_element()],
        )
        .child(prose(
            "Tickets from this tracker are imported onto the project's board and refreshed on \
             each sync. Its plugin reads the settings below, including any credential it needs.",
        ))
        .child(self.settings.clone())
        .children(existing.and_then(last_synced).map(hint_row))
        .children(
            existing
                .and_then(|row| row.status.message.clone())
                .map(|message| Banner::error(message).into_any_element()),
        )
        .children(confirm)
        .children(self.status.banners())
        .child(footer(left, right))
    }
}

struct Generic(Entity<GenericTrackerPanel>);

impl View for Generic {
    fn element(&self) -> AnyView {
        self.0.clone().into()
    }
}

/// The generic panel for `tracker` in the project `subject` names; `None`
/// when that project is not in the workspace.
pub fn generic(
    context: &ViewContext,
    subject: &PanelSubject,
    tracker: ProvidedTracker,
    cx: &mut App,
) -> Option<Box<dyn View>> {
    let project = project(context, subject, cx)?;
    let context = context.clone();
    Some(Box::new(Generic(cx.new(|cx| {
        GenericTrackerPanel::new(&context, project, tracker, cx)
    }))))
}

/* -------------------------------------------------------------------- */
/* The panels of one slot                                                */
/* -------------------------------------------------------------------- */

/// The connection panels a view shows for one project: each tracker's own
/// where its plugin contributes one and this build has it, the generic panel
/// otherwise.
#[derive(Default)]
pub struct TrackerPanels {
    /// Absent for a screen built without a host, which shows no panels.
    context: Option<ViewContext>,
    slot: String,
    entries: Vec<TrackerEntry>,
    /// The project the panels on hand were made for.
    project: Option<String>,
    views: Vec<Box<dyn View>>,
}

impl TrackerPanels {
    pub fn new(context: ViewContext, plugin: &str, slot: &str) -> Self {
        Self {
            context: Some(context),
            slot: contribution_ref(plugin, slot),
            ..Default::default()
        }
    }

    /// Follow the plugins in effect. Returns whether the trackers changed;
    /// the panels are then made afresh.
    pub fn sync(&mut self, config: &WorkspaceConfig) -> bool {
        let entries = config.trackers(&self.slot);
        if entries == self.entries {
            return false;
        }
        self.entries = entries;
        self.clear();
        true
    }

    /// Drop the panels, and with them anything they were waiting on.
    pub fn clear(&mut self) {
        self.project = None;
        self.views.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The panels for `project_id`, made on first show.
    pub fn elements(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyView> {
        let Some(context) = &self.context else {
            return Vec::new();
        };
        if self.project.as_deref() != Some(project_id) {
            let subject = PanelSubject::project(project_id);
            self.views = self
                .entries
                .iter()
                .filter_map(|entry| {
                    entry
                        .panel
                        .as_ref()
                        .and_then(|reference| {
                            context.registry.create_panel(
                                reference,
                                context.clone(),
                                subject.clone(),
                                window,
                                cx,
                            )
                        })
                        .or_else(|| generic(context, &subject, entry.tracker.clone(), cx))
                })
                .collect();
            self.project = Some(project_id.to_owned());
        }
        self.views.iter().map(|view| view.element()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_a_json_object_or_nothing() {
        assert_eq!(parse_settings("  "), Ok(Map::new()));
        let parsed = parse_settings(r#"{"token":"t","team":7}"#).expect("an object");
        assert_eq!(parsed.get("team"), Some(&json!(7)));
        assert!(parse_settings("[1]").is_err());
        assert!(parse_settings("{nope")
            .unwrap_err()
            .starts_with("That is not valid JSON"));
    }
}
