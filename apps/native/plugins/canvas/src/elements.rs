//! Editing a design frame's elements: the inspector's layers, the selected
//! element's properties, adding, ordering and removing elements, and the
//! design rules the frame breaks. Every change is one node operation, the
//! same the design agent sends.

use super::design::{self, rules, Insert, Prop, PropKind};
use super::inspector::{heading, muted, section};
use super::CanvasScreen;
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, EmptyNote, Segmented, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Div, Entity, FontWeight, SharedString,
    Window,
};

use serde_json::Value;

/// Most layer rows the inspector lists, and most rule issues.
const MAX_ROWS: usize = 300;
const MAX_ISSUES: usize = 40;

impl CanvasScreen {
    /* Edits ------------------------------------------------------------------ */

    /// Select an element of the selected frame.
    pub(super) fn select_node(&mut self, node: String, cx: &mut Context<Self>) {
        if let Some(frame) = self.selected.clone() {
            self.select(frame, Some(super::sheet::Pick::Node(node)), false, cx);
        }
    }

    fn change_node(&mut self, key: &'static str, value: Value, cx: &mut Context<Self>) {
        let Some((frame, node)) = self.selected_node() else {
            return;
        };
        if node.raw.get(key).unwrap_or(&Value::Null) == &value {
            return;
        }
        let ops = vec![design::update(&frame.id, &node.id, key, value)];
        let title = format!("Edited {} on {}", node.label(), frame.name);
        self.edit(ops, Some(title), cx);
    }

    /// A property field's Enter: its text as the property's value.
    fn apply_prop(&mut self, prop: Prop, cx: &mut Context<Self>) {
        let Some(input) = self.prop_fields.get(prop.key) else {
            return;
        };
        let text = input.read(cx).text().to_owned();
        match design::parse_field(prop, &text) {
            Ok(value) => self.change_node(prop.key, value, cx),
            Err(message) => {
                self.error = Some(message);
                cx.notify();
            }
        }
    }

    /// Add an element: into the selected box, else after the selected element.
    fn insert(&mut self, insert: Insert, cx: &mut Context<Self>) {
        let Some(frame) = self.selected_frame() else {
            return;
        };
        let Some(root) = frame.design.as_ref().map(|d| &d.root) else {
            return;
        };
        let selected = self.node.as_deref().unwrap_or(&root.id);
        let Some(path) = root.path(selected) else {
            return;
        };
        let target = path[path.len() - 1];
        let (parent, index) = if target.is_box() {
            (target.id.clone(), None)
        } else {
            let parent = path[path.len() - 2];
            let at = parent.children.iter().position(|c| c.id == target.id);
            (parent.id.clone(), at.map(|i| i + 1))
        };
        let ops = vec![design::add(&frame.id, &parent, insert.node(), index)];
        let title = format!("Added {} to {}", insert.label().to_lowercase(), frame.name);
        self.edit(ops, Some(title), cx);
    }

    pub(super) fn remove_node(&mut self, cx: &mut Context<Self>) {
        let Some((frame, node)) = self.selected_node() else {
            return;
        };
        let parent = frame
            .design
            .as_ref()
            .and_then(|d| d.root.path(&node.id))
            .and_then(|path| path.len().checked_sub(2).map(|i| path[i].id.clone()));
        let Some(parent) = parent else {
            return;
        };
        let ops = vec![design::remove(&frame.id, &node.id)];
        let title = format!("Removed {} from {}", node.label(), frame.name);
        self.node = Some(parent);
        self.edit(ops, Some(title), cx);
    }

    /// Move the selected element among its siblings.
    fn reorder(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some((frame, node)) = self.selected_node() else {
            return;
        };
        let Some(path) = frame.design.as_ref().and_then(|d| d.root.path(&node.id)) else {
            return;
        };
        let Some(parent) = path.len().checked_sub(2).map(|i| path[i]) else {
            return;
        };
        let Some(at) = parent.children.iter().position(|c| c.id == node.id) else {
            return;
        };
        let to = at as isize + step;
        if to < 0 || to as usize >= parent.children.len() {
            return;
        }
        let ops = vec![design::move_to(
            &frame.id,
            &node.id,
            &parent.id,
            to as usize,
        )];
        let title = format!("Moved {} on {}", node.label(), frame.name);
        self.edit(ops, Some(title), cx);
    }

    fn select_parent(&mut self, cx: &mut Context<Self>) {
        let parent = self.selected_node().and_then(|(frame, node)| {
            let path = frame.design.as_ref()?.root.path(&node.id)?;
            Some(path.get(path.len().checked_sub(2)?)?.id.clone())
        });
        if let Some(parent) = parent {
            self.select_node(parent, cx);
        }
    }

