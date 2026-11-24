//! The workflow canvas, independent of the stored workflow.
//!
//! The foundation that makes nodes plugin-contributed agents, and makes
//! links, triggers and the entry executable, is still landing. This module
//! is the drawing and the edits: a snapshot of cards and edges, the
//! right-click menu, and an Add node list that comes from a [`CanvasSource`].
//! The only source today is [`StubCanvas`]. It does not read or write
//! `ProjectWorkflow`, and it does not decide which plugins exist.
//!
//! Pan and zoom are [`crate::viewport::Viewport`], the same camera the other
//! canvases use. This module does not own a second one.

use crate::viewport::Rect;

/// Card size in world points. Hit testing and the canvas share it.
pub const NODE_W: f64 = 196.;
pub const NODE_H: f64 = 76.;
/// How far from an output port still counts as grabbing it.
pub const PORT_REACH: f64 = 14.;

const COLUMN_TRIGGER: f64 = 36.;

/// Shown on every placeholder row of the context menu.
pub const NOT_YET_IMPLEMENTED: &str = "Not yet implemented";

/// What a card is on the canvas. The real workflow decides which of these a
/// node is; the canvas only draws the value it was given.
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

/// One card.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasNode {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub role: NodeRole,
    pub x: f64,
    pub y: f64,
}

/// One edge.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasEdge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
}

/// The graph a canvas draws. Positions live here, on the drawing, until a
/// real workflow source takes ownership of them.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasSnapshot {
    pub nodes: Vec<CanvasNode>,
    pub edges: Vec<CanvasEdge>,
}

/// A node the Add node menu can place. The list comes from the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddableNode {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub role: NodeRole,
}

impl AddableNode {
    pub fn menu_label(&self) -> String {
        match self.role {
            NodeRole::Trigger => format!("{} (trigger)", self.title),
            NodeRole::Entry | NodeRole::Step => self.title.clone(),
        }
    }
}

/// Where the canvas reads and writes its graph. The workflow model will
/// implement this. [`StubCanvas`] is the stand-in until then.
pub trait CanvasSource {
    fn load(&self) -> CanvasSnapshot;
    fn addable_nodes(&self) -> Vec<AddableNode>;
    fn commit(&mut self, snapshot: &CanvasSnapshot);
}

/// A fixed graph and catalog, so the canvas and its tests run before the
/// workflow model is connected. `commit` replaces what `load` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct StubCanvas {
    snapshot: CanvasSnapshot,
    catalog: Vec<AddableNode>,
    commits: usize,
}

impl StubCanvas {
    /// A small drawing: a trigger, the entry, one step, and the edges between
    /// them. The catalog is three placeholder nodes, not the installed plugins.
    pub fn demo() -> Self {
        Self {
            snapshot: CanvasSnapshot {
                nodes: vec![
                    card("start", "Manual start", "Stub trigger", NodeRole::Trigger, 36., 112.),
                    card("entry", "Entry", "Stub entry", NodeRole::Entry, 320., 112.),
                    card("step", "First step", "Stub node", NodeRole::Step, 620., 112.),
                ],
                edges: vec![
                    CanvasEdge { from: "start".into(), to: "entry".into(), label: Some("Starts".into()) },
                    CanvasEdge { from: "entry".into(), to: "step".into(), label: Some("Hands off".into()) },
                ],
            },
            catalog: vec![
                addable("manual", "Manual start", "Stub", NodeRole::Trigger),
                addable("review", "Review", "Stub", NodeRole::Step),
                addable("ci", "CI responder", "Stub", NodeRole::Step),
            ],
            commits: 0,
        }
    }

    pub fn with(snapshot: CanvasSnapshot, catalog: Vec<AddableNode>) -> Self {
        Self { snapshot, catalog, commits: 0 }
    }

    pub fn commits(&self) -> usize {
        self.commits
    }
}

impl CanvasSource for StubCanvas {
    fn load(&self) -> CanvasSnapshot {
        self.snapshot.clone()
    }

    fn addable_nodes(&self) -> Vec<AddableNode> {
        self.catalog.clone()
    }

    fn commit(&mut self, snapshot: &CanvasSnapshot) {
        self.snapshot = snapshot.clone();
        self.commits += 1;
    }
}

/// The canvas's own edit state: the snapshot, the catalog it may add from,
/// and the selection.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasSession {
    nodes: Vec<CanvasNode>,
    edges: Vec<CanvasEdge>,
    catalog: Vec<AddableNode>,
    selected: Option<String>,
}

impl CanvasSession {
    pub fn open(source: &dyn CanvasSource) -> Self {
        let snapshot = source.load();
        Self {
            nodes: snapshot.nodes,
            edges: snapshot.edges,
            catalog: source.addable_nodes(),
            selected: None,
        }
    }

    pub fn nodes(&self) -> &[CanvasNode] {
        &self.nodes
    }

    pub fn edges(&self) -> &[CanvasEdge] {
        &self.edges
    }

