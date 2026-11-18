//! The shell around the view on show: the project tabs and scope, the views
//! toggle, the status bar and the close guard. Rendering lives in
//! `crate::shell`.

use super::{AppWindow, PendingClose};
use crate::shell::{OpenTab, StatusBar, TopBar, TopBarActions};
use crate::usage::{UsageEvent, UsagePanel};
use autopilot_plugin::{intents, Intent};
use autopilot_shared::harness::HarnessPolicy;
use autopilot_shared::present::{close_guard, runtimes_online, ProjectScope};
use autopilot_shared::usage::ActiveHarness;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Dialog, Tag};
use gpui::{
    div, prelude::*, AnyElement, App, Context, Entity, IntoElement, SharedString, Window,
};
use std::rc::Rc;

impl AppWindow {
    pub(super) fn set_scope(&mut self, scope: ProjectScope, cx: &mut Context<Self>) {
        // Any explicit navigation to a project opens its tab: the palette, a
        // deep link, a workstream, a capture note and the switcher all come
        // through here.
        if let ProjectScope::Project(id) = &scope {
            if self.app(cx).project(id).is_some() {
                self.open.open(id.clone());
            }
        }
        self.workspace.update(cx, |app, cx| {
            app.scope = scope;
            cx.notify();
        });
        self.sync_shell(cx);
        self.save_state(cx);
        cx.notify();
    }

    /// Give the shell's own parts the projects and the selected project tab.
    /// Views read the same from the workspace.
    pub(super) fn sync_shell(&mut self, cx: &mut Context<Self>) {
        let app = self.app(cx).clone();
        self.catalog
            .update(cx, |catalog, cx| catalog.set_projects(&app.projects, cx));
        self.sync_overlays(cx);
        let (projects, open) = (app.projects.clone(), self.open.ids().to_vec());
        self.switcher
            .update(cx, |switcher, cx| switcher.set_data(projects, open, cx));

        // The status bar and its inspector share one reading of the scope,
        // detected harnesses and the harness/model the current run used.
        let project = app.scope.project_id().map(str::to_owned);
        let project_name = app.scope_project().map(|project| project.name.clone());
        let active = self.active_harness(cx);
        self.usage.update(cx, |usage, cx| {
            usage.set_context(project, project_name, app.harnesses, active, cx)
        });
    }

    /// The harness the current context runs (or will run) with: what the view
    /// on show last ran with, then the project's chosen default. No choice
    /// means automatic routing, which the status bar labels as such.
    fn active_harness(&self, cx: &App) -> ActiveHarness {
        if let Some(active) = self.active_view().and_then(|view| view.active_harness(cx)) {
            return active;
        }
        if let Some(project) = self.app(cx).scope_project() {
            let policy = HarnessPolicy::read(&project.configuration);
            if let Some(adapter) = policy.default_harness.clone() {
                return ActiveHarness {
                    profile: policy.account(&adapter).map(|p| Some(p.to_owned())),
                    model: policy.model(&adapter),
                    adapter: Some(adapter),
                };
            }
        }
        ActiveHarness::default()
    }

    pub(crate) fn open_usage(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.sync_shell(cx);
        self.usage.update(cx, |usage, cx| usage.toggle(cx));
    }