    /// The field for a property, made the first time it is shown.
    fn prop_field(&mut self, prop: Prop, cx: &mut Context<Self>) -> Entity<TextInput> {
        if let Some(input) = self.prop_fields.get(prop.key) {
            return input.clone();
        }
        let input = cx.new(|cx| TextInput::new(prop.label.to_owned(), cx));
        let current = self
            .selected_node()
            .map(|(_, node)| design::field_text(node, prop.key))
            .unwrap_or_default();
        input.update(cx, |input, cx| input.set_text(current, cx));
        let subscription = cx.subscribe(
            &input,
            move |this, _, _: &autopilot_ui::text_input::InputEvent, cx| this.apply_prop(prop, cx),
        );
        self._subscriptions.push(subscription);
        self.prop_fields.insert(prop.key, input.clone());
        input
    }

    /* The inspector ------------------------------------------------------------ */

    /// A design frame's inspector: the selected element, the layers and the rules.
    pub(super) fn render_elements(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(frame) = self.selected_frame().cloned() else {
            return Vec::new();
        };
        let Some(design) = frame.design.as_ref() else {
            return Vec::new();
        };
        let root = &design.root;
        let laid = self.laid_out(&frame, window);
        let issues = laid
            .as_ref()
            .map(|laid| rules::check(root, laid, &self.tokens))
            .unwrap_or_default();
        let selected = self.node.clone();
        let mut out = Vec::new();

        // The selected element: where it is, what can be added, its properties.
        match selected.as_deref().and_then(|id| root.path(id)) {
            Some(path) => {
                let node = path[path.len() - 1].clone();
                let crumbs = path[..path.len() - 1]
                    .iter()
                    .map(|n| (n.id.clone(), n.label()))
                    .collect::<Vec<_>>();
                let in_free_box = path
                    .len()
                    .checked_sub(2)
                    .is_some_and(|i| path[i].layout == design::Layout::Free);
                out.push(self.render_selected(&node, crumbs, cx).into_any_element());
                for (group, props) in design::props(&node, in_free_box) {
                    out.push(
                        self.render_group(group, &props, &node, cx)
                            .into_any_element(),
                    );
                }
            }
            None => out.push(
                section()
                    .child(heading("Elements"))
                    .child(EmptyNote::new(super::model::ELEMENT_HINT).compact())
                    .child(self.render_inserts(cx))
                    .into_any_element(),
            ),
        }
        out.push(self.render_issues(&issues, cx).into_any_element());
        out.push(
            self.render_layers(root, selected.as_deref(), &issues, cx)
                .into_any_element(),
        );
        out
    }

