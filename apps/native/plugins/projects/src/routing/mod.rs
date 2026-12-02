//! A project's model-routing pane: named, project-scoped policies authored on
//! a routing-only node canvas or in a complete ordered form.
//!
//! There is one draft (`Policy`) and one meaning. The canvas and the form both
//! edit that draft; Validate and Dry run post it to the control plane, whose
//! `@autopilot/contracts` registry is the only implementation of node
//! behaviour. The pane never evaluates a node itself.

mod canvas;
mod fields;
mod form;

use super::{panel, prose, ProjectsScreen, WriteStatus};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::ApiClient;
use autopilot_shared::routing::{
    kind_of, CatalogEntry, DryRunReport, Node, NodeKind, Policy, Sample, SampleTask, Selection,
    ValidationReport,
};
use autopilot_shared::viewport::Viewport;
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Banner, Button, EmptyNote, Segmented, Select, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, Bounds, ClickEvent, Context, Entity, EventEmitter,
    FocusHandle, Pixels, Subscription,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditMode {
    Canvas,
    Form,
}

pub enum RoutingEvent {
    /// The project's selected route changed; the host re-reads the project.
    Refresh,
}

struct Bootstrap {
    kinds: Vec<NodeKind>,
    catalog: Vec<CatalogEntry>,
    policies: Vec<Policy>,
    selection: Selection,
}

pub struct RoutingPanel {
    client: ApiClient,
    project_id: String,
    project_name: String,
    kinds: Vec<NodeKind>,
    catalog: Vec<CatalogEntry>,
    policies: Vec<Policy>,
    selection: Selection,
    draft: Option<Policy>,
    mode: EditMode,
    selected_node: Option<String>,
    /// A connection selected on the canvas, which Delete removes.
    selected_edge: Option<String>,
    viewport: Viewport,
    /// The pointer gesture in progress on the canvas, and its open add menu.
    drag: Option<canvas::Drag>,
    menu: Option<canvas::AddMenu>,
    canvas_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    canvas_focus: FocusHandle,
    loading: bool,
    error: Option<String>,
    status: WriteStatus,
    validation: Option<ValidationReport>,
    dry_run: Option<DryRunReport>,
    /// Inline config editors, keyed by `node_id:field_key`.
    inputs: HashMap<String, Entity<TextInput>>,
    policy_name: Entity<TextInput>,
    scope_account: Entity<TextInput>,
    new_name: Entity<TextInput>,
    sample_prompt: Entity<TextInput>,
    sample_title: Entity<TextInput>,
    sample_risk: String,
    connect_from: Option<usize>,
    connect_target: Option<usize>,
    connect_to: Option<usize>,
    _observers: Vec<Subscription>,
}

impl EventEmitter<RoutingEvent> for RoutingPanel {}

impl Render for RoutingPanel {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        RoutingPanel::render(self, cx)
    }
}

impl RoutingPanel {
    pub fn new(
        client: ApiClient,
        project_id: String,
        project_name: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut panel = Self::blank(client, project_id, project_name, cx);
        panel.load(cx);
        panel
    }

    fn blank(
        client: ApiClient,
        project_id: String,
        project_name: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let policy_name = cx.new(|cx| TextInput::new("Policy name", cx));
        let scope_account =
            cx.new(|cx| TextInput::new("Optional harness account (profile id)", cx));
        let new_name = cx.new(|cx| TextInput::new("New policy name", cx));
        let sample_prompt = cx.new(|cx| {
            let mut input = TextInput::new(
                "Sample prompt, e.g. Refactor the checkout state machine",
                cx,
            );
            input.set_text("Refactor the checkout state machine", cx);
            input
        });
        let sample_title = cx.new(|cx| {
            let mut input = TextInput::new("Sample task title", cx);
            input.set_text("Refactor checkout", cx);
            input
        });
        let mut panel = Self {
            client,
            project_id,
            project_name,
            kinds: Vec::new(),
            catalog: Vec::new(),
            policies: Vec::new(),
            selection: Selection::automatic(),
            draft: None,
            mode: EditMode::Canvas,
            selected_node: None,
            selected_edge: None,
            viewport: Viewport::default(),
            drag: None,
            menu: None,
            canvas_bounds: Rc::new(Cell::new(None)),
            canvas_focus: cx.focus_handle(),
            loading: true,
            error: None,
            status: WriteStatus::default(),
            validation: None,
            dry_run: None,
            inputs: HashMap::new(),
            policy_name,
            scope_account,
            new_name,
            sample_prompt,
            sample_title,
            sample_risk: "high".to_owned(),
            connect_from: None,
            connect_target: None,
            connect_to: None,
            _observers: Vec::new(),
        };
        panel
    }

