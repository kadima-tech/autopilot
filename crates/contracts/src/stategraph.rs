//! State graphs of the formal-verification plugin: the Mermaid charts and reports the upstream statechart command writes, read into charts, and what a contribution adds, changes or removes against its base.

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use crate::{contract, view};

/// The upstream statechart skill the stategraph agent runs (MIT, Lauren Tan), pinned to one commit of its repository.
pub const UPSTREAM_REPOSITORY: &str = "https://github.com/cursor/plugins";
pub const UPSTREAM_COMMIT: &str = "0a7e681e52d45436846fd182ca728e7d5b5f7435";
pub const UPSTREAM_SCRIPT: &str = "pstack/skills/statechart/scripts/statechart";

/// Longest Mermaid text or report kept per chart side, in bytes.
pub const MAX_CHART_TEXT: usize = 64 * 1024;
pub const MAX_CHARTS: usize = 12;
const MAX_NODES: usize = 400;
const MAX_EDGES: usize = 800;
const MAX_RULES: usize = 40;

#[contract]
pub enum ChartKind {
    /// A TLA+ model's states and the steps between them (`chart.mmd`).
    States,
    /// A Lean 4 theorem's lemma dependencies (`lemmas.mmd`).
    Lemmas,
    /// A Lean 4 proof tree (`proof.mmd`).
    Proof,
}

#[contract(derive(Default))]
pub enum ChartChange {
    #[default]
    Same,
    Added,
    /// At both sides, but it breaks a different set of rules.
    Changed,
    Removed,
}

#[contract(derive(Default))]
pub enum EdgeStyle {
    #[default]
    Solid,
    Dotted,
    Thick,
}

#[contract]
pub enum RuleOutcome {
    Holds,
    Breaks,
    /// TLC stopped or hit its bound before it checked the rule; it may hold or break.
    NotChecked,
}

#[view]
pub struct ChartNode {
    /// Stable across base and head: the labels of its parent states and its own, joined by ` › `.
    pub key: String,
    pub label: String,
    /// The key of the parent state, region or lemma group drawn around it.
    #[contract(optional)]
    pub group: Option<String>,
    /// Mermaid classes: `breaks`, `mayBreak`, `bugPath`, `repeats`, a phase color, or for Lean `target`, `sorry`, `error`, `axiom`, `native`, `doubtPath`, `closed`.
    pub marks: Vec<String>,
    /// A step leads into it from the start (`[*]`).
    pub start: bool,
    pub change: ChartChange,
}

#[view]
pub struct ChartGroup {
    pub key: String,
    pub label: String,
    #[contract(optional)]
    pub parent: Option<String>,
    pub change: ChartChange,
}

#[view]
pub struct ChartEdge {
    /// A node or group key.
    pub from: String,
    pub to: String,
    #[contract(optional)]
    pub label: Option<String>,
    pub style: EdgeStyle,
    pub change: ChartChange,
}

#[view]
pub struct LegendEntry {
    pub text: String,
    pub mark: String,
}

#[view]
pub struct Chart {
    pub kind: ChartKind,
    #[contract(optional)]
    pub title: Option<String>,
    pub groups: Vec<ChartGroup>,
    pub nodes: Vec<ChartNode>,
    pub edges: Vec<ChartEdge>,
    pub legend: Vec<LegendEntry>,
}

#[view]
pub struct PathStep {
    /// What happened, in the operator's words; none for the start state.
    #[contract(optional)]
    pub step: Option<String>,
    pub state: String,
}

#[view]
pub struct BugPath {
    pub rule: String,
    pub steps: Vec<PathStep>,
    /// How the run repeats forever, for a liveness rule.
    #[contract(optional)]
    pub forever: Option<String>,
}

/// What `report.md` says about one TLC run.
#[view]
pub struct TlcReport {
    #[contract(optional)]
    pub states: Option<i64>,
    #[contract(optional)]
    pub steps: Option<i64>,
    /// TLC reached more states than the chart budget, so the chart draws only bug paths.
    pub over_budget: bool,
    pub bugs: Vec<BugPath>,
    pub holds: Vec<String>,
    pub not_checked: Vec<String>,
}

#[view]
pub struct ChartSide {
    /// The commit or branch the chart was drawn at.
    pub reference: String,
    pub chart: Chart,
    /// The Lean proof tree, when the theorem has tactic steps.
    #[contract(optional)]
    pub proof: Option<Chart>,
    #[contract(optional)]
    pub report: Option<TlcReport>,
    /// `report.md` as written, for the reader who wants all of it.
    pub report_text: String,
    pub mermaid: String,
    #[contract(optional)]
    pub exit_code: Option<i64>,
    #[contract(optional)]
    pub seconds: Option<f64>,
}

#[view]
pub struct ChartRule {
    /// `R1`, `R2`, … in the order the model states them.
    pub id: String,
    /// The TLA+ invariant or property name.
    pub name: String,
    /// The rule in the operator's words.
    pub sentence: String,
    #[contract(optional)]
    pub base: Option<RuleOutcome>,
    #[contract(optional)]
    pub head: Option<RuleOutcome>,
    /// The shortest way to break it at the head, else at the base.
    #[contract(optional)]
    pub path: Option<BugPath>,
}

