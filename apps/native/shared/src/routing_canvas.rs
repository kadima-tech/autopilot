//! Where things sit on the routing canvas and what a pointer is over, so the
//! canvas edits a policy the way the workflow canvas edits a workflow: drag
//! from an output to connect, click a line to select it, drop a line on empty
//! canvas to add a node there. Pure geometry; the graph rules stay in
//! [`Policy::connect`] and the control plane.

use crate::projects::workflow_editor::port_curve;
use crate::routing::{kind_of, Edge, Node, NodeKind, Policy, Position};

pub const NODE_W: f64 = 210.;
pub const NODE_H: f64 = 132.;
/// How near a pointer must be to a port or a line to count as on it.
const PORT_REACH: f64 = 9.;
const LINE_REACH: f64 = 6.;

/// What is under a point of the canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit {
    /// An output port of a node, which a drag starts a connection from.
    OutPort {
        node: String,
        port: String,
    },
    Node(String),
    Edge(String),
    Canvas,
}

impl Hit {
    pub fn node_id(&self) -> Option<&str> {
        match self {
            Hit::OutPort { node, .. } | Hit::Node(node) => Some(node),
            _ => None,
        }
    }
}

/// A port's place on its node's side, spread evenly down the card.
fn port_point(node: &Node, index: usize, count: usize, output: bool) -> (f64, f64) {
    let x = node.position.x + if output { NODE_W } else { 0. };
    let y = node.position.y + NODE_H * (index + 1) as f64 / (count.max(1) + 1) as f64;
    (x, y)
}

/// The place of an output (or input) port of `node`, when its kind declares it.
pub fn port_position(
    kinds: &[NodeKind],
    node: &Node,
    port: &str,
    output: bool,
) -> Option<(f64, f64)> {
    let kind = kind_of(kinds, &node.kind)?;
    let ports = if output { &kind.outputs } else { &kind.inputs };
    let index = ports.iter().position(|candidate| candidate.id == port)?;
    Some(port_point(node, index, ports.len(), output))
}

/// A connection's line from its output to its input, drawn like the workflow
/// canvas draws its links.
pub fn edge_path(policy: &Policy, kinds: &[NodeKind], edge: &Edge) -> Option<Vec<(f64, f64)>> {
    let from = port_position(kinds, policy.node(&edge.from_node)?, &edge.from_port, true)?;
    let to = port_position(kinds, policy.node(&edge.to_node)?, &edge.to_port, false)?;
    Some(port_curve(from, to))
}

/// The line a drag from an output draws while it is held.
pub fn pending_path(
    policy: &Policy,
    kinds: &[NodeKind],
    node: &str,
    port: &str,
    end: (f64, f64),
) -> Option<Vec<(f64, f64)>> {
    let from = port_position(kinds, policy.node(node)?, port, true)?;
    Some(port_curve(from, end))
}

fn inside(node: &Node, x: f64, y: f64) -> bool {
    x >= node.position.x
        && x <= node.position.x + NODE_W
        && y >= node.position.y
        && y <= node.position.y + NODE_H
}

fn segment_distance(point: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length <= f64::EPSILON {
        0.
    } else {
        (((point.0 - a.0) * dx + (point.1 - a.1) * dy) / length).clamp(0., 1.)
    };
    ((point.0 - a.0 - t * dx).powi(2) + (point.1 - a.1 - t * dy).powi(2)).sqrt()
}

/// What is at a point: an output port first, then the topmost node, then a line.
pub fn hit(policy: &Policy, kinds: &[NodeKind], x: f64, y: f64) -> Hit {
    for node in policy.nodes.iter().rev() {
        let Some(kind) = kind_of(kinds, &node.kind) else {
            continue;
        };
        for (index, port) in kind.outputs.iter().enumerate() {
            let (px, py) = port_point(node, index, kind.outputs.len(), true);
            if (x - px).hypot(y - py) <= PORT_REACH {
                return Hit::OutPort {
                    node: node.id.clone(),
                    port: port.id.clone(),
                };
            }
        }
    }
    if let Some(node) = policy.nodes.iter().rev().find(|node| inside(node, x, y)) {
        return Hit::Node(node.id.clone());
    }
    for edge in &policy.edges {
        let Some(points) = edge_path(policy, kinds, edge) else {
            continue;
        };
        if points
            .windows(2)
            .any(|pair| segment_distance((x, y), pair[0], pair[1]) <= LINE_REACH)
        {
            return Hit::Edge(edge.id.clone());
        }
    }
    Hit::Canvas
}

