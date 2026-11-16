//! Import from Conductor (`ImportProjectsDialog.tsx`): read the Conductor
//! catalog, pick repositories (grouped by organisation, searchable, Active
//! only / Select all / None), `project.importConductor` them, or re-sync the
//! ones imported earlier with `project.syncConductor`.

use super::{ProjectsScreen, WriteStatus};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::{run_command, ApiClient};
use autopilot_shared::present::{now_seconds, relative_time};
use autopilot_shared::projects::conductor::{
    first_imported, import_label, import_payload, resync_note, toggle, Candidate, ImportStatus,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, mono, Banner, Button, Checkbox, Count, Dialog, EmptyNote, Tag, TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, FontWeight,
    SharedString, Subscription, Window,
};
use std::collections::BTreeSet;

pub enum ImportEvent {
    Close,
    /// Projects were imported; the first one, if any, becomes the project tab.
    Imported(Option<String>),
    /// A re-sync changed imported workspaces; the host re-reads the snapshot.
    Changed,
}

pub struct ImportDialog {
    client: ApiClient,
    status: Option<ImportStatus>,
    selected: BTreeSet<String>,
    loading: bool,
    busy: bool,
    syncing: bool,
    write: WriteStatus,
    query: Entity<TextInput>,
    _query: Subscription,
}

impl EventEmitter<ImportEvent> for ImportDialog {}

impl ImportDialog {
    fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| TextInput::new("Find a repository or organization…", cx));
        let observe = cx.observe(&query, |_, _, cx| cx.notify());
        let mut dialog = Self {
            client,
            status: None,
            selected: BTreeSet::new(),
            loading: false,
            busy: false,
            syncing: false,
            write: WriteStatus::default(),
            query,
            _query: observe,
        };
        dialog.load(cx);
        dialog
    }

    fn working(&self) -> bool {
        self.busy || self.syncing
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.write = WriteStatus::default();
        screen::fetch(
            &self.client,
            cx,
            |client| client.get_json::<ImportStatus>("/api/import/conductor"),
            |this, result, _| {
                this.loading = false;
                match result {
                    Ok(status) => {
                        this.selected = status.default_selection();
                        this.status = Some(status);
                    }
                    Err(error) => this.write.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.working() {
            cx.emit(ImportEvent::Close);
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.working() {
            return;
        }
        let payload = match import_payload(&self.selected) {
            Ok(payload) => payload,
            Err(error) => {
                self.write = WriteStatus {
                    error: Some(error),
                    ..Default::default()
                };
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.write = WriteStatus::default();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "project.importConductor",
                    payload,
                    "The import failed.",
                ))
            },
            |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(Ok(result)) => {
                        cx.emit(ImportEvent::Imported(first_imported(result.as_ref())))
                    }
                    Ok(Err(error)) => this.write.error = Some(error),
                    Err(error) => this.write.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn resync(&mut self, cx: &mut Context<Self>) {
        if self.working() {
            return;
        }
        self.syncing = true;
        self.write = WriteStatus::default();
        screen::fetch(
            &self.client,
            cx,
            |client| {
                Ok(run_command(
                    &client,
                    "project.syncConductor",
                    serde_json::json!({}),
                    "The re-sync failed.",
                ))
            },
            |this, result, cx| {
                this.syncing = false;
                match result {
                    Ok(Ok(result)) => {
                        this.write.note = Some(resync_note(result.as_ref()));
                        cx.emit(ImportEvent::Changed);
                    }
                    Ok(Err(error)) => this.write.error = Some(error),
                    Err(error) => this.write.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn select(
        &mut self,
        pick: impl FnOnce(&ImportStatus) -> BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        self.selected = self.status.as_ref().map(pick).unwrap_or_default();
        cx.notify();
    }

    fn candidate_row(&self, candidate: &Candidate, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let disabled = !candidate.selectable();
        let checked = self.selected.contains(&candidate.external_id);
        let id = candidate.external_id.clone();
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .px(px(9.))
            .py(px(7.))
            .rounded(px(7.))
            .border_1()
            .border_color(color(if checked {
                base.accent_dim
            } else {
                base.line_soft
            }))
            .bg(color(base.panel_2))
            .when(disabled, |el| el.opacity(0.6))
            .child(
                div().pt(px(2.)).child(
                    Checkbox::new(
                        SharedString::from(format!("import-{}", candidate.external_id)),
                        "",
                    )
                    .checked(checked)
                    .disabled(disabled)
                    .on_toggle(cx.listener(move |this, _: &bool, _, cx| {
                        toggle(&mut this.selected, &id);
                        cx.notify();
                    })),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(text::control())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(candidate.name.clone())
                            .when(candidate.hidden, |el| el.child(Tag::new("hidden")))
                            .when(candidate.already_imported, |el| {
                                el.child(Tag::new("imported"))
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(color(base.dim))
                            .child(candidate.label()),
                    )
                    .children(candidate.reason.clone().map(|reason| {
                        div()
                            .text_size(px(10.5))
                            .text_color(color(base.amber))
                            .child(reason)
                    })),
            )
            .children(candidate.last_active_at.as_deref().map(|at| {
                div()
                    .flex_none()
                    .text_size(px(10.))
                    .text_color(color(base.faint))
                    .child(relative_time(at, now))
            }))
            .into_any_element()
    }

    fn render_catalog(&self, status: &ImportStatus, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let counts = &status.counts;
        let query = self.query.read(cx).text().to_owned();
        let groups = status.grouped(&query);
        let now = now_seconds();
        let mut out = vec![
            div()
                .flex()
                .items_end()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{} repositories", counts.projects)),
                        )
                        .child(hint_text(format!(
                            "{} with open workspaces · {} already imported",
                            counts.open_projects, counts.already_imported
                        ))),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .max_w(px(320.))
                        .truncate()
                        .text_color(color(base.faint))
                        .child(mono(status.db_path.clone().unwrap_or_default())),
                )
                .into_any_element(),
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().flex_1().min_w_0().child(self.query.clone()))
                .child(
                    Button::new("import-active", "Active only").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.select(ImportStatus::active_selectable, cx)
                        },
                    )),
                )
                .child(
                    Button::new("import-all", "Select all")
                        .disabled(status.importable() == 0)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.select(ImportStatus::all_selectable, cx)
                        })),
                )
                .child(Button::new("import-none", "None").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.select(|_| BTreeSet::new(), cx)),
                ))
                .into_any_element(),
        ];
        if groups.is_empty() {
            out.push(
                EmptyNote::new("No repositories match.")
                    .compact()
                    .into_any_element(),
            );
        }
        for (organization, rows) in groups {
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(text::small())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.faint))
                            .child(organization.to_uppercase())
                            .child(Count::new(rows.len())),
                    )
                    .children(rows.iter().map(|c| self.candidate_row(c, now, cx)))
                    .into_any_element(),
            );
        }
        out.push(hint_text("Each repository becomes a project, and its open Conductor workspaces are imported as workstreams with their chat history. Its Conductor checkout seeds the first mirror, so importing does not clone every repository from the network. Later, a project can span several repositories.").into_any_element());
        out
    }
}