#[view]
pub struct ChangeLine {
    pub change: ChartChange,
    /// `state` or `arrow`.
    pub what: String,
    pub text: String,
}

#[view]
pub struct StategraphChart {
    pub id: String,
    pub repository: String,
    pub title: String,
    /// `tla+` or `lean`.
    pub model_kind: String,
    /// The registered model in `verification/models.json` it draws, if any.
    #[contract(optional)]
    pub model_id: Option<String>,
    pub covers: Vec<String>,
    pub rules: Vec<ChartRule>,
    #[contract(optional)]
    pub base: Option<ChartSide>,
    #[contract(optional)]
    pub head: Option<ChartSide>,
    /// Base and head together, each state, group and arrow marked same, added, changed or removed; none without both sides.
    #[contract(optional)]
    pub diff: Option<Chart>,
    pub changes: Vec<ChangeLine>,
    /// What the model leaves out of the real system.
    pub left_out: String,
    /// Steps the view hides from the chart.
    pub hidden: String,
    /// The command that draws it again.
    pub command: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawRule {
    name: String,
    sentence: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawSide {
    #[serde(rename = "ref")]
    reference: String,
    mermaid: String,
    proof: String,
    report: String,
    exit_code: Option<i64>,
    seconds: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawChart {
    id: String,
    repository: String,
    title: String,
    kind: String,
    model_id: Option<String>,
    covers: Vec<String>,
    rules: Vec<RawRule>,
    base: Option<RawSide>,
    head: Option<RawSide>,
    left_out: String,
    hidden: String,
    command: String,
}

fn decode_regex() -> &'static [Regex; 2] {
    static DECODE: OnceLock<[Regex; 2]> = OnceLock::new();
    DECODE.get_or_init(|| [Regex::new(r"#(\d{1,7});").unwrap(), Regex::new("\u{FB02}\u{B0}\u{B0}(\\d{1,7})\u{B6}\u{DF}").unwrap()])
}

/// Undoes the upstream escapes: `#60;` in labels and `ﬂ°°60¶ß` in titles; a word joiner is dropped.
pub fn decode_label(text: &str) -> String {
    let [label, title] = decode_regex();
    let char_of = |caps: &regex::Captures| caps[1].parse::<u32>().ok().and_then(char::from_u32).map(String::from).unwrap_or_default();
    let once = title.replace_all(text, |caps: &regex::Captures| char_of(caps));
    label.replace_all(&once, |caps: &regex::Captures| char_of(caps)).replace('\u{2060}', "")
}

const KEY_JOIN: &str = " \u{203A} ";
const LEGEND_IDS: [&str; 2] = ["legend", "lg"];

#[derive(Default)]
struct Reader {
    kind: Option<ChartKind>,
    title: Option<String>,
    groups: Vec<(String, ChartGroup)>,
    nodes: Vec<(String, ChartNode)>,
    edges: Vec<(String, String, Option<String>, EdgeStyle)>,
    starts: Vec<String>,
    legend: Vec<(String, String)>,
    classes: Vec<(String, String)>,
    stack: Vec<String>,
}

impl Reader {
    fn in_legend(&self) -> bool {
        self.stack.iter().any(|id| LEGEND_IDS.contains(&id.as_str()))
    }

    fn group_key(&self, label: &str) -> String {
        match self.stack.last().and_then(|id| self.groups.iter().find(|(gid, _)| gid == id)) {
            Some((_, parent)) => format!("{}{KEY_JOIN}{label}", parent.key),
            None => label.to_string(),
        }
    }

    fn open(&mut self, id: &str, label: &str) {
        if !self.in_legend() && !LEGEND_IDS.contains(&id) {
            let key = self.group_key(label);
            let parent = self.stack.last().and_then(|id| self.groups.iter().find(|(gid, _)| gid == id)).map(|(_, group)| group.key.clone());
            self.groups.push((id.to_string(), ChartGroup { key, label: label.to_string(), parent, change: ChartChange::Same }));
        }
        self.stack.push(id.to_string());
    }

    fn node(&mut self, id: &str, label: &str) {
        if self.in_legend() {
            self.legend.push((id.to_string(), label.to_string()));
            return;
        }
        if self.nodes.iter().any(|(nid, _)| nid == id) {
            return;
        }
        let group = self.stack.last().and_then(|gid| self.groups.iter().find(|(id, _)| id == gid)).map(|(_, group)| group.key.clone());
        let key = self.group_key(label);
        self.nodes.push((id.to_string(), ChartNode { key, label: label.to_string(), group, marks: Vec::new(), start: false, change: ChartChange::Same }));
    }

    fn finish(self) -> Result<Chart, String> {
        let kind = self.kind.ok_or("The chart is neither a stateDiagram-v2 nor a flowchart.")?;
        if self.nodes.len() > MAX_NODES || self.edges.len() > MAX_EDGES {
            return Err(format!("The chart has more than {MAX_NODES} states or {MAX_EDGES} arrows."));
        }
        let key_of = |id: &str| -> Option<String> {
            self.nodes.iter().find(|(nid, _)| nid == id).map(|(_, node)| node.key.clone()).or_else(|| self.groups.iter().find(|(gid, _)| gid == id).map(|(_, group)| group.key.clone()))
        };
        let mut nodes: Vec<ChartNode> = Vec::new();
        for (id, mut node) in self.nodes.iter().cloned() {
            node.start = self.starts.contains(&id);
            node.marks = self.classes.iter().filter(|(cid, _)| cid == &id).map(|(_, class)| class.clone()).collect();
            if !nodes.iter().any(|known| known.key == node.key) {
                nodes.push(node);
            }
        }
        let mut edges: Vec<ChartEdge> = Vec::new();
        for (from, to, label, style) in &self.edges {
            let (Some(from), Some(to)) = (key_of(from), key_of(to)) else {
                return Err(format!("An arrow joins {from} and {to}, and one of them is not a state."));
            };
            let edge = ChartEdge { from, to, label: label.clone(), style: *style, change: ChartChange::Same };
            if !edges.contains(&edge) {
                edges.push(edge);
            }
        }
        let legend = self
            .legend
            .iter()
            .map(|(id, text)| LegendEntry { text: text.clone(), mark: self.classes.iter().find(|(cid, _)| cid == id).map(|(_, class)| class.clone()).unwrap_or_default() })
            .collect();
        Ok(Chart { kind, title: self.title, groups: self.groups.into_iter().map(|(_, group)| group).collect(), nodes, edges, legend })
    }
}

fn mermaid_patterns() -> &'static MermaidPatterns {
    static PATTERNS: OnceLock<MermaidPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| MermaidPatterns {
        state_group: Regex::new(r#"^state\s+"(.*)"\s+as\s+([A-Za-z0-9_]+)\s*\{$"#).unwrap(),
        state_arrow: Regex::new(r"^(\[\*\]|[A-Za-z0-9_]+)\s+-->\s+([A-Za-z0-9_]+)(?:\s*:\s*(.*))?$").unwrap(),
        state_node: Regex::new(r"^([A-Za-z0-9_]+)\s*:\s*(.*)$").unwrap(),
        class: Regex::new(r"^class\s+([A-Za-z0-9_,]+)\s+([A-Za-z0-9_]+)$").unwrap(),
        subgraph: Regex::new(r#"^subgraph\s+([A-Za-z0-9_]+)\s*(?:\["(.*)"\])?$"#).unwrap(),
        flow_node: Regex::new(r#"^([A-Za-z0-9_]+)\s*(\[\[|\[\(|\(\[|\(\(|\{\{|\[|\(|\{)"(.*)"(\]\]|\)\]|\]\)|\)\)|\}\}|\]|\)|\})$"#).unwrap(),
        flow_arrow: Regex::new(r#"^([A-Za-z0-9_]+)\s+(-->|-\.->|==>)\s*(?:\|"(.*)"\|\s*)?([A-Za-z0-9_]+)$"#).unwrap(),
    })
}

struct MermaidPatterns {
    state_group: Regex,
    state_arrow: Regex,
    state_node: Regex,
    class: Regex,
    subgraph: Regex,
    flow_node: Regex,
    flow_arrow: Regex,
}

fn front_matter_title(lines: &mut std::iter::Peekable<std::str::Lines<'_>>) -> Option<String> {
    if lines.peek().map(|line| line.trim()) != Some("---") {
        return None;
    }
    lines.next();
    let mut title = None;
    for line in lines.by_ref() {
        let line = line.trim();
        if line == "---" {
            break;
        }
        if let Some(raw) = line.strip_prefix("title:") {
            let raw = raw.trim();
            title = serde_json::from_str::<String>(raw).ok().or_else(|| Some(raw.trim_matches('"').to_string())).map(|title| decode_label(&title));
        }
    }
    title
}

/// Reads the subset of Mermaid the upstream command writes: `stateDiagram-v2` for TLA+ and `flowchart TD` for Lean.
pub fn parse_mermaid(text: &str) -> Result<Chart, String> {
    let patterns = mermaid_patterns();
    let mut lines = text.lines().peekable();
    let mut reader = Reader { title: front_matter_title(&mut lines), ..Reader::default() };
    for raw in lines {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("%%") || line.starts_with("classDef ") || line.starts_with("direction ") || line == "--" {
            continue;
        }
        if reader.kind.is_none() {
            reader.kind = match line {
                "stateDiagram-v2" | "stateDiagram" => Some(ChartKind::States),
                flow if flow.starts_with("flowchart") || flow.starts_with("graph ") => Some(ChartKind::Lemmas),
                _ => return Err(format!("The chart starts with \"{line}\", not a stateDiagram-v2 or flowchart.")),
            };
            continue;
        }
        if let Some(caps) = patterns.class.captures(line) {
            for id in caps[1].split(',') {
                reader.classes.push((id.to_string(), caps[2].to_string()));
            }
            continue;
        }
        if reader.kind == Some(ChartKind::States) {
            if let Some(caps) = patterns.state_group.captures(line) {
                reader.open(&caps[2], &decode_label(&caps[1]));
            } else if line == "}" {
                reader.stack.pop();
            } else if let Some(caps) = patterns.state_arrow.captures(line) {
                let label = caps.get(3).map(|label| decode_label(label.as_str().trim())).filter(|label| !label.is_empty());
                if &caps[1] == "[*]" {
                    reader.starts.push(caps[2].to_string());
                } else {
                    reader.edges.push((caps[1].to_string(), caps[2].to_string(), label, EdgeStyle::Solid));
                }
            } else if let Some(caps) = patterns.state_node.captures(line) {
                reader.node(&caps[1], &decode_label(caps[2].trim()));
            } else {
                return Err(format!("The chart has a line this reader does not know: \"{line}\"."));
            }
        } else if let Some(caps) = patterns.subgraph.captures(line) {
            let label = caps.get(2).map(|label| decode_label(label.as_str())).unwrap_or_else(|| caps[1].to_string());
            reader.open(&caps[1], &label);
        } else if line == "end" {
            reader.stack.pop();
        } else if let Some(caps) = patterns.flow_arrow.captures(line) {
            let style = match &caps[2] {
                "-.->" => EdgeStyle::Dotted,
                "==>" => EdgeStyle::Thick,
                _ => EdgeStyle::Solid,
            };
            let label = caps.get(3).map(|label| decode_label(label.as_str())).filter(|label| !label.is_empty());
            reader.edges.push((caps[1].to_string(), caps[4].to_string(), label, style));
        } else if let Some(caps) = patterns.flow_node.captures(line) {
            let label = caps[3].split("<br/>").map(decode_label).collect::<Vec<_>>().join("\n");
            reader.node(&caps[1], &label);
        } else {
            return Err(format!("The chart has a line this reader does not know: \"{line}\"."));
        }
    }
    reader.finish()
}

/// A Lean proof tree is a flowchart too; it is told apart by the file it came from.
pub fn parse_proof(text: &str) -> Result<Chart, String> {
    let mut chart = parse_mermaid(text)?;
    chart.kind = ChartKind::Proof;
    Ok(chart)
}

fn count(text: &str) -> Option<i64> {
    text.replace(',', "").parse().ok()
}

fn report_patterns() -> &'static [Regex; 4] {
    static PATTERNS: OnceLock<[Regex; 4]> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            Regex::new(r"TLC reached ([\d,]+) states and ([\d,]+) steps").unwrap(),
            Regex::new(r"TLC reached ([\d,]+) states, more than the chart budget").unwrap(),
            Regex::new(r"^## (.+) breaks$").unwrap(),
            Regex::new(r"^\d+\. (.*)$").unwrap(),
        ]
    })
}

