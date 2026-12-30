use super::{AppWindow, KEY_CONTEXT};
use crate::palette::{CommandPalette, PaletteEvent, PALETTE};
use autopilot_kit::new_task::{NewTaskDialog, NewTaskEvent, NEW_TASK_DIALOG};
use autopilot_shared::present::palette::{palette_commands, palette_items, PaletteTarget};
use autopilot_plugin::{intents, Intent};
use autopilot_shared::present::ProjectScope;
use autopilot_ui::layer::{self, FocusBelow};
use gpui::{
    actions, AnyElement, AppContext, Context, Entity, Focusable, IntoElement, KeyBinding,
    Subscription, Window,
};

actions!(host, [NewTask, OpenSearch]);

pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-n", NewTask, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-k", OpenSearch, Some(KEY_CONTEXT)),
    ]
}

#[derive(Default)]
pub(super) struct Overlays {
    palette: Option<(Entity<CommandPalette>, Subscription)>,
    below_palette: FocusBelow,
    new_task: Option<(Entity<NewTaskDialog>, Subscription)>,
    below_new_task: FocusBelow,
}

impl AppWindow {
    pub(super) fn new_task_action(
        &mut self,
        _: &NewTask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tell_active(Intent::new(intents::NEW_ITEM), window, cx) {
            self.open_new_task(window, cx);
        }
    }

