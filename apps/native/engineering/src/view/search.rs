//! The sidebar's search and New task, from any screen: ⌘K opens the command
//! palette and ⌘N the New task dialog (New design on the Design screen), as
//! the web's App keydown handler does.

use super::EngineeringView;
use crate::fork::ForkDialog;
use crate::palette::{self, CommandPalette, PaletteEvent};
use crate::projects::new_task::{NewTaskDialog, NewTaskEvent};
use autopilot_shared::present::palette::PaletteTarget;
use autopilot_shared::present::ProjectScope;
use autopilot_shared::surface::Screen;
use gpui::IntoElement;
use gpui::{actions, AnyElement, AppContext, Context, Entity, KeyBinding, Subscription, Window};

actions!(engineering, [NewTask, OpenSearch]);

pub fn bindings() -> Vec<KeyBinding> {
    let mut bindings = vec![
        KeyBinding::new("cmd-n", NewTask, Some("Engineering")),
        KeyBinding::new("cmd-k", OpenSearch, Some("Engineering")),
    ];
    bindings.extend(palette::bindings());
    bindings
}

#[derive(Default)]
pub(super) struct Overlays {
    palette: Option<(Entity<CommandPalette>, Subscription)>,
    new_task: Option<(Entity<NewTaskDialog>, Subscription)>,
    pub(super) fork: Option<(Entity<ForkDialog>, Subscription)>,
}

impl EngineeringView {
    pub(super) fn new_task_action(
        &mut self,
        _: &NewTask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.screen {
            Screen::Design => {
                if let Some(design) = &self.design {
                    design.update(cx, |screen, cx| screen.show_new_design(window, cx));
                }
            }
            // The web's ⌘N on the board opens its ticket dialog, not New task.
            Screen::Planning => {}
            Screen::Engineering | Screen::Projects => self.open_new_task(window, cx),
        }
    }

    /// ⌘K toggles the palette, as on the web.
    pub(super) fn open_search(
        &mut self,
        _: &OpenSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlays.palette.is_some() {
            self.close_palette(window, cx);
        } else {
            self.open_palette(window, cx);
        }
    }

    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.palette.is_some() || self.overlays.new_task.is_some() {
            return;
        }
        let (projects, workstreams) = (self.project_order.clone(), self.workstreams.clone());
        let entity = cx.new(|cx| CommandPalette::new(&projects, &workstreams, window, cx));
        let subscription = cx.subscribe_in(
            &entity,
            window,
            |this, _, event: &PaletteEvent, window, cx| match event {
                PaletteEvent::Close => this.close_palette(window, cx),
                PaletteEvent::Choose(target) => {
                    let target = target.clone();
                    this.close_palette(window, cx);
                    this.run_palette(target, window, cx);
                }
            },
        );
        self.overlays.palette = Some((entity, subscription));
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.palette.take().is_some() {
            window.focus(&self.focus);
            cx.notify();
        }
    }

    fn run_palette(&mut self, target: PaletteTarget, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            PaletteTarget::NewTask => self.open_new_task(window, cx),
            PaletteTarget::CaptureNote => self.open_capture(window, cx),
            PaletteTarget::AllWork => {
                self.set_scope(ProjectScope::All, cx);
                self.navigate(Screen::Engineering, cx);
            }
            PaletteTarget::ProjectsOverview => {
                self.navigate(Screen::Projects, cx);
                if let Some(portfolio) = &self.portfolio {
                    portfolio.update(cx, |screen, cx| screen.close_project(cx));
                }
            }
            PaletteTarget::Project(id) => {
                self.set_scope(ProjectScope::Project(id.clone()), cx);
                if self.screen == Screen::Projects {
                    if let Some(portfolio) = &self.portfolio {
                        portfolio.update(cx, |screen, cx| screen.open_project(id, cx));
                    }
                }
            }
            PaletteTarget::Workstream { id, project_id } => {
                self.set_scope(ProjectScope::Project(project_id), cx);
                self.navigate(Screen::Engineering, cx);
                self.select(id, cx);
            }
        }
    }

    /// New task, starting on the project tab's project. A created task's
    /// workstream is selected, as the web's sidebar New task does.
    pub(super) fn open_new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.new_task.is_some() {
            return;
        }
        self.overlays.palette = None;
        let (client, projects, harnesses) = (
            self.client.clone(),
            self.project_order.clone(),
            self.harnesses.clone(),
        );
        let focused = self.scope.project_id().map(str::to_owned);
        let dialog =
            cx.new(|cx| NewTaskDialog::new(client, projects, harnesses, focused, window, cx));
        let subscription = cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &NewTaskEvent, window, cx| match event {
                NewTaskEvent::Close => {
                    this.overlays.new_task = None;
                    window.focus(&this.focus);
                    cx.notify();
                }
                NewTaskEvent::Refresh => this.load_machines(cx),
                NewTaskEvent::Created { workstream, .. } => {
                    this.overlays.new_task = None;
                    window.focus(&this.focus);
                    this.load_snapshot(cx);
                    if let Some(id) = workstream.clone() {
                        this.navigate(Screen::Engineering, cx);
                        this.select(id, cx);
                    }
                    cx.notify();
                }
            },
        );
        self.overlays.new_task = Some((dialog, subscription));
        cx.notify();
    }

    /// Give an open New task dialog the latest projects and harnesses.
    pub(super) fn sync_overlays(&mut self, cx: &mut Context<Self>) {
        if let Some((dialog, _)) = &self.overlays.new_task {
            let (projects, harnesses) = (self.project_order.clone(), self.harnesses.clone());
            dialog.update(cx, |dialog, cx| dialog.set_data(projects, harnesses, cx));
        }
        if let Some((dialog, _)) = &self.overlays.fork {
            let harnesses = self.harnesses.clone();
            dialog.update(cx, |dialog, cx| dialog.set_harnesses(harnesses, cx));
        }
    }

    pub(super) fn render_overlays(&self) -> Vec<AnyElement> {
        let palette = self
            .overlays
            .palette
            .as_ref()
            .map(|(p, _)| p.clone().into_any_element());
        let dialog = self
            .overlays
            .new_task
            .as_ref()
            .map(|(d, _)| d.clone().into_any_element());
        let fork = self
            .overlays
            .fork
            .as_ref()
            .map(|(d, _)| d.clone().into_any_element());
        palette.into_iter().chain(dialog).chain(fork).collect()
    }
}