    /// The panel on a policy and node kinds it is handed, with nothing fetched,
    /// for a capture or an example. Nothing is saved.
    pub fn preview(kinds: Vec<NodeKind>, policy: Policy, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::blank(ApiClient::new("http://127.0.0.1:9"), "preview".to_owned(), "Preview".to_owned(), cx);
        panel.loading = false;
        panel.error = None;
        panel.kinds = kinds;
        panel.policies = vec![policy.clone()];
        panel.adopt(policy, cx);
        panel
    }

    /// The pane as a capture draws it, with a step selected and a line half-pulled.
    pub fn preview_gesture(&mut self, from: (&str, &str), end: (f64, f64), cx: &mut Context<Self>) {
        self.drag = Some(canvas::Drag::connect(from.0, from.1, end));
        cx.notify();
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        let project_id = self.project_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let kinds = client.routing_node_kinds()?;
                let catalog = client.routing_catalog_for(&project_id)?;
                let (policies, selection) = client.routing_policies(&project_id)?;
                Ok(Bootstrap {
                    kinds,
                    catalog,
                    policies,
                    selection,
                })
            },
            |this, result, cx| {
                this.loading = false;
                match result {
                    Ok(bootstrap) => {
                        this.kinds = bootstrap.kinds;
                        this.catalog = bootstrap.catalog;
                        this.policies = bootstrap.policies;
                        this.selection = bootstrap.selection;
                        let chosen = this
                            .selection
                            .policy_id
                            .as_deref()
                            .and_then(|id| this.policies.iter().find(|policy| policy.id == id))
                            .or_else(|| this.policies.first())
                            .cloned();
                        match chosen {
                            Some(policy) => this.adopt(policy, cx),
                            None => this.draft = None,
                        }
                    }
                    Err(error) => this.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn adopt(&mut self, policy: Policy, cx: &mut Context<Self>) {
        let name = policy.name.clone();
        let account = policy.scope_account_id.clone().unwrap_or_default();
        self.draft = Some(policy);
        self.selected_edge = None;
        self.selected_node = self
            .draft
            .as_ref()
            .and_then(|policy| policy.nodes.first().map(|node| node.id.clone()));
        self.inputs.clear();
        self.validation = None;
        self.dry_run = None;
        self.status = WriteStatus::default();
        self.connect_from = None;
        self.connect_target = None;
        self.connect_to = None;
        self.policy_name
            .update(cx, |input, cx| input.set_text(name, cx));
        self.scope_account
            .update(cx, |input, cx| input.set_text(account, cx));
    }

    fn kind(&self, id: &str) -> Option<&NodeKind> {
        kind_of(&self.kinds, id)
    }

    fn node_kind(&self, node: &Node) -> Option<&NodeKind> {
        self.kind(&node.kind)
    }

    fn reset_reports(&mut self) {
        self.validation = None;
        self.dry_run = None;
    }

    fn set_config(
        &mut self,
        node_id: &str,
        key: &str,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        if let Some(policy) = self.draft.as_mut() {
            if let Some(node) = policy.node_mut(node_id) {
                if value.is_null() {
                    node.config.remove(key);
                } else {
                    node.config.insert(key.to_owned(), value);
                }
            }
        }
        self.reset_reports();
        cx.notify();
    }

    fn config(&self, node_id: &str, key: &str) -> Option<&serde_json::Value> {
        self.draft
            .as_ref()
            .and_then(|policy| policy.node(node_id))
            .and_then(|node| node.config.get(key))
    }

    fn config_list(&self, node_id: &str, key: &str) -> Vec<String> {
        match self.config(node_id, key) {
            Some(serde_json::Value::Array(values)) => values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect(),
            Some(serde_json::Value::String(value)) => value
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        }
    }

    fn select_node(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected_node = Some(id);
        self.selected_edge = None;
        self.connect_from = None;
        self.connect_target = None;
        self.connect_to = None;
        cx.notify();
    }

    fn add_node(&mut self, kind_id: &str, cx: &mut Context<Self>) {
        let Some(kind) = self.kind(kind_id).cloned() else {
            return;
        };
        let Some(policy) = self.draft.as_mut() else {
            return;
        };
        let id = policy.add_node(&kind);
        self.selected_node = Some(id);
        self.selected_edge = None;
        self.reset_reports();
        cx.notify();
    }

    /// Delete removes whatever the canvas has selected: a connection, else a step.
    fn delete_selection(&mut self, cx: &mut Context<Self>) {
        let Some(policy) = self.draft.as_mut() else {
            return;
        };
        if let Some(edge) = self.selected_edge.take() {
            policy.disconnect(&edge);
        } else if let Some(node) = self.selected_node.take() {
            policy.remove_node(&node);
        } else {
            return;
        }
        self.reset_reports();
        cx.notify();
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        let (Some(from), Some(from_port), Some(to), Some(to_port)) = (
            self.selected_node.clone(),
            self.port_id(self.connect_from),
            self.connect_target
                .and_then(|ix| self.draft.as_ref().and_then(|policy| policy.nodes.get(ix)))
                .map(|node| node.id.clone()),
            self.input_id(self.connect_to),
        ) else {
            self.status.error =
                Some("Choose an output, a target and an input to connect.".to_owned());
            cx.notify();
            return;
        };
        let kinds = self.kinds.clone();
        let Some(policy) = self.draft.as_mut() else {
            return;
        };
        match policy.connect(&kinds, &from, &from_port, &to, &to_port) {
            Ok(_) => {
                self.status.error = None;
                self.status.note = Some("Connection added.".to_owned());
                self.reset_reports();
            }
            Err(error) => {
                self.status.note = None;
                self.status.error = Some(error);
            }
        }
        cx.notify();
    }

    fn port_id(&self, ix: Option<usize>) -> Option<String> {
        let node = self.draft.as_ref()?.node(self.selected_node.as_deref()?)?;
        let kind = self.node_kind(node)?;
        kind.outputs.get(ix?).map(|port| port.id.clone())
    }

    fn input_id(&self, ix: Option<usize>) -> Option<String> {
        let target = self
            .connect_target
            .and_then(|target| self.draft.as_ref()?.nodes.get(target))?;
        let kind = self.node_kind(target)?;
        kind.inputs.get(ix?).map(|port| port.id.clone())
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(mut policy) = self.draft.clone() else {
            return;
        };
        self.apply_all_configs(&mut policy, cx);
        policy.name = self.policy_name.read(cx).text().trim().to_owned();
        let scope = self.scope_account.read(cx).text().trim().to_owned();
        policy.scope_account_id = if scope.is_empty() { None } else { Some(scope) };
        if policy.name.is_empty() {
            self.status.error = Some("A policy needs a name.".to_owned());
            cx.notify();
            return;
        }
        self.status.start();
        let client = self.client.clone();
        screen::fetch(
            &client,
            cx,
            move |client| Ok(client.save_routing_policy(&policy)),
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(saved)) => {
                        if let Some(row) = this.policies.iter_mut().find(|row| row.id == saved.id) {
                            *row = saved.clone();
                        }
                        this.draft = Some(saved);
                        this.status.note = Some(
                            "Policy saved. New work uses it; running work keeps its model."
                                .to_owned(),
                        );
                        this.reset_reports();
                    }
                    Ok(Err(error)) => this.status.error = Some(error.message()),
                    Err(error) => this.status.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let name = self.new_name.read(cx).text().trim().to_owned();
        let name = if name.is_empty() {
            format!("Routing policy {}", self.policies.len() + 1)
        } else {
            name
        };
        self.status.start();
        let (client, project_id) = (self.client.clone(), self.project_id.clone());
        screen::fetch(
            &client,
            cx,
            move |client| Ok(client.create_routing_policy(&project_id, &name)),
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(policy)) => {
                        this.policies.push(policy.clone());
                        this.new_name.update(cx, |input, cx| input.clear(cx));
                        this.adopt(policy, cx);
                        this.status.note = Some(
                            "Policy created. Connect a model target or fallback, then save."
                                .to_owned(),
                        );
                    }
                    Ok(Err(error)) => this.status.error = Some(error.message()),
                    Err(error) => this.status.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(policy) = self.draft.clone() else {
            return;
        };
        self.status.start();
        let (client, id) = (self.client.clone(), policy.id.clone());
        screen::fetch(
            &client,
            cx,
            move |client| Ok(client.delete_routing_policy(&id)),
            move |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(())) => {
                        this.policies.retain(|row| row.id != policy.id);
                        let next = this.policies.first().cloned();
                        match next {
                            Some(next) => this.adopt(next, cx),
                            None => {
                                this.draft = None;
                                this.selected_node = None;
                            }
                        }
                        this.status.note = Some("Policy archived.".to_owned());
                    }
                    Ok(Err(error)) => this.status.error = Some(error.message()),
                    Err(error) => this.status.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn validate(&mut self, cx: &mut Context<Self>) {
        let Some(mut policy) = self.draft.clone() else {
            return;
        };
        self.apply_all_configs(&mut policy, cx);
        policy.name = self.policy_name.read(cx).text().trim().to_owned();
        let project_id = self.project_id.clone();
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(client.validate_routing_policy(&project_id, &policy)),
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(report)) => {
                        this.validation = Some(report);
                        this.status.note = Some("Validation finished.".to_owned());
                    }
                    Ok(Err(error)) => this.status.error = Some(error.message()),
                    Err(error) => this.status.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn dry_run(&mut self, cx: &mut Context<Self>) {
        let Some(mut policy) = self.draft.clone() else {
            return;
        };
        self.apply_all_configs(&mut policy, cx);
        policy.name = self.policy_name.read(cx).text().trim().to_owned();
        let project_id = self.project_id.clone();
        let sample = Sample {
            prompt: self.sample_prompt.read(cx).text().to_owned(),
            task: SampleTask {
                title: self.sample_title.read(cx).text().to_owned(),
                objective: String::new(),
                risk: self.sample_risk.clone(),
                project_id: Some(project_id.clone()),
                tags: None,
            },
        };
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(client.dry_run_routing_policy(&project_id, &policy, &sample)),
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(report)) => {
                        this.validation = Some(ValidationReport {
                            ok: report.ok,
                            errors: report.errors.clone(),
                            warnings: report.warnings.clone(),
                        });
                        this.dry_run = Some(report);
                        this.status.note =
                            Some("Dry run finished; the path below is the whole route.".to_owned());
                    }
                    Ok(Err(error)) => this.status.error = Some(error.message()),
                    Err(error) => this.status.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn save_selection(&mut self, cx: &mut Context<Self>) {
        let project_id = self.project_id.clone();
        let selection = self.selection.clone();
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(client.save_routing_selection(&project_id, &selection)),
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(selection)) => {
                        this.selection = selection;
                        this.status.note =
                            Some("Project routing selection saved. New work uses it; running work keeps its model.".to_owned());
                        cx.emit(RoutingEvent::Refresh);
                    }
                    Ok(Err(error)) => this.status.error = Some(error.message()),
                    Err(error) => this.status.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn apply_all_configs(&mut self, policy: &mut Policy, cx: &Context<Self>) {
        let kinds = self.kinds.clone();
        for node in &mut policy.nodes {
            let Some(kind) = kind_of(&kinds, &node.kind) else {
                continue;
            };
            for field in &kind.config {
                let Some(input) = self.inputs.get(&format!("{}:{}", node.id, field.key)) else {
                    continue;
                };
                let raw = input.read(cx).text().to_owned();
                fields::write_text_field(node, field, &raw);
            }
        }
    }

    fn apply_node_config(&mut self, node_id: &str, cx: &Context<Self>) {
        let Some(kind) = self
            .draft
            .as_ref()
            .and_then(|policy| policy.node(node_id))
            .and_then(|node| self.kind(&node.kind).cloned())
        else {
            return;
        };
        let Some(mut node) = self
            .draft
            .as_ref()
            .and_then(|policy| policy.node(node_id))
            .cloned()
        else {
            return;
        };
        for field in &kind.config {
            let Some(input) = self.inputs.get(&format!("{}:{}", node_id, field.key)) else {
                continue;
            };
            let raw = input.read(cx).text().to_owned();
            fields::write_text_field(&mut node, field, &raw);
        }
        if let Some(policy) = self.draft.as_mut() {
            if let Some(stored) = policy.node_mut(node_id) {
                stored.config = node.config;
            }
        }
        self.reset_reports();
    }

    fn set_node_label(&mut self, node_id: &str, label: String, cx: &mut Context<Self>) {
        if let Some(policy) = self.draft.as_mut() {
            if let Some(node) = policy.node_mut(node_id) {
                node.label = label.trim().to_owned();
            }
        }
        self.reset_reports();
        cx.notify();
    }

    fn status_banners(&self) -> Vec<AnyElement> {
        let mut banners = self.status.banners();
        if let Some(report) = &self.validation {
            for error in &report.errors {
                banners.push(Banner::error(error.message.clone()).into_any_element());
            }
            for warning in &report.warnings {
                banners.push(Banner::warning(warning.message.clone()).into_any_element());
            }
        }
        banners
    }

    pub(super) fn render(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.loading {
            return panel("Model routing", None, Vec::new())
                .child(EmptyNote::new("Loading routing policies…").compact())
                .into_any_element();
        }
        if let Some(error) = &self.error {
            return panel("Model routing", None, Vec::new())
                .child(Banner::error(error.clone()).action(
                    Button::new("routing-retry", "Retry").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| this.load(cx),
                    )),
                ))
                .child(prose(
                    "Routing is authored against the live model catalog, so this pane needs the control plane. \
                     The retry re-reads the node kinds, catalog and policies.",
                ))
                .into_any_element();
        }

        let mut body = div().flex().flex_col().gap(px(10.));
        body = body.child(self.render_toolbar(cx));
        body = body.child(self.render_selection(cx));
        body = body.children(self.status_banners());

        match self.draft.clone() {
            None => {
                body = body.child(
                    panel("No routing policy yet", None, Vec::new())
                        .child(prose(
                            "A routing policy is a named, project-scoped graph: context in, conditions and a \
                             Jev selector, then a model target and a fallback. The canvas and the ordered form \
                             edit the same draft, and a dry run shows the model and path before anything uses it.",
                        ))
                        .child(self.render_new_policy(cx)),
                );
            }
            Some(policy) => {
                body = body.child(self.render_policy_head(&policy, cx));
                match self.mode {
                    EditMode::Canvas => body = body.child(self.render_canvas(cx)),
                    EditMode::Form => body = body.child(self.render_form(cx)),
                }
                body = body.child(self.render_dry_run(cx));
            }
        }
        body.into_any_element()
    }

    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let labels: Vec<String> = self
            .policies
            .iter()
            .map(|policy| {
                if policy.name.trim().is_empty() {
                    "Untitled policy".to_owned()
                } else {
                    policy.name.clone()
                }
            })
            .collect();
        let selected = self.draft.as_ref().and_then(|draft| {
            self.policies
                .iter()
                .position(|policy| policy.id == draft.id)
        });
        let busy = self.status.busy;
        let mode = if self.mode == EditMode::Canvas { 0 } else { 1 };
        let policy_select = Select::new("routing-policy-select")
            .options(labels)
            .selected(selected)
            .placeholder("Choose a policy")
            .disabled(self.policies.is_empty())
            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(policy) = this.policies.get(*ix).cloned() {
                    this.adopt(policy, cx);
                }
            }));
        let mode_switch = Segmented::new("routing-editor-mode")
            .items(["Canvas", "Ordered form"])
            .selected(mode)
            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                this.mode = if *ix == 0 {
                    EditMode::Canvas
                } else {
                    EditMode::Form
                };
                cx.notify();
            }));
        let draft = self.draft.is_some();
        div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(6.))
            .child(
                div()
                    .text_size(text::control())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(color(base.text))
                    .child("Model routing"),
            )
            .child(div().flex_1())
            .child(div().w(px(220.)).child(policy_select))
            .child(mode_switch)
            .child(
                Button::new("routing-new", "+ New")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create(cx))),
            )
            .child(
                Button::new("routing-save", "Save")
                    .primary()
                    .disabled(!draft || busy)
                    .pending(busy && draft)
                    .pending_label("Saving…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))),
            )
            .child(
                Button::new("routing-validate", "Validate")
                    .disabled(!draft || busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.validate(cx))),
            )
            .child(
                Button::new("routing-delete", "Archive")
                    .danger()
                    .disabled(!draft || busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.delete(cx))),
            )
            .into_any_element()
    }

    fn render_new_policy(&mut self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().w(px(220.)).child(self.new_name.clone()))
            .child(
                Button::new("routing-create", "Create policy")
                    .primary()
                    .pending(self.status.busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create(cx))),
            )
            .into_any_element()
    }

    fn render_selection(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let automatic = self.selection.mode != "policy";
        let mode = if automatic { 0 } else { 1 };
        let labels: Vec<String> = self
            .policies
            .iter()
            .map(|policy| policy.name.clone())
            .collect();
        let selected = self
            .selection
            .policy_id
            .as_ref()
            .and_then(|id| self.policies.iter().position(|policy| &policy.id == id));
        let policy_select = Select::new("routing-selected-policy")
            .options(labels)
            .selected(selected)
            .placeholder("Choose a policy")
            .disabled(automatic || self.policies.is_empty())
            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                this.selection.mode = "policy".to_owned();
                if let Some(policy) = this.policies.get(*ix) {
                    this.selection.policy_id = Some(policy.id.clone());
                }
                cx.notify();
            }));
        let mut row = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(6.))
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child("PROJECT ROUTE"),
            )
            .child(
                Segmented::new("routing-selection-mode")
                    .items(["Automatic", "Specific policy"])
                    .selected(mode)
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.selection.mode = if *ix == 0 {
                            "automatic".to_owned()
                        } else {
                            "policy".to_owned()
                        };
                        if this.selection.mode == "automatic" {
                            this.selection.policy_id = None;
                        } else if this.selection.policy_id.is_none() {
                            this.selection.policy_id =
                                this.policies.first().map(|policy| policy.id.clone());
                        }
                        cx.notify();
                    })),
            )
            .child(div().w(px(220.)).child(policy_select))
            .child(
                Button::new("routing-save-selection", "Save selection")
                    .primary()
                    .pending(self.status.busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_selection(cx))),
            );
        row = row.child(hint_text(
            "Explicit per-item harness/model wins; a running workstream keeps the model it started with.",
        ));
        row.into_any_element()
    }

    fn render_policy_head(&mut self, policy: &Policy, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let node_count = policy.nodes.len();
        let edge_count = policy.edges.len();
        let version = policy.version;
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(7.))
            .border_1()
            .border_color(color(base.line_soft))
            .bg(color(base.panel_2))
            .child(div().w(px(260.)).child(self.policy_name.clone()))
            .child(div().w(px(220.)).child(self.scope_account.clone()))
            .child(hint_text(format!(
                "v{version} · {node_count} nodes · {edge_count} connections · {}",
                self.project_name
            )))
            .child(div().flex_1())
            .child(
                Button::new("routing-save-head", "Save")
                    .primary()
                    .pending(self.status.busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))),
            )
            .into_any_element()
    }

    fn render_dry_run(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let risk_options = ["low", "medium", "high", "critical"];
        let risks = risk_options;
        let risk = risk_options
            .iter()
            .position(|risk| *risk == self.sample_risk)
            .unwrap_or(2);
        let mut section = panel(
            "Dry run",
            None,
            vec![
                Button::new("routing-dry-run", "Run dry run")
                    .primary()
                    .pending(self.status.busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dry_run(cx)))
                    .into_any_element(),
            ],
        )
        .child(hint_text(
            "Shows the model the policy resolves to and every node it evaluated. It does not start a run.",
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .gap(px(6.))
                .child(div().flex_1().min_w(px(220.)).child(self.sample_prompt.clone()))
                .child(div().w(px(200.)).child(self.sample_title.clone()))
                .child(
                    div().w(px(130.)).child(
                        Select::new("routing-sample-risk")
                            .options(risk_options)
                            .selected(Some(risk))
                            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                this.sample_risk = risks[*ix].to_owned();
                                cx.notify();
                            })),
                    ),
                ),
        );
        if let Some(report) = &self.dry_run {
            let chosen = report
                .chosen()
                .map(str::to_owned)
                .unwrap_or_else(|| "No model resolved".to_owned());
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(text::control())
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(color(base.text))
                            .child(chosen),
                    )
                    .when(report.unverified, |el| {
                        el.child(hint_text("unverified: no live list"))
                    }),
            );
            if !report.ok {
                for error in &report.errors {
                    section = section.child(Banner::error(error.message.clone()));
                }
            }
            for step in &report.path {
                let outcome = step
                    .port_label
                    .clone()
                    .unwrap_or_else(|| "model".to_owned());
                section = section.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(color(base.line_soft))
                        .bg(color(base.panel_2))
                        .child(hint_text(format!(
                            "#{}",
                            report
                                .path
                                .iter()
                                .position(|candidate| candidate.node_id == step.node_id)
                                .unwrap_or(0)
                                + 1
                        )))
                        .child(
                            div()
                                .text_size(text::control())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(step.label.clone()),
                        )
                        .child(hint_text(format!("→ {outcome}")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(hint_text(step.detail.clone())),
                        ),
                );
            }
            let skipped: Vec<String> = report
                .nodes
                .iter()
                .filter(|node| node.state == "not-taken")
                .map(|node| node.label.clone())
                .collect();
            if !skipped.is_empty() {
                section = section.child(hint_text(format!(
                    "Not on this path: {}",
                    skipped.join(", ")
                )));
            }
        }
        section.into_any_element()
    }
}

impl ProjectsScreen {
    pub(super) fn routing_panel(
        &mut self,
        project: &autopilot_shared::api::Project,
        cx: &mut Context<Self>,
    ) -> Entity<RoutingPanel> {
        if let Some((panel, _)) = &self.routing {
            if panel.read(cx).project_id() == project.id {
                return panel.clone();
            }
        }
        let panel = cx.new(|cx| {
            RoutingPanel::new(
                self.client.clone(),
                project.id.clone(),
                project.name.clone(),
                cx,
            )
        });
        let subscription = cx.subscribe(&panel, |_, _, event: &RoutingEvent, cx| match event {
            RoutingEvent::Refresh => cx.emit(ScreenEvent::Refresh),
        });
        self.routing = Some((panel.clone(), subscription));
        panel
    }

    pub(super) fn routing_tab(
        &mut self,
        project: &autopilot_shared::api::Project,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = self.routing_panel(project, cx);
        panel.update(cx, |panel, cx| panel.render(cx))
    }
}
