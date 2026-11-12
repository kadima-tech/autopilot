//! The inspector/form controls for a node kind's declared config fields.
//!
//! The field list comes from the server's node-kind descriptor, so a kind
//! registered on the control plane is editable in the native app without a
//! change here. The controls write into the one `Policy` draft; the server
//! validates the resulting config.

use super::RoutingPanel;
use autopilot_shared::routing::{model_options, ConfigField, Node};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Checkbox, Field, Select, TextInput};
use gpui::{div, prelude::*, px, Context, Entity, SharedString};
use serde_json::Value;

/// The initial text for a control, from the node's stored config.
pub(super) fn initial_text(node: &Node, field: &ConfigField) -> String {
    let value = node.config.get(&field.key);
    match field.kind.as_str() {
        "models" | "harnesses" => match value {
            Some(Value::Array(values)) => values
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            Some(Value::String(text)) => text.clone(),
            _ => String::new(),
        },
        "attributes" => match value {
            Some(Value::Array(values)) => values
                .iter()
                .filter_map(|entry| {
                    let row = entry.as_object()?;
                    let key = row.get("key")?.as_str()?;
                    let value = row.get("value")?.as_str().unwrap_or("");
                    Some(format!("{key}={value}"))
                })
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        },
        _ => match value {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            Some(Value::Bool(flag)) => flag.to_string(),
            _ => String::new(),
        },
    }
}

/// Write a text-authored field back into the node. Selects, checkboxes and
/// multi-selects already wrote their own value when they were used.
pub(super) fn write_text_field(node: &mut Node, field: &ConfigField, raw: &str) {
    let raw = raw.trim();
    match field.kind.as_str() {
        "models" | "harnesses" if field.multiple => {
            let values: Vec<Value> = raw
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(|entry| Value::String(entry.to_owned()))
                .collect();
            if values.is_empty() {
                node.config.remove(&field.key);
            } else {
                node.config.insert(field.key.clone(), Value::Array(values));
            }
        }
        "attributes" => {
            let values: Vec<Value> = raw
                .lines()
                .filter_map(|line| {
                    let (key, value) = line.split_once('=')?;
                    let key = key.trim();
                    if key.is_empty() {
                        return None;
                    }
                    Some(serde_json::json!({ "key": key, "value": value.trim() }))
                })
                .collect();
            if values.is_empty() {
                node.config.remove(&field.key);
            } else {
                node.config.insert(field.key.clone(), Value::Array(values));
            }
        }
        "number" => {
            if let Ok(number) = raw.parse::<f64>() {
                if let Some(number) = serde_json::Number::from_f64(number) {
                    node.config.insert(field.key.clone(), Value::Number(number));
                    return;
                }
            }
            node.config
                .insert(field.key.clone(), Value::String(raw.to_owned()));
        }
        "models" => {
            // The single-model field is a picker; only write its stored value if
            // somehow there is no control (keeps the draft intact).
        }
        _ => {
            if raw.is_empty() {
                node.config.remove(&field.key);
            } else {
                node.config
                    .insert(field.key.clone(), Value::String(raw.to_owned()));
            }
        }
    }
}

impl RoutingPanel {
    pub(super) fn render_config_fields(
        &mut self,
        node: &Node,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let Some(kind) = self.kind(&node.kind).cloned() else {
            return div();
        };
        let mut body = div().flex().flex_col().gap(px(8.));
        for field in kind.config {
            body = body.child(self.config_control(node, &field, cx));
        }
        body
    }

