//! The workflow canvas over a project's stored workflow.
//!
//! A project that has not saved a workflow is drawn as the default document,
//! and edits save that document. The entry point and the Project Lead are the
//! same node. Card positions are an extra `position` field on each node.
//! Add node lists the built-in containers plus `kind: "node"` contributions
//! from installed plugins. Each add, move, or connection is one change to
//! the document.

use crate::layout::{InstalledPlugin, LayoutView, KIND_NODE};
use crate::projects::workflow::{
    default_project_workflow, ProjectWorkflow, ProjectWorkflowSource, ProjectWorkflowView,
};
use crate::viewport::Rect;
use autopilot_contracts::project_workflow::{ProjectWorkflowLink, ProjectWorkflowNode, PROJECT_WORKFLOW_MAX_LINKS, PROJECT_WORKFLOW_MAX_NODES};
use autopilot_contracts::workflow_events::{builtin_node_containers, is_workflow_event, link_trigger};
use serde_json::{json, Map, Value};

/// The view id of the editor in a project's toggle.
pub const VIEW_ID: &str = "workflow";
pub const PLUGIN_ID: &str = "autopilot.workflow";
pub const CONTRIBUTION: &str = "autopilot.workflow/view";
pub const TITLE: &str = "Workflow";

pub const NODE_W: f64 = 196.;
pub const NODE_H: f64 = 76.;
pub const PORT_REACH: f64 = 14.;

const COLUMN_TRIGGER: f64 = 36.;
const COLUMN_ENTRY: f64 = 320.;
const COLUMN_STEP: f64 = 620.;
const ROW_STEP: f64 = 112.;
const POSITION: &str = "position";

pub const NOT_YET_IMPLEMENTED: &str = "Not yet implemented";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeRole {
    Trigger,
    Entry,
    Step,
}

impl NodeRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::Trigger => "Trigger",
            Self::Entry => "Entry",
            Self::Step => "Node",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CanvasNode {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub role: NodeRole,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CanvasEdge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CanvasSnapshot {
    pub nodes: Vec<CanvasNode>,
    pub edges: Vec<CanvasEdge>,
}

/// One container the Add node menu can place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddableNode {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub role: NodeRole,
}

impl AddableNode {
    pub fn menu_label(&self) -> String {
        self.title.clone()
    }
}

/// A container a project can opt into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerOffer {
    pub id: String,
    pub plugin: String,
    pub title: String,
    pub view: String,
    pub capability: String,
    pub emits: Vec<String>,
    pub subscribes: Vec<String>,
}

/// Built-in containers whose plugin is not switched off, then node
/// contributions those plugins declared that are not already in the catalog.
pub fn container_offers(plugins: &[InstalledPlugin]) -> Vec<ContainerOffer> {
    let mut offers = Vec::new();
    for container in builtin_node_containers() {
        if plugin_off(plugins, &container.plugin) {
            continue;
        }
        offers.push(ContainerOffer {
            id: container.id.clone(),
            plugin: container.plugin.clone(),
            title: container.title.clone(),
            view: container.view.clone().unwrap_or_else(|| container.id.clone()),
            capability: container.capability.clone(),
            emits: container.emits.clone(),
            subscribes: container.subscribes.clone(),
        });
    }
    for plugin in plugins.iter().filter(|plugin| plugin_in_effect(plugin, plugins)) {
        for contribution in plugin.manifest.contributes.iter().filter(|contribution| contribution.kind == KIND_NODE) {
            let id = format!("{}/{}", plugin.manifest.id, contribution.id);
            if offers.iter().any(|offer| offer.id == id) {
                continue;
            }
            let Some(capability) = contribution.capability.as_deref().filter(|capability| capability_name(capability)) else {
                continue;
            };
            offers.push(ContainerOffer {
                view: contribution.view.clone().unwrap_or_else(|| id.clone()),
                id,
                plugin: plugin.manifest.id.clone(),
                title: contribution.title.clone(),
                capability: capability.to_owned(),
                emits: contribution.emits.iter().filter(|event| is_workflow_event(event)).cloned().collect(),
                subscribes: contribution.subscribes.iter().filter(|event| is_workflow_event(event)).cloned().collect(),
            });
        }
    }
    offers.sort_by(|left, right| left.title.cmp(&right.title).then(left.id.cmp(&right.id)));
    offers
}