/// Reads the rules, state count and shortest bug paths out of a TLA+ `report.md`.
pub fn parse_report(text: &str) -> TlcReport {
    let [reached, over, breaks, step] = report_patterns();
    let mut report = TlcReport { states: None, steps: None, over_budget: false, bugs: Vec::new(), holds: Vec::new(), not_checked: Vec::new() };
    if let Some(caps) = reached.captures(text) {
        report.states = count(&caps[1]);
        report.steps = count(&caps[2]);
    }
    if let Some(caps) = over.captures(text) {
        report.states = count(&caps[1]);
        report.over_budget = true;
    }
    report.over_budget |= text.contains("more states than the chart budget");
    let mut section = "";
    for line in text.lines().map(str::trim) {
        if let Some(caps) = breaks.captures(line) {
            section = "breaks";
            report.bugs.push(BugPath { rule: caps[1].to_string(), steps: Vec::new(), forever: None });
            continue;
        }
        match line {
            "## Rules that hold" => {
                section = "holds";
                continue;
            }
            "## Rules not checked" => {
                section = "unchecked";
                continue;
            }
            _ if line.starts_with("## ") => {
                section = "";
                continue;
            }
            _ => {}
        }
        match section {
            "breaks" => {
                let Some(bug) = report.bugs.last_mut() else { continue };
                if let Some(caps) = step.captures(line) {
                    let entry = &caps[1];
                    let (action, state) = match entry.split_once(": ") {
                        Some((action, state)) if !bug.steps.is_empty() => (Some(action.to_string()), state.to_string()),
                        _ => (None, entry.to_string()),
                    };
                    bug.steps.push(PathStep { step: action, state });
                } else if line.ends_with("forever.") {
                    bug.forever = Some(line.to_string());
                }
            }
            "holds" | "unchecked" if !line.is_empty() && !line.starts_with("After the first break") && !line.starts_with("TLC ") && !line.starts_with("```") => {
                let names = line.split(", ").map(str::to_string);
                if section == "holds" {
                    report.holds.extend(names);
                } else {
                    report.not_checked.extend(names);
                }
                section = "";
            }
            _ => {}
        }
    }
    report
}

