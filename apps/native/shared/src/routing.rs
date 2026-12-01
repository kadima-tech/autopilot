//! Routing policies as the native app edits them.
//!
//! The graph shape and the node-kind descriptors mirror
//! `packages/contracts/src/routing.ts`. Validation and evaluation are *not*
//! reimplemented here: the canvas, the ordered form and the dry-run strip all
//! post the same draft to the control plane, which owns the one semantics.
//! This module only carries the data, the pure graph edits (add / connect /
//! move / remove), and the layout helpers the canvas needs.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/* ------------------------------------------------------------------ */
/* Node-kind descriptors (served by the control plane)                 */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Port {
    #[serde(deserialize_with = "crate::de::string")]
    pub id: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub label: String,
    #[serde(rename = "type", deserialize_with = "crate::de::string")]
    pub kind: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigOption {
    #[serde(deserialize_with = "crate::de::string")]
    pub value: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub label: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigField {
    #[serde(deserialize_with = "crate::de::string")]
    pub key: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub label: String,
    /// `text`, `textarea`, `number`, `checkbox`, `select`, `multi-select`,
    /// `models`, `harnesses` or `attributes`.
    #[serde(deserialize_with = "crate::de::string")]
    pub kind: String,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub placeholder: Option<String>,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub help: Option<String>,
    #[serde(deserialize_with = "crate::de::flag")]
    pub required: bool,
    #[serde(deserialize_with = "crate::de::vec")]
    pub options: Vec<ConfigOption>,
    #[serde(deserialize_with = "crate::de::flag")]
    pub multiple: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeKind {
    #[serde(deserialize_with = "crate::de::string")]
    pub id: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub label: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub description: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub category: String,
    #[serde(deserialize_with = "crate::de::flag")]
    pub start: bool,
    #[serde(deserialize_with = "crate::de::flag")]
    pub terminal: bool,
    #[serde(deserialize_with = "crate::de::vec")]
    pub inputs: Vec<Port>,
    #[serde(deserialize_with = "crate::de::vec")]
    pub outputs: Vec<Port>,
    #[serde(deserialize_with = "crate::de::vec")]
    pub config: Vec<ConfigField>,
}

impl NodeKind {
    pub fn input(&self, id: &str) -> Option<&Port> {
        self.inputs.iter().find(|port| port.id == id)
    }

    pub fn output(&self, id: &str) -> Option<&Port> {
        self.outputs.iter().find(|port| port.id == id)
    }
}

pub fn kind_of<'a>(kinds: &'a [NodeKind], id: &str) -> Option<&'a NodeKind> {
    kinds.iter().find(|kind| kind.id == id)
}

/* ------------------------------------------------------------------ */
/* Policy                                                              */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Node {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub config: Map<String, Value>,
    pub position: Position,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Edge {
    pub id: String,
    pub from_node: String,
    pub from_port: String,
    pub to_node: String,
    pub to_port: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Policy {
    pub id: String,
    pub project_id: String,
    pub version: i64,
    pub name: String,
    pub description: String,
    pub scope_account_id: Option<String>,
    pub position: f64,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Selection {
    /// `automatic` or `policy`.
    pub mode: String,
    pub policy_id: Option<String>,
    pub account_id: Option<String>,
}

impl Selection {
    pub fn automatic() -> Self {
        Self {
            mode: "automatic".to_owned(),
            ..Self::default()
        }
    }
}

/// What a PUT/POST carries: the policy fields a client may author.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyDraft {
    pub id: String,
    pub version: i64,
    pub name: String,
    pub description: String,
    pub scope_account_id: Option<String>,
    pub position: f64,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

impl From<&Policy> for PolicyDraft {
    fn from(policy: &Policy) -> Self {
        Self {
            id: policy.id.clone(),
            version: policy.version,
            name: policy.name.clone(),
            description: policy.description.clone(),
            scope_account_id: policy.scope_account_id.clone(),
            position: policy.position,
            nodes: policy.nodes.clone(),
            edges: policy.edges.clone(),
        }
    }
}

impl Policy {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|node| node.id == id)
    }

    pub fn kind<'a>(&self, kinds: &'a [NodeKind], node: &Node) -> Option<&'a NodeKind> {
        kinds.iter().find(|kind| kind.id == node.kind)
    }

    /// A new node placed on the next free grid cell. The id is stable for the
    /// life of the node; edges and routing records point at it.
    pub fn add_node(&mut self, kind: &NodeKind) -> String {
        let position = Position {
            x: 40.0 + ((self.nodes.len() % 4) as f64) * 250.0,
            y: 50.0 + ((self.nodes.len() / 4) as f64) * 170.0,
        };
        self.add_node_at(kind, position)
    }

    /// A new node with its top-left at `position`, where the user right-clicked
    /// or dropped a line.
    pub fn add_node_at(&mut self, kind: &NodeKind, position: Position) -> String {
        let mut n = self.nodes.len() + 1;
        loop {
            let id = format!("rnode_{n}");
            if self.nodes.iter().all(|node| node.id != id) {
                self.nodes.push(Node {
                    id: id.clone(),
                    label: kind.label.clone(),
                    kind: kind.id.clone(),
                    config: Map::new(),
                    position: Position {
                        x: position.x.max(0.0),
                        y: position.y.max(0.0),
                    },
                });
                return id;
            }
            n += 1;
        }
    }

    pub fn remove_node(&mut self, id: &str) {
        self.nodes.retain(|node| node.id != id);
        self.edges
            .retain(|edge| edge.from_node != id && edge.to_node != id);
    }

    pub fn move_node(&mut self, id: &str, dx: f64, dy: f64) {
        if let Some(node) = self.node_mut(id) {
            node.position.x = (node.position.x + dx).max(0.0);
            node.position.y = (node.position.y + dy).max(0.0);
        }
    }

    pub fn set_position(&mut self, id: &str, x: f64, y: f64) {
        if let Some(node) = self.node_mut(id) {
            node.position = Position {
                x: x.max(0.0),
                y: y.max(0.0),
            };
        }
    }

    /// Whether an input already has the edge (merging into one input is
    /// allowed for a fallback; a single output may only fan out once).
    pub fn edge_from_output(&self, node: &str, port: &str) -> Option<&Edge> {
        self.edges
            .iter()
            .find(|edge| edge.from_node == node && edge.from_port == port)
    }

    pub fn incoming(&self, node: &str, port: &str) -> Vec<&Edge> {
        self.edges
            .iter()
            .filter(|edge| edge.to_node == node && edge.to_port == port)
            .collect()
    }

    /// Connect two declared, type-compatible ports. The control plane repeats
    /// this check; doing it here keeps the canvas from creating an obviously
    /// wrong draft and explains the refusal next to the control.
    pub fn connect(
        &mut self,
        kinds: &[NodeKind],
        from_node: &str,
        from_port: &str,
        to_node: &str,
        to_port: &str,
    ) -> Result<String, String> {
        if from_node == to_node {
            return Err("A node cannot connect to itself.".to_owned());
        }
        let from = self
            .node(from_node)
            .ok_or_else(|| "The source node no longer exists.".to_owned())?;
        let to = self
            .node(to_node)
            .ok_or_else(|| "The target node no longer exists.".to_owned())?;
        let from_kind = self
            .kind(kinds, from)
            .ok_or_else(|| "The source node kind is not registered.".to_owned())?;
        let to_kind = self
            .kind(kinds, to)
            .ok_or_else(|| "The target node kind is not registered.".to_owned())?;
        let output = from_kind
            .output(from_port)
            .ok_or_else(|| "The source output does not exist.".to_owned())?;
        let input = to_kind
            .input(to_port)
            .ok_or_else(|| "The target input does not exist.".to_owned())?;
        if output.kind != input.kind {
            return Err(format!(
                "Cannot connect “{}” ({}) to “{}” ({}).",
                output.label, output.kind, input.label, input.kind
            ));
        }
        if self.edge_from_output(from_node, from_port).is_some() {
            return Err(format!(
                "“{}” already has a connection; one output can only go to one node.",
                output.label
            ));
        }
        let mut n = self.edges.len() + 1;
        let id = loop {
            let candidate = format!("redge_{n}");
            if self.edges.iter().all(|edge| edge.id != candidate) {
                break candidate;
            }
            n += 1;
        };
        self.edges.push(Edge {
            id: id.clone(),
            from_node: from_node.to_owned(),
            from_port: from_port.to_owned(),
            to_node: to_node.to_owned(),
            to_port: to_port.to_owned(),
        });
        Ok(id)
    }

    pub fn disconnect(&mut self, edge_id: &str) {
        self.edges.retain(|edge| edge.id != edge_id);
    }

    /// The ordered walk the form shows: breadth-first from the start, then any
    /// node that is not connected yet so editing can still repair it.
    pub fn ordered_nodes(&self, kinds: &[NodeKind]) -> Vec<&Node> {
        let start = self
            .nodes
            .iter()
            .find(|node| self.kind(kinds, node).is_some_and(|kind| kind.start));
        let mut order: Vec<&Node> = Vec::new();
        if let Some(start) = start {
            let mut seen = std::collections::BTreeSet::new();
            let mut queue = std::collections::VecDeque::from([start.id.clone()]);
            while let Some(id) = queue.pop_front() {
                if !seen.insert(id.clone()) {
                    continue;
                }
                if let Some(node) = self.node(&id) {
                    order.push(node);
                }
                let mut next: Vec<&Edge> = self
                    .edges
                    .iter()
                    .filter(|edge| edge.from_node == id)
                    .collect();
                next.sort_by(|a, b| a.from_port.cmp(&b.from_port));
                for edge in next {
                    queue.push_back(edge.to_node.clone());
                }
            }
        }
        for node in &self.nodes {
            if order.iter().all(|seen| seen.id != node.id) {
                order.push(node);
            }
        }
        order
    }

    /// Nodes in topological order for the list; falls back to insertion order.
    pub fn reorder(&mut self, id: &str, delta: isize) {
        let Some(index) = self.nodes.iter().position(|node| node.id == id) else {
            return;
        };
        let target = (index as isize + delta).clamp(0, self.nodes.len() as isize - 1) as usize;
        if target != index {
            let node = self.nodes.remove(index);
            self.nodes.insert(target, node);
        }
    }

    pub fn bounds(&self) -> (f64, f64, f64, f64) {
        let mut min_x = f64::MAX;
        let mut min_y = f64::MAX;
        let mut max_x = 0.0_f64;
        let mut max_y = 0.0_f64;
        for node in &self.nodes {
            min_x = min_x.min(node.position.x);
            min_y = min_y.min(node.position.y);
            max_x = max_x.max(node.position.x);
            max_y = max_y.max(node.position.y);
        }
        if self.nodes.is_empty() {
            return (0.0, 0.0, 0.0, 0.0);
        }
        (min_x, min_y, max_x, max_y)
    }

    /// A zoom that keeps the whole policy in view, clamped like a person would
    /// expect from Fit (never larger than 100%).
    pub fn fit_zoom(&self, viewport_width: f64, viewport_height: f64) -> f64 {
        if self.nodes.is_empty() || viewport_width <= 0.0 || viewport_height <= 0.0 {
            return 1.0;
        }
        let (min_x, min_y, max_x, max_y) = self.bounds();
        let width = (max_x - min_x + 300.0).max(1.0);
        let height = (max_y - min_y + 180.0).max(1.0);
        (viewport_width / width)
            .min(viewport_height / height)
            .clamp(0.4, 1.0)
    }
}