    pub(super) fn on_usage_event(
        &mut self,
        _: Entity<UsagePanel>,
        event: &UsageEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            UsageEvent::Settings { project_id } => {
                let intent = match project_id {
                    Some(id) => Intent::new(intents::PROJECT_SETTINGS_OPEN)
                        .with("id", id.clone())
                        .in_project(id.clone()),
                    None => Intent::new(intents::PROJECT_CLOSE),
                };
                self.host().intent(intent);
                self.usage.update(cx, |usage, cx| usage.close(cx));
            }
            UsageEvent::Refresh => {
                self.load_machines(cx);
                self.usage.update(cx, |usage, cx| usage.refresh(cx));
            }
        }
    }

    pub(super) fn render_top_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> TopBar {
        let app = self.app(cx);
        let tabs: Vec<OpenTab> = self
            .open
            .projects(&app.projects)
            .into_iter()
            .map(|project| OpenTab {
                id: project.id.clone().into(),
                label: project.name.clone().into(),
                running: close_guard(project, &app.workstreams).blocks(),
            })
            .collect();
        let selected = app
            .scope
            .project_id()
            .map(|id| SharedString::from(id.to_owned()));
        let views: Vec<(SharedString, String)> = app
            .config
            .resolved
            .main_views()
            .map(|view| (app.config.view_title(view).into(), view.id.clone()))
            .collect();
        let this = cx.entity().downgrade();
        let close = cx.entity().downgrade();
        let switcher = self.switcher.clone();
        let view = cx.entity().downgrade();
        let mut bar = TopBar::new(
            tabs,
            selected,
            views,
            self.active.clone(),
            crate::shell::top_bar::tab_capacity(f32::from(window.viewport_size().width)),
            TopBarActions {
                on_project: Rc::new(move |id, _, cx| {
                    let scope = id.map(ProjectScope::Project).unwrap_or(ProjectScope::All);
                    let _ = this.update(cx, |this, cx| this.set_scope(scope, cx));
                }),
                on_close: Rc::new(move |id, _, cx| {
                    let _ = close.update(cx, |this, cx| this.request_close(id, cx));
                }),
                on_open: Rc::new(move |window, cx| {
                    switcher.update(cx, |switcher, cx| switcher.open_panel(window, cx));
                }),
                on_view: Rc::new(move |id, window, cx| {
                    let _ = view.update(cx, |this, cx| this.show_view(&id, window, cx));
                }),
            },
        )
        .switcher(self.switcher.clone());
        for tag in self.active_view().map(|view| view.tags(cx)).unwrap_or_default() {
            bar = bar.trailing(Tag::new(tag));
        }
        bar.trailing(self.capture_trigger(cx))
    }

    /// Close a tab, or hold the close back when the project has running or
    /// unknown work.
    fn request_close(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.open.contains(&id) {
            return;
        }
        let app = self.app(cx);
        let Some(project) = app.project(&id).cloned() else {
            // The project vanished from the catalog; there is no work here to
            // guard, and the tab is stale.
            self.close_project(&id, cx);
            return;
        };
        let guard = close_guard(&project, &app.workstreams);
        if guard.blocks() {
            self.pending_close = Some(PendingClose {
                project_id: id,
                project_name: project.name,
                guard,
            });
            cx.notify();
        } else {
            self.close_project(&id, cx);
        }
    }

    /// Remove a tab. This edits navigation state only; no project command runs
    /// and no work is stopped, archived or cancelled.
    fn close_project(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.open.close(id) {
            return;
        }
        self.pending_close = None;
        if self.app(cx).scope.project_id() == Some(id) {
            self.workspace.update(cx, |app, cx| {
                app.scope = ProjectScope::All;
                cx.notify();
            });
        }
        self.sync_shell(cx);
        self.save_state(cx);
        cx.notify();
    }

    /// The warning shown when a running project's tab is closed.
    pub(super) fn render_close_guard(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.pending_close.as_ref()?;
        let message = pending.guard.message(&pending.project_name);
        let keep = Button::new("close-tab-keep", "Keep tab open").on_click(cx.listener(
            |this, _: &gpui::ClickEvent, _, cx| {
                this.pending_close = None;
                cx.notify();
            },
        ));
        let close = Button::new("close-tab-anyway", "Close tab anyway")
            .danger()
            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                if let Some(id) = this.pending_close.as_ref().map(|p| p.project_id.clone()) {
                    this.close_project(&id, cx);
                }
            }));
        let dialog = Dialog::new("close-project-tab", "Close this project tab?")
            .width(520.)
            .on_close(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                this.pending_close = None;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(text::body())
                    .text_color(color(theme().base.dim))
                    .child(message),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(theme().base.faint))
                    .child(
                        "Closing only removes the tab. The project and its work stay reachable from Open project, All Work and the overflow menu.",
                    ),
            )
            .footer(keep)
            .footer(close);
        Some(dialog.into_any_element())
    }

    pub(super) fn render_status_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> StatusBar {
        let (connection, runtimes, origin, note, harness) = {
            let app = self.app(cx);
            (
                self.connection.clone(),
                runtimes_online(&app.runtimes),
                SharedString::from(self.client.base().to_owned()),
                self.note.clone().map(Into::into),
                crate::usage::harness_segment(&app.harnesses, &self.active_harness(cx)),
            )
        };
        let usage_popover: Vec<AnyElement> = self
            .usage
            .update(cx, |usage, cx| usage.popover(window, cx))
            .into_iter()
            .flatten()
            .collect();
        let view = cx.entity().downgrade();
        let press = Rc::new(move |window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |view, cx| view.open_usage(window, cx));
        });
        let voice_popover: Vec<AnyElement> = self
            .voice
            .update(cx, |voice, cx| voice.popover(window, cx))
            .into_iter()
            .flatten()
            .collect();
        let voice_view = cx.entity().downgrade();
        let voice_press = Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = voice_view.update(cx, |view, cx| view.toggle_voice(cx));
        });
        let report_view = cx.entity().downgrade();
        let report = crate::bug_report::trigger(
            self.bug_report.read(cx).preparing(),
            move |window, cx| {
                let _ = report_view.update(cx, |view, cx| view.report_bug(window, cx));
            },
        );
        StatusBar {
            connection,
            runtimes,
            origin,
            note,
            harness: Some(harness),
            on_harness: Some(press),
            usage_popover,
            voice: Some(self.voice.read(cx).segment()),
            on_voice: Some(voice_press),
            voice_popover,
            report: Some(report),
        }
    }
}