impl Render for ImportDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let working = self.working();
        let status = self.status.clone();
        let available = status.as_ref().is_some_and(|s| s.available);
        let imported = status.as_ref().map_or(0, |s| s.counts.already_imported);
        let mut dialog = Dialog::new("import-dialog", "Import from Conductor").wide();
        if !working {
            dialog = dialog.on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        }
        dialog = match &status {
            _ if self.loading => {
                dialog.child(EmptyNote::new("Reading the Conductor catalog…").compact())
            }
            Some(status) if !status.available => dialog.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(Banner::error(status.detail.clone()))
                    .child(hint_text(
                        "Set CONDUCTOR_DB_PATH if your Conductor data lives somewhere else.",
                    )),
            ),
            Some(status) => dialog.children(self.render_catalog(status, cx)),
            None => dialog,
        };
        let selected = self.selected.len();
        dialog = dialog.children(self.write.banners()).footer(
            Button::new("import-cancel", "Cancel")
                .disabled(working)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
        );
        if available && imported > 0 {
            dialog = dialog.footer(
                Button::new("import-resync", format!("Re-sync {imported}"))
                    .disabled(self.busy || self.loading)
                    .pending(self.syncing)
                    .pending_label("Re-syncing…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.resync(cx))),
            );
        }
        dialog
            .footer(
                Button::new("import-refresh", "Refresh")
                    .disabled(self.loading || working)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.load(cx))),
            )
            .footer(
                Button::new("import-submit", import_label(selected))
                    .primary()
                    .disabled(self.loading || self.syncing || !available || selected == 0)
                    .pending(self.busy)
                    .pending_label("Importing…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx))),
            )
    }
}

impl ProjectsScreen {
    pub(crate) fn show_import(&mut self, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| ImportDialog::new(self.client.clone(), cx));
        let subscription = cx.subscribe(&dialog, |this, _, event: &ImportEvent, cx| match event {
            ImportEvent::Close => {
                this.import = None;
                cx.notify();
            }
            ImportEvent::Changed => cx.emit(ScreenEvent::Refresh),
            ImportEvent::Imported(first) => {
                this.import = None;
                cx.emit(ScreenEvent::Refresh);
                if let Some(id) = first {
                    cx.emit(ScreenEvent::PickProject(id.clone()));
                }
                cx.notify();
            }
        });
        self.import = Some((dialog, subscription));
        cx.notify();
    }
}