    fn render_selected(
        &mut self,
        node: &design::Node,
        crumbs: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let base = theme().base;
        let mut trail = div()
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .text_size(text::small());
        for (id, label) in crumbs {
            trail = trail.child(
                div()
                    .id(SharedString::from(format!("canvas-crumb-{id}")))
                    .text_color(color(base.dim))
                    .cursor_pointer()
                    .hover(|el| el.text_color(color(base.text)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select_node(id.clone(), cx)
                    }))
                    .child(format!("{label} ›")),
            );
        }
        let is_root = node.id
            == self
                .selected_frame()
                .and_then(|f| f.design.as_ref())
                .map_or(String::new(), |d| d.root.id.clone());
        section()
            .child(trail)
            .child(heading(node.label()))
            .child(self.render_inserts(cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        Button::new("canvas-node-parent", "Parent")
                            .disabled(is_root)
                            .tooltip_text("Select the box this element is in")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.select_parent(cx)),
                            ),
                    )
                    .child(
                        Button::new("canvas-node-up", "↑")
                            .disabled(is_root)
                            .tooltip_text("Move before the previous element")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.reorder(-1, cx)),
                            ),
                    )
                    .child(
                        Button::new("canvas-node-down", "↓")
                            .disabled(is_root)
                            .tooltip_text("Move after the next element")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.reorder(1, cx)),
                            ),
                    )
                    .child(
                        Button::new("canvas-node-remove", "Remove")
                            .danger()
                            .disabled(is_root)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.remove_node(cx)),
                            ),
                    ),
            )
    }

    fn render_inserts(&mut self, cx: &mut Context<Self>) -> Div {
        let mut row = div().flex().flex_wrap().gap(px(4.)).child(muted("Add"));
        for insert in Insert::ALL {
            row = row.child(
                Button::new(
                    SharedString::from(format!("canvas-insert-{}", insert.label())),
                    insert.label(),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.insert(insert, cx))),
            );
        }
        row
    }

    fn render_group(
        &mut self,
        group: &'static str,
        props: &[Prop],
        node: &design::Node,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut fields = div().flex().flex_wrap().gap(px(8.));
        for prop in props.iter().copied() {
            let wide = matches!(prop.kind, PropKind::Text | PropKind::Choice(_));
            let control: AnyElement = match prop.kind {
                PropKind::Choice(choices) => {
                    Segmented::new(SharedString::from(format!("canvas-prop-{}", prop.key)))
                        .items(choices.iter().copied())
                        .selected(design::choice_value(node, prop.key, choices))
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            if let Some(choice) = choices.get(*ix) {
                                this.change_node(prop.key, Value::from(*choice), cx);
                            }
                        }))
                        .into_any_element()
                }
                _ => self.prop_field(prop, cx).into_any_element(),
            };
            fields = fields.child(
                div()
                    .when(wide, |el| el.w_full())
                    .when(!wide, |el| el.w(px(108.)))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(muted(prop.label))
                    .child(control),
            );
        }
        let hint = match group {
            "Type" if !self.tokens.type_scale.is_empty() => {
                Some(format!("Styles: {}", self.tokens.style_names().join(", ")))
            }
            "Fill and stroke" | "Type" if !self.tokens.colors.is_empty() => Some(format!(
                "Colours: {}",
                self.tokens.colour_names().join(", ")
            )),
            _ => None,
        };
        section()
            .child(heading(group))
            .child(fields)
            .children(hint.map(muted))
    }

    fn render_issues(&mut self, issues: &[rules::Issue], cx: &mut Context<Self>) -> Div {
        let base = theme().base;
        let mut list = section().child(heading(if issues.is_empty() {
            "Design rules · All kept".to_owned()
        } else {
            format!(
                "Design rules · {} issue{}",
                issues.len(),
                if issues.len() == 1 { "" } else { "s" }
            )
        }));
        if issues.is_empty() {
            return list.child(muted(
                "Spacing, type scale, contrast, target size, labels and overflow all hold.",
            ));
        }
        for (i, issue) in issues.iter().take(MAX_ISSUES).enumerate() {
            let id = issue.node.clone();
            let selected = self.node.as_deref() == Some(issue.node.as_str());
            list = list.child(
                div()
                    .id(SharedString::from(format!("canvas-issue-{i}")))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(color(if selected { base.amber } else { base.line }))
                    .cursor_pointer()
                    .hover(|el| el.bg(color(base.panel_2)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select_node(id.clone(), cx)
                    }))
                    .child(
                        div()
                            .text_size(text::small())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.amber))
                            .child(issue.rule.label()),
                    )
                    .child(muted(issue.message.clone())),
            );
        }
        list
    }

    fn render_layers(
        &mut self,
        root: &design::Node,
        selected: Option<&str>,
        issues: &[rules::Issue],
        cx: &mut Context<Self>,
    ) -> Div {
        let base = theme().base;
        let mut list = div().flex().flex_col();
        for (depth, node) in root.outline().into_iter().take(MAX_ROWS) {
            let id = node.id.clone();
            let is_selected = selected == Some(node.id.as_str());
            let flagged = issues.iter().any(|issue| issue.node == node.id);
            list = list.child(
                div()
                    .id(SharedString::from(format!("canvas-layer-{}", node.id)))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .pl(px(6. + depth as f32 * 12.))
                    .pr(px(6.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .text_size(text::control())
                    .text_color(color(if node.hidden { base.faint } else { base.text }))
                    .when(is_selected, |el| el.bg(color(base.accent_dim)))
                    .cursor_pointer()
                    .hover(|el| el.bg(color(base.panel_2)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select_node(id.clone(), cx)
                    }))
                    .child(div().text_color(color(base.dim)).child(match node.kind {
                        design::Kind::Box if node.layout == design::Layout::Row => "⇥",
                        design::Kind::Box if node.layout == design::Layout::Free => "◫",
                        design::Kind::Box => "☰",
                        design::Kind::Text => "T",
                        design::Kind::Image => "▧",
                        design::Kind::Icon => "◇",
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(node.label()),
                    )
                    .when(flagged, |el| {
                        el.child(div().text_color(color(base.amber)).child("•"))
                    }),
            );
        }
        section().child(heading("Layers")).child(list)
    }
}