    pub fn catalog(&self) -> &[AddableNode] {
        &self.catalog
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, id: Option<String>) {
        self.selected = id;
    }

    pub fn snapshot(&self) -> CanvasSnapshot {
        CanvasSnapshot { nodes: self.nodes.clone(), edges: self.edges.clone() }
    }

    pub fn node(&self, id: &str) -> Option<&CanvasNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn empty_trigger_lane(&self) -> Option<(f64, f64)> {
        if self.nodes.iter().any(|node| node.role == NodeRole::Trigger) {
            return None;
        }
        let top = self.nodes.iter().map(|node| node.y).reduce(f64::min).unwrap_or(0.);
        Some((COLUMN_TRIGGER, top))
    }

    pub fn content_bounds(&self) -> Rect {
        let mut rects: Vec<Rect> = self.nodes.iter().map(node_rect).collect();
        if let Some((x, y)) = self.empty_trigger_lane() {
            rects.push(Rect::new(x, y, x + NODE_W, y + NODE_H));
        }
        Rect::bounding(rects).unwrap_or_else(|| Rect::new(0., 0., NODE_W, NODE_H))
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
        let Some(node) = self.nodes.iter_mut().find(|node| node.id == id) else {
            return false;
        };
        node.x = x;
        node.y = y;
        true
    }

    pub fn connect(&mut self, from: &str, to: &str) -> Result<(), EditError> {
        if from == to {
            return Err(EditError::SelfLink);
        }
        if self.node(from).is_none() || self.node(to).is_none() {
            return Err(EditError::MissingNode);
        }
        if self.edges.iter().any(|edge| edge.from == from && edge.to == to) {
            return Err(EditError::DuplicateLink);
        }
        self.edges.push(CanvasEdge { from: from.to_owned(), to: to.to_owned(), label: None });
        Ok(())
    }

    /// Run one context-menu action. A placeholder leaves the session as it was.
    /// Add node with no choice asks the menu to show [`Self::catalog`].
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
        if !self.catalog.iter().any(|entry| entry.id == choice.id) {
            return MenuEffect::Refused(EditError::UnknownNode);
        }
        match self.place(choice, at.0, at.1) {
            Ok(id) => {
                self.selected = Some(id.clone());
                MenuEffect::Added(id)
            }
            Err(error) => MenuEffect::Refused(error),
        }
    }
}

/// One row of the canvas context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuEntry {
    pub id: &'static str,
    pub label: String,
    /// `false` for a placeholder: choosing it changes nothing.
    pub implemented: bool,
}

/// The menu a right-click opens. Add node is the one action that runs.
pub fn context_menu() -> Vec<MenuEntry> {
    vec![
        MenuEntry { id: "add", label: "Add node".to_owned(), implemented: true },
        placeholder("delete", "Delete"),
        placeholder("duplicate", "Duplicate"),
        placeholder("layout", "Auto-layout"),
    ]
}