impl TlcReport {
    pub fn outcome(&self, rule: &str) -> Option<RuleOutcome> {
        if self.bugs.iter().any(|bug| bug.rule == rule) {
            Some(RuleOutcome::Breaks)
        } else if self.holds.iter().any(|name| name == rule) {
            Some(RuleOutcome::Holds)
        } else if self.not_checked.iter().any(|name| name == rule) {
            Some(RuleOutcome::NotChecked)
        } else {
            None
        }
    }
}

const BREAK_MARKS: [&str; 6] = ["breaks", "mayBreak", "sorry", "error", "axiom", "native"];

fn break_marks(node: &ChartNode) -> BTreeSet<&str> {
    node.marks.iter().map(String::as_str).filter(|mark| BREAK_MARKS.contains(mark)).collect()
}

fn edge_key(edge: &ChartEdge) -> (String, String, String) {
    (edge.from.clone(), edge.to.clone(), edge.label.clone().unwrap_or_default())
}

/// The head with every state, group and arrow marked against the base, and what the base had that the head dropped.
pub fn diff_charts(base: &Chart, head: &Chart) -> Chart {
    let base_nodes: BTreeMap<&str, &ChartNode> = base.nodes.iter().map(|node| (node.key.as_str(), node)).collect();
    let head_keys: BTreeSet<&str> = head.nodes.iter().map(|node| node.key.as_str()).chain(head.groups.iter().map(|group| group.key.as_str())).collect();
    let mut chart = head.clone();
    for node in &mut chart.nodes {
        node.change = match base_nodes.get(node.key.as_str()) {
            None => ChartChange::Added,
            Some(before) if break_marks(before) != break_marks(node) => ChartChange::Changed,
            Some(_) => ChartChange::Same,
        };
    }
    for group in &mut chart.groups {
        if !base.groups.iter().any(|known| known.key == group.key) {
            group.change = ChartChange::Added;
        }
    }
    for group in base.groups.iter().filter(|group| !head_keys.contains(group.key.as_str())) {
        chart.groups.push(ChartGroup { change: ChartChange::Removed, ..group.clone() });
    }
    for node in base.nodes.iter().filter(|node| !head_keys.contains(node.key.as_str())) {
        chart.nodes.push(ChartNode { change: ChartChange::Removed, start: false, ..node.clone() });
    }
    let base_edges: BTreeSet<_> = base.edges.iter().map(edge_key).collect();
    let head_edges: BTreeSet<_> = head.edges.iter().map(edge_key).collect();
    for edge in &mut chart.edges {
        if !base_edges.contains(&edge_key(edge)) {
            edge.change = ChartChange::Added;
        }
    }
    for edge in base.edges.iter().filter(|edge| !head_edges.contains(&edge_key(edge))) {
        chart.edges.push(ChartEdge { change: ChartChange::Removed, ..edge.clone() });
    }
    chart
}