/// The input a line dropped on `to` should land on: the first one that takes
/// what the output carries, else the first, so the refusal names the mismatch.
pub fn drop_input(
    policy: &Policy,
    kinds: &[NodeKind],
    from: &str,
    from_port: &str,
    to: &str,
) -> Option<String> {
    let output = kind_of(kinds, &policy.node(from)?.kind)?.output(from_port)?;
    let inputs = &kind_of(kinds, &policy.node(to)?.kind)?.inputs;
    inputs
        .iter()
        .find(|input| input.kind == output.kind)
        .or_else(|| inputs.first())
        .map(|input| input.id.clone())
}

/// Where a node added at a pointer goes: centred on it.
pub fn node_origin(x: f64, y: f64) -> Position {
    Position {
        x: x - NODE_W / 2.,
        y: y - 24.,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::Port;

    fn port(id: &str, kind: &str) -> Port {
        Port {
            id: id.to_owned(),
            label: id.to_owned(),
            kind: kind.to_owned(),
        }
    }

    fn kinds() -> Vec<NodeKind> {
        vec![
            NodeKind {
                id: "start".into(),
                outputs: vec![port("next", "context")],
                ..Default::default()
            },
            NodeKind {
                id: "cond".into(),
                inputs: vec![port("in", "context")],
                outputs: vec![port("yes", "context"), port("no", "context")],
                ..Default::default()
            },
            NodeKind {
                id: "model".into(),
                inputs: vec![port("model", "model"), port("in", "context")],
                ..Default::default()
            },
        ]
    }

    fn policy() -> Policy {
        let kinds = kinds();
        let mut policy = Policy::default();
        let a = policy.add_node_at(&kinds[0], Position { x: 0., y: 0. });
        let b = policy.add_node_at(&kinds[1], Position { x: 400., y: 0. });
        policy.connect(&kinds, &a, "next", &b, "in").unwrap();
        policy
    }

    #[test]
    fn an_output_port_wins_over_the_card_it_sits_on() {
        let (policy, kinds) = (policy(), kinds());
        // The start node has one output, halfway down its right edge.
        assert_eq!(
            hit(&policy, &kinds, NODE_W - 2., NODE_H / 2.),
            Hit::OutPort {
                node: "rnode_1".into(),
                port: "next".into()
            }
        );
        assert_eq!(hit(&policy, &kinds, 40., 40.), Hit::Node("rnode_1".into()));
        // Two outputs split the right edge in thirds.
        assert_eq!(
            hit(&policy, &kinds, 400. + NODE_W, NODE_H * 2. / 3.),
            Hit::OutPort {
                node: "rnode_2".into(),
                port: "no".into()
            }
        );
    }

    #[test]
    fn a_line_is_hit_between_the_cards_and_empty_canvas_is_not() {
        let (policy, kinds) = (policy(), kinds());
        let edge = policy.edges[0].clone();
        let path = edge_path(&policy, &kinds, &edge).unwrap();
        let middle = path[path.len() / 2];
        assert_eq!(hit(&policy, &kinds, middle.0, middle.1), Hit::Edge(edge.id));
        assert_eq!(hit(&policy, &kinds, 300., 400.), Hit::Canvas);
    }

    #[test]
    fn a_dropped_line_lands_on_the_input_that_takes_its_type() {
        let (mut policy, kinds) = (policy(), kinds());
        let target = policy.add_node_at(&kinds[2], Position { x: 800., y: 0. });
        assert_eq!(
            drop_input(&policy, &kinds, "rnode_1", "next", &target).as_deref(),
            Some("in")
        );
        assert_eq!(
            drop_input(&policy, &kinds, "rnode_2", "yes", "rnode_1"),
            None,
            "a start node takes no input"
        );
    }
}