/// The layout entry the project toggle appends for the editor.
pub fn nav_entry() -> LayoutView {
    LayoutView::main(VIEW_ID, CONTRIBUTION)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuEntry {
    pub id: &'static str,
    pub label: String,
    pub implemented: bool,
}

pub fn context_menu() -> Vec<MenuEntry> {
    vec![
        MenuEntry { id: "add", label: "Add node".into(), implemented: true },
        placeholder("delete", "Delete"),
        placeholder("duplicate", "Duplicate"),
        placeholder("layout", "Auto-layout"),
    ]
}

fn placeholder(id: &'static str, name: &str) -> MenuEntry {
    MenuEntry { id, label: format!("{name} — {NOT_YET_IMPLEMENTED}"), implemented: false }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    NodeLimit,
    LinkLimit,
    SelfLink,
    DuplicateLink,
    MissingNode,
    UnknownNode,
    NoTrigger,
}

impl EditError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::NodeLimit => "This workflow already has as many nodes as it can hold.",
            Self::LinkLimit => "This workflow already has as many links as it can hold.",
            Self::SelfLink => "A node cannot connect to itself.",
            Self::DuplicateLink => "Those nodes are already connected.",
            Self::MissingNode => "That node is no longer on the canvas.",
            Self::UnknownNode => "That node is not one this project's plugins provide.",
            Self::NoTrigger => "The node you are connecting from does not emit an event.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEffect {
    Added(String),
    NeedsChoice,
    Unimplemented,
    Refused(EditError),
    Ignored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Canvas,
    Node(usize),
    OutPort(usize),
}

/// The project's workflow as the canvas edits it. One add, move, or
/// connection changes the document once.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowCanvas {
    workflow: ProjectWorkflow,
    offers: Vec<ContainerOffer>,
    nodes: Vec<CanvasNode>,
    edges: Vec<CanvasEdge>,
    selected: Option<String>,
}

impl WorkflowCanvas {
    /// What the canvas shows for a read. An unsaved project shows the default
    /// workflow, still editable.
    pub fn from_view(view: &ProjectWorkflowView, offers: Vec<ContainerOffer>) -> Self {
        let workflow = match view.source {
            ProjectWorkflowSource::Default => default_project_workflow().clone(),
            ProjectWorkflowSource::Saved if view.workflow.nodes.is_empty() => default_project_workflow().clone(),
            ProjectWorkflowSource::Saved => view.workflow.clone(),
        };
        Self::showing(workflow, offers)
    }

    pub fn showing(mut workflow: ProjectWorkflow, offers: Vec<ContainerOffer>) -> Self {
        align_lead(&mut workflow);
        let mut canvas = Self {
            workflow,
            offers,
            nodes: Vec::new(),
            edges: Vec::new(),
            selected: None,
        };
        canvas.rebuild();
        canvas
    }

    pub fn workflow(&self) -> &ProjectWorkflow {
        &self.workflow
    }

    pub fn nodes(&self) -> &[CanvasNode] {
        &self.nodes
    }

    pub fn edges(&self) -> &[CanvasEdge] {
        &self.edges
    }

    pub fn catalog(&self) -> Vec<AddableNode> {
        self.offers
            .iter()
            .map(|offer| AddableNode {
                id: offer.id.clone(),
                title: offer.title.clone(),
                subtitle: offer.capability.clone(),
                role: NodeRole::Step,
            })
            .collect()
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, id: Option<String>) {
        self.selected = id;
    }

    pub fn set_offers(&mut self, offers: Vec<ContainerOffer>) {
        self.offers = offers;
        self.rebuild();
    }

    pub fn snapshot(&self) -> CanvasSnapshot {
        CanvasSnapshot { nodes: self.nodes.clone(), edges: self.edges.clone() }
    }

    pub fn node(&self, id: &str) -> Option<&CanvasNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn content_bounds(&self) -> Rect {
        let mut rects: Vec<Rect> = self.nodes.iter().map(node_rect).collect();
        if let Some((x, y)) = self.empty_trigger_lane() {
            rects.push(Rect::new(x, y, x + NODE_W, y + NODE_H));
        }
        Rect::bounding(rects).unwrap_or_else(|| Rect::new(0., 0., NODE_W, NODE_H))
    }

