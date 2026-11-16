//! Settings → Layout: the main window's views and what fills each slot.

use crate::{has_code, Section, Shared};
use autopilot_kit::panel::{panel, prose};
use autopilot_shared::layout::{Layout, KIND_VIEW};
use autopilot_shared::layout_edit::{
    add_view, can_remove_view, move_slot_entry, move_view, remove_view, set_default_view,
    set_slot_entry, set_view_contribution, slot_choices, view_choices, SlotChoices, ViewChoice,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Checkbox, Select, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, SharedString, Window};
use serde_json::json;

const SAVE_FAILED: &str = "The layout could not be saved.";
const RESET_FAILED: &str = "The layout could not be reset.";

pub struct LayoutSettings {
    shared: Shared,
}

impl Section for LayoutSettings {
    fn shared(&mut self) -> &mut Shared {
        &mut self.shared
    }
}

fn id(prefix: &str, key: &str) -> SharedString {
    SharedString::from(format!("{prefix}-{key}"))
}

impl LayoutSettings {
    pub fn new(shared: Shared, _: &mut Context<Self>) -> Self {
        Self { shared }
    }

    /// Apply one change to the saved layout and send it. The revision makes
    /// the control plane refuse an edit made against a layout that has since
    /// changed on another computer.
    fn edit(&mut self, change: impl FnOnce(&mut Layout), cx: &mut Context<Self>) {
        let mut layout = self.shared.app.config.layout.clone();
        change(&mut layout);
        if layout == self.shared.app.config.layout {
            return;
        }
        let payload = json!({ "layout": layout, "revision": self.shared.app.config.revision });
        self.send("layout.save", payload, SAVE_FAILED, cx);
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.send("layout.reset", json!({}), RESET_FAILED, cx);
    }

    fn views_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let config = &self.shared.app.config;
        let layout = &config.layout;
        let choices = view_choices(config);
        let busy = self.shared.status.busy;
        let main: Vec<_> = layout.main_views().cloned().collect();
        let last = main.len().saturating_sub(1);