fn placeholder(id: &'static str, name: &str) -> MenuEntry {
    MenuEntry {
        id,
        label: format!("{name} — {NOT_YET_IMPLEMENTED}"),
        implemented: false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    SelfLink,
    DuplicateLink,
    MissingNode,
    UnknownNode,
}

impl EditError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::SelfLink => "A node cannot connect to itself.",
            Self::DuplicateLink => "Those nodes are already connected.",
            Self::MissingNode => "That node is no longer on the canvas.",
            Self::UnknownNode => "That node is not one this canvas can add.",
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

pub fn node_rect(node: &CanvasNode) -> Rect {
    Rect::new(node.x, node.y, node.x + NODE_W, node.y + NODE_H)
}

pub fn out_port(node: &CanvasNode) -> (f64, f64) {
    (node.x + NODE_W, node.y + NODE_H / 2.)
}

pub fn in_port(node: &CanvasNode) -> (f64, f64) {
    (node.x, node.y + NODE_H / 2.)
}

impl CanvasSession {
    fn place(&mut self, entry: &AddableNode, x: f64, y: f64) -> Result<String, EditError> {
        let id = unique_id(&self.nodes, &entry.id);
        self.nodes.push(CanvasNode {
            id: id.clone(),
            title: entry.title.clone(),
            subtitle: entry.subtitle.clone(),
            role: entry.role,
            x,
            y,
        });
        Ok(id)
    }
}

fn unique_id(nodes: &[CanvasNode], base: &str) -> String {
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

fn card(id: &str, title: &str, subtitle: &str, role: NodeRole, x: f64, y: f64) -> CanvasNode {
    CanvasNode {
        id: id.to_owned(),
        title: title.to_owned(),
        subtitle: subtitle.to_owned(),
        role,
        x,
        y,
    }
}

fn addable(id: &str, title: &str, subtitle: &str, role: NodeRole) -> AddableNode {
    AddableNode {
        id: id.to_owned(),
        title: title.to_owned(),
        subtitle: subtitle.to_owned(),
        role,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry_only() -> StubCanvas {
        StubCanvas::with(
            CanvasSnapshot {
                nodes: vec![card("entry", "Entry", "Stub", NodeRole::Entry, 0., 0.)],
                edges: Vec::new(),
            },
            vec![
                addable("review", "Review", "From the stub", NodeRole::Step),
                addable("manual", "Manual start", "From the stub", NodeRole::Trigger),
            ],
        )
    }

    #[test]
    fn the_context_menu_marks_placeholders_and_offers_add_node() {
        let menu = context_menu();
        let add = menu.iter().find(|entry| entry.id == "add").unwrap();
        assert!(add.implemented);
        assert_eq!(add.label, "Add node");
        let placeholders: Vec<_> = menu.iter().filter(|entry| !entry.implemented).collect();
        assert!(placeholders.len() >= 3);
        assert!(placeholders.iter().all(|entry| entry.label.contains(NOT_YET_IMPLEMENTED)));
    }

    #[test]
    fn a_placeholder_does_not_change_the_canvas_or_reach_the_source() {
        let source = entry_only();
        let mut session = CanvasSession::open(&source);
        let before = session.snapshot();
        for action in ["delete", "duplicate", "layout"] {
            assert_eq!(session.apply_menu(action, (1., 2.), None), MenuEffect::Unimplemented);
        }
        assert_eq!(session.snapshot(), before);
        assert_eq!(source.commits(), 0, "a placeholder never asks the source to store anything");
    }

    #[test]
    fn add_node_lists_the_source_catalog_and_places_the_choice() {
        let mut source = entry_only();
        let mut session = CanvasSession::open(&source);
        let labels: Vec<_> = session.catalog().iter().map(AddableNode::menu_label).collect();
        assert_eq!(labels, source.addable_nodes().iter().map(AddableNode::menu_label).collect::<Vec<_>>());
        assert_eq!(session.apply_menu("add", (15., 25.), None), MenuEffect::NeedsChoice);

        let review = session.catalog().iter().find(|entry| entry.id == "review").unwrap().clone();
        let effect = session.apply_menu("add", (15., 25.), Some(&review));
        assert_eq!(effect, MenuEffect::Added("review".into()));
        let added = session.node("review").unwrap();
        assert_eq!((added.x, added.y), (15., 25.));
        assert_eq!(added.role, NodeRole::Step);
        assert_eq!(added.subtitle, "From the stub");

        let stranger = addable("stranger", "Stranger", "Not offered", NodeRole::Step);
        assert_eq!(
            session.apply_menu("add", (0., 0.), Some(&stranger)),
            MenuEffect::Refused(EditError::UnknownNode)
        );
        assert!(session.node("stranger").is_none());

        source.commit(&session.snapshot());
        assert_eq!(source.commits(), 1);
        let reloaded = CanvasSession::open(&source);
        assert_eq!(reloaded.node("review").map(|node| (node.x, node.y)), Some((15., 25.)));
        assert_eq!(reloaded.nodes().len(), 2);
    }

    #[test]
    fn moving_and_connecting_are_edits_the_source_can_store() {
        let mut source = StubCanvas::demo();
        let mut session = CanvasSession::open(&source);
        assert!(session.move_node("step", 9., 8.));
        assert!(!session.move_node("missing", 1., 1.));
        assert_eq!(session.connect("entry", "entry"), Err(EditError::SelfLink));
        assert_eq!(session.connect("entry", "step"), Err(EditError::DuplicateLink));
        session.connect("step", "entry").unwrap();
        source.commit(&session.snapshot());
        let again = CanvasSession::open(&source);
        assert_eq!(again.node("step").map(|node| (node.x, node.y)), Some((9., 8.)));
        assert!(again.edges().iter().any(|edge| edge.from == "step" && edge.to == "entry"));
    }

    #[test]
    fn hit_testing_selects_a_card_and_prefers_its_output_port() {
        let session = CanvasSession::open(&StubCanvas::demo());
        let entry = session.node("entry").unwrap();
        let body = session.hit(entry.x + 10., entry.y + 10.);
        assert_eq!(session.id_at(body), Some("entry"));
        let (px, py) = out_port(entry);
        assert!(matches!(session.hit(px, py), Hit::OutPort(_)));
        assert_eq!(session.hit(-1000., -1000.), Hit::Canvas);
        assert!(session.empty_trigger_lane().is_none(), "the stub already has a trigger card");
    }

    #[test]
    fn the_demo_source_is_a_stub_not_a_plugin_registry() {
        let source = StubCanvas::demo();
        let nodes = source.load().nodes;
        assert!(nodes.iter().any(|node| node.role == NodeRole::Trigger));
        assert!(nodes.iter().any(|node| node.role == NodeRole::Entry));
        assert!(nodes.iter().any(|node| node.role == NodeRole::Step));
        assert!(source.addable_nodes().iter().all(|entry| entry.subtitle == "Stub"));
    }
}
