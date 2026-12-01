//! The workflow canvas over a project's stored workflow.
//!
//! A project that has not saved a workflow is drawn as the default document,
//! and edits save that document. The entry point and the Project Lead are the
//! same node. Card positions are an extra `position` field on each node.
//! Add node lists the built-in containers plus `kind: "node"` contributions
//! from installed plugins. Each add, move, connection, delete or setting is
//! one change to the document.
//!
//! A link carries one action (its `trigger`) that the target accepts, and may
//! carry a response the target sends back (`response`), drawn as a return
//! line beside it. A workflow saved before responses, with a separate link
//! back, is shown folded into that response, which routes the same way.
//!
//! Every node can report back to the Project Lead, however far down a chain
//! it sits (Planning → Discovery → Engineering → Review). A node's report is
//! the response on the lead's link to it when there is one, and otherwise a
//! link from the node to the lead, drawn as a return line. Deleting the
//! lead's line to a node keeps the response as that node's report.

use crate::layout::{InstalledPlugin, LayoutView, KIND_NODE};
use crate::projects::workflow::{
    default_project_workflow, ProjectWorkflow, ProjectWorkflowSource, ProjectWorkflowView,
};
use crate::viewport::Rect;
use autopilot_contracts::project_workflow::{ProjectWorkflowLink, ProjectWorkflowNode, ProjectWorkflowNodeHarness, PROJECT_WORKFLOW_MAX_LINKS, PROJECT_WORKFLOW_MAX_NODES};
pub use autopilot_contracts::workflow_events::{NodeChoice, NodeOption, NodeOptionKind};
use autopilot_contracts::workflow_events::{builtin_node_containers, is_workflow_event, link_trigger, node_option_value, node_options};
use serde_json::{json, Map, Value};

/// The view id of the editor in a project's toggle.
pub const VIEW_ID: &str = "workflow";
pub const PLUGIN_ID: &str = "autopilot.workflow";
pub const CONTRIBUTION: &str = "autopilot.workflow/view";
pub const TITLE: &str = "Workflow";

pub const NODE_W: f64 = 196.;
pub const NODE_H: f64 = 76.;
pub const PORT_REACH: f64 = 14.;
/// How far a line may be from the pointer and still be the one under it.
pub const EDGE_REACH: f64 = 7.;
/// The distance between a line and the response line beside it.
pub const RESPONSE_GAP: f64 = 14.;
/// How far a line's label sits from the line.
const LABEL_OFFSET: f64 = 12.;
/// How far a line runs straight out of a port before it bends.
const CURVE_REACH: f64 = 60.;
/// How many straight pieces a line's curve is drawn and hit-tested with.
const CURVE_STEPS: usize = 32;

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

/// One link as drawn: its action and, when set, the response coming back.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasEdge {
    /// The link's index in the document.
    pub link: usize,
    pub from: String,
    pub to: String,
    pub action: Option<String>,
    pub response: Option<String>,
    /// The target accepts the action (or its container is not known).
    pub accepted: bool,
    /// The source accepts the response (or its container is not known).
    pub response_accepted: bool,
    /// A line into the Project Lead: a report coming back, drawn as a return line.
    pub report: bool,
}

/// The two lines one link can draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgePart {
    Action,
    Response,
}

/// One line in canvas coordinates, from where the event leaves to where it
/// arrives, as the points of a curve.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgePath {
    pub link: usize,
    pub part: EdgePart,
    pub points: Vec<(f64, f64)>,
    pub label: Option<String>,
    /// Where the label's centre sits, beside the line.
    pub label_at: (f64, f64),
    pub accepted: bool,
    /// The line carries something back: a response, or a report into the Project Lead.
    pub returning: bool,
}

impl EdgePath {
    pub fn start(&self) -> (f64, f64) {
        self.points[0]
    }

    pub fn end(&self) -> (f64, f64) {
        self.points[self.points.len() - 1]
    }

    /// How far `point` is from the nearest part of the line.
    pub fn distance(&self, point: (f64, f64)) -> f64 {
        self.points.windows(2).map(|pair| segment_distance(point, pair[0], pair[1])).fold(f64::INFINITY, f64::min)
    }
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
    pub view: Option<String>,
    pub capability: String,
    pub emits: Vec<String>,
    /// The actions it accepts as input.
    pub subscribes: Vec<String>,
    pub options: Vec<NodeOption>,
    /// It runs agent turns on a harness chosen per node (`node.harness`).
    pub harness_choice: bool,
}

impl ContainerOffer {
    /// A trigger: it accepts nothing and sends what happened outside the
    /// graph into it, such as Main branch CI.
    pub fn is_trigger(&self) -> bool {
        self.subscribes.is_empty() && !self.emits.is_empty()
    }

    /// The line under its title: what a trigger sends, else its capability.
    pub fn subtitle(&self) -> String {
        if self.is_trigger() {
            format!("sends {}", self.emits.join(", "))
        } else {
            self.capability.clone()
        }
    }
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
            view: container.view.clone(),
            capability: container.capability.clone(),
            emits: container.emits.clone(),
            subscribes: container.subscribes.clone(),
            options: container.options.clone(),
            harness_choice: container.harness_choice,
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
                view: contribution.view.clone(),
                id,
                plugin: plugin.manifest.id.clone(),
                title: contribution.title.clone(),
                capability: capability.to_owned(),
                emits: contribution.emits.iter().filter(|event| is_workflow_event(event)).cloned().collect(),
                subscribes: contribution.subscribes.iter().filter(|event| is_workflow_event(event)).cloned().collect(),
                options: node_options(&contribution.options),
                harness_choice: contribution.harness_choice,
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

/// What a right-click landed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuTarget {
    Canvas,
    Node(String),
    Edge(usize, EdgePart),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Add,
    Layout,
    Edit,
    Delete,
    Duplicate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuEntry {
    pub action: MenuAction,
    pub label: String,
    pub enabled: bool,
}

impl MenuEntry {
    fn on(action: MenuAction, label: &str) -> Self {
        Self { action, label: label.to_owned(), enabled: true }
    }

    fn off(action: MenuAction, label: String) -> Self {
        Self { action, label, enabled: false }
    }

    fn later(action: MenuAction, name: &str) -> Self {
        Self::off(action, format!("{name} — {NOT_YET_IMPLEMENTED}"))
    }
}

/// What the selection is. The inspector shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    Node(String),
    Edge(usize, EdgePart),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    NodeLimit,
    LinkLimit,
    SelfLink,
    DuplicateLink,
    MissingNode,
    MissingLink,
    UnknownNode,
    NoTrigger,
    LeadLocked,
    /// The target accepts none of the actions the source sends.
    NothingAccepted { from: String, to: String, accepts: Vec<String> },
    /// The target does not accept this action.
    NotAccepted { event: String, node: String, accepts: Vec<String> },
    UnknownOption,
    BadValue,
    /// The node's container does not run agent turns on a chosen harness.
    NoHarnessChoice,
}

impl EditError {
    pub fn message(&self) -> String {
        match self {
            Self::NodeLimit => "This workflow already has as many nodes as it can hold.".into(),
            Self::LinkLimit => "This workflow already has as many links as it can hold.".into(),
            Self::SelfLink => "A node connects to itself only to loop back an action it both sends and accepts.".into(),
            Self::DuplicateLink => "Those nodes are already connected.".into(),
            Self::MissingNode => "That node is no longer on the canvas.".into(),
            Self::MissingLink => "That line is no longer on the canvas.".into(),
            Self::UnknownNode => "That node is not one this project's plugins provide.".into(),
            Self::NoTrigger => "The node you are connecting from does not send any action.".into(),
            Self::LeadLocked => LEAD_LOCKED.into(),
            Self::NoHarnessChoice => "This node does not run on a harness chosen here.".into(),
            Self::NothingAccepted { from, to, accepts } => {
                format!("{to} accepts none of the actions {from} sends. {}", accepts_sentence(to, accepts))
            }
            Self::NotAccepted { event, node, accepts } => format!("{node} does not accept {event}. {}", accepts_sentence(node, accepts)),
            Self::UnknownOption => "That node has no such option.".into(),
            Self::BadValue => "That value is not one this option allows.".into(),
        }
    }
}

const LEAD_LOCKED: &str = "The Project Lead is where this project's work starts, so it cannot be removed.";

fn accepts_sentence(node: &str, accepts: &[String]) -> String {
    if accepts.is_empty() {
        format!("{node} accepts no actions as input.")
    } else {
        format!("It accepts {}.", accepts.join(", "))
    }
}

/// One action a line can carry, and whether the receiving node accepts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionChoice {
    pub event: String,
    pub accepted: bool,
}

