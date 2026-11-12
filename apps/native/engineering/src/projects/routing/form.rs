//! The step inspector and the complete ordered-form equivalent.
//!
//! Both render the same `Policy` draft and the same node-kind config fields.
//! The form is a first-class editor, not a read-only summary: it adds, removes,
//! reorders, configures and connects nodes, and it is reachable with the
//! keyboard because every action is a real button or select.

use super::RoutingPanel;
use autopilot_shared::routing::Node;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Button, Select};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString};

impl RoutingPanel {
    pub(super) fn render_inspector(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(policy) = self.draft.clone() else {
            return div().into_any_element();
        };
        let selected = self
            .selected_node
            .clone()
            .and_then(|id| policy.node(&id).cloned());
        let mut body = div().flex().flex_col().gap(px(8.));
        match selected {
            Some(node) => {
                body = body.child(self.render_node_editor(node, cx));
            }
            None => {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(text::heading())
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Step inspector"),
                        )
                        .child(hint_text(
                            "Select a step on the canvas, or a card in the ordered form, to configure it.",
                        )),
                );
                for node in &policy.nodes {
                    let id = node.id.clone();
                    let kind = self
                        .kind(&node.kind)
                        .map(|kind| kind.label.clone())
                        .unwrap_or_else(|| node.kind.clone());
                    body = body.child(
                        Button::new(
                            SharedString::from(format!("routing-pick-{}", id)),
                            format!("{} · {}", node.label, kind),
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| this.select_node(id.clone(), cx),
                        )),
                    );
                }
            }
        }
        body = body.child(self.render_connections(cx));
        body.into_any_element()
    }

    fn render_node_editor(&mut self, node: Node, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let Some(kind) = self.kind(&node.kind).cloned() else {
            return div()
                .child(hint_text(format!("Unknown node kind {}", node.kind)))
                .into_any_element();
        };
        let node_id = node.id.clone();
        let label_input = self.text_input_for(
            &node_id,
            "__label",
            kind.label.clone(),
            node.label.clone(),
            false,
            cx,
        );
        let label_id = node_id.clone();
        let configs = self.render_config_fields(&node, cx);
        let apply_id = node_id.clone();
        let remove_id = node_id.clone();
        let (left_id, right_id, up_id, down_id) = (
            node_id.clone(),
            node_id.clone(),
            node_id.clone(),
            node_id.clone(),
        );
        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .px(px(10.))
            .py(px(9.))
            .rounded(px(7.))
            .border_1()
            .border_color(color(base.line_soft))
            .bg(color(base.panel_2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(text::heading())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(kind.label.clone()),
                    )
                    .child(hint_text(kind.id.clone())),
            )
            .child(hint_text(kind.description.clone()))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(5.))
                    .child(div().flex_1().min_w_0().child(label_input))
                    .child(
                        Button::new(
                            (SharedString::from("routing-apply-label"), 0usize),
                            "Apply label",
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                let label = this
                                    .inputs
                                    .get(&format!("{}:__label", label_id))
                                    .map(|input| input.read(cx).text().to_owned())
                                    .unwrap_or_default();
                                this.set_node_label(&label_id, label, cx);
                            },
                        )),
                    ),
            )
            .child(configs)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Button::new(
                            (SharedString::from("routing-apply-config"), 0usize),
                            "Apply config",
                        )
                        .primary()
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.apply_node_config(&apply_id, cx);
                                cx.notify();
                            },
                        )),
                    )
                    .child(hint_text("Writes the fields into this step of the draft.")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(hint_text("Move"))
                    .child(
                        Button::new((SharedString::from("routing-move-left"), 0usize), "←")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.move_step(&left_id, -30.0, 0.0, cx)
                            })),
                    )
                    .child(
                        Button::new((SharedString::from("routing-move-right"), 0usize), "→")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.move_step(&right_id, 30.0, 0.0, cx)
                            })),
                    )
                    .child(
                        Button::new((SharedString::from("routing-move-up"), 0usize), "↑").on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.move_step(&up_id, 0.0, -30.0, cx)
                            }),
                        ),
                    )
                    .child(
                        Button::new((SharedString::from("routing-move-down"), 0usize), "↓")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.move_step(&down_id, 0.0, 30.0, cx)
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new(
                            (SharedString::from("routing-remove-node"), 0usize),
                            "Remove step",
                        )
                        .danger()
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                if let Some(policy) = this.draft.as_mut() {
                                    policy.remove_node(&remove_id);
                                }
                                this.selected_node = None;
                                this.reset_reports();
                                cx.notify();
                            },
                        )),
                    ),
            );
        if self.connect_target.is_some() {
            card = card.child(hint_text(
                "Connection controls are below the policy connections.",
            ));
        }
        card.into_any_element()
    }

    fn move_step(&mut self, node_id: &str, dx: f64, dy: f64, cx: &mut Context<Self>) {
        if let Some(policy) = self.draft.as_mut() {
            policy.move_node(node_id, dx, dy);
        }
        self.reset_reports();
        cx.notify();
    }

    fn render_connections(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(policy) = self.draft.clone() else {
            return div().into_any_element();
        };
        let base = theme().base;
        let mut edges = div().flex().flex_col().gap(px(3.));
        let mut any = false;
        for (ix, edge) in policy.edges.iter().enumerate() {
            any = true;
            let from = policy.node(&edge.from_node);
            let to = policy.node(&edge.to_node);
            let from_label = from
                .map(|node| node.label.clone())
                .unwrap_or_else(|| edge.from_node.clone());
            let to_label = to
                .map(|node| node.label.clone())
                .unwrap_or_else(|| edge.to_node.clone());
            let from_port = from
                .and_then(|node| self.kind(&node.kind))
                .and_then(|kind| kind.outputs.iter().find(|port| port.id == edge.from_port))
                .map(|port| port.label.clone())
                .unwrap_or_else(|| edge.from_port.clone());
            let to_port = to
                .and_then(|node| self.kind(&node.kind))
                .and_then(|kind| kind.inputs.iter().find(|port| port.id == edge.to_port))
                .map(|port| port.label.clone())
                .unwrap_or_else(|| edge.to_port.clone());
            let id = edge.id.clone();
            edges = edges.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(color(base.line_soft))
                    .child(hint_text(format!(
                        "{from_label} · {from_port} → {to_label} · {to_port}"
                    )))
                    .child(div().flex_1())
                    .child(
                        Button::new((SharedString::from("routing-remove-edge"), ix), "Remove")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(policy) = this.draft.as_mut() {
                                    policy.disconnect(&id);
                                }
                                this.reset_reports();
                                cx.notify();
                            })),
                    ),
            );
        }
        if !any {
            edges = edges.child(hint_text("No connections yet."));
        }

        let builder = self.render_connection_builder(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(text::small())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(base.faint))
                    .child("CONNECTIONS"),
            )
            .child(edges)
            .child(builder)
            .into_any_element()
    }

    fn render_connection_builder(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(policy) = self.draft.clone() else {
            return div().into_any_element();
        };
        let Some(from) = self
            .selected_node
            .clone()
            .and_then(|id| policy.node(&id).cloned())
        else {
            return hint_text("Select a step to connect from.").into_any_element();
        };
        let Some(from_kind) = self.kind(&from.kind).cloned() else {
            return div().into_any_element();
        };
        if from_kind.outputs.is_empty() {
            return hint_text("This step is a final model choice and has no outputs.")
                .into_any_element();
        }
        let port_labels: Vec<String> = from_kind
            .outputs
            .iter()
            .map(|port| port.label.clone())
            .collect();
        let port_ids: Vec<String> = from_kind
            .outputs
            .iter()
            .map(|port| port.id.clone())
            .collect();
        let target_nodes: Vec<(usize, String)> = policy
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.id != from.id)
            .map(|(ix, node)| (ix, format!("{} · {}", node.label, node.kind)))
            .collect();
        let target_labels: Vec<String> = target_nodes
            .iter()
            .map(|(_, label)| label.clone())
            .collect();
        let target_indices: Vec<usize> = target_nodes.iter().map(|(ix, _)| *ix).collect();
        let target_selected = self
            .connect_target
            .and_then(|target| target_indices.iter().position(|ix| *ix == target));
        let inputs: Vec<String> = self
            .connect_target
            .and_then(|ix| policy.nodes.get(ix))
            .and_then(|node| self.kind(&node.kind))
            .map(|kind| kind.inputs.iter().map(|port| port.label.clone()).collect())
            .unwrap_or_default();
        let input_selected = self.connect_to;
        let can_connect = self.connect_from.is_some()
            && self.connect_target.is_some()
            && self.connect_to.is_some();
        let mut row = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(hint_text(
                "Connect an output to another step's typed input.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div().w(px(110.)).child(
                            Select::new("routing-connect-output")
                                .options(port_labels)
                                .selected(self.connect_from)
                                .placeholder("Output")
                                .on_select(cx.listener(|this, ix: &usize, _, cx| {
                                    this.connect_from = Some(*ix);
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        div().flex_1().min_w(px(120.)).child(
                            Select::new("routing-connect-target")
                                .options(target_labels)
                                .selected(target_selected)
                                .placeholder("Target step")
                                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                    this.connect_target = target_indices.get(*ix).copied();
                                    this.connect_to = None;
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        div().w(px(110.)).child(
                            Select::new("routing-connect-input")
                                .options(inputs)
                                .selected(input_selected)
                                .placeholder("Input")
                                .disabled(self.connect_target.is_none())
                                .on_select(cx.listener(|this, ix: &usize, _, cx| {
                                    this.connect_to = Some(*ix);
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        Button::new("routing-connect", "Connect")
                            .primary()
                            .disabled(!can_connect)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.connect(cx))),
                    ),
            );
        row = row.child(hint_text(format!(
            "Typed ports only: an output can go to one matching input. The server rejects a mismatch with the reason."
        )));
        let _ = port_ids;
        row.into_any_element()
    }

    pub(super) fn render_form(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(policy) = self.draft.clone() else {
            return div().into_any_element();
        };
        let base = theme().base;
        let ordered: Vec<Node> = policy
            .ordered_nodes(&self.kinds)
            .into_iter()
            .cloned()
            .collect();
        let kind_labels: Vec<String> = self.kinds.iter().map(|kind| kind.label.clone()).collect();
        let kind_ids: Vec<String> = self.kinds.iter().map(|kind| kind.id.clone()).collect();
        let add = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                div().w(px(190.)).child(
                    Select::new("routing-form-add-kind")
                        .options(kind_labels)
                        .selected(None)
                        .placeholder("+ Add step…")
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            if let Some(kind) = kind_ids.get(*ix) {
                                this.add_node(kind, cx);
                            }
                        })),
                ),
            )
            .child(hint_text(
                "Steps are ordered from Context / input; reorder is for reading and editing.",
            ));

        let mut cards = div().flex().flex_col().gap(px(8.));
        let count = ordered.len();
        for (ix, node) in ordered.into_iter().enumerate() {
            let node_id = node.id.clone();
            let label_input = self.text_input_for(
                &node_id,
                "__label",
                "Step label".to_owned(),
                node.label.clone(),
                false,
                cx,
            );
            let kind = self
                .kind(&node.kind)
                .map(|kind| kind.label.clone())
                .unwrap_or_else(|| node.kind.clone());
            let configs = self.render_config_fields(&node, cx);
            let label_id = node_id.clone();
            let apply_id = node_id.clone();
            let remove_id = node_id.clone();
            let select_id = node_id.clone();
            let up_id = node_id.clone();
            let down_id = node_id.clone();
            let selected = self.selected_node.as_deref() == Some(node.id.as_str());
            cards = cards.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(color(if selected {
                        base.accent_dim
                    } else {
                        base.line_soft
                    }))
                    .bg(color(base.panel_2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(hint_text(format!("{}.", ix + 1)))
                            .child(
                                div()
                                    .text_size(text::control())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(node.label.clone()),
                            )
                            .child(hint_text(kind))
                            .child(div().flex_1())
                            .child(
                                Button::new((SharedString::from("routing-form-up"), ix), "Up")
                                    .disabled(ix == 0)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if let Some(policy) = this.draft.as_mut() {
                                            policy.reorder(&up_id, -1);
                                        }
                                        this.reset_reports();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new((SharedString::from("routing-form-down"), ix), "Down")
                                    .disabled(ix + 1 >= count)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if let Some(policy) = this.draft.as_mut() {
                                            policy.reorder(&down_id, 1);
                                        }
                                        this.reset_reports();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(
                                    (SharedString::from("routing-form-remove"), ix),
                                    "Remove",
                                )
                                .danger()
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        if let Some(policy) = this.draft.as_mut() {
                                            policy.remove_node(&remove_id);
                                        }
                                        this.reset_reports();
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(5.))
                            .child(div().flex_1().min_w_0().child(label_input))
                            .child(
                                Button::new(
                                    (SharedString::from("routing-form-apply-label"), ix),
                                    "Apply label",
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        let label = this
                                            .inputs
                                            .get(&format!("{}:__label", label_id))
                                            .map(|input| input.read(cx).text().to_owned())
                                            .unwrap_or_default();
                                        this.set_node_label(&label_id, label, cx);
                                    },
                                )),
                            )
                            .child(
                                Button::new(
                                    (SharedString::from("routing-form-connect-from"), ix),
                                    "Connect from this step",
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.select_node(select_id.clone(), cx)
                                    },
                                )),
                            ),
                    )
                    .child(configs)
                    .child(
                        Button::new(
                            (SharedString::from("routing-form-apply-config"), ix),
                            "Apply config",
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.apply_node_config(&apply_id, cx);
                                cx.notify();
                            },
                        )),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(add)
            .child(cards)
            .child(self.render_connections(cx))
            .into_any_element()
    }
}