/// One line per state and arrow the head adds, changes or removes; arrows are named by their label, else by their ends.
pub fn change_lines(diff: &Chart) -> Vec<ChangeLine> {
    let label_of = |key: &str| diff.nodes.iter().find(|node| node.key == key).map(|node| node.label.clone()).unwrap_or_else(|| key.rsplit(KEY_JOIN).next().unwrap_or(key).to_string());
    let mut lines: Vec<ChangeLine> = Vec::new();
    for node in diff.nodes.iter().filter(|node| node.change != ChartChange::Same) {
        lines.push(ChangeLine { change: node.change, what: "state".into(), text: node.label.clone() });
    }
    for edge in diff.edges.iter().filter(|edge| edge.change != ChartChange::Same) {
        let text = edge.label.clone().unwrap_or_else(|| format!("{} \u{2192} {}", label_of(&edge.from), label_of(&edge.to)));
        lines.push(ChangeLine { change: edge.change, what: "arrow".into(), text });
    }
    lines.sort_by_key(|line| match line.change {
        ChartChange::Added => 0,
        ChartChange::Changed => 1,
        ChartChange::Removed => 2,
        ChartChange::Same => 3,
    });
    lines
}

fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn slug(text: &str) -> String {
    let slug: String = text.to_lowercase().chars().map(|char| if char.is_ascii_alphanumeric() { char } else { '-' }).collect();
    let slug = slug.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    clip(&slug, 60)
}

fn side(raw: &RawSide, lean: bool) -> Result<ChartSide, String> {
    let mermaid = clip(&raw.mermaid, MAX_CHART_TEXT);
    let chart = parse_mermaid(&mermaid)?;
    let proof = if lean && !raw.proof.trim().is_empty() { Some(parse_proof(&clip(&raw.proof, MAX_CHART_TEXT))?) } else { None };
    let report_text = clip(&raw.report, MAX_CHART_TEXT);
    let report = (!lean && !report_text.trim().is_empty()).then(|| parse_report(&report_text));
    Ok(ChartSide { reference: clip(raw.reference.trim(), 80), chart, proof, report, report_text, mermaid, exit_code: raw.exit_code, seconds: raw.seconds.filter(|seconds| seconds.is_finite() && *seconds >= 0.0) })
}