    fn config_control(
        &mut self,
        node: &Node,
        field: &ConfigField,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let node_id = node.id.clone();
        let key = field.key.clone();
        let field = field.clone();
        let current = initial_text(node, &field);
        let control: gpui::AnyElement = match field.kind.as_str() {
            "checkbox" => {
                let checked = node
                    .config
                    .get(&field.key)
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let (id, key) = (node_id.clone(), key.clone());
                let checkbox_id = SharedString::from(format!("routing-check-{}-{}", id, key));
                Checkbox::new((checkbox_id, 0usize), field.label.clone())
                    .checked(checked)
                    .on_toggle(cx.listener(move |this, value: &bool, _, cx| {
                        this.set_config(&id, &key, Value::Bool(*value), cx);
                    }))
                    .into_any_element()
            }
            "select" => {
                let values: Vec<String> = field
                    .options
                    .iter()
                    .map(|option| option.value.clone())
                    .collect();
                let labels: Vec<String> = field
                    .options
                    .iter()
                    .map(|option| option.label.clone())
                    .collect();
                let selected = values.iter().position(|value| *value == current);
                let (id, key) = (node_id.clone(), key.clone());
                Select::new(SharedString::from(format!("routing-select-{}-{}", id, key)))
                    .options(labels)
                    .selected(selected)
                    .placeholder("Choose…")
                    .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                        if let Some(value) = values.get(*ix) {
                            this.set_config(&id, &key, Value::String(value.clone()), cx);
                        }
                    }))
                    .into_any_element()
            }
            "multi-select" => {
                let chosen = node
                    .config
                    .get(&field.key)
                    .and_then(Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let mut rows = div().flex().flex_wrap().gap(px(8.));
                for (ix, option) in field.options.iter().enumerate() {
                    let checked = chosen.iter().any(|value| value == &option.value);
                    let (id, key, value) = (node_id.clone(), key.clone(), option.value.clone());
                    let options = field
                        .options
                        .iter()
                        .map(|option| option.value.clone())
                        .collect::<Vec<_>>();
                    rows = rows.child(
                        Checkbox::new(
                            (SharedString::from(format!("routing-multi-{}", id)), ix),
                            option.label.clone(),
                        )
                        .checked(checked)
                        .on_toggle(cx.listener(
                            move |this, on: &bool, _, cx| {
                                let mut next = this.config_list(&id, &key);
                                if *on {
                                    if !next.contains(&value) {
                                        next.push(value.clone());
                                    }
                                } else {
                                    next.retain(|entry| entry != &value);
                                }
                                let ordered: Vec<Value> = options
                                    .iter()
                                    .filter(|option| next.contains(option))
                                    .map(|option| Value::String(option.clone()))
                                    .collect();
                                this.set_config(&id, &key, Value::Array(ordered), cx);
                            },
                        )),
                    );
                }
                rows.into_any_element()
            }
            "models" if field.multiple => {
                let input = self.text_control(&node_id, &field, current, true, cx);
                input.into_any_element()
            }
            "models" => {
                let mut options = model_options(&self.catalog, None);
                if !current.is_empty() && !options.iter().any(|(value, _)| value == &current) {
                    options.insert(
                        0,
                        (current.clone(), format!("{current} (not in live catalog)")),
                    );
                }
                let values: Vec<String> = options.iter().map(|(value, _)| value.clone()).collect();
                let labels: Vec<String> = options.into_iter().map(|(_, label)| label).collect();
                let selected = values.iter().position(|value| *value == current);
                let (id, key) = (node_id.clone(), key.clone());
                Select::new(SharedString::from(format!("routing-model-{}-{}", id, key)))
                    .options(labels)
                    .selected(selected)
                    .placeholder("Choose a live model")
                    .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                        if let Some(value) = values.get(*ix) {
                            this.set_config(&id, &key, Value::String(value.clone()), cx);
                        }
                    }))
                    .into_any_element()
            }
            "attributes" => {
                let input = self.text_control(&node_id, &field, current, true, cx);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(input)
                    .child(hint_text("One key=value per line."))
                    .into_any_element()
            }
            "textarea" => {
                let input = self.text_control(&node_id, &field, current, true, cx);
                input.into_any_element()
            }
            _ => {
                let input = self.text_control(&node_id, &field, current, false, cx);
                input.into_any_element()
            }
        };
        let mut field_el = Field::new(field.label.clone(), control);
        if let Some(help) = field.help.clone() {
            field_el = field_el.hint(help);
        }
        let base = theme().base;
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(field_el)
            .when(field.required, |el| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child("Required"),
                )
            })
    }

    pub(super) fn text_input_for(
        &mut self,
        node_id: &str,
        field_key: &str,
        placeholder: String,
        current: String,
        multiline: bool,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let key = format!("{}:{}", node_id, field_key);
        if let Some(input) = self.inputs.get(&key) {
            return input.clone();
        }
        let input = cx.new(|cx| {
            let mut input = TextInput::new(placeholder, cx);
            if multiline {
                input = input.multiline(4);
            }
            input.set_text(current, cx);
            input
        });
        self.inputs.insert(key, input.clone());
        input
    }

    fn text_control(
        &mut self,
        node_id: &str,
        field: &ConfigField,
        current: String,
        multiline: bool,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let placeholder = field.placeholder.clone().unwrap_or_default();
        let multiline = multiline || field.kind == "textarea" || field.kind == "attributes";
        self.text_input_for(node_id, &field.key, placeholder, current, multiline, cx)
    }
}
