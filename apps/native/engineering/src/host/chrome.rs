use super::terminal::ToggleTerminal;
use super::{AppWindow, PendingClose};
use crate::shell::StatusBar;
use crate::usage::{UsageEvent, UsagePanel};
use autopilot_shared::present::{close_guard, computers_online, ProjectScope};
use autopilot_shared::usage::ActiveHarness;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{popover, Button, Dialog};
use gpui::{
    div, prelude::*, AnyElement, App, Context, Entity, IntoElement, SharedString, Window,
};
use std::rc::Rc;

impl AppWindow {
    pub(super) fn set_scope(&mut self, scope: ProjectScope, cx: &mut Context<Self>) {
        if let ProjectScope::Project(id) = &scope {
            if self.app(cx).project(id).is_some() && self.open.open(id.clone()) {
                self.load_breakouts(id.clone(), cx);
            }
            self.load_workflow(id, cx);
        }
        self.workspace.update(cx, |app, cx| {
            app.scope = scope;
            cx.notify();
        });
        self.sync_shell(cx);
        self.save_state(cx);
        cx.notify();
    }

    pub(super) fn sync_shell(&mut self, cx: &mut Context<Self>) {
        let app = self.app(cx).clone();
        self.catalog
            .update(cx, |catalog, cx| catalog.set_projects(&app.projects, cx));
        self.sync_overlays(cx);
        let (projects, open) = (app.projects.clone(), self.open.ids().to_vec());
        self.switcher
            .update(cx, |switcher, cx| switcher.set_data(projects, open, cx));

        self.usage
            .update(cx, |usage, cx| usage.set_context(app.harnesses, cx));
    }

    fn active_harness(&self, cx: &App) -> ActiveHarness {
        if let Some(active) = self.active_view().and_then(|view| view.active_harness(cx)) {
            return active;
        }
        if let Some(project) = self.app(cx).scope_project() {
            let policy = project.harness_policy();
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
            UsageEvent::Refresh => {
                self.load_machines(cx);
                self.usage.update(cx, |usage, cx| usage.refresh(cx));
            }
        }
    }

    pub(super) fn request_close(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.open.contains(&id) {
            return;
        }
        let app = self.app(cx);
        let Some(project) = app.project(&id).cloned() else {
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
            let _ = self.inbound.unbounded_send(super::data::Inbound::ScopeStart);
        }
        self.sync_shell(cx);
        self.save_state(cx);
        cx.notify();
    }

    fn keep_project_open(&mut self, cx: &mut Context<Self>) {
        self.pending_close = None;
        cx.notify();
    }

    pub(super) fn render_close_guard(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pending = self.pending_close.as_ref()?;
        let message = pending.guard.message(&pending.project_name);
        let view = cx.entity().downgrade();
        popover::closes_on_escape("close-project", window, cx, move |_, cx| {
            let _ = view.update(cx, |this, cx| this.keep_project_open(cx));
        });
        let keep = Button::new("close-project-keep", "Keep it open").on_click(
            cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.keep_project_open(cx)),
        );
        let close = Button::new("close-project-anyway", "Close anyway")
            .danger()
            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                if let Some(id) = this.pending_close.as_ref().map(|p| p.project_id.clone()) {
                    this.close_project(&id, cx);
                }
            }));
        let dialog = Dialog::new("close-project", "Close this project?")
            .width(520.)
            .on_close(cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.keep_project_open(cx)))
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
                        "Closing only removes it from the list of open projects. The project and its work stay reachable from Open project (+) and All Projects.",
                    ),
            )
            .footer(keep)
            .footer(close);
        Some(dialog.into_any_element())
    }

    pub(super) fn render_status_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> StatusBar {
        let (connection, computers, origin, note, harness) = {
            let app = self.app(cx);
            (
                self.connection.clone(),
                computers_online(&app.runtimes),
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
                let _ = report_view.update(cx, |view, cx| view.report_bug(None, window, cx));
            },
        );
        let computers_view = cx.entity().downgrade();
        let on_computers = Rc::new(move |window: &mut Window, cx: &mut App| {
            let _ = computers_view.update(cx, |view, cx| view.open_settings_section("computers", window, cx));
        });
        let terminal_view = cx.entity().downgrade();
        let on_terminal = Rc::new(move |window: &mut Window, cx: &mut App| {
            let _ = terminal_view.update(cx, |view, cx| view.toggle_terminal(&ToggleTerminal, window, cx));
        });
        StatusBar {
            terminal: self.terminal.segment(),
            on_terminal,
            connection,
            computers,
            on_computers,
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

#[cfg(test)]
mod tests {
    use crate::host::{plugins, AppWindow, Options};
    use autopilot_shared::api::Project;
    use autopilot_shared::window_capture::CaptureFlags;
    use gpui::TestAppContext;
    use std::rc::Rc;

    fn options() -> Options {
        Options {
            api: "http://127.0.0.1:0".into(),
            token: None,
            workstream: None,
            control: false,
            capture: CaptureFlags::app(),
            open_usage: false,
            open_voice: false,
            open_new_task: false,
            open_task: None,
            open_settings: None,
            open_updates: None,
            open_bug_report: None,
            show_changes: None,
            state: None,
            screen: None,
            window_size: None,
        }
    }

    #[gpui::test]
    fn escape_closes_the_warning_and_keeps_the_project_open(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let (registry, bindings) = plugins(&[]);
            AppWindow::new(options(), Rc::new(registry), bindings, window, cx)
        });
        let project = Project {
            id: "p1".into(),
            name: "Notes API".into(),
            active_workstreams: 1,
            ..Default::default()
        };
        view.update(cx, |view, cx| {
            view.workspace.update(cx, |app, _| app.projects = vec![project]);
            view.open.open("p1");
            view.request_close("p1".into(), cx);
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.pending_close.is_some()), "the warning is on show");
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |view, _| view.pending_close.is_none()), "Escape closed it");
        assert!(view.read_with(cx, |view, _| view.open.contains("p1")), "the project stays open");
    }
}