/// What the inspector shows for a node.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeDetails {
    pub id: String,
    pub title: String,
    pub container: Option<String>,
    pub lead: bool,
    pub accepts: Vec<String>,
    pub sends: Vec<String>,
    /// Each option the container declares with the node's value.
    pub options: Vec<(NodeOption, Value)>,
    /// The Project Lead's title. None on the lead itself.
    pub reports_to: Option<String>,
    /// What this node reports to the Project Lead, if anything.
    pub report: Option<String>,
    /// What it could report, each marked with whether the lead accepts it.
    pub reports: Vec<ActionChoice>,
    /// Its container runs agent turns on a harness chosen here.
    pub harness_choice: bool,
    /// The harness chosen for it; `None` runs on the project default.
    pub harness: Option<ProjectWorkflowNodeHarness>,
}

/// What the inspector shows for a line.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkDetails {
    pub link: usize,
    pub from: String,
    pub to: String,
    pub action: Option<String>,
    pub response: Option<String>,
    pub actions: Vec<ActionChoice>,
    pub responses: Vec<ActionChoice>,
    /// The line runs into the Project Lead: it is the source's report.
    pub report: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Canvas,
    Node(usize),
    OutPort(usize),
    Edge(usize, EdgePart),
}

/// The project's workflow as the canvas edits it. One edit changes the document once.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowCanvas {
    workflow: ProjectWorkflow,
    offers: Vec<ContainerOffer>,
    nodes: Vec<CanvasNode>,
    edges: Vec<CanvasEdge>,
    selection: Option<Selection>,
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
        fold_return_links(&mut workflow);
        clear_screenless_views(&mut workflow, &offers);
        let mut canvas = Self { workflow, offers, nodes: Vec::new(), edges: Vec::new(), selection: None };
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

    /// Containers Add node can place, triggers first. Given a node a line
    /// was dragged from, only those that accept one of its actions.
    pub fn catalog(&self, from: Option<&str>) -> Vec<AddableNode> {
        let sends = from.and_then(|from| self.offer_for(from)).map(|offer| offer.emits.clone());
        let mut listed: Vec<AddableNode> = self
            .offers
            .iter()
            .filter(|offer| sends.as_ref().is_none_or(|sends| sends.iter().any(|event| offer.subscribes.contains(event))))
            .map(|offer| AddableNode {
                id: offer.id.clone(),
                title: offer.title.clone(),
                subtitle: offer.subtitle(),
                role: if offer.is_trigger() { NodeRole::Trigger } else { NodeRole::Step },
            })
            .collect();
        listed.sort_by_key(|node| node.role != NodeRole::Trigger);
        listed
    }

    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    /// The selected node's id.
    pub fn selected(&self) -> Option<&str> {
        match &self.selection {
            Some(Selection::Node(id)) => Some(id),
            _ => None,
        }
    }

    pub fn select(&mut self, selection: Option<Selection>) {
        self.selection = selection.filter(|selection| match selection {
            Selection::Node(id) => self.workflow.nodes.iter().any(|node| &node.id == id),
            Selection::Edge(link, part) => self.edges.iter().any(|edge| edge.link == *link && (*part == EdgePart::Action || edge.response.is_some())),
        });
    }

    pub fn select_node(&mut self, id: Option<String>) {
        self.select(id.map(Selection::Node));
    }

    pub fn set_offers(&mut self, offers: Vec<ContainerOffer>) {
        self.offers = offers;
        clear_screenless_views(&mut self.workflow, &self.offers);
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
        if self.nodes.iter().any(|node| node.role == NodeRole::Trigger) || self.edges.iter().any(|edge| edge.action.is_some()) {
            return None;
        }
        let top = self.nodes.iter().map(|node| node.y).reduce(f64::min).unwrap_or(0.);
        Some((COLUMN_TRIGGER, top))
    }

    /// Every line to draw. An action always leaves the source's output port
    /// and enters the target's input port, wherever the cards sit. A link
    /// with a response also draws the response running back beside it.
    pub fn edge_paths(&self) -> Vec<EdgePath> {
        let mut paths = Vec::new();
        for edge in &self.edges {
            let (Some(from), Some(to)) = (self.node(&edge.from), self.node(&edge.to)) else {
                continue;
            };
            let curve = port_curve_with_normals(out_port(from), in_port(to));
            let middle = curve.len() / 2;
            let beside = |index: usize, by: f64| {
                let ((x, y), (nx, ny)) = curve[index];
                (x + nx * by, y + ny * by)
            };
            paths.push(EdgePath {
                link: edge.link,
                part: EdgePart::Action,
                points: curve.iter().map(|(point, _)| *point).collect(),
                label: edge.action.clone(),
                label_at: beside(middle, -LABEL_OFFSET),
                accepted: edge.accepted,
                returning: edge.report,
            });
            if let Some(response) = &edge.response {
                paths.push(EdgePath {
                    link: edge.link,
                    part: EdgePart::Response,
                    points: (0..curve.len()).rev().map(|index| beside(index, RESPONSE_GAP)).collect(),
                    label: Some(response.clone()),
                    label_at: beside(middle, RESPONSE_GAP + LABEL_OFFSET),
                    accepted: edge.response_accepted,
                    returning: true,
                });
            }
        }
        paths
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
        let nearest = self
            .edge_paths()
            .into_iter()
            .map(|path| (path.distance((x, y)), path))
            .filter(|(distance, _)| *distance <= EDGE_REACH)
            .min_by(|left, right| left.0.total_cmp(&right.0));
        if let Some((_, path)) = nearest {
            return Hit::Edge(path.link, path.part);
        }
        Hit::Canvas
    }

    pub fn id_at(&self, hit: Hit) -> Option<&str> {
        let index = match hit {
            Hit::Node(index) | Hit::OutPort(index) => index,
            Hit::Canvas | Hit::Edge(..) => return None,
        };
        self.nodes.get(index).map(|node| node.id.as_str())
    }

    /// What a right-click on `hit` targets, which the menu then lists entries for.
    pub fn target_at(&self, hit: Hit) -> MenuTarget {
        match hit {
            Hit::Edge(link, part) => MenuTarget::Edge(link, part),
            _ => self.id_at(hit).map(|id| MenuTarget::Node(id.to_owned())).unwrap_or(MenuTarget::Canvas),
        }
    }

    /// The right-click menu for one target.
    pub fn menu(&self, target: &MenuTarget) -> Vec<MenuEntry> {
        match target {
            MenuTarget::Canvas => vec![MenuEntry::on(MenuAction::Add, "Add node"), MenuEntry::later(MenuAction::Layout, "Auto-layout")],
            MenuTarget::Node(id) => {
                let lead = self.workflow.nodes.iter().any(|node| &node.id == id && node.lead);
                let options = self.offer_for(id).is_some_and(|offer| !offer.options.is_empty());
                vec![
                    MenuEntry::on(MenuAction::Edit, if options { "Configure node" } else { "Show details" }),
                    if lead {
                        MenuEntry::off(MenuAction::Delete, "Delete — the Project Lead stays".into())
                    } else {
                        MenuEntry::on(MenuAction::Delete, "Delete node")
                    },
                    MenuEntry::later(MenuAction::Duplicate, "Duplicate"),
                ]
            }
            MenuTarget::Edge(link, EdgePart::Action) if self.edges.get(*link).is_some_and(|edge| edge.report) => {
                vec![MenuEntry::on(MenuAction::Edit, "Edit report"), MenuEntry::on(MenuAction::Delete, "Delete report")]
            }
            MenuTarget::Edge(_, EdgePart::Action) => {
                vec![MenuEntry::on(MenuAction::Edit, "Edit action"), MenuEntry::on(MenuAction::Delete, "Delete line")]
            }
            MenuTarget::Edge(_, EdgePart::Response) => {
                vec![MenuEntry::on(MenuAction::Edit, "Edit response"), MenuEntry::on(MenuAction::Delete, "Delete response")]
            }
        }
    }

    /// Delete what the menu targets. A node takes its lines with it; the
    /// response line clears only the response. The lead's line to a node
    /// that answers it becomes that node's report, so the node keeps its
    /// route back to the lead when the line is replaced by a longer chain.
    pub fn delete(&mut self, target: &MenuTarget) -> Result<(), EditError> {
        match target {
            MenuTarget::Canvas => return Ok(()),
            MenuTarget::Node(id) => {
                let node = self.workflow.nodes.iter().find(|node| &node.id == id).ok_or(EditError::MissingNode)?;
                if node.lead {
                    return Err(EditError::LeadLocked);
                }
                self.workflow.nodes.retain(|node| &node.id != id);
                self.workflow.links.retain(|link| &link.from != id && &link.to != id);
            }
            MenuTarget::Edge(link, EdgePart::Action) => {
                let stored = self.workflow.links.get(*link).ok_or(EditError::MissingLink)?;
                let lead = self.lead_id();
                let keep = match (&stored.response, lead) {
                    (Some(response), Some(lead)) if stored.from == lead => {
                        let node = stored.to.clone();
                        let reported = self.workflow.links.iter().any(|link| link.from == node && link.to == lead);
                        (!reported).then(|| report_link(&node, &lead, response))
                    }
                    _ => None,
                };
                match keep {
                    Some(report) => self.workflow.links[*link] = report,
                    None => {
                        self.workflow.links.remove(*link);
                    }
                }
            }
            MenuTarget::Edge(link, EdgePart::Response) => {
                self.workflow.links.get_mut(*link).ok_or(EditError::MissingLink)?.response = None;
            }
        }
        self.selection = None;
        self.rebuild();
        Ok(())
    }

    /// Delete the selection, as the Delete key does.
    pub fn delete_selection(&mut self) -> Result<bool, EditError> {
        let target = match self.selection.clone() {
            Some(Selection::Node(id)) => MenuTarget::Node(id),
            Some(Selection::Edge(link, part)) => MenuTarget::Edge(link, part),
            None => return Ok(false),
        };
        self.delete(&target).map(|_| true)
    }

    pub fn move_node(&mut self, id: &str, x: f64, y: f64) -> bool {
        let Some(node) = self.workflow.nodes.iter_mut().find(|node| node.id == id) else {
            return false;
        };
        node.rest.insert(POSITION.to_owned(), json!({ "x": x, "y": y }));
        self.rebuild();
        true
    }

    /// Whether a line from `node` dropped back on it makes a loop: it sends
    /// something it accepts. Anywhere else a drop on itself is no edit.
    pub fn can_loop(&self, node: &str) -> bool {
        self.choices(node, node).iter().any(|choice| choice.accepted)
    }

    /// Link two nodes with the first action the source sends that the target
    /// accepts, and the first response the target sends that the source accepts.
    /// A node links to itself only to loop back something it both sends and
    /// accepts (Engineering's `ci.failed`); a loop carries no response.
    pub fn connect(&mut self, from: &str, to: &str) -> Result<(), EditError> {
        let looped = from == to;
        if looped && !self.can_loop(from) {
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
        let choices = self.choices(from, to);
        if choices.is_empty() {
            return Err(EditError::NoTrigger);
        }
        let trigger = choices.iter().find(|choice| choice.accepted).map(|choice| choice.event.clone()).ok_or_else(|| {
            EditError::NothingAccepted { from: self.title(from), to: self.title(to), accepts: self.accepts(to) }
        })?;
        let answered_already = |event: &str| {
            self.workflow.links.iter().any(|link| {
                (link.from == to && link.to == from && link_trigger(link.trigger.as_deref(), link.label.as_deref()).as_deref() == Some(event))
                    || (link.from == from && link.to == to && link.response.as_deref() == Some(event))
            })
        };
        // A line into the lead is a report. The lead's actions leave along its
        // own lines, so one coming back here could skip the chain in between.
        let into_lead = self.lead_id().as_deref() == Some(to);
        let response = self
            .offer_for(from)
            .zip(self.offer_for(to))
            .filter(|_| !into_lead && !looped)
            .and_then(|(source, target)| target.emits.iter().find(|event| source.subscribes.contains(event) && !answered_already(event)).cloned());
        self.workflow.links.push(ProjectWorkflowLink {
            from: from.to_owned(),
            to: to.to_owned(),
            label: None,
            trigger: Some(trigger),
            response,
            rest: Map::new(),
        });
        self.rebuild();
        Ok(())
    }

    /// Place a container at `at`. Given the node a line was dragged from, the
    /// new node is connected to it, or nothing changes.
    pub fn add_node(&mut self, offer_id: &str, at: (f64, f64), from: Option<&str>) -> Result<String, EditError> {
        let before = self.workflow.clone();
        let id = self.add(offer_id, at.0, at.1)?;
        if let Some(from) = from {
            if let Err(error) = self.connect(from, &id) {
                self.workflow = before;
                self.rebuild();
                return Err(error);
            }
        }
        self.selection = Some(Selection::Node(id.clone()));
        Ok(id)
    }

    /// Change the action a line carries. The target must accept it.
    pub fn set_action(&mut self, link: usize, event: &str) -> Result<(), EditError> {
        let (from, to) = self.ends(link)?;
        let choice = self.choices(&from, &to).into_iter().find(|choice| choice.event == event);
        if !choice.as_ref().is_some_and(|choice| choice.accepted) {
            return Err(EditError::NotAccepted { event: event.to_owned(), node: self.title(&to), accepts: self.accepts(&to) });
        }
        let stored = &mut self.workflow.links[link];
        stored.trigger = Some(event.to_owned());
        stored.label = None;
        if stored.response.as_deref() == Some(event) {
            stored.response = None;
        }
        self.rebuild();
        Ok(())
    }

    /// Set or clear the response a line's target sends back. The source must accept it.
    pub fn set_response(&mut self, link: usize, event: Option<&str>) -> Result<(), EditError> {
        let (from, to) = self.ends(link)?;
        if let Some(event) = event {
            let choice = self.choices(&to, &from).into_iter().find(|choice| choice.event == event);
            if !choice.as_ref().is_some_and(|choice| choice.accepted) {
                return Err(EditError::NotAccepted { event: event.to_owned(), node: self.title(&from), accepts: self.accepts(&from) });
            }
        }
        self.workflow.links[link].response = event.map(str::to_owned);
        self.rebuild();
        Ok(())
    }

    /// What `node_id` reports to the Project Lead: its link to the lead, or
    /// the response on the lead's link to it.
    pub fn report(&self, node_id: &str) -> Option<String> {
        let lead = self.lead_id()?;
        if node_id == lead {
            return None;
        }
        let links = &self.workflow.links;
        links
            .iter()
            .find(|link| link.from == node_id && link.to == lead)
            .and_then(|link| link_trigger(link.trigger.as_deref(), link.label.as_deref()))
            .or_else(|| links.iter().find(|link| link.from == lead && link.to == node_id).and_then(|link| link.response.clone()))
    }

    /// Set or clear what `node_id` reports to the Project Lead. The lead must
    /// accept it. It rides on the lead's link to the node as the response when
    /// that link exists, and is a link to the lead otherwise.
    pub fn set_report(&mut self, node_id: &str, event: Option<&str>) -> Result<(), EditError> {
        let lead = self.lead_id().ok_or(EditError::MissingNode)?;
        if node_id == lead {
            return Err(EditError::SelfLink);
        }
        if self.workflow.nodes.iter().all(|node| node.id != node_id) {
            return Err(EditError::MissingNode);
        }
        if let Some(event) = event {
            if !self.choices(node_id, &lead).iter().any(|choice| choice.event == event && choice.accepted) {
                return Err(EditError::NotAccepted { event: event.to_owned(), node: self.title(&lead), accepts: self.accepts(&lead) });
            }
        }
        let links = &mut self.workflow.links;
        let back = links.iter().position(|link| link.from == node_id && link.to == lead);
        let out = links.iter().position(|link| link.from == lead && link.to == node_id);
        match (event, back, out) {
            (Some(event), Some(back), _) => {
                links[back].trigger = Some(event.to_owned());
                links[back].label = None;
                if let Some(out) = out {
                    links[out].response = None;
                }
            }
            (Some(event), None, Some(out)) => links[out].response = Some(event.to_owned()),
            (Some(event), None, None) => {
                if links.len() >= PROJECT_WORKFLOW_MAX_LINKS {
                    return Err(EditError::LinkLimit);
                }
                links.push(report_link(node_id, &lead, event));
            }
            (None, _, out) => {
                if let Some(out) = out {
                    links[out].response = None;
                }
                links.retain(|link| !(link.from == node_id && link.to == lead));
            }
        }
        self.rebuild();
        Ok(())
    }

    /// Store an option's value on a node. The value must be one the option allows.
    pub fn set_option(&mut self, node_id: &str, option_id: &str, value: Value) -> Result<(), EditError> {
        let option = self
            .offer_for(node_id)
            .and_then(|offer| offer.options.iter().find(|option| option.id == option_id))
            .cloned()
            .ok_or(EditError::UnknownOption)?;
        if node_option_value(&option, Some(&value)) != value {
            return Err(EditError::BadValue);
        }
        let node = self.workflow.nodes.iter_mut().find(|node| node.id == node_id).ok_or(EditError::MissingNode)?;
        node.config.get_or_insert_with(Default::default).insert(option_id.to_owned(), value);
        self.rebuild();
        Ok(())
    }

    /// Choose the harness a plugin step runs on; `None` returns it to the project default.
    pub fn set_harness(&mut self, node_id: &str, harness: Option<ProjectWorkflowNodeHarness>) -> Result<(), EditError> {
        if !self.offer_for(node_id).is_some_and(|offer| offer.harness_choice) {
            return Err(EditError::NoHarnessChoice);
        }
        let node = self.workflow.nodes.iter_mut().find(|node| node.id == node_id).ok_or(EditError::MissingNode)?;
        node.harness = harness;
        self.rebuild();
        Ok(())
    }

    pub fn node_details(&self, id: &str) -> Option<NodeDetails> {
        let node = self.workflow.nodes.iter().find(|node| node.id == id)?;
        let offer = self.offer_for(id);
        let stored = node.config.as_ref();
        // A trigger only sends what happened outside the graph: it has nothing to report.
        let lead = self.lead_id().filter(|lead| lead != id && !offer.is_some_and(ContainerOffer::is_trigger));
        Some(NodeDetails {
            reports_to: lead.as_deref().map(|lead| self.title(lead)),
            report: self.report(id),
            reports: lead.map(|lead| with_current(self.choices(id, &lead), self.report(id).as_deref())).unwrap_or_default(),
            id: node.id.clone(),
            title: node.title.clone(),
            container: offer.map(|offer| offer.title.clone()),
            lead: node.lead,
            accepts: offer.map(|offer| offer.subscribes.clone()).unwrap_or_default(),
            sends: offer.map(|offer| offer.emits.clone()).unwrap_or_default(),
            harness_choice: offer.is_some_and(|offer| offer.harness_choice),
            harness: node.harness.clone(),
            options: offer
                .map(|offer| {
                    offer
                        .options
                        .iter()
                        .map(|option| (option.clone(), node_option_value(option, stored.and_then(|config| config.get(&option.id)))))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    pub fn link_details(&self, link: usize) -> Option<LinkDetails> {
        let (from, to) = self.ends(link).ok()?;
        let edge = self.edges.iter().find(|edge| edge.link == link)?;
        Some(LinkDetails {
            link,
            from: self.title(&from),
            to: self.title(&to),
            action: edge.action.clone(),
            response: edge.response.clone(),
            actions: with_current(self.choices(&from, &to), edge.action.as_deref()),
            responses: with_current(self.choices(&to, &from), edge.response.as_deref()),
            report: edge.report,
        })
    }

    fn ends(&self, link: usize) -> Result<(String, String), EditError> {
        let link = self.workflow.links.get(link).ok_or(EditError::MissingLink)?;
        Ok((link.from.clone(), link.to.clone()))
    }

    /// The actions `from` sends, each marked with whether `to` accepts it. A
    /// node whose container this build does not know accepts anything.
    fn choices(&self, from: &str, to: &str) -> Vec<ActionChoice> {
        let Some(source) = self.offer_for(from) else {
            return Vec::new();
        };
        let target = self.offer_for(to);
        source
            .emits
            .iter()
            .map(|event| ActionChoice {
                event: event.clone(),
                accepted: target.is_none_or(|target| target.subscribes.contains(event)),
            })
            .collect()
    }

    fn accepts(&self, node_id: &str) -> Vec<String> {
        self.offer_for(node_id).map(|offer| offer.subscribes.clone()).unwrap_or_default()
    }

    fn title(&self, node_id: &str) -> String {
        self.workflow.nodes.iter().find(|node| node.id == node_id).map(|node| node.title.clone()).unwrap_or_else(|| node_id.to_owned())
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
            view: offer.view.clone(),
            agent: Some(offer.id.clone()),
            order,
            lead,
            config: None,
            harness: None,
            rest,
        });
        align_lead(&mut self.workflow);
        self.rebuild();
        Ok(id)
    }

    fn lead_id(&self) -> Option<String> {
        self.workflow.lead().map(|node| node.id.clone())
    }

    fn offer_for(&self, node_id: &str) -> Option<&ContainerOffer> {
        let node = self.workflow.nodes.iter().find(|node| node.id == node_id)?;
        offer_of(&self.offers, node)
    }

    fn rebuild(&mut self) {
        let entry = self.workflow.lead().map(|node| node.id.clone());
        let incoming: Vec<String> = self.workflow.links.iter().map(|link| link.to.clone()).collect();
        let mut placed: Vec<(CanvasNode, bool)> = self
            .workflow
            .nodes
            .iter()
            .map(|node| {
                let stored = read_position(&node.rest);
                let offer = offer_of(&self.offers, node);
                let role = if entry.as_deref() == Some(node.id.as_str()) {
                    NodeRole::Entry
                } else if offer.is_some_and(ContainerOffer::is_trigger) || !incoming.iter().any(|target| target == &node.id) {
                    NodeRole::Trigger
                } else {
                    NodeRole::Step
                };
                let (x, y) = stored.unwrap_or((0., 0.));
                let subtitle = offer.map(ContainerOffer::subtitle).unwrap_or_else(|| node.plugin.clone());
                (CanvasNode { id: node.id.clone(), title: node.title.clone(), subtitle, role, x, y }, stored.is_some())
            })
            .collect();
        layout_unplaced(&mut placed);
        self.nodes = placed.into_iter().map(|(node, _)| node).collect();
        let accepts = |node_id: &str, event: Option<&str>| {
            let Some(event) = event else { return true };
            self.workflow
                .nodes
                .iter()
                .find(|node| node.id == node_id)
                .and_then(|node| offer_of(&self.offers, node))
                .is_none_or(|offer| offer.subscribes.iter().any(|accepted| accepted == event))
        };
        self.edges = self
            .workflow
            .links
            .iter()
            .enumerate()
            .map(|(index, link)| {
                let action = link_trigger(link.trigger.as_deref(), link.label.as_deref());
                CanvasEdge {
                    link: index,
                    from: link.from.clone(),
                    to: link.to.clone(),
                    accepted: accepts(&link.to, action.as_deref()),
                    response_accepted: accepts(&link.from, link.response.as_deref()),
                    report: entry.as_deref() == Some(link.to.as_str()) && link.from != link.to,
                    action,
                    response: link.response.clone(),
                }
            })
            .collect();
        let selection = self.selection.take();
        self.select(selection);
    }
}

/// The container a node opted into: its `agent`, or for a document saved
/// before that field, the container whose view it opens. A view can be
/// shared (Discovery opens Planning's view), so it never overrides an agent.
fn offer_of<'a>(offers: &'a [ContainerOffer], node: &ProjectWorkflowNode) -> Option<&'a ContainerOffer> {
    if let Some(agent) = node.agent.as_deref() {
        return offers.iter().find(|offer| offer.id == agent);
    }
    let view = node.view.as_deref()?;
    offers.iter().find(|offer| offer.view.as_deref() == Some(view) || (offer.view.is_none() && offer.id == view))
}

fn clear_screenless_views(workflow: &mut ProjectWorkflow, offers: &[ContainerOffer]) {
    for node in &mut workflow.nodes {
        if offer_of(offers, node).is_some_and(|offer| offer.view.is_none()) {
            node.view = None;
        }
    }
}

/// A line from `node` to the lead carrying `event`: the node's report.
fn report_link(node: &str, lead: &str, event: &str) -> ProjectWorkflowLink {
    ProjectWorkflowLink {
        from: node.to_owned(),
        to: lead.to_owned(),
        label: None,
        trigger: Some(event.to_owned()),
        response: None,
        rest: Map::new(),
    }
}

fn with_current(mut choices: Vec<ActionChoice>, current: Option<&str>) -> Vec<ActionChoice> {
    if let Some(current) = current {
        if !choices.iter().any(|choice| choice.event == current) {
            choices.insert(0, ActionChoice { event: current.to_owned(), accepted: false });
        }
    }
    choices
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

/// A pair of links between the same two nodes, one each way, becomes one
/// link with a response. The link leaving the lead (or else the first one)
/// stays; the other's action becomes its response. Routing is unchanged: a
/// response travels exactly as the link back did. A link back that holds
/// fields this build does not know, or a response already, is left alone.
fn fold_return_links(workflow: &mut ProjectWorkflow) {
    let lead = workflow.entry.clone();
    let mut index = 0;
    while index < workflow.links.len() {
        let partner = (index + 1..workflow.links.len()).find(|&other| {
            let (one, two) = (&workflow.links[index], &workflow.links[other]);
            one.from == two.to && one.to == two.from && one.response.is_none() && two.response.is_none()
        });
        let Some(other) = partner else {
            index += 1;
            continue;
        };
        let keep_first = lead.as_deref() != Some(workflow.links[other].from.as_str()) || lead.as_deref() == Some(workflow.links[index].from.as_str());
        let (kept, folded) = if keep_first { (index, other) } else { (other, index) };
        let back = &workflow.links[folded];
        let event = link_trigger(back.trigger.as_deref(), back.label.as_deref());
        match event {
            Some(event) if back.rest.is_empty() => {
                workflow.links[kept].response = Some(event);
                workflow.links.remove(folded);
                if folded < index {
                    index -= 1;
                }
            }
            _ => {}
        }
        index += 1;
    }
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

/// The unit vector a quarter turn clockwise from `a`→`b` (down, for a line
/// running right on screen).
fn normal(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = (dx * dx + dy * dy).sqrt();
    if length < f64::EPSILON {
        (0., 1.)
    } else {
        (-dy / length, dx / length)
    }
}

/// The curve a line takes from an output port at `start` to an input port at
/// `end`: it leaves rightwards and arrives from the left, so it stays on the
/// ports however the cards are placed. A target behind the source is reached
/// by looping out of the output, across the gap between the cards (or below
/// both when they share a row) and into the input, so the line never runs
/// through either card.
pub fn port_curve(start: (f64, f64), end: (f64, f64)) -> Vec<(f64, f64)> {
    port_curve_with_normals(start, end).into_iter().map(|(point, _)| point).collect()
}

/// Each point of [`port_curve`] with the curve's normal there: a quarter
/// turn clockwise from the way it runs, so level at both ports.
fn port_curve_with_normals(start: (f64, f64), end: (f64, f64)) -> Vec<((f64, f64), (f64, f64))> {
    let pieces = if end.0 >= start.0 {
        let reach = ((end.0 - start.0) / 2.).max(CURVE_REACH);
        vec![[start, (start.0 + reach, start.1), (end.0 - reach, end.1), end]]
    } else {
        let across = if (end.1 - start.1).abs() >= NODE_H + CURVE_REACH / 2. {
            (start.1 + end.1) / 2.
        } else {
            start.1.max(end.1) + NODE_H / 2. + CURVE_REACH
        };
        let turn = ((start.0 + end.0) / 2., across);
        vec![
            [start, (start.0 + CURVE_REACH, start.1), (start.0 + CURVE_REACH, across), turn],
            [turn, (end.0 - CURVE_REACH, across), (end.0 - CURVE_REACH, end.1), end],
        ]
    };
    let mut points = Vec::new();
    for (index, controls) in pieces.iter().enumerate() {
        let mix = |weights: [f64; 4]| {
            let x = (0..4).map(|at| weights[at] * controls[at].0).sum::<f64>();
            let y = (0..4).map(|at| weights[at] * controls[at].1).sum::<f64>();
            (x, y)
        };
        let steps = CURVE_STEPS / pieces.len();
        // A later piece starts where the one before ended.
        let first = if index == 0 { 0 } else { 1 };
        points.extend((first..=steps).map(|step| {
            let t = step as f64 / steps as f64;
            let u = 1. - t;
            let point = mix([u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t]);
            // The curve's derivative, which points the way it runs.
            let (a, b, c) = (3. * u * u, 6. * u * t, 3. * t * t);
            let along = mix([-a, a - b, b - c, c]);
            (point, normal((0., 0.), along))
        }));
    }
    points
}

fn segment_distance(point: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length < f64::EPSILON { 0. } else { (((point.0 - a.0) * dx + (point.1 - a.1) * dy) / length).clamp(0., 1.) };
    let (cx, cy) = (a.0 + t * dx, a.1 + t * dy);
    ((point.0 - cx).powi(2) + (point.1 - cy).powi(2)).sqrt()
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
            manifest: PluginManifest { id: id.to_owned(), name: id.to_owned(), contributes, ..PluginManifest::default() },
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
            options: json!([{ "id": "strict", "kind": "toggle", "title": "Strict review" }]),
            harness_choice: id == "agent",
            ..PluginContribution::default()
        }
    }

    #[test]
    fn a_plugin_step_saves_its_harness_and_a_node_without_turns_refuses_one() {
        let mut canvas = default_canvas();
        let review = canvas.add_node("acme.review/agent", (0., 0.), None).unwrap();
        let details = canvas.node_details(&review).unwrap();
        assert!(details.harness_choice);
        assert_eq!(details.harness, None, "a new step runs on the project default");

        let chosen = ProjectWorkflowNodeHarness { adapter: "claude".into(), model: Some("opus".into()), profile_id: None };
        assert!(canvas.set_harness(&review, Some(chosen.clone())).is_ok());
        assert_eq!(canvas.node_details(&review).unwrap().harness, Some(chosen));
        let saved = serde_json::to_value(canvas.workflow()).unwrap();
        let node = saved["nodes"].as_array().unwrap().iter().find(|node| node["id"] == review.as_str()).unwrap().clone();
        assert_eq!(node["harness"], json!({ "adapter": "claude", "model": "opus" }));

        assert!(canvas.set_harness(&review, None).is_ok());
        assert_eq!(canvas.node_details(&review).unwrap().harness, None);
        assert!(!canvas.node_details("design").unwrap().harness_choice);
        assert_eq!(canvas.set_harness("design", None), Err(EditError::NoHarnessChoice));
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
                    PluginContribution { id: "cards".into(), kind: "tab".into(), title: "Cards".into(), ..PluginContribution::default() },
                    node_contribution("bare", "Bare", None),
                ],
            ),
            installed("acme.off", false, vec![node_contribution("agent", "Hidden", Some("hidden"))]),
        ];
        plugins[0].manifest.requires = vec!["missing.optional".into()];
        container_offers(&plugins)
    }

    fn default_canvas() -> WorkflowCanvas {
        WorkflowCanvas::from_view(&ProjectWorkflowView { workflow: preset().clone(), source: ProjectWorkflowSource::Default }, offers())
    }

    fn link_index(canvas: &WorkflowCanvas, from: &str, to: &str) -> usize {
        canvas.workflow().links.iter().position(|link| link.from == from && link.to == to).unwrap()
    }

    fn round_trips(canvas: &WorkflowCanvas) {
        let parsed: ProjectWorkflow = parse(&serde_json::to_value(canvas.workflow()).unwrap()).unwrap();
        assert_eq!(&parsed, canvas.workflow());
    }

    #[test]
    fn an_unsaved_project_shows_the_default_with_the_lead_as_the_entry() {
        let canvas = default_canvas();
        let planning = canvas.node("planning").unwrap();
        assert_eq!(planning.role, NodeRole::Entry);
        assert_eq!(canvas.workflow().lead().map(|node| node.id.as_str()), Some("planning"));
        assert_eq!(canvas.workflow().entry.as_deref(), Some("planning"));
        assert!(canvas.edges().iter().any(|edge| edge.from == "planning" && edge.to == "engineering" && edge.action.as_deref() == Some("ticket.ready")));
        assert!(canvas.nodes().iter().any(|node| node.role == NodeRole::Step));
        assert_eq!(canvas.workflow(), preset(), "showing the default does not change it");
    }

    #[test]
    fn every_action_leaves_from_the_output_port_and_enters_the_input_port_wherever_nodes_are_dragged() {
        let mut canvas = default_canvas();
        let placements = [(900., 400.), (100., 400.), (500., 50.), (500., 800.), (330., 420.)];
        for (x, y) in placements {
            assert!(canvas.move_node("engineering", x, y));
            for path in canvas.edge_paths().into_iter().filter(|path| path.part == EdgePart::Action) {
                let link = &canvas.workflow().links[path.link];
                let (from, to) = (canvas.node(&link.from).unwrap(), canvas.node(&link.to).unwrap());
                assert_eq!(path.start(), out_port(from), "{} → {} with engineering at ({x}, {y})", link.from, link.to);
                assert_eq!(path.end(), in_port(to), "{} → {} with engineering at ({x}, {y})", link.from, link.to);
            }
        }
    }

    #[test]
    fn a_response_is_a_return_line_parallel_to_its_action() {
        let canvas = default_canvas();
        let link = link_index(&canvas, "planning", "engineering");
        let paths: Vec<_> = canvas.edge_paths().into_iter().filter(|path| path.link == link).collect();
        assert_eq!(paths.len(), 2);
        let (action, response) = (&paths[0], &paths[1]);
        assert_eq!((action.part, response.part), (EdgePart::Action, EdgePart::Response));
        assert_eq!(response.label.as_deref(), Some("work.reported"));
        assert_eq!(action.points.len(), response.points.len());
        for (index, point) in response.points.iter().rev().enumerate() {
            let on = action.points[index];
            let gap = ((point.0 - on.0).powi(2) + (point.1 - on.1).powi(2)).sqrt();
            assert!((gap - RESPONSE_GAP).abs() < 1e-6, "the response runs back beside the action");
        }
        let (planning, engineering) = (canvas.node("planning").unwrap(), canvas.node("engineering").unwrap());
        assert_eq!(response.start(), (in_port(engineering).0, in_port(engineering).1 + RESPONSE_GAP));
        assert_eq!(response.end(), (out_port(planning).0, out_port(planning).1 + RESPONSE_GAP));
        let mid = response.points[response.points.len() / 2];
        assert_eq!(canvas.hit(mid.0, mid.1), Hit::Edge(link, EdgePart::Response));
        let mid = action.points[action.points.len() / 2];
        assert_eq!(canvas.hit(mid.0, mid.1), Hit::Edge(link, EdgePart::Action));

        let stacked = link_index(&canvas, "design", "engineering");
        let path = canvas.edge_paths().into_iter().find(|path| path.link == stacked).unwrap();
        let design = canvas.node("design").unwrap();
        assert_eq!(path.start(), out_port(design), "a card above another still links from its output");
        assert_eq!(path.end(), in_port(engineering));
    }

    #[test]
    fn a_line_leaves_its_port_level_and_loops_round_to_a_target_behind_it() {
        let level = |from: (f64, f64), to: (f64, f64)| (to.0 - from.0).abs() > 4. * (to.1 - from.1).abs();
        for (start, end) in [((500., 100.), (200., 300.)), ((500., 100.), (900., 300.)), ((500., 100.), (200., 120.))] {
            let curve = port_curve(start, end);
            assert_eq!((curve[0], curve[curve.len() - 1]), (start, end));
            assert!(curve[1].0 > start.0 && level(curve[0], curve[1]), "it leaves rightwards");
            let before = curve[curve.len() - 2];
            assert!(before.0 < end.0 && level(before, end), "it arrives from the left");
        }
    }

    #[test]
    fn no_line_runs_through_the_cards_it_joins_wherever_they_are_dragged() {
        let mut canvas = default_canvas();
        let inside = |rect: Rect, (x, y): (f64, f64)| {
            x > rect.min_x + 1. && x < rect.max_x - 1. && y > rect.min_y + 1. && y < rect.max_y - 1.
        };
        for (x, y) in [(620., 236.), (900., 400.), (100., 400.), (500., -100.), (500., 800.), (330., 420.), (100., 150.)] {
            assert!(canvas.move_node("engineering", x, y));
            for path in canvas.edge_paths() {
                let link = &canvas.workflow().links[path.link];
                for id in [&link.from, &link.to] {
                    let rect = node_rect(canvas.node(id).unwrap());
                    let through = path.points.iter().find(|point| inside(rect, **point));
                    assert!(through.is_none(), "{} → {} runs through {id} at {through:?} with engineering at ({x}, {y})", link.from, link.to);
                }
            }
        }
    }

    #[test]
    fn a_workflow_saved_with_a_link_back_loads_with_it_as_the_response() {
        let mut workflow = preset().clone();
        workflow.links[0].response = None;
        workflow.links.push(ProjectWorkflowLink {
            from: "engineering".into(),
            to: "planning".into(),
            label: Some("Worker reports".into()),
            trigger: Some("work.reported".into()),
            response: None,
            rest: Map::new(),
        });
        let last = workflow.links.len() - 1;
        workflow.links.swap(0, last);
        let canvas = WorkflowCanvas::showing(workflow.clone(), offers());
        assert_eq!(canvas.workflow().links.len(), 5);
        let kept = &canvas.workflow().links[link_index(&canvas, "planning", "engineering")];
        assert_eq!(kept.response.as_deref(), Some("work.reported"));
        round_trips(&canvas);

        let mut kept_apart = workflow;
        kept_apart.links[0].rest.insert("note".into(), json!("mine"));
        let canvas = WorkflowCanvas::showing(kept_apart, offers());
        assert_eq!(canvas.workflow().links.len(), 6, "a link back with fields this build does not know stays as it is");
    }

    #[test]
    fn delete_removes_nodes_lines_and_responses_but_not_the_lead() {
        let mut canvas = default_canvas();
        let menu = canvas.menu(&MenuTarget::Node("planning".into()));
        assert!(menu.iter().any(|entry| entry.action == MenuAction::Delete && !entry.enabled));
        assert_eq!(canvas.delete(&MenuTarget::Node("planning".into())), Err(EditError::LeadLocked));
        assert!(EditError::LeadLocked.message().contains("Project Lead"));

        let link = link_index(&canvas, "planning", "engineering");
        canvas.delete(&MenuTarget::Edge(link, EdgePart::Response)).unwrap();
        assert_eq!(canvas.workflow().links[link].response, None);
        canvas.delete(&MenuTarget::Edge(link, EdgePart::Action)).unwrap();
        assert!(canvas.workflow().links.iter().all(|link| !(link.from == "planning" && link.to == "engineering")));

        canvas.select_node(Some("design".into()));
        assert_eq!(canvas.delete_selection(), Ok(true));
        assert!(canvas.node("design").is_none());
        assert!(canvas.workflow().links.iter().all(|link| link.from != "design" && link.to != "design"));
        assert_eq!(canvas.selection(), None);
        round_trips(&canvas);
    }

    #[test]
    fn the_menu_marks_placeholders_and_names_what_it_targets() {
        let canvas = default_canvas();
        let canvas_menu = canvas.menu(&MenuTarget::Canvas);
        assert!(canvas_menu.iter().any(|entry| entry.action == MenuAction::Add && entry.enabled));
        assert!(canvas_menu.iter().filter(|entry| !entry.enabled).all(|entry| entry.label.contains(NOT_YET_IMPLEMENTED)));
        let design = canvas.menu(&MenuTarget::Node("design".into()));
        assert_eq!(design[0].label, "Configure node");
        assert!(design.iter().any(|entry| entry.action == MenuAction::Delete && entry.enabled));
        let line = canvas.menu(&MenuTarget::Edge(0, EdgePart::Action));
        assert_eq!(line.iter().map(|entry| entry.label.as_str()).collect::<Vec<_>>(), ["Edit action", "Delete line"]);
    }

    /// The built-in CI plugin as the control plane lists it, from its own manifest.
    fn ci_canvas() -> WorkflowCanvas {
        let manifest: Value = serde_json::from_str(include_str!("../../../../../plugins/ci-responder/plugin.json")).unwrap();
        let ci: InstalledPlugin = serde_json::from_value(json!({ "manifest": manifest, "enabled": true, "builtin": true })).unwrap();
        let plugins = vec![installed("autopilot.planning", true, vec![]), installed("autopilot.engineering", true, vec![]), ci];
        WorkflowCanvas::showing(default_project_workflow().clone(), container_offers(&plugins))
    }

    #[test]
    fn ci_goes_through_engineering_from_a_trigger_and_a_loop() {
        let mut canvas = ci_canvas();
        let listed = canvas.catalog(None);
        assert_eq!(listed[0].title, "Main branch CI", "the trigger leads the Add node menu");
        assert_eq!(listed[0].role, NodeRole::Trigger);
        assert_eq!(listed[0].subtitle, "sends ci.status_changed");
        assert!(listed.iter().all(|node| node.title != "CI fix"), "no separate fix node: Engineering takes it");

        // A merge that breaks main: an external event into the same Engineering flow as a ticket.
        let main = canvas.add_node("autopilot.ci-responder/main", (0., 300.), None).unwrap();
        canvas.connect(&main, "engineering").unwrap();
        assert_eq!(canvas.workflow().links[link_index(&canvas, &main, "engineering")].trigger.as_deref(), Some("ci.status_changed"));
        assert_eq!(canvas.node_details(&main).unwrap().options[0].0.id, "attribution");

        // A ticket's red branch: Engineering's ci.failed, looped back to Engineering.
        canvas.connect("engineering", "engineering").unwrap();
        let looped = &canvas.workflow().links[link_index(&canvas, "engineering", "engineering")];
        assert_eq!(looped.trigger.as_deref(), Some("ci.failed"));
        assert_eq!(looped.response, None, "a loop carries no response");
        let options = canvas.node_details("engineering").unwrap().options;
        assert!(options.iter().any(|(option, value)| option.id == "ci-attempts" && value == &json!(2)));
        assert!(canvas.edge_paths().iter().any(|path| path.label.as_deref() == Some("ci.failed")), "the loop is drawn");

        // Triggers stay triggers; a loop needs something the node sends and accepts.
        assert_eq!(canvas.node(&main).unwrap().role, NodeRole::Trigger);
        assert!(matches!(canvas.connect("planning", &main), Err(EditError::NothingAccepted { .. })));
        assert!(canvas.can_loop("engineering") && !canvas.can_loop("design"));
        assert_eq!(canvas.connect("design", "design"), Err(EditError::SelfLink));
        round_trips(&canvas);
    }

    #[test]
    fn a_container_with_no_screen_is_saved_without_a_view() {
        let mut canvas = ci_canvas();
        let main = canvas.add_node("autopilot.ci-responder/main", (0., 300.), None).unwrap();
        let stored = canvas.workflow().nodes.iter().find(|node| node.id == main).unwrap();
        assert_eq!(stored.view, None);
        assert_eq!(stored.agent.as_deref(), Some("autopilot.ci-responder/main"));

        let mut canvas = WorkflowCanvas::showing(preset().clone(), chain_offers());
        let review = canvas.add_node("autopilot.review/agent", (1., 2.), None).unwrap();
        assert_eq!(canvas.workflow().nodes.iter().find(|node| node.id == review).unwrap().view, None);
        let discovery = canvas.add_node("autopilot.discovery/agent", (3., 4.), None).unwrap();
        assert_eq!(
            canvas.workflow().nodes.iter().find(|node| node.id == discovery).unwrap().view.as_deref(),
            Some("autopilot.planning/view")
        );

        let mut saved = preset().clone();
        saved.nodes.push(ProjectWorkflowNode {
            id: "review".into(),
            title: "Review".into(),
            plugin: "autopilot.review".into(),
            view: Some("autopilot.review/agent".into()),
            agent: Some("autopilot.review/agent".into()),
            order: 5,
            lead: false,
            config: None,
            harness: None,
            rest: Map::new(),
        });
        let opened = WorkflowCanvas::showing(saved, chain_offers());
        assert_eq!(opened.workflow().nodes.iter().find(|node| node.id == "review").unwrap().view, None);
        assert_eq!(
            opened.workflow().nodes.iter().find(|node| node.id == "planning").unwrap().view.as_deref(),
            Some("autopilot.planning/view")
        );
    }

    #[test]
    fn add_node_lists_installed_containers_and_places_the_choice() {
        let listed = offers();
        let titles: Vec<_> = listed.iter().map(|offer| offer.title.as_str()).collect();
        assert!(titles.contains(&"Planning"));
        assert!(titles.contains(&"Review"));
        assert!(!titles.contains(&"Cards"));
        assert!(!titles.contains(&"Bare"));
        assert!(!titles.contains(&"Hidden"));
        assert!(titles.contains(&"Canvas"), "a built-in container stays available when its plugin is not listed as off");

        let mut canvas = WorkflowCanvas::showing(default_project_workflow().clone(), listed);
        let added = canvas.add_node("acme.review/agent", (15., 25.), None).unwrap();
        assert_eq!(added, "agent");
        let node = canvas.node("agent").unwrap();
        assert_eq!((node.x, node.y), (15., 25.));
        assert_ne!(node.role, NodeRole::Entry);
        assert_eq!(canvas.workflow().nodes.iter().filter(|node| node.lead).count(), 1);
        let stored = canvas.workflow().nodes.iter().find(|node| node.id == "agent").unwrap();
        assert_eq!(stored.agent.as_deref(), Some("acme.review/agent"));
        assert_eq!(stored.rest.get("position"), Some(&json!({ "x": 15.0, "y": 25.0 })));
        assert_eq!(canvas.selected(), Some("agent"));
        round_trips(&canvas);
    }

    #[test]
    fn a_line_dropped_on_the_canvas_adds_a_node_that_accepts_it_and_connects_it() {
        let mut canvas = default_canvas();
        let offered: Vec<_> = canvas.catalog(Some("design")).into_iter().map(|entry| entry.title).collect();
        assert_eq!(offered, ["Engineering"], "only nodes that accept what Design sends");
        assert!(canvas.catalog(None).len() > offered.len());
        let id = canvas.add_node("autopilot.engineering/agent", (900., 40.), Some("design")).unwrap();
        let link = &canvas.workflow().links[link_index(&canvas, "design", &id)];
        assert_eq!(link.trigger.as_deref(), Some("design.approved"));
        let before = canvas.workflow().clone();
        assert!(matches!(canvas.add_node("autopilot.canvas/agent", (0., 0.), Some("design")), Err(EditError::NothingAccepted { .. })));
        assert_eq!(canvas.workflow(), &before, "a node that cannot be connected is not added");
    }

    #[test]
    fn an_action_is_editable_and_must_be_one_the_target_accepts() {
        let mut canvas = default_canvas();
        let link = link_index(&canvas, "planning", "engineering");
        let details = canvas.link_details(link).unwrap();
        assert_eq!(details.action.as_deref(), Some("ticket.ready"));
        let accepted: Vec<_> = details.actions.iter().filter(|choice| choice.accepted).map(|choice| choice.event.as_str()).collect();
        assert_eq!(accepted, ["ticket.ready"]);
        let refused = canvas.set_action(link, "design.requested").unwrap_err();
        assert!(refused.message().contains("Engineering does not accept design.requested"));

        let mut workflow = preset().clone();
        workflow.links.push(ProjectWorkflowLink {
            from: "engineering".into(),
            to: "agent".into(),
            label: None,
            trigger: Some("pr.opened".into()),
            response: None,
            rest: Map::new(),
        });
        workflow.nodes.push(ProjectWorkflowNode {
            id: "agent".into(),
            title: "Review".into(),
            plugin: "acme.review".into(),
            view: None,
            agent: Some("acme.review/agent".into()),
            order: 4,
            lead: false,
            config: None,
            harness: None,
            rest: Map::new(),
        });
        let mut canvas = WorkflowCanvas::showing(workflow, offers());
        let review = link_index(&canvas, "engineering", "agent");
        assert!(!canvas.edges()[review].accepted, "a stored action the target does not accept is flagged");
        let design = link_index(&canvas, "design", "engineering");
        assert!(canvas.set_action(design, "design.approved").is_ok());
        let link = link_index(&canvas, "planning", "engineering");
        canvas.set_response(link, None).unwrap();
        assert_eq!(canvas.workflow().links[link].response, None);
        canvas.set_response(link, Some("work.reported")).unwrap();
        assert!(canvas.set_response(link, Some("pr.opened")).is_err(), "Planning does not accept pr.opened");
        round_trips(&canvas);
    }

    #[test]
    fn an_approved_design_can_go_to_discovery_before_engineering() {
        let manifest: PluginManifest = serde_json::from_str(include_str!("../../../../../plugins/discovery/plugin.json")).unwrap();
        let mut plugins = vec![installed("autopilot.design", true, vec![])];
        plugins.push(InstalledPlugin { enabled: true, manifest, ..InstalledPlugin::default() });
        let mut canvas = WorkflowCanvas::from_view(&ProjectWorkflowView { workflow: preset().clone(), source: ProjectWorkflowSource::Default }, container_offers(&plugins));
        let offered: Vec<_> = canvas.catalog(Some("design")).into_iter().map(|entry| entry.title).collect();
        assert!(offered.contains(&"Discovery".to_owned()), "a line from Design offers Discovery: {offered:?}");
        let discovery = canvas.add_node("autopilot.discovery/agent", (900., 40.), Some("design")).unwrap();
        let link = link_index(&canvas, "design", &discovery);
        assert_eq!(canvas.workflow().links[link].trigger.as_deref(), Some("design.approved"));
        assert!(canvas.edges()[link].accepted);
        assert!(canvas.set_action(link, "design.approved").is_ok());
        let lead = link_index(&canvas, "planning", "engineering");
        assert!(canvas.edges()[lead].response_accepted, "Planning is still Planning although Discovery shares its view");
        round_trips(&canvas);
    }

    #[test]
    fn the_canvas_takes_design_requests_and_sends_approved_designs_on() {
        let mut canvas = default_canvas();
        let details = canvas.node_details("canvas").unwrap();
        assert!(details.accepts.contains(&"design.requested".to_owned()), "Canvas accepts {:?}", details.accepts);
        let link = link_index(&canvas, "planning", "canvas");
        assert!(canvas.set_action(link, "design.requested").is_ok());
        assert!(canvas.edges()[link].accepted);
        // The default already sends Canvas's approved designs to Engineering.
        assert_eq!(canvas.connect("canvas", "engineering"), Err(EditError::DuplicateLink));
        let out = link_index(&canvas, "canvas", "engineering");
        assert_eq!(canvas.workflow().links[out].trigger.as_deref(), Some("design.approved"));
        assert!(canvas.edges()[out].accepted);
        assert!(canvas.set_action(out, "ticket.ready").is_err(), "Canvas does not send ticket.ready");
        round_trips(&canvas);
    }

    #[test]
    fn connecting_checks_the_actions_the_target_accepts() {
        let mut canvas = default_canvas();
        assert_eq!(canvas.connect("planning", "agent"), Err(EditError::MissingNode));
        assert_eq!(canvas.connect("design", "engineering"), Err(EditError::DuplicateLink));
        assert_eq!(canvas.connect("planning", "planning"), Err(EditError::SelfLink));
        let refused = canvas.connect("engineering", "design").unwrap_err();
        assert_eq!(
            refused.message(),
            "Design accepts none of the actions Engineering sends. It accepts design.requested."
        );
        let refused = canvas.connect("canvas", "planning").unwrap_err();
        assert_eq!(refused.message(), "Planning accepts none of the actions Canvas sends. It accepts work.reported, work.state_changed.");
        let silent = canvas.add_node("autopilot.planning/breakout", (3., 4.), None).unwrap();
        assert_eq!(canvas.connect(&silent, "planning"), Err(EditError::NoTrigger));
        canvas.add_node("acme.review/agent", (1., 2.), None).unwrap();
        canvas.connect("planning", "agent").unwrap();
        let link = canvas.workflow().links.iter().find(|link| link.to == "agent").unwrap();
        assert_eq!(link.trigger.as_deref(), Some("ticket.ready"));
    }

    #[test]
    fn a_node_exposes_its_options_and_their_values_persist() {
        let mut canvas = default_canvas();
        let design = canvas.node_details("design").unwrap();
        assert_eq!(design.accepts, ["design.requested"]);
        assert_eq!(design.options.len(), 1);
        assert_eq!(design.options[0].0.id, "directions");
        assert_eq!(design.options[0].1, json!(4));
        canvas.set_option("design", "directions", json!(2)).unwrap();
        assert_eq!(canvas.set_option("design", "directions", json!(40)), Err(EditError::BadValue));
        assert_eq!(canvas.set_option("design", "colour", json!(true)), Err(EditError::UnknownOption));
        assert_eq!(canvas.node_details("design").unwrap().options[0].1, json!(2));
        let value = serde_json::to_value(canvas.workflow()).unwrap();
        let stored = value["nodes"].as_array().unwrap().iter().find(|node| node["id"] == "design").unwrap();
        assert_eq!(stored["config"], json!({ "directions": 2 }));
        round_trips(&canvas);
        let reopened = WorkflowCanvas::from_view(
            &ProjectWorkflowView { workflow: parse(&value).unwrap(), source: ProjectWorkflowSource::Saved },
            offers(),
        );
        assert_eq!(reopened.node_details("design").unwrap().options[0].1, json!(2));

        canvas.add_node("acme.review/agent", (1., 2.), None).unwrap();
        assert_eq!(canvas.node_details("agent").unwrap().options[0].0.title, "Strict review");
        canvas.set_option("agent", "strict", json!(true)).unwrap();
    }

    /// The built-in offers plus the Discovery and Review plugins as they ship.
    fn chain_offers() -> Vec<ContainerOffer> {
        let shipped = |manifest: &str| InstalledPlugin {
            enabled: true,
            manifest: serde_json::from_str(manifest).unwrap(),
            ..InstalledPlugin::default()
        };
        container_offers(&[
            shipped(include_str!("../../../../../plugins/discovery/plugin.json")),
            shipped(include_str!("../../../../../plugins/review/plugin.json")),
        ])
    }

    /// Planning → Discovery → Engineering → Review, built the way the canvas
    /// builds it: Discovery is dropped on Planning's line, wired to
    /// Engineering, and Planning's direct line to Engineering is deleted.
    /// Returns the canvas, Discovery's id and Review's id.
    fn chain() -> (WorkflowCanvas, String, String) {
        let mut canvas = WorkflowCanvas::showing(preset().clone(), chain_offers());
        let discovery = canvas.add_node("autopilot.discovery/agent", (320., 400.), Some("planning")).unwrap();
        canvas.connect(&discovery, "engineering").unwrap();
        let direct = link_index(&canvas, "planning", "engineering");
        canvas.delete(&MenuTarget::Edge(direct, EdgePart::Action)).unwrap();
        let review = canvas.add_node("autopilot.review/agent", (900., 400.), Some("engineering")).unwrap();
        (canvas, discovery, review)
    }

    fn reaches(canvas: &WorkflowCanvas, event: &str, source: &str) -> Vec<String> {
        autopilot_contracts::workflow_events::route_workflow_event(canvas.workflow(), event, Some(source))
            .into_iter()
            .map(|delivery| delivery.to_id.to_owned())
            .collect()
    }

    #[test]
    fn a_chain_keeps_a_route_back_to_the_project_lead() {
        let (mut canvas, discovery, review) = chain();
        assert_eq!(canvas.node(&review).map(|node| node.title.as_str()), Some("Review"));
        assert_eq!(canvas.node("planning").unwrap().subtitle, "planning", "Discovery opens Planning's view but Planning stays Planning");
        assert!(
            canvas.edges().iter().any(|edge| edge.from == "engineering" && edge.to == "planning" && edge.action.as_deref() == Some("work.reported")),
            "deleting Planning's line to Engineering keeps Engineering's report to Planning"
        );
        assert_eq!(reaches(&canvas, "work.reported", "engineering"), ["planning"]);

        // Dragging Review back onto Planning is a report, and adds no response
        // that would send Planning's tickets straight to Review.
        canvas.connect(&review, "planning").unwrap();
        let back = &canvas.workflow().links[link_index(&canvas, &review, "planning")];
        assert_eq!(back.trigger.as_deref(), Some("work.state_changed"));
        assert_eq!(back.response, None);
        assert_eq!(reaches(&canvas, "ticket.ready", "planning"), [discovery], "Planning's tickets still go through Discovery");
        assert!(reaches(&canvas, "work.state_changed", &review).contains(&"planning".to_owned()), "Review's outcome reaches the PM");
        round_trips(&canvas);

        // Engineering dragged back onto Planning: Planning's tickets must not
        // come back along it and skip Discovery.
        let mut canvas = WorkflowCanvas::showing(preset().clone(), chain_offers());
        let discovery = canvas.add_node("autopilot.discovery/agent", (320., 400.), Some("planning")).unwrap();
        canvas.connect(&discovery, "engineering").unwrap();
        canvas.workflow.links.retain(|link| !(link.from == "planning" && link.to == "engineering"));
        canvas.rebuild();
        canvas.connect("engineering", "planning").unwrap();
        assert_eq!(canvas.workflow().links[link_index(&canvas, "engineering", "planning")].response, None);
        assert_eq!(reaches(&canvas, "ticket.ready", "planning"), [discovery], "Planning's tickets still go through Discovery");
    }

    #[test]
    fn any_node_in_a_chain_can_be_chosen_to_report_to_the_project_lead() {
        let (mut canvas, discovery, review) = chain();
        let details = canvas.node_details(&review).unwrap();
        assert_eq!(details.reports_to.as_deref(), Some("Planning"));
        assert_eq!(details.report, None);
        let offered: Vec<_> = details.reports.iter().map(|choice| (choice.event.as_str(), choice.accepted)).collect();
        assert_eq!(offered, [("work.state_changed", true), ("ticket.ready", false)]);
        assert!(canvas.node_details("planning").unwrap().reports_to.is_none(), "the lead reports to no one");
        assert_eq!(canvas.node_details("engineering").unwrap().report.as_deref(), Some("work.reported"));

        assert!(matches!(canvas.set_report(&review, Some("ticket.ready")), Err(EditError::NotAccepted { .. })));
        assert_eq!(canvas.set_report("planning", Some("work.reported")), Err(EditError::SelfLink));
        canvas.set_report(&review, Some("work.state_changed")).unwrap();
        assert_eq!(canvas.report(&review).as_deref(), Some("work.state_changed"));
        let line = canvas.edges().iter().find(|edge| edge.from == review && edge.to == "planning").unwrap();
        assert!(line.report);
        let drawn = canvas.edge_paths().into_iter().find(|path| path.link == line.link).unwrap();
        assert!(drawn.returning, "a report is drawn as a line coming back");
        assert_eq!(canvas.menu(&MenuTarget::Edge(line.link, EdgePart::Action))[0].label, "Edit report");
        assert!(canvas.link_details(line.link).unwrap().report);
        assert!(reaches(&canvas, "work.state_changed", &review).contains(&"planning".to_owned()));

        // Discovery hangs off the lead's own line, so its report is that line's response.
        canvas.set_report(&discovery, Some("work.state_changed")).unwrap();
        let out = &canvas.workflow().links[link_index(&canvas, "planning", &discovery)];
        assert_eq!(out.response.as_deref(), Some("work.state_changed"));
        assert!(canvas.workflow().links.iter().all(|link| !(link.from == discovery && link.to == "planning")));
        canvas.set_report(&discovery, None).unwrap();
        assert_eq!(canvas.workflow().links[link_index(&canvas, "planning", &discovery)].response, None);

        canvas.set_report(&review, None).unwrap();
        assert_eq!(canvas.report(&review), None);
        assert!(canvas.workflow().links.iter().all(|link| !(link.from == review && link.to == "planning")));
        round_trips(&canvas);

        // A saved report survives a reload, and a report beside the lead's line folds into its response.
        canvas.set_report(&review, Some("work.state_changed")).unwrap();
        let reopened = WorkflowCanvas::showing(canvas.workflow().clone(), chain_offers());
        assert_eq!(reopened.report(&review).as_deref(), Some("work.state_changed"));
        assert_eq!(reopened.report("engineering").as_deref(), Some("work.reported"));
    }

    #[test]
    fn a_move_keeps_unknown_fields() {
        let mut workflow = default_project_workflow().clone();
        workflow.rest.insert("origin".into(), json!("community"));
        workflow.nodes[0].rest.insert("note".into(), json!("keep"));
        let mut canvas = WorkflowCanvas::showing(workflow, offers());
        assert!(canvas.move_node("design", 8., 9.));
        assert_eq!(canvas.workflow().rest.get("origin").and_then(|value| value.as_str()), Some("community"));
        let planning = canvas.workflow().nodes.iter().find(|node| node.id == "planning").unwrap();
        assert_eq!(planning.rest.get("note"), Some(&json!("keep")));
        let design = canvas.workflow().nodes.iter().find(|node| node.id == "design").unwrap();
        assert_eq!(design.rest.get("position"), Some(&json!({ "x": 8.0, "y": 9.0 })));
    }
}
