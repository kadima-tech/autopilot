//! The command palette (`CommandPalette.tsx`): ⌘K or the sidebar's search
//! box. It lists the actions, projects and workstreams that match the query,
//! ↓/↑ move the active row, Enter or a click runs it, Escape closes.

use autopilot_shared::api::{Project, Workstream};
use autopilot_shared::present::palette::{
    filter_palette, palette_items, step_active, PaletteCommand, PaletteItem, PaletteTarget,
    NO_MATCHES,
    PALETTE_PLACEHOLDER,
};
use autopilot_ui::text_input::{Down, Up};
use autopilot_ui::{InputEvent, Palette, PaletteRow, TextInput};
use gpui::{
    actions, div, prelude::*, Context, Entity, EventEmitter, Focusable, KeyBinding, Subscription,
    Window,
};

actions!(palette, [ClosePalette]);

const CONTEXT: &str = "CommandPalette";

pub fn bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", ClosePalette, Some(CONTEXT))]
}

pub enum PaletteEvent {
    Close,
    Choose(PaletteTarget),
}

pub struct CommandPalette {
    items: Vec<PaletteItem>,
    query: Entity<TextInput>,
    last_query: String,
    active: usize,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<PaletteEvent> for CommandPalette {}

impl CommandPalette {
    pub fn new(
        commands: &[PaletteCommand],
        projects: &[Project],
        workstreams: &[Workstream],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextInput::new(PALETTE_PLACEHOLDER, cx).bare());
        window.focus(&query.focus_handle(cx));
        let typed = cx.observe(&query, |this: &mut Self, query, cx| {
            let text = query.read(cx).text().to_owned();
            if text != this.last_query {
                this.last_query = text;
                this.active = 0;
            }
            cx.notify();
        });
        let entered = cx.subscribe(&query, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Submit { .. }) {
                this.choose(this.active, cx);
            }
        });
        Self {
            items: palette_items(commands, projects, workstreams),
            query,
            last_query: String::new(),
            active: 0,
            _subscriptions: [typed, entered],
        }
    }

    pub fn set_items(&mut self, items: Vec<PaletteItem>, cx: &mut Context<Self>) {
        self.items = items;
        self.active = 0;
        cx.notify();
    }

    fn matches(&self) -> Vec<&PaletteItem> {
        filter_palette(&self.items, &self.last_query)
    }

    fn choose(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(item) = self.matches().get(ix) {
            cx.emit(PaletteEvent::Choose(item.target.clone()));
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.active = step_active(self.active, delta, self.matches().len());
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self
            .matches()
            .into_iter()
            .map(|item| PaletteRow {
                label: item.label.clone().into(),
                kind: item.kind.clone().into(),
            })
            .collect();
        let (hover, choose, dismiss) = (
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
        );
        div()
            .key_context(CONTEXT)
            .capture_action(cx.listener(|this, _: &Up, _, cx| this.step(-1, cx)))
            .capture_action(cx.listener(|this, _: &Down, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|_, _: &ClosePalette, _, cx| cx.emit(PaletteEvent::Close)))
            .child(
                Palette::new("command-palette", self.query.clone())
                    .rows(rows)
                    .active(self.active)
                    .empty(NO_MATCHES)
                    .on_hover(move |ix, _, cx| {
                        let _ = hover.update(cx, |this, cx| {
                            if this.active != *ix {
                                this.active = *ix;
                                cx.notify();
                            }
                        });
                    })
                    .on_choose(move |ix, _, cx| {
                        let _ = choose.update(cx, |this, cx| this.choose(*ix, cx));
                    })
                    .on_dismiss(move |_, cx| {
                        let _ = dismiss.update(cx, |_, cx| cx.emit(PaletteEvent::Close));
                    }),
            )
    }
}