    pub(super) fn open_search(
        &mut self,
        _: &OpenSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if layer::on_top(PALETTE, window, cx) {
            self.close_palette(window, cx);
        } else {
            self.open_palette(window, cx);
        }
    }

    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((palette, _)) = &self.overlays.palette {
            if layer::raise(PALETTE, window, cx) {
                let query = palette.focus_handle(cx);
                self.overlays.below_palette.take(&query, window, cx);
            }
            return;
        }
        self.close_drawer(cx);
        let app = self.app(cx).clone();
        let commands = palette_commands(&app.config, |reference| {
            self.registry.command(reference).is_some()
        });
        let entity = cx.new(|cx| {
            CommandPalette::new(&commands, &app.projects, &app.workstreams, cx)
        });
        self.overlays
            .below_palette
            .take(&entity.focus_handle(cx), window, cx);
        let palette = entity.clone();
        let projects = app.projects.clone();
        let mut live = app.workstreams.clone();
        self.fetch(
            cx,
            |client| client.workstreams(true),
            move |_, result, cx| {
                let Ok(archived) = result else { return };
                for workstream in archived {
                    if live.iter().all(|existing| existing.id != workstream.id) {
                        live.push(workstream);
                    }
                }
                let items = palette_items(&commands, &projects, &live);
                palette.update(cx, |palette, cx| palette.set_items(items, cx));
            },
        );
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
            self.overlays
                .below_palette
                .give_back(PALETTE, Some(&self.focus), window, cx);
            cx.notify();
        }
    }

    fn run_palette(&mut self, target: PaletteTarget, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(target, PaletteTarget::NewTask | PaletteTarget::CaptureNote) {
            window.focus(&self.focus);
        }
        match target {
            PaletteTarget::NewTask => self.open_new_task(window, cx),
            PaletteTarget::CaptureNote => self.open_capture(window, cx),
            PaletteTarget::ResetPanels => autopilot_ui::resizable::reset_all(cx),
            PaletteTarget::Command(reference) => {
                if let Some(run) = self.registry.command(&reference) {
                    run(&self.host());
                }
            }
            PaletteTarget::Project(id) => {
                self.set_scope(ProjectScope::Project(id.clone()), cx);
                let pages = self
                    .app(cx)
                    .config
                    .resolved
                    .intent_view(intents::PROJECT_OPEN)
                    .is_some_and(|view| view.id == self.active);
                if pages {
                    self.dispatch(Intent::new(intents::PROJECT_OPEN).with("id", id), window, cx);
                }
            }
            PaletteTarget::Workstream { id, project_id } => self.dispatch(
                Intent::new(intents::WORKSTREAM_OPEN)
                    .with("id", id)
                    .in_project(project_id),
                window,
                cx,
            ),
        }
    }

    pub(crate) fn open_new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((dialog, _)) = &self.overlays.new_task {
            if layer::raise(NEW_TASK_DIALOG, window, cx) {
                let title = dialog.focus_handle(cx);
                self.overlays.below_new_task.take(&title, window, cx);
            }
            return;
        }
        self.close_drawer(cx);
        self.close_palette(window, cx);
        let app = self.app(cx);
        let (client, projects) = (self.client.clone(), app.projects.clone());
        let focused = app.scope.project_id().map(str::to_owned);
        let dialog = cx.new(|cx| NewTaskDialog::new(client, projects, focused, cx));
        self.overlays
            .below_new_task
            .take(&dialog.focus_handle(cx), window, cx);
        let subscription = cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &NewTaskEvent, window, cx| match event {
                NewTaskEvent::Close => {
                    this.overlays.new_task = None;
                    this.overlays.below_new_task.give_back(
                        NEW_TASK_DIALOG,
                        Some(&this.focus),
                        window,
                        cx,
                    );
                    cx.notify();
                }
                NewTaskEvent::Submitted => {
                    window.focus(&this.focus);
                    cx.notify();
                }
                NewTaskEvent::Created { workstream, .. } => {
                    this.overlays.new_task = None;
                    this.overlays.below_new_task.give_back(
                        NEW_TASK_DIALOG,
                        Some(&this.focus),
                        window,
                        cx,
                    );
                    this.load_snapshot(cx);
                    if let Some(id) = workstream.clone() {
                        this.dispatch(
                            Intent::new(intents::WORKSTREAM_OPEN).with("id", id),
                            window,
                            cx,
                        );
                    }
                    cx.notify();
                }
            },
        );
        self.overlays.new_task = Some((dialog, subscription));
        cx.notify();
    }

    pub(super) fn sync_overlays(&mut self, cx: &mut Context<Self>) {
        if let Some((dialog, _)) = &self.overlays.new_task {
            let projects = self.app(cx).projects.clone();
            dialog.update(cx, |dialog, cx| dialog.set_data(projects, cx));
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
        palette.into_iter().chain(dialog).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{layer, NEW_TASK_DIALOG, PALETTE};
    use crate::capture::QUICK;
    use crate::host::test_window;
    use gpui::{TestAppContext, VisualTestContext};

    fn on_top(id: &'static str, cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        cx.update(|window, cx| layer::on_top(id, window, cx))
    }

    #[gpui::test]
    fn escape_closes_the_palette_and_then_the_new_task_with_nothing_focused(cx: &mut TestAppContext) {
        let (view, cx) = test_window::open(cx);
        for palette in [true, false] {
            view.update_in(cx, |view, window, cx| {
                if palette {
                    view.open_palette(window, cx);
                } else {
                    view.open_new_task(window, cx);
                }
            });
            cx.run_until_parked();
            cx.update(|window, _| window.blur());
            let open = view.read_with(cx, |view, _| (view.overlays.palette.is_some(), view.overlays.new_task.is_some()));
            assert_eq!(open, (palette, !palette));
            cx.simulate_keystrokes("escape");
            assert!(view.read_with(cx, |view, _| view.overlays.palette.is_none() && view.overlays.new_task.is_none()));
        }
    }

    #[gpui::test]
    fn a_shortcut_opens_its_layer_over_capture_and_closing_it_goes_back_to_the_note(cx: &mut TestAppContext) {
        let (view, cx) = test_window::open(cx);
        cx.simulate_keystrokes("cmd-shift-m");
        cx.simulate_input("one");
        for (shortcut, layer) in [("cmd-k", PALETTE), ("cmd-n", NEW_TASK_DIALOG)] {
            cx.simulate_keystrokes(shortcut);
            assert!(on_top(layer, cx), "{layer} opened over Capture");
            cx.simulate_input("x");
            cx.simulate_keystrokes("escape");
            assert!(on_top(QUICK, cx), "Escape closed {layer}, which was on top");
        }
        cx.simulate_input(" two");
        assert_eq!(view.read_with(cx, |view, cx| view.capture.read(cx).note(cx)), "one two");
    }

    #[gpui::test]
    fn a_shortcut_brings_its_covered_layer_back_before_it_closes_it(cx: &mut TestAppContext) {
        let (view, cx) = test_window::open(cx);
        cx.simulate_keystrokes("cmd-shift-m");
        cx.simulate_input("one");
        cx.simulate_keystrokes("cmd-k cmd-shift-m");
        assert!(on_top(QUICK, cx));
        cx.simulate_input(" two");
        assert_eq!(view.read_with(cx, |view, cx| view.capture.read(cx).note(cx)), "one two");
        cx.simulate_keystrokes("cmd-k");
        assert!(on_top(PALETTE, cx));
        cx.simulate_keystrokes("cmd-k");
        assert!(on_top(QUICK, cx), "the palette was on top, so the shortcut closed it");
    }

    #[gpui::test]
    fn the_palette_opens_over_a_new_task(cx: &mut TestAppContext) {
        let (_, cx) = test_window::open(cx);
        cx.simulate_keystrokes("cmd-n cmd-k");
        assert!(on_top(PALETTE, cx));
        cx.simulate_keystrokes("cmd-n");
        assert!(on_top(NEW_TASK_DIALOG, cx));
    }

    #[gpui::test]
    fn a_layer_that_closes_while_covered_leaves_the_focus_with_the_one_on_top(cx: &mut TestAppContext) {
        let (view, cx) = test_window::open(cx);
        cx.simulate_keystrokes("cmd-k cmd-shift-m");
        cx.simulate_input("one");
        view.update_in(cx, |view, window, cx| view.close_palette(window, cx));
        cx.simulate_input(" two");
        assert_eq!(view.read_with(cx, |view, cx| view.capture.read(cx).note(cx)), "one two");
    }
}