        let rows = main.iter().enumerate().map(|(ix, view)| {
            let view_id = view.id.clone();
            let known = choices
                .iter()
                .position(|choice| choice.reference == view.contribution);
            let here = has_code(&self.shared, KIND_VIEW, &view.contribution);
            let options: Vec<ViewChoice> = choices.clone();
            let swap = {
                let view_id = view_id.clone();
                Select::new(id("view-contribution", &view_id))
                    .compact()
                    .options(choices.iter().map(ViewChoice::label))
                    .selected(known)
                    .placeholder("Unavailable")
                    .disabled(busy)
                    .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                        if let Some(choice) = options.get(*ix) {
                            let (view_id, reference) = (view_id.clone(), choice.reference.clone());
                            this.edit(
                                move |layout| set_view_contribution(layout, &view_id, &reference),
                                cx,
                            );
                        }
                    }))
            };
            let step = |label: &'static str, delta: isize, disabled: bool| {
                let view_id = view_id.clone();
                Button::new(id(label, &view_id), if delta < 0 { "↑" } else { "↓" })
                    .disabled(busy || disabled)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let view_id = view_id.clone();
                        this.edit(move |layout| move_view(layout, &view_id, delta), cx);
                    }))
            };
            let default = if layout.default_view == view.id {
                Tag::new("Opens first").into_any_element()
            } else {
                let view_id = view_id.clone();
                Button::new(id("view-default", &view_id), "Open first")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let view_id = view_id.clone();
                        this.edit(move |layout| set_default_view(layout, &view_id), cx);
                    }))
                    .into_any_element()
            };
            let remove = {
                let view_id = view_id.clone();
                Button::new(id("view-remove", &view_id), "Remove")
                    .disabled(busy || !can_remove_view(layout, &view.id))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let view_id = view_id.clone();
                        this.edit(move |layout| remove_view(layout, &view_id), cx);
                    }))
            };
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(150.))
                        .flex_none()
                        .text_color(color(theme().base.text))
                        .child(config.view_title(view)),
                )
                .child(div().w(px(240.)).flex_none().child(swap))
                .when(known.is_none(), |el| {
                    el.child(Tag::new("Plugin is off or uninstalled"))
                })
                .when(known.is_some() && !here, |el| {
                    el.child(Tag::new("Not installed on this computer"))
                })
                .child(div().flex_1())
                .child(default)
                .child(step("view-up", -1, ix == 0))
                .child(step("view-down", 1, ix == last))
                .child(remove)
                .into_any_element()
        });

        let add = {
            let options = choices.clone();
            Select::new("view-add")
                .compact()
                .options(choices.iter().map(ViewChoice::label))
                .selected(None)
                .placeholder("Add a view…")
                .disabled(busy)
                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                    if let Some(choice) = options.get(*ix) {
                        let config = this.shared.app.config.clone();
                        let reference = choice.reference.clone();
                        this.edit(
                            move |layout| {
                                add_view(layout, &config, &reference);
                            },
                            cx,
                        );
                    }
                }))
        };

        panel("Views", Some(main.len()), Vec::new())
            .child(prose(
                "The views in the main window, in the order they are listed at the top. \
                 Choose what each one shows; its place and shortcut stay.",
            ))
            .children(rows)
            .child(div().w(px(240.)).child(add))
            .into_any_element()
    }

    fn slot_panel(&self, choices: SlotChoices, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.shared.status.busy;
        let shown = choices.entries.iter().filter(|entry| entry.shown).count();
        let last = shown.saturating_sub(1);
        let rows: Vec<AnyElement> = choices
            .entries
            .iter()
            .enumerate()
            .map(|(ix, entry)| {
                let key = format!("{}-{}", choices.slot, entry.reference);
                let toggle = {
                    let (slot, reference) = (choices.clone(), entry.reference.clone());
                    Checkbox::new(id("slot-entry", &key), entry.title.clone())
                        .checked(entry.shown)
                        .disabled(busy || entry.required)
                        .on_toggle(cx.listener(move |this, shown: &bool, _, cx| {
                            let (slot, reference, shown) =
                                (slot.clone(), reference.clone(), *shown);
                            this.edit(
                                move |layout| set_slot_entry(layout, &slot, &reference, shown),
                                cx,
                            );
                        }))
                };
                let step = |label: &'static str, delta: isize, disabled: bool| {
                    let (slot, reference) = (choices.clone(), entry.reference.clone());
                    Button::new(id(label, &key), if delta < 0 { "↑" } else { "↓" })
                        .disabled(busy || disabled)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let (slot, reference) = (slot.clone(), reference.clone());
                            this.edit(
                                move |layout| move_slot_entry(layout, &slot, &reference, delta),
                                cx,
                            );
                        }))
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().child(toggle))
                    .when(entry.shown, |el| {
                        el.child(step("slot-up", -1, ix == 0)).child(step(
                            "slot-down",
                            1,
                            ix == last,
                        ))
                    })
                    .into_any_element()
            })
            .collect();
        panel(choices.label.clone(), Some(shown), Vec::new())
            .children(rows)
            .into_any_element()
    }
}

impl Render for LayoutSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let slots = slot_choices(&self.shared.app.config);
        let reset = Button::new("layout-reset", "Reset to the default layout")
            .disabled(self.shared.status.busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.reset(cx)));
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(text::control())
                    .text_color(color(theme().base.dim))
                    .child(
                        "How the app is put together. Changes are saved as you make them and \
                         apply on every computer that uses this control plane.",
                    ),
            )
            .children(self.shared.status.banners())
            .child(self.views_panel(cx))
            .children(
                slots
                    .into_iter()
                    .map(|choices| self.slot_panel(choices, cx))
                    .collect::<Vec<_>>(),
            )
            .child(div().flex().child(reset))
    }
}
