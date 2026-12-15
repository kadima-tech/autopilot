//! A state graph laid out in layers for drawing, and the wording around it.

use std::collections::{BTreeMap, BTreeSet};

pub use autopilot_contracts::stategraph::{
    BugPath, Chart, ChartChange, ChartRule, EdgeStyle, PathStep, RuleOutcome, StategraphChart,
    read_chart,
};
use serde::Deserialize;

pub const NODE_HEIGHT: f32 = 44.0;
const NODE_MIN_WIDTH: f32 = 120.0;
const NODE_MAX_WIDTH: f32 = 240.0;
const CHAR_WIDTH: f32 = 7.4;
const NODE_PADDING: f32 = 28.0;
const LAYER_GAP: f32 = 76.0;
const NODE_GAP: f32 = 32.0;
const MARGIN: f32 = 28.0;
const GROUP_PAD: f32 = 14.0;
const SWEEPS: usize = 6;

#[derive(Debug, Clone, PartialEq)]
pub struct PlacedNode {
    pub key: String,
    pub label: String,
    pub marks: Vec<String>,
    pub start: bool,
    pub change: ChartChange,
    pub x: f32,
    pub y: f32,
    pub width: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlacedGroup {
    pub label: String,
    pub change: ChartChange,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlacedEdge {
    pub label: Option<String>,
    pub style: EdgeStyle,
    pub change: ChartChange,
    pub points: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Placed {
    pub width: f32,
    pub height: f32,
    pub groups: Vec<PlacedGroup>,
    pub nodes: Vec<PlacedNode>,
    pub edges: Vec<PlacedEdge>,
}

fn node_width(label: &str) -> f32 {
    let longest = label.lines().map(|line| line.chars().count()).max().unwrap_or(0);
    (longest as f32 * CHAR_WIDTH + NODE_PADDING).clamp(NODE_MIN_WIDTH, NODE_MAX_WIDTH)
}

/// A group key stands for its first state, so an arrow into a group lands inside it.
fn resolve(chart: &Chart, key: &str) -> Option<usize> {
    chart
        .nodes
        .iter()
        .position(|node| node.key == key)
        .or_else(|| {
            let prefix = format!("{key} \u{203A} ");
            chart.nodes.iter().position(|node| node.key.starts_with(&prefix))
        })
}

fn ranks(count: usize, edges: &[(usize, usize)], starts: &[usize]) -> Vec<usize> {
    let mut forward: Vec<Vec<usize>> = vec![Vec::new(); count];
    for &(from, to) in edges {
        forward[from].push(to);
    }
    let mut state = vec![0u8; count];
    let mut acyclic: Vec<(usize, usize)> = Vec::new();
    let mut order: Vec<usize> = starts.to_vec();
    order.extend((0..count).filter(|index| !starts.contains(index)));
    for root in order {
        if state[root] != 0 {
            continue;
        }
        let mut stack = vec![(root, 0usize)];
        state[root] = 1;
        while let Some((node, next)) = stack.pop() {
            if let Some(&to) = forward[node].get(next) {
                stack.push((node, next + 1));
                match state[to] {
                    0 => {
                        state[to] = 1;
                        acyclic.push((node, to));
                        stack.push((to, 0));
                    }
                    2 => acyclic.push((node, to)),
                    _ => {}
                }
            } else {
                state[node] = 2;
            }
        }
    }
    let mut rank = vec![0usize; count];
    for _ in 0..count {
        let mut moved = false;
        for &(from, to) in &acyclic {
            if rank[to] < rank[from] + 1 {
                rank[to] = rank[from] + 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    rank
}

fn order_layers(layers: &mut [Vec<usize>], edges: &[(usize, usize)], rank: &[usize]) {
    let mut position: BTreeMap<usize, f32> = BTreeMap::new();
    for layer in layers.iter() {
        for (index, node) in layer.iter().enumerate() {
            position.insert(*node, index as f32);
        }
    }
    for sweep in 0..SWEEPS {
        let down = sweep % 2 == 0;
        let range: Vec<usize> = if down { (1..layers.len()).collect() } else { (0..layers.len().saturating_sub(1)).rev().collect() };
        for layer_index in range {
            let neighbours = |node: usize| -> Vec<f32> {
                edges
                    .iter()
                    .filter_map(|&(from, to)| {
                        let (mine, other) = if down { (to, from) } else { (from, to) };
                        (mine == node && rank[other] != rank[node]).then(|| position[&other])
                    })
                    .collect()
            };
            let mut keyed: Vec<(f32, usize)> = layers[layer_index]
                .iter()
                .map(|&node| {
                    let near = neighbours(node);
                    let centre = if near.is_empty() { position[&node] } else { near.iter().sum::<f32>() / near.len() as f32 };
                    (centre, node)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            layers[layer_index] = keyed.into_iter().map(|(_, node)| node).collect();
            for (index, node) in layers[layer_index].iter().enumerate() {
                position.insert(*node, index as f32);
            }
        }
    }
}

/// Top to bottom: the start states first, each arrow pointing down where the chart allows, and an arrow that returns routed round the right-hand side.
pub fn layout(chart: &Chart) -> Placed {
    let count = chart.nodes.len();
    if count == 0 {
        return Placed::default();
    }
    let mut edges: Vec<(usize, usize, usize)> = Vec::new();
    for (index, edge) in chart.edges.iter().enumerate() {
        if let (Some(from), Some(to)) = (resolve(chart, &edge.from), resolve(chart, &edge.to)) {
            edges.push((from, to, index));
        }
    }
    let pairs: Vec<(usize, usize)> = edges.iter().map(|&(from, to, _)| (from, to)).collect();
    let mut starts: Vec<usize> = chart.nodes.iter().enumerate().filter(|(_, node)| node.start).map(|(index, _)| index).collect();
    if starts.is_empty() {
        starts.push(0);
    }
    let rank = ranks(count, &pairs, &starts);
    let depth = rank.iter().copied().max().unwrap_or(0) + 1;
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); depth];
    for (node, &layer) in rank.iter().enumerate() {
        layers[layer].push(node);
    }
    order_layers(&mut layers, &pairs, &rank);
    let widths: Vec<f32> = chart.nodes.iter().map(|node| node_width(&node.label)).collect();
    let layer_widths: Vec<f32> = layers.iter().map(|layer| layer.iter().map(|&node| widths[node]).sum::<f32>() + NODE_GAP * layer.len().saturating_sub(1) as f32).collect();
    let inner = layer_widths.iter().copied().fold(0.0, f32::max);
    let mut nodes: Vec<PlacedNode> = Vec::with_capacity(count);
    let mut spot: Vec<(f32, f32)> = vec![(0.0, 0.0); count];
    for (layer_index, layer) in layers.iter().enumerate() {
        let mut x = MARGIN + (inner - layer_widths[layer_index]) / 2.0;
        let y = MARGIN + layer_index as f32 * (NODE_HEIGHT + LAYER_GAP);
        for &node in layer {
            spot[node] = (x, y);
            x += widths[node] + NODE_GAP;
        }
    }
    for (index, node) in chart.nodes.iter().enumerate() {
        nodes.push(PlacedNode {
            key: node.key.clone(),
            label: node.label.clone(),
            marks: node.marks.clone(),
            start: node.start,
            change: node.change,
            x: spot[index].0,
            y: spot[index].1,
            width: widths[index],
        });
    }
    let right_edge = MARGIN + inner;
    let mut returns = 0.0;
    let placed_edges = edges
        .iter()
        .map(|&(from, to, index)| {
            let edge = &chart.edges[index];
            let (fx, fy, tx, ty) = (spot[from].0 + widths[from] / 2.0, spot[from].1, spot[to].0 + widths[to] / 2.0, spot[to].1);
            let points = if from == to {
                let (x, y) = (spot[from].0 + widths[from], spot[from].1 + NODE_HEIGHT / 2.0);
                vec![(x, y - 8.0), (x + 22.0, y - 8.0), (x + 22.0, y + 8.0), (x, y + 8.0)]
            } else if rank[to] > rank[from] {
                vec![(fx, fy + NODE_HEIGHT), (tx, ty)]
            } else {
                returns += 14.0;
                let lane = right_edge + returns;
                vec![(spot[from].0 + widths[from], fy + NODE_HEIGHT / 2.0), (lane, fy + NODE_HEIGHT / 2.0), (lane, ty + NODE_HEIGHT / 2.0), (spot[to].0 + widths[to], ty + NODE_HEIGHT / 2.0)]
            };
            PlacedEdge { label: edge.label.clone(), style: edge.style, change: edge.change, points }
        })
        .collect();
    let groups = chart
        .groups
        .iter()
        .filter_map(|group| {
            let prefix = format!("{} \u{203A} ", group.key);
            let members: Vec<usize> = chart.nodes.iter().enumerate().filter(|(_, node)| node.key.starts_with(&prefix)).map(|(index, _)| index).collect();
            let left = members.iter().map(|&index| spot[index].0).fold(f32::MAX, f32::min);
            let right = members.iter().map(|&index| spot[index].0 + widths[index]).fold(0.0, f32::max);
            let top = members.iter().map(|&index| spot[index].1).fold(f32::MAX, f32::min);
            let bottom = members.iter().map(|&index| spot[index].1 + NODE_HEIGHT).fold(0.0, f32::max);
            (!members.is_empty()).then(|| PlacedGroup {
                label: group.label.clone(),
                change: group.change,
                x: left - GROUP_PAD,
                y: top - GROUP_PAD - 16.0,
                width: right - left + GROUP_PAD * 2.0,
                height: bottom - top + GROUP_PAD * 2.0 + 16.0,
            })
        })
        .collect();
    Placed {
        width: right_edge + returns + MARGIN,
        height: MARGIN * 2.0 + depth as f32 * NODE_HEIGHT + (depth - 1) as f32 * LAYER_GAP,
        groups,
        nodes,
        edges: placed_edges,
    }
}

/// Which of a chart's sides the reader looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Side {
    Base,
    #[default]
    Diff,
    Head,
}

impl Side {
    pub const ALL: [Side; 3] = [Side::Base, Side::Diff, Side::Head];

    pub fn label(self) -> &'static str {
        match self {
            Side::Base => "Base",
            Side::Diff => "Diff",
            Side::Head => "Head",
        }
    }
}

/// The chart to draw for a side; a chart with one side shows it whichever is asked for.
pub fn chart_for(chart: &StategraphChart, side: Side) -> Option<&Chart> {
    let base = chart.base.as_ref().map(|side| &side.chart);
    let head = chart.head.as_ref().map(|side| &side.chart);
    match side {
        Side::Base => base.or(head),
        Side::Head => head.or(base),
        Side::Diff => chart.diff.as_ref().or(head).or(base),
    }
}

/// The sides worth offering: all three for a contribution, none to choose between for a single chart.
pub fn sides(chart: &StategraphChart) -> Vec<Side> {
    if chart.diff.is_some() {
        Side::ALL.to_vec()
    } else {
        Vec::new()
    }
}

pub fn outcome_word(outcome: Option<RuleOutcome>) -> &'static str {
    match outcome {
        Some(RuleOutcome::Holds) => "holds",
        Some(RuleOutcome::Breaks) => "breaks",
        Some(RuleOutcome::NotChecked) => "not checked",
        None => "\u{2013}",
    }
}

/// `R1 breaks at the head, held at the base`.
pub fn rule_line(rule: &ChartRule) -> String {
    match (rule.base, rule.head) {
        (Some(RuleOutcome::Holds), Some(RuleOutcome::Breaks)) => format!("{} now breaks; it held at the base", rule.id),
        (Some(RuleOutcome::Breaks), Some(RuleOutcome::Holds)) => format!("{} now holds; it broke at the base", rule.id),
        (_, Some(head)) => format!("{} {}", rule.id, outcome_word(Some(head))),
        (Some(base), None) => format!("{} {}", rule.id, outcome_word(Some(base))),
        (None, None) => format!("{} not checked", rule.id),
    }
}

/// The distinct marks the chart draws, for its legend.
pub fn marks_in(chart: &Chart) -> BTreeSet<String> {
    chart.nodes.iter().flat_map(|node| node.marks.iter().cloned()).collect()
}

/// What `GET /api/projects/{id}/stategraphs` returns, read leniently.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RunSummary {
    pub id: String,
    pub at: String,
    pub state: String,
    pub verdict: String,
    pub summary: String,
    pub source: RunSource,
    pub could_not_inspect: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RunSource {
    pub kind: String,
    pub title: Option<String>,
    pub number: Option<i64>,
    pub workstream_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RunList {
    pub runs: Vec<RunSummary>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RunDetail {
    pub run: RunCharts,
    pub verdict: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunCharts {
    pub charts: Vec<StategraphChart>,
    pub summary: String,
    pub problems: Vec<String>,
}

impl RunSummary {
    /// What the run was for, in a list.
    pub fn title(&self) -> String {
        match (&self.source.title, self.source.number) {
            (Some(title), Some(number)) => format!("{title} (#{number})"),
            (Some(title), None) => title.clone(),
            (None, _) => "Statechart".to_string(),
        }
    }

    pub fn pill(&self) -> &'static str {
        match (self.state.as_str(), self.verdict.as_str()) {
            ("failed", _) | (_, "broken") => "needs_action",
            (_, "holds") => "running",
            _ => "backlog",
        }
    }

    pub fn verdict_word(&self) -> &'static str {
        match (self.state.as_str(), self.verdict.as_str()) {
            ("failed", _) => "failed",
            (_, "broken") => "a rule breaks",
            (_, "holds") => "rules hold",
            _ => "drawn",
        }
    }
}

/// A line of the change list: `+ state X`, `~ arrow Y`, `- state Z`.
pub fn change_text(line: &autopilot_contracts::stategraph::ChangeLine) -> String {
    let sign = match line.change {
        ChartChange::Added => "+",
        ChartChange::Removed => "\u{2212}",
        ChartChange::Changed => "~",
        ChartChange::Same => " ",
    };
    format!("{sign} {} {}", line.what, line.text)
}

pub fn runs_path(project_id: &str) -> String {
    format!("/api/projects/{project_id}/stategraphs")
}

pub fn run_path(project_id: &str, run_id: &str) -> String {
    format!("/api/projects/{project_id}/stategraphs/{run_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::stategraph::parse_mermaid;

    fn chart() -> Chart {
        parse_mermaid("stateDiagram-v2\n  s0: Idle\n  s1: Paying\n  s2: Paid\n  s3: Failed\n  [*] --> s0\n  s0 --> s1: you pay\n  s1 --> s2: it clears\n  s1 --> s3: it fails\n  s3 --> s0: you retry").unwrap()
    }

    #[test]
    fn states_sit_in_layers_below_the_state_that_leads_to_them() {
        let placed = layout(&chart());
        let y = |label: &str| placed.nodes.iter().find(|node| node.label == label).unwrap().y;
        assert!(y("Idle") < y("Paying") && y("Paying") < y("Paid") && y("Paying") < y("Failed"));
        assert_eq!(y("Paid"), y("Failed"));
    }

    #[test]
    fn no_two_states_in_a_layer_overlap() {
        let placed = layout(&chart());
        for a in &placed.nodes {
            for b in &placed.nodes {
                if a.key != b.key && a.y == b.y {
                    assert!(a.x + a.width <= b.x || b.x + b.width <= a.x, "{} overlaps {}", a.label, b.label);
                }
            }
        }
    }

    #[test]
    fn an_arrow_that_returns_goes_round_the_right_and_ends_at_its_target() {
        let placed = layout(&chart());
        let retry = placed.edges.iter().find(|edge| edge.label.as_deref() == Some("you retry")).unwrap();
        assert_eq!(retry.points.len(), 4);
        let right = placed.nodes.iter().map(|node| node.x + node.width).fold(0.0, f32::max);
        assert!(retry.points[1].0 > right);
        let idle = placed.nodes.iter().find(|node| node.label == "Idle").unwrap();
        assert_eq!(retry.points[3].0, idle.x + idle.width);
        assert!(placed.width > right);
    }

    #[test]
    fn a_forward_arrow_joins_the_bottom_of_its_source_to_the_top_of_its_target() {
        let placed = layout(&chart());
        let pay = placed.edges.iter().find(|edge| edge.label.as_deref() == Some("you pay")).unwrap();
        let idle = placed.nodes.iter().find(|node| node.label == "Idle").unwrap();
        let paying = placed.nodes.iter().find(|node| node.label == "Paying").unwrap();
        assert_eq!(pay.points, vec![(idle.x + idle.width / 2.0, idle.y + NODE_HEIGHT), (paying.x + paying.width / 2.0, paying.y)]);
    }

    #[test]
    fn a_group_surrounds_its_states() {
        let chart = parse_mermaid("stateDiagram-v2\n  state \"Playback\" as r0 {\n    s0: Playing\n    s1: Paused\n    [*] --> s0\n    s0 --> s1: you pause\n  }").unwrap();
        let placed = layout(&chart);
        let group = &placed.groups[0];
        for node in &placed.nodes {
            assert!(group.x < node.x && node.x + node.width < group.x + group.width);
            assert!(group.y < node.y && node.y + NODE_HEIGHT < group.y + group.height);
        }
    }

    #[test]
    fn an_empty_chart_places_nothing_and_a_loop_does_not_hang() {
        assert_eq!(layout(&Chart { kind: autopilot_contracts::stategraph::ChartKind::States, title: None, groups: vec![], nodes: vec![], edges: vec![], legend: vec![] }), Placed::default());
        let looped = parse_mermaid("stateDiagram-v2\n  s0: A\n  [*] --> s0\n  s0 --> s0: again").unwrap();
        assert_eq!(layout(&looped).edges[0].points.len(), 4);
    }

    #[test]
    fn a_contribution_offers_all_three_sides_and_a_single_chart_none() {
        let side = |mermaid: &str| serde_json::json!({ "ref": "x", "mermaid": mermaid });
        let one = autopilot_contracts::stategraph::read_chart(&serde_json::json!({ "title": "T", "head": side("stateDiagram-v2\n  s0: A\n  [*] --> s0") })).unwrap();
        assert!(sides(&one).is_empty());
        assert!(chart_for(&one, Side::Base).is_some());
        let two = autopilot_contracts::stategraph::read_chart(&serde_json::json!({ "title": "T", "base": side("stateDiagram-v2\n  s0: A\n  [*] --> s0"), "head": side("stateDiagram-v2\n  s0: A\n  s1: B\n  [*] --> s0\n  s0 --> s1") })).unwrap();
        assert_eq!(sides(&two), Side::ALL.to_vec());
        assert_eq!(chart_for(&two, Side::Diff).unwrap().nodes.len(), 2);
        assert_eq!(chart_for(&two, Side::Base).unwrap().nodes.len(), 1);
    }

    #[test]
    fn a_rule_that_changed_is_told_in_words() {
        let rule = |base, head| ChartRule { id: "R1".into(), name: "N".into(), sentence: "S".into(), base, head, path: None };
        assert_eq!(rule_line(&rule(Some(RuleOutcome::Holds), Some(RuleOutcome::Breaks))), "R1 now breaks; it held at the base");
        assert_eq!(rule_line(&rule(None, Some(RuleOutcome::Holds))), "R1 holds");
    }

    #[test]
    fn a_change_line_leads_with_its_sign() {
        let line = |change| autopilot_contracts::stategraph::ChangeLine { change, what: "state".into(), text: "Paid".into() };
        assert_eq!(change_text(&line(ChartChange::Added)), "+ state Paid");
        assert_eq!(change_text(&line(ChartChange::Removed)), "\u{2212} state Paid");
    }

    #[test]
    fn a_run_is_titled_by_its_source_and_its_verdict_in_words() {
        let run = RunSummary { state: "drawn".into(), verdict: "broken".into(), source: RunSource { title: Some("Add retries".into()), number: Some(12), ..Default::default() }, ..Default::default() };
        assert_eq!(run.title(), "Add retries (#12)");
        assert_eq!(run.verdict_word(), "a rule breaks");
        assert_eq!(RunSummary { state: "failed".into(), ..Default::default() }.verdict_word(), "failed");
    }
}