    pub fn empty_trigger_lane(&self) -> Option<(f64, f64)> {
        if self.nodes.iter().any(|node| node.role == NodeRole::Trigger) || self.edges.iter().any(|edge| edge.label.is_some()) {
            return None;
        }
        let top = self.nodes.iter().map(|node| node.y).reduce(f64::min).unwrap_or(0.);
        Some((COLUMN_TRIGGER, top))
    }

    pub fn hit(&self, x: f64, y: f64) -> Hit {
        for (index, node) in self.nodes.iter().enumerate().rev() {
            let (px, py) = out_port(node);
            let (dx, dy) = (x - px, y - py);
            if dx * dx + dy * dy <= PORT_REACH * PORT_REACH {
                return Hit::OutPort(index);
            }
        }
        for (index, node) in self.nodes.iter().enumerate().rev() {
            let rect = node_rect(node);
            if x >= rect.min_x && x < rect.max_x && y >= rect.min_y && y < rect.max_y {
                return Hit::Node(index);
            }
        }
        Hit::Canvas
    }

    pub fn id_at(&self, hit: Hit) -> Option<&str> {
        let index = match hit {
            Hit::Node(index) | Hit::OutPort(index) => index,
            Hit::Canvas => return None,
        };
        self.nodes.get(index).map(|node| node.id.as_str())
    }

    pub fn move_node(&mut self, id: &str, x: f64, y: f64) -> bool {
        let Some(node) = self.workflow.nodes.iter_mut().find(|node| node.id == id) else {
            return false;
        };
        node.rest.insert(POSITION.to_owned(), json!({ "x": x, "y": y }));
        self.rebuild();
        true
    }

    pub fn connect(&mut self, from: &str, to: &str) -> Result<(), EditError> {
        if from == to {
            return Err(EditError::SelfLink);
        }
        if self.workflow.nodes.iter().all(|node| node.id != from) || self.workflow.nodes.iter().all(|node| node.id != to) {
            return Err(EditError::MissingNode);
        }
        if self.workflow.links.iter().any(|link| link.from == from && link.to == to) {
            return Err(EditError::DuplicateLink);
        }
        if self.workflow.links.len() >= PROJECT_WORKFLOW_MAX_LINKS {
            return Err(EditError::LinkLimit);
        }
        let trigger = self.trigger_between(from, to).ok_or(EditError::NoTrigger)?;
        self.workflow.links.push(ProjectWorkflowLink {
            from: from.to_owned(),
            to: to.to_owned(),
            label: None,
            trigger: Some(trigger),
            rest: Map::new(),
        });
        self.rebuild();
        Ok(())
    }

    pub fn apply_menu(&mut self, action: &str, at: (f64, f64), choice: Option<&AddableNode>) -> MenuEffect {
        if context_menu().iter().any(|entry| entry.id == action && !entry.implemented) {
            return MenuEffect::Unimplemented;
        }
        if action != "add" {
            return MenuEffect::Ignored;
        }
        let Some(choice) = choice else {
            return MenuEffect::NeedsChoice;
        };
        match self.add(&choice.id, at.0, at.1) {
            Ok(id) => {
                self.selected = Some(id.clone());
                MenuEffect::Added(id)
            }
            Err(error) => MenuEffect::Refused(error),
        }
    }

    fn add(&mut self, offer_id: &str, x: f64, y: f64) -> Result<String, EditError> {
        if self.workflow.nodes.len() >= PROJECT_WORKFLOW_MAX_NODES {
            return Err(EditError::NodeLimit);
        }
        let Some(offer) = self.offers.iter().find(|offer| offer.id == offer_id).cloned() else {
            return Err(EditError::UnknownNode);
        };
        let id = unique_id(&self.workflow.nodes, offer.id.rsplit('/').next().unwrap_or("node"));
        let order = self.workflow.nodes.iter().map(|node| node.order).max().unwrap_or(0).saturating_add(1).min(10_000);
        let lead = self.workflow.lead().is_none();
        let mut rest = Map::new();
        rest.insert(POSITION.to_owned(), json!({ "x": x, "y": y }));
        self.workflow.nodes.push(ProjectWorkflowNode {
            id: id.clone(),
            title: offer.title.clone(),
            plugin: offer.plugin.clone(),
            view: Some(offer.view.clone()),
            agent: Some(offer.id.clone()),
            order,
            lead,
            rest,
        });
        self.align();
        self.rebuild();
        Ok(id)
    }