fn rules(raw: &[RawRule], base: Option<&ChartSide>, head: Option<&ChartSide>) -> Vec<ChartRule> {
    let mut names: Vec<(String, String)> = raw.iter().filter(|rule| !rule.name.trim().is_empty()).map(|rule| (rule.name.trim().to_string(), rule.sentence.trim().to_string())).collect();
    for report in [head, base].into_iter().flatten().filter_map(|side| side.report.as_ref()) {
        for name in report.bugs.iter().map(|bug| &bug.rule).chain(&report.holds).chain(&report.not_checked) {
            if !names.iter().any(|(known, _)| known == name) {
                names.push((name.clone(), String::new()));
            }
        }
    }
    names.truncate(MAX_RULES);
    let outcome = |side: Option<&ChartSide>, name: &str| side.and_then(|side| side.report.as_ref()).and_then(|report| report.outcome(name));
    let path = |side: Option<&ChartSide>, name: &str| side.and_then(|side| side.report.as_ref()).and_then(|report| report.bugs.iter().find(|bug| bug.rule == name).cloned());
    names
        .into_iter()
        .enumerate()
        .map(|(index, (name, sentence))| ChartRule {
            id: format!("R{}", index + 1),
            base: outcome(base, &name),
            head: outcome(head, &name),
            path: path(head, &name).or_else(|| if head.is_none() { path(base, &name) } else { None }),
            sentence: if sentence.is_empty() { name.clone() } else { sentence },
            name,
        })
        .collect()
}

/// One chart from the agent's `stategraph.json`: its Mermaid and reports read, its rules numbered, and its base and head compared.
pub fn read_chart(value: &Value) -> Result<StategraphChart, String> {
    let raw: RawChart = serde_json::from_value(value.clone()).map_err(|error| format!("A chart entry is not readable: {error}"))?;
    let title = raw.title.trim().to_string();
    if title.is_empty() {
        return Err("A chart has no title.".into());
    }
    let lean = raw.kind.trim().eq_ignore_ascii_case("lean");
    let named = |why: String| format!("Chart \"{title}\": {why}");
    let base = raw.base.as_ref().filter(|side| !side.mermaid.trim().is_empty()).map(|raw_side| side(raw_side, lean)).transpose().map_err(named)?;
    let head = raw.head.as_ref().filter(|side| !side.mermaid.trim().is_empty()).map(|raw_side| side(raw_side, lean)).transpose().map_err(named)?;
    if base.is_none() && head.is_none() {
        return Err(named("it has neither a base nor a head chart".into()));
    }
    let diff = match (&base, &head) {
        (Some(base), Some(head)) => Some(diff_charts(&base.chart, &head.chart)),
        _ => None,
    };
    let changes = diff.as_ref().map(change_lines).unwrap_or_default();
    let id = match slug(&raw.id) {
        id if !id.is_empty() => id,
        _ => slug(&format!("{} {title}", raw.repository)),
    };
    Ok(StategraphChart {
        rules: if lean { Vec::new() } else { rules(&raw.rules, base.as_ref(), head.as_ref()) },
        id,
        repository: clip(raw.repository.trim(), 200),
        title: clip(&title, 200),
        model_kind: if lean { "lean".into() } else { "tla+".into() },
        model_id: raw.model_id.map(|id| id.trim().to_string()).filter(|id| !id.is_empty()),
        covers: raw.covers.into_iter().take(50).collect(),
        base,
        head,
        diff,
        changes,
        left_out: clip(raw.left_out.trim(), 2000),
        hidden: clip(raw.hidden.trim(), 2000),
        command: clip(raw.command.trim(), 2000),
    })
}

/// Every readable chart in the agent's list, and why each other one was dropped.
pub fn read_charts(values: &[Value]) -> (Vec<StategraphChart>, Vec<String>) {
    let (mut charts, mut problems) = (Vec::new(), Vec::new());
    for value in values.iter().take(MAX_CHARTS) {
        match read_chart(value) {
            Ok(chart) if !charts.iter().any(|known: &StategraphChart| known.id == chart.id) => charts.push(chart),
            Ok(chart) => problems.push(format!("Chart \"{}\" repeats the id {}.", chart.title, chart.id)),
            Err(problem) => problems.push(problem),
        }
    }
    (charts, problems)
}

impl StategraphChart {
    /// The side the reader sees by default: the head when there is one.
    pub fn current(&self) -> Option<&ChartSide> {
        self.head.as_ref().or(self.base.as_ref())
    }

    /// Rules that break at the head (or at the only side drawn).
    pub fn broken(&self) -> Vec<&ChartRule> {
        self.rules.iter().filter(|rule| if self.head.is_some() { rule.head == Some(RuleOutcome::Breaks) } else { rule.base == Some(RuleOutcome::Breaks) }).collect()
    }

    /// Rules that hold at the base and break at the head: what the contribution broke.
    pub fn newly_broken(&self) -> Vec<&ChartRule> {
        self.rules.iter().filter(|rule| rule.head == Some(RuleOutcome::Breaks) && rule.base != Some(RuleOutcome::Breaks) && self.base.is_some()).collect()
    }