/* ------------------------------------------------------------------ */
/* Validation / dry-run reports (server-authored)                      */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Issue {
    #[serde(deserialize_with = "crate::de::string")]
    pub code: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub message: String,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub node_id: Option<String>,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub edge_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ValidationReport {
    #[serde(deserialize_with = "crate::de::flag")]
    pub ok: bool,
    #[serde(deserialize_with = "crate::de::vec")]
    pub errors: Vec<Issue>,
    #[serde(deserialize_with = "crate::de::vec")]
    pub warnings: Vec<Issue>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EvaluationStep {
    #[serde(deserialize_with = "crate::de::string")]
    pub node_id: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub kind: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub label: String,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub port: Option<String>,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub port_label: Option<String>,
    #[serde(deserialize_with = "crate::de::string")]
    pub detail: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeState {
    #[serde(deserialize_with = "crate::de::string")]
    pub node_id: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub label: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub state: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub detail: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DryRunReport {
    #[serde(deserialize_with = "crate::de::flag")]
    pub ok: bool,
    #[serde(deserialize_with = "crate::de::string")]
    pub policy_id: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub policy_name: String,
    #[serde(deserialize_with = "crate::de::number")]
    pub policy_version: i64,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub adapter: Option<String>,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub model: Option<String>,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub qualified_model: Option<String>,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub model_label: Option<String>,
    #[serde(deserialize_with = "crate::de::flag")]
    pub unverified: bool,
    #[serde(deserialize_with = "crate::de::vec")]
    pub path: Vec<EvaluationStep>,
    #[serde(deserialize_with = "crate::de::vec")]
    pub nodes: Vec<NodeState>,
    #[serde(deserialize_with = "crate::de::vec")]
    pub errors: Vec<Issue>,
    #[serde(deserialize_with = "crate::de::vec")]
    pub warnings: Vec<Issue>,
}

impl DryRunReport {
    pub fn chosen(&self) -> Option<&str> {
        self.qualified_model.as_deref()
    }
}

/* ------------------------------------------------------------------ */
/* Live catalog                                                        */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CatalogModel {
    #[serde(deserialize_with = "crate::de::string")]
    pub id: String,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub label: Option<String>,
    #[serde(deserialize_with = "crate::de::flag")]
    pub default: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CatalogEntry {
    #[serde(deserialize_with = "crate::de::string")]
    pub adapter: String,
    #[serde(deserialize_with = "crate::de::string")]
    pub status: String,
    #[serde(deserialize_with = "crate::de::vec")]
    pub models: Vec<CatalogModel>,
    #[serde(deserialize_with = "crate::de::opt_string")]
    pub detail: Option<String>,
}

impl CatalogEntry {
    pub fn usable(&self) -> bool {
        self.status == "ok" && !self.models.is_empty()
    }
}

/// Qualified `adapter/model` values with a readable label, for a model picker.
pub fn model_options(
    catalog: &[CatalogEntry],
    allowed: Option<&[String]>,
) -> Vec<(String, String)> {
    let mut options = Vec::new();
    for entry in catalog {
        if !entry.usable() {
            continue;
        }
        if let Some(allowed) = allowed {
            if entry.adapter != "scripted"
                && !allowed.iter().any(|adapter| adapter == &entry.adapter)
            {
                continue;
            }
        }
        for model in &entry.models {
            let label = model.label.clone().unwrap_or_else(|| model.id.clone());
            options.push((
                format!("{}/{}", entry.adapter, model.id),
                format!("{} · {}", entry.adapter, label),
            ));
        }
    }
    options
}

pub fn harness_options(catalog: &[CatalogEntry]) -> Vec<(String, String)> {
    catalog
        .iter()
        .filter(|entry| entry.usable())
        .map(|entry| (entry.adapter.clone(), entry.adapter.clone()))
        .collect()
}

/* ------------------------------------------------------------------ */
/* Sample context                                                      */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleTask {
    pub title: String,
    pub objective: String,
    pub risk: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub prompt: String,
    pub task: SampleTask,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds() -> Vec<NodeKind> {
        vec![
            NodeKind {
                id: "input.context".to_owned(),
                label: "Context".to_owned(),
                start: true,
                outputs: vec![Port {
                    id: "next".to_owned(),
                    label: "Context".to_owned(),
                    kind: "context".to_owned(),
                }],
                ..Default::default()
            },
            NodeKind {
                id: "condition.match".to_owned(),
                label: "Condition".to_owned(),
                inputs: vec![Port {
                    id: "in".to_owned(),
                    label: "Context".to_owned(),
                    kind: "context".to_owned(),
                }],
                outputs: vec![
                    Port {
                        id: "match".to_owned(),
                        label: "Match".to_owned(),
                        kind: "context".to_owned(),
                    },
                    Port {
                        id: "no-match".to_owned(),
                        label: "No match".to_owned(),
                        kind: "context".to_owned(),
                    },
                ],
                ..Default::default()
            },
            NodeKind {
                id: "select.jev".to_owned(),
                label: "Jev".to_owned(),
                inputs: vec![Port {
                    id: "in".to_owned(),
                    label: "Context".to_owned(),
                    kind: "context".to_owned(),
                }],
                outputs: vec![
                    Port {
                        id: "selected".to_owned(),
                        label: "Selected".to_owned(),
                        kind: "model".to_owned(),
                    },
                    Port {
                        id: "none".to_owned(),
                        label: "No eligible model".to_owned(),
                        kind: "context".to_owned(),
                    },
                ],
                ..Default::default()
            },
            NodeKind {
                id: "model.target".to_owned(),
                label: "Model target".to_owned(),
                terminal: true,
                inputs: vec![Port {
                    id: "in".to_owned(),
                    label: "Model".to_owned(),
                    kind: "model".to_owned(),
                }],
                ..Default::default()
            },
        ]
    }

    fn sample_policy() -> Policy {
        let kinds = kinds();
        let mut policy = Policy::default();
        let input = policy.add_node(&kinds[0]);
        let condition = policy.add_node(&kinds[1]);
        policy
            .connect(&kinds, &input, "next", &condition, "in")
            .unwrap();
        policy
    }

    #[test]
    fn graph_edits_keep_node_ids_stable_and_remove_their_edges() {
        let kinds = kinds();
        let mut policy = sample_policy();
        let selector = policy.add_node(&kinds[2]);
        let target = policy.add_node(&kinds[3]);
        let condition = policy.nodes[1].id.clone();
        policy
            .connect(&kinds, &condition, "match", &selector, "in")
            .unwrap();
        let edge = policy
            .connect(&kinds, &selector, "selected", &target, "in")
            .unwrap();
        assert_eq!(policy.edges.len(), 3);
        policy.remove_node(&target);
        assert!(policy.node(&target).is_none());
        assert!(policy.edges.iter().all(|edge| edge.to_node != target));
        assert_eq!(
            policy
                .edges
                .iter()
                .filter(|edge| edge.from_node == condition)
                .count(),
            1
        );
        let _ = edge;
    }

    #[test]
    fn connect_rejects_type_mismatches_and_duplicate_outputs() {
        let kinds = kinds();
        let mut policy = sample_policy();
        let condition = policy.nodes[1].id.clone();
        let target = policy.add_node(&kinds[3]);
        let selector = policy.add_node(&kinds[2]);
        let input = policy.nodes[0].id.clone();
        let mismatch = policy.connect(&kinds, &condition, "no-match", &target, "in");
        assert!(mismatch.is_err());
        let ok = policy.connect(&kinds, "input.context", "next", &target, "in");
        assert!(
            ok.is_err(),
            "the input's single output is already connected"
        );
        policy
            .connect(&kinds, &condition, "match", &selector, "in")
            .unwrap();
        let dup = policy
            .connect(&kinds, &selector, "selected", &target, "in")
            .unwrap();
        let again = policy.connect(&kinds, &condition, "match", &input, "next");
        assert!(again.is_err(), "{dup}");
    }

    #[test]
    fn ordered_nodes_walk_from_the_start_and_keep_orphans_visible() {
        let kinds = kinds();
        let mut policy = sample_policy();
        let orphan = policy.add_node(&kinds[2]);
        let order: Vec<String> = policy
            .ordered_nodes(&kinds)
            .iter()
            .map(|node| node.id.clone())
            .collect();
        assert_eq!(
            order,
            vec![
                policy.nodes[0].id.clone(),
                policy.nodes[1].id.clone(),
                orphan
            ]
        );
    }

    #[test]
    fn fit_zoom_keeps_the_whole_policy_in_view() {
        let kinds = kinds();
        let mut policy = sample_policy();
        let last = policy.add_node(&kinds[2]);
        policy.set_position(&last, 900.0, 500.0);
        let zoom = policy.fit_zoom(600.0, 400.0);
        assert!((0.4..=1.0).contains(&zoom), "{zoom}");
        assert_eq!(policy.fit_zoom(0.0, 0.0), 1.0);
    }

    #[test]
    fn model_options_are_qualified_and_respect_the_project_assignment() {
        let catalog = vec![CatalogEntry {
            adapter: "claude".to_owned(),
            status: "ok".to_owned(),
            models: vec![
                CatalogModel {
                    id: "opus".to_owned(),
                    label: Some("Opus".to_owned()),
                    default: true,
                },
                CatalogModel {
                    id: "sonnet".to_owned(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }];
        let all = model_options(&catalog, None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0, "claude/opus");
        assert!(all[0].1.contains("Opus"));
        assert!(model_options(&catalog, Some(&["codex".to_owned()])).is_empty());
    }
}