    fn trigger_between(&self, from: &str, to: &str) -> Option<String> {
        let from = self.offer_for(from)?;
        let to_offer = self.offer_for(to);
        from.emits
            .iter()
            .find(|event| to_offer.as_ref().is_some_and(|offer| offer.subscribes.iter().any(|subscribed| subscribed == *event)))
            .cloned()
            .or_else(|| from.emits.first().cloned())
    }

    fn offer_for(&self, node_id: &str) -> Option<&ContainerOffer> {
        let node = self.workflow.nodes.iter().find(|node| node.id == node_id)?;
        let agent = node.agent.as_deref();
        self.offers.iter().find(|offer| Some(offer.id.as_str()) == agent || node.view.as_deref() == Some(offer.view.as_str()))
    }

    fn align(&mut self) {
        align_lead(&mut self.workflow);
    }

    fn rebuild(&mut self) {
        let entry = self.workflow.lead().map(|node| node.id.clone());
        let incoming: Vec<String> = self.workflow.links.iter().map(|link| link.to.clone()).collect();
        let offers = self.offers.clone();
        let mut placed: Vec<(CanvasNode, bool)> = self
            .workflow
            .nodes
            .iter()
            .map(|node| {
                let stored = read_position(&node.rest);
                let role = if entry.as_deref() == Some(node.id.as_str()) {
                    NodeRole::Entry
                } else if !incoming.iter().any(|target| target == &node.id) {
                    NodeRole::Trigger
                } else {
                    NodeRole::Step
                };
                let (x, y) = stored.unwrap_or((0., 0.));
                let subtitle = offers
                    .iter()
                    .find(|offer| node.agent.as_deref() == Some(offer.id.as_str()) || node.view.as_deref() == Some(offer.view.as_str()))
                    .map(|offer| offer.capability.clone())
                    .unwrap_or_else(|| node.plugin.clone());
                (
                    CanvasNode { id: node.id.clone(), title: node.title.clone(), subtitle, role, x, y },
                    stored.is_some(),
                )
            })
            .collect();
        layout_unplaced(&mut placed);
        self.nodes = placed.into_iter().map(|(node, _)| node).collect();
        self.edges = self
            .workflow
            .links
            .iter()
            .map(|link| CanvasEdge {
                from: link.from.clone(),
                to: link.to.clone(),
                label: link_trigger(link.trigger.as_deref(), link.label.as_deref()),
            })
            .collect();
    }
}

/// The lead is the entry. A document that names an entry and no lead adopts
/// that node as the lead. The stored `entry` then names the lead.
fn align_lead(workflow: &mut ProjectWorkflow) {
    if !workflow.nodes.iter().any(|node| node.lead) {
        if let Some(entry) = workflow.entry.clone() {
            if let Some(node) = workflow.nodes.iter_mut().find(|node| node.id == entry) {
                node.lead = true;
            }
        }
    }
    workflow.entry = workflow.nodes.iter().find(|node| node.lead).map(|node| node.id.clone());
}

fn read_position(rest: &Map<String, Value>) -> Option<(f64, f64)> {
    let position = rest.get(POSITION)?;
    Some((position.get("x")?.as_f64()?, position.get("y")?.as_f64()?))
}

fn layout_unplaced(nodes: &mut [(CanvasNode, bool)]) {
    let trigger: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, (node, _))| node.role == NodeRole::Trigger)
        .map(|(index, _)| index)
        .collect();
    let mut steps: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, (node, _))| node.role == NodeRole::Step)
        .map(|(index, _)| index)
        .collect();
    steps.sort_by(|&left, &right| nodes[left].0.id.cmp(&nodes[right].0.id));
    let rows = trigger.len().max(steps.len()).max(1);
    let span = (rows - 1) as f64 * ROW_STEP;
    for (row, index) in trigger.iter().enumerate() {
        if !nodes[*index].1 {
            nodes[*index].0.x = COLUMN_TRIGGER;
            nodes[*index].0.y = row as f64 * ROW_STEP;
        }
    }
    if let Some(index) = nodes.iter().position(|(node, _)| node.role == NodeRole::Entry) {
        if !nodes[index].1 {
            nodes[index].0.x = COLUMN_ENTRY;
            nodes[index].0.y = span / 2.;
        }
    }
    for (row, index) in steps.iter().enumerate() {
        if !nodes[*index].1 {
            nodes[*index].0.x = COLUMN_STEP;
            nodes[*index].0.y = row as f64 * ROW_STEP;
        }
    }
}