    /// Lean nodes that are not proven: `sorry`, a failing step, a custom axiom or unchecked native code.
    pub fn gaps(&self) -> Vec<&ChartNode> {
        self.current().map(|side| side.chart.nodes.iter().filter(|node| node.marks.iter().any(|mark| ["sorry", "error", "axiom", "native"].contains(&mark.as_str()))).collect()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RATE_LIMITER: &str = include_str!("../tests/fixtures/stategraph/rate-limiter/chart.mmd");
    const RATE_LIMITER_REPORT: &str = include_str!("../tests/fixtures/stategraph/rate-limiter/report.md");
    const RATE_LIMITER_LOCKED: &str = include_str!("../tests/fixtures/stategraph/rate-limiter-locked/chart.mmd");
    const RATE_LIMITER_LOCKED_REPORT: &str = include_str!("../tests/fixtures/stategraph/rate-limiter-locked/report.md");

    #[test]
    fn a_state_chart_reads_its_states_arrows_marks_and_legend() {
        let chart = parse_mermaid(RATE_LIMITER).unwrap();
        assert_eq!(chart.kind, ChartKind::States);
        assert_eq!(chart.title.as_deref(), Some("Rate limiter"));
        let labels: Vec<&str> = chart.nodes.iter().map(|node| node.label.as_str()).collect();
        assert!(labels.contains(&"Two requests read the same count"));
        let start = chart.nodes.iter().find(|node| node.start).unwrap();
        assert_eq!(start.label, "Accepting requests");
        let broken = chart.nodes.iter().find(|node| node.marks.contains(&"breaks".to_string())).unwrap();
        assert_eq!(broken.label, "Too many allowed");
        assert!(chart.edges.iter().any(|edge| edge.label.as_deref() == Some("a second request reads first")));
        assert!(chart.legend.iter().any(|entry| entry.mark == "bugPath"));
        assert!(!chart.nodes.iter().any(|node| node.label.starts_with("Breaks")));
    }

    #[test]
    fn labels_decode_the_upstream_escapes() {
        assert_eq!(decode_label("count #60; 100#59; a#95;b"), "count < 100; a_b");
        assert_eq!(decode_label("A \u{FB02}\u{B0}\u{B0}60\u{B6}\u{DF} B"), "A < B");
    }

    #[test]
    fn nested_states_and_regions_key_by_their_parents() {
        let chart = parse_mermaid(
            "stateDiagram-v2\n  state \"At the same time\" as all {\n    state \"Playback\" as r0 {\n      s0: Playing\n      [*] --> s0\n    }\n    --\n    state \"Volume\" as r1 {\n      s1: Muted\n    }\n  }\n  s0 --> s1: you mute",
        )
        .unwrap();
        let playing = chart.nodes.iter().find(|node| node.label == "Playing").unwrap();
        assert_eq!(playing.key, "At the same time \u{203A} Playback \u{203A} Playing");
        assert_eq!(playing.group.as_deref(), Some("At the same time \u{203A} Playback"));
        assert!(playing.start);
        assert_eq!(chart.groups.len(), 3);
        assert_eq!(chart.edges[0].to, "At the same time \u{203A} Volume \u{203A} Muted");
    }

    #[test]
    fn a_lemma_flowchart_reads_shapes_groups_and_edge_styles() {
        let chart = parse_mermaid(
            "---\ntitle: \"sync - lemmas\"\n---\nflowchart TD\n  subgraph g0 [\"Notes sync\"]\n    n0[\"Merging is commutative<br/>merge_comm\"]\n    n1{{\"Replay keeps order<br/>Unproven gap (sorry)\"}}\n  end\n  n2([\"+3 lemmas\"])\n  n0 ==> n1\n  n0 -.->|\"via def Clock\"| n2\n  subgraph lg [\"Legend\"]\n    lg0[\"Arrows mean uses\"]\n  end\n  classDef sorry fill:#fff\n  class n1 sorry\n  class lg0 note",
        )
        .unwrap();
        assert_eq!(chart.kind, ChartKind::Lemmas);
        assert_eq!(chart.title.as_deref(), Some("sync - lemmas"));
        assert_eq!(chart.nodes.len(), 3);
        assert_eq!(chart.nodes[0].label, "Merging is commutative\nmerge_comm");
        assert_eq!(chart.nodes[1].marks, vec!["sorry"]);
        assert_eq!(chart.edges[0].style, EdgeStyle::Thick);
        assert_eq!(chart.edges[1].style, EdgeStyle::Dotted);
        assert_eq!(chart.edges[1].label.as_deref(), Some("via def Clock"));
        assert_eq!(chart.legend, vec![LegendEntry { text: "Arrows mean uses".into(), mark: "note".into() }]);
    }

    #[test]
    fn an_unknown_line_is_refused_rather_than_drawn_wrong() {
        assert!(parse_mermaid("sequenceDiagram\n  a->>b: hi").is_err());
        assert!(parse_mermaid("stateDiagram-v2\n  s0 --> s1 --> s2").is_err());
    }

    #[test]
    fn a_report_gives_the_state_count_the_bug_path_and_the_rules_that_hold() {
        let report = parse_report(RATE_LIMITER_REPORT);
        assert_eq!(report.states, Some(25));
        assert_eq!(report.steps, Some(38));
        assert_eq!(report.bugs.len(), 1);
        let bug = &report.bugs[0];
        assert_eq!(bug.rule, "NeverOver");
        assert_eq!(bug.steps[0], PathStep { step: None, state: "Accepting requests".into() });
        assert_eq!(bug.steps[2].step.as_deref(), Some("a second request reads first"));
        assert_eq!(report.holds, vec!["NoDeadlock"]);
        assert_eq!(report.outcome("NeverOver"), Some(RuleOutcome::Breaks));
    }

    #[test]
    fn an_over_budget_report_and_unchecked_rules_are_read() {
        let report = parse_report("# Big\n\nTLC reached 1,204 states, more than the chart budget of 500, so the chart draws only the bug paths: 3 states and 2 arrows.\n\n## Rules not checked\nNoLoss, Fenced\nAfter the first break, each TLC run stops at 100,000 distinct states.");
        assert_eq!(report.states, Some(1204));
        assert!(report.over_budget);
        assert_eq!(report.not_checked, vec!["NoLoss", "Fenced"]);
    }

    fn contribution() -> StategraphChart {
        read_chart(&json!({
            "id": "rate-limiter",
            "repository": "notes-api",
            "title": "Rate limiter",
            "kind": "tla+",
            "covers": ["src/limiter.ts"],
            "rules": [{ "name": "NeverOver", "sentence": "A key never gets more than the limit a minute" }],
            "base": { "ref": "main", "mermaid": RATE_LIMITER_LOCKED, "report": RATE_LIMITER_LOCKED_REPORT, "exitCode": 0 },
            "head": { "ref": "3f1c2a0", "mermaid": RATE_LIMITER, "report": RATE_LIMITER_REPORT, "exitCode": 1, "seconds": 3.1 },
            "leftOut": "Several API nodes",
            "command": "statechart RateLimiter.tla --view view.mjs --out out"
        }))
        .unwrap()
    }

    #[test]
    fn a_contribution_marks_what_it_adds_and_the_rule_it_breaks() {
        let chart = contribution();
        let diff = chart.diff.as_ref().unwrap();
        let added = diff.nodes.iter().find(|node| node.label == "Two requests read the same count").unwrap();
        assert_eq!(added.change, ChartChange::Added);
        assert!(diff.edges.iter().any(|edge| edge.label.as_deref() == Some("a second request reads first") && edge.change == ChartChange::Added));
        assert!(chart.changes.iter().any(|line| line.what == "state" && line.change == ChartChange::Added && line.text == "Two requests read the same count"));
        let rule = &chart.rules[0];
        assert_eq!((rule.id.as_str(), rule.base, rule.head), ("R1", Some(RuleOutcome::Holds), Some(RuleOutcome::Breaks)));
        assert_eq!(rule.path.as_ref().unwrap().steps.len(), 6);
        assert_eq!(chart.newly_broken().len(), 1);
        assert!(chart.rules.iter().any(|rule| rule.name == "NoDeadlock" && rule.sentence == "NoDeadlock"));
    }

    #[test]
    fn a_removed_state_and_arrow_stay_in_the_diff() {
        let base = parse_mermaid("stateDiagram-v2\n  s0: Idle\n  s1: Count locked\n  [*] --> s0\n  s0 --> s1: a request arrives").unwrap();
        let head = parse_mermaid("stateDiagram-v2\n  s0: Idle\n  [*] --> s0").unwrap();
        let diff = diff_charts(&base, &head);
        let locked = diff.nodes.iter().find(|node| node.label == "Count locked").unwrap();
        assert_eq!(locked.change, ChartChange::Removed);
        assert_eq!(diff.edges[0].change, ChartChange::Removed);
        let lines = change_lines(&diff);
        assert_eq!(lines.iter().map(|line| (line.what.as_str(), line.text.as_str())).collect::<Vec<_>>(), vec![("state", "Count locked"), ("arrow", "a request arrives")]);
    }

    #[test]
    fn a_state_that_now_breaks_a_rule_is_changed() {
        let base = parse_mermaid("stateDiagram-v2\n  s0: Idle\n  [*] --> s0").unwrap();
        let head = parse_mermaid("stateDiagram-v2\n  s0: Idle\n  [*] --> s0\n  class s0 breaks").unwrap();
        assert_eq!(diff_charts(&base, &head).nodes[0].change, ChartChange::Changed);
    }

    #[test]
    fn a_chart_without_any_side_or_title_is_refused() {
        assert!(read_chart(&json!({ "title": "Empty", "kind": "tla+" })).is_err());
        assert!(read_chart(&json!({ "title": "", "head": { "mermaid": RATE_LIMITER } })).is_err());
        let (charts, problems) = read_charts(&[json!({ "title": "A", "head": { "mermaid": RATE_LIMITER } }), json!({ "title": "A", "head": { "mermaid": RATE_LIMITER } })]);
        assert_eq!((charts.len(), problems.len()), (1, 1));
    }

    #[test]
    fn the_upstream_pin_is_a_full_commit() {
        assert_eq!(UPSTREAM_COMMIT.len(), 40);
        assert!(UPSTREAM_COMMIT.chars().all(|char| char.is_ascii_hexdigit()));
    }
}
