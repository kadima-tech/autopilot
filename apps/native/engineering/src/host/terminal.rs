use super::{AppWindow, KEY_CONTEXT};
use crate::shell::status_bar::TerminalSegment;
use autopilot_kit::terminal_panel::{TerminalEvent, TerminalPanel};
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_shared::shell::AgentRef;
use autopilot_shared::terminal::TerminalScope;
use autopilot_shared::terminal_drawer::{self, Spot};
use autopilot_ui::Resizable;
use gpui::{actions, prelude::*, App, Context, Entity, KeyBinding, Subscription, Window};

actions!(host, [ToggleTerminal]);

pub fn bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new(terminal_drawer::SHORTCUT, ToggleTerminal, Some(KEY_CONTEXT))]
}

pub(super) struct TerminalDrawer {
    panel: Entity<TerminalPanel>,
    open: bool,
    running: usize,
    _events: [Subscription; 2],
}

impl TerminalDrawer {
    pub fn new(client: autopilot_shared::api::ApiClient, window: &mut Window, cx: &mut Context<AppWindow>) -> Self {
        let panel = cx.new(|cx| TerminalPanel::new(client, cx));
        let hide = cx.subscribe_in(&panel, window, |this: &mut AppWindow, _, event: &TerminalEvent, window, cx| match event {
            TerminalEvent::Hide => this.hide_terminal(window, cx),
        });
        let count = cx.observe(&panel, |this: &mut AppWindow, panel, cx| {
            let running = panel.read(cx).running();
            if running != this.terminal.running {
                this.terminal.running = running;
                cx.notify();
            }
        });
        Self { panel, open: false, running: 0, _events: [hide, count] }
    }

    pub fn segment(&self) -> TerminalSegment {
        TerminalSegment { open: self.open, running: self.running }
    }
}

impl AppWindow {
    fn terminal_spots(&self, cx: &App) -> Vec<Spot> {
        let app = self.app(cx);
        let mut projects = self.open.projects(&app.projects);
        projects.extend(app.scope_project().filter(|scoped| !self.open.contains(&scoped.id)));
        let tasks = self.tasks.borrow();
        terminal_drawer::spots(&projects, app.scope.project_id(), &app.workstreams, &|id| tasks.get(id)?.identifier.clone())
    }

    fn terminal_here(&self, cx: &App) -> Option<TerminalScope> {
        let project = self.app(cx).scope_project();
        match self.active_view().and_then(|view| view.place(cx).agent) {
            Some(AgentRef::Workstream(id)) => Some(TerminalScope::Workstream(id)),
            _ => terminal_drawer::repositories(project?).next().map(|spot| spot.scope),
        }
    }

    pub(super) fn open_terminal(&mut self, spot: Option<Spot>, cx: &mut Context<Self>) {
        let (spots, here) = (self.terminal_spots(cx), self.terminal_here(cx));
        self.terminal.open = true;
        self.terminal.panel.update(cx, |panel, cx| {
            panel.list(spots, cx);
            match spot {
                Some(spot) => panel.choose(spot, cx),
                None => panel.resume(here.as_ref(), cx),
            }
        });
        cx.notify();
    }

    fn hide_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal.open = false;
        window.focus(&self.focus);
        cx.notify();
    }

    pub(super) fn toggle_terminal(&mut self, _: &ToggleTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal.open {
            self.hide_terminal(window, cx);
        } else {
            self.open_terminal(None, cx);
        }
    }

    pub(super) fn render_terminal(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.terminal.open {
            return None;
        }
        let spots = self.terminal_spots(cx);
        self.terminal.panel.update(cx, |panel, cx| panel.list(spots, cx));
        Some(Resizable::new(panels::SHELL_TERMINAL, Edge::Top, self.terminal.panel.clone()))
    }
}