fn unique_id(nodes: &[ProjectWorkflowNode], base: &str) -> String {
    if !nodes.iter().any(|node| node.id == base) {
        return base.to_owned();
    }
    let mut n = 2;
    loop {
        let id = format!("{base}-{n}");
        if !nodes.iter().any(|node| node.id == id) {
            return id;
        }
        n += 1;
    }
}

fn plugin_off(plugins: &[InstalledPlugin], id: &str) -> bool {
    plugins.iter().any(|plugin| plugin.manifest.id == id && !plugin.enabled)
}

fn plugin_in_effect(plugin: &InstalledPlugin, plugins: &[InstalledPlugin]) -> bool {
    plugin.enabled
        && plugin.manifest.requires.iter().all(|required| {
            match plugins.iter().find(|other| other.manifest.id == *required) {
                Some(other) => other.enabled,
                None => true,
            }
        })
}

fn capability_name(value: &str) -> bool {
    let mut parts = value.split('.');
    let Some(head) = parts.next() else { return false };
    !head.is_empty()
        && head.chars().next().is_some_and(|char| char.is_ascii_lowercase())
        && head.chars().all(|char| char.is_ascii_lowercase() || char.is_ascii_digit())
        && parts.all(|part| !part.is_empty() && part.chars().all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '_'))
}

pub fn node_rect(node: &CanvasNode) -> Rect {
    Rect::new(node.x, node.y, node.x + NODE_W, node.y + NODE_H)
}

pub fn out_port(node: &CanvasNode) -> (f64, f64) {
    (node.x + NODE_W, node.y + NODE_H / 2.)
}

pub fn in_port(node: &CanvasNode) -> (f64, f64) {
    (node.x, node.y + NODE_H / 2.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{PluginContribution, PluginManifest};
    use crate::projects::workflow::default_project_workflow as preset;
    use autopilot_contracts::parse;
    use serde_json::json;

    fn installed(id: &str, enabled: bool, contributes: Vec<PluginContribution>) -> InstalledPlugin {
        InstalledPlugin {
            enabled,
            manifest: PluginManifest {
                id: id.to_owned(),
                name: id.to_owned(),
                contributes,
                ..PluginManifest::default()
            },
            ..InstalledPlugin::default()
        }
    }

    fn node_contribution(id: &str, title: &str, capability: Option<&str>) -> PluginContribution {
        PluginContribution {
            id: id.to_owned(),
            kind: KIND_NODE.to_owned(),
            title: title.to_owned(),
            capability: capability.map(str::to_owned),
            emits: vec!["design.approved".into()],
            subscribes: vec!["ticket.ready".into()],
            ..PluginContribution::default()
        }
    }

    fn offers() -> Vec<ContainerOffer> {
        let mut plugins = vec![
            installed("autopilot.planning", true, vec![]),
            installed("autopilot.engineering", true, vec![]),
            installed("autopilot.design", true, vec![]),
            installed(
                "acme.review",
                true,
                vec![
                    node_contribution("agent", "Review", Some("review")),
                    PluginContribution {
                        id: "cards".into(),
                        kind: "tab".into(),
                        title: "Cards".into(),
                        ..PluginContribution::default()
                    },
                    node_contribution("bare", "Bare", None),
                ],
            ),
            installed("acme.off", false, vec![node_contribution("agent", "Hidden", Some("hidden"))]),
        ];
        plugins[0].manifest.requires = vec!["missing.optional".into()];
        container_offers(&plugins)
    }

    #[test]
    fn an_unsaved_project_shows_the_default_with_the_lead_as_the_entry() {
        let view = ProjectWorkflowView {
            workflow: preset().clone(),
            source: ProjectWorkflowSource::Default,
        };
        let canvas = WorkflowCanvas::from_view(&view, offers());
        let planning = canvas.node("planning").unwrap();
        assert_eq!(planning.role, NodeRole::Entry);
        assert_eq!(canvas.workflow().lead().map(|node| node.id.as_str()), Some("planning"));
        assert_eq!(canvas.workflow().entry.as_deref(), Some("planning"));
        assert!(canvas.edges().iter().any(|edge| edge.from == "planning" && edge.to == "engineering" && edge.label.as_deref() == Some("ticket.ready")));
        assert!(canvas.nodes().iter().any(|node| node.role == NodeRole::Step));
    }

    #[test]
    fn the_context_menu_marks_placeholders_and_they_do_not_save() {
        let menu = context_menu();
        assert!(menu.iter().any(|entry| entry.id == "add" && entry.implemented));
        assert!(menu.iter().filter(|entry| !entry.implemented).all(|entry| entry.label.contains(NOT_YET_IMPLEMENTED)));
        let mut canvas = WorkflowCanvas::from_view(
            &ProjectWorkflowView { workflow: preset().clone(), source: ProjectWorkflowSource::Default },
            offers(),
        );
        let before = canvas.workflow().clone();
        assert_eq!(canvas.apply_menu("delete", (0., 0.), None), MenuEffect::Unimplemented);
        assert_eq!(canvas.workflow(), &before);
    }

    #[test]
    fn add_node_lists_installed_containers_and_places_the_choice() {
        let listed = offers();
        let titles: Vec<_> = listed.iter().map(|offer| offer.title.as_str()).collect();
        assert!(titles.contains(&"Planning"));
        assert!(titles.contains(&"Engineering"));
        assert!(titles.contains(&"Review"));
        assert!(!titles.contains(&"Cards"));
        assert!(!titles.contains(&"Bare"));
        assert!(!titles.contains(&"Hidden"));
        assert!(titles.contains(&"Canvas"), "a built-in container stays available when its plugin is not listed as off");

        let mut canvas = WorkflowCanvas::showing(default_project_workflow().clone(), listed);
        let review = canvas.catalog().into_iter().find(|entry| entry.title == "Review").unwrap();
        assert_eq!(canvas.apply_menu("add", (15., 25.), None), MenuEffect::NeedsChoice);
        let effect = canvas.apply_menu("add", (15., 25.), Some(&review));
        assert_eq!(effect, MenuEffect::Added("agent".into()));
        let added = canvas.node("agent").unwrap();
        assert_eq!((added.x, added.y), (15., 25.));
        assert_ne!(added.role, NodeRole::Entry);
        assert_eq!(canvas.workflow().nodes.iter().filter(|node| node.lead).count(), 1);
        assert_eq!(canvas.workflow().entry.as_deref(), Some("planning"));
        let stored = canvas.workflow().nodes.iter().find(|node| node.id == "agent").unwrap();
        assert_eq!(stored.agent.as_deref(), Some("acme.review/agent"));
        assert_eq!(stored.rest.get("position"), Some(&json!({ "x": 15.0, "y": 25.0 })));
        let parsed: ProjectWorkflow = parse(&serde_json::to_value(canvas.workflow()).unwrap()).unwrap();
        assert_eq!(parsed.nodes.len(), canvas.workflow().nodes.len());
    }

    #[test]
    fn a_move_keeps_unknown_fields_and_a_connection_records_its_trigger() {
        let mut workflow = default_project_workflow().clone();
        workflow.rest.insert("origin".into(), json!("community"));
        workflow.nodes[0].rest.insert("note".into(), json!("keep"));
        let mut canvas = WorkflowCanvas::showing(workflow, offers());
        assert!(canvas.move_node("design", 8., 9.));
        assert_eq!(canvas.connect("planning", "agent"), Err(EditError::MissingNode));
        let effect = canvas.connect("design", "engineering");
        assert_eq!(effect, Err(EditError::DuplicateLink));
        assert_eq!(canvas.connect("planning", "planning"), Err(EditError::SelfLink));
        let review = canvas.catalog().into_iter().find(|entry| entry.id == "acme.review/agent").unwrap();
        canvas.apply_menu("add", (1., 2.), Some(&review));
        canvas.connect("planning", "agent").unwrap();
        let link = canvas.workflow().links.iter().find(|link| link.to == "agent").unwrap();
        assert_eq!(link.trigger.as_deref(), Some("ticket.ready"));
        assert_eq!(canvas.workflow().rest.get("origin").and_then(|value| value.as_str()), Some("community"));
        let planning = canvas.workflow().nodes.iter().find(|node| node.id == "planning").unwrap();
        assert_eq!(planning.rest.get("note"), Some(&json!("keep")));
        let design = canvas.workflow().nodes.iter().find(|node| node.id == "design").unwrap();
        assert_eq!(design.rest.get("position"), Some(&json!({ "x": 8.0, "y": 9.0 })));
    }
}
