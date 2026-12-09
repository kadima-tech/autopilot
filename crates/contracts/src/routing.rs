//! Model-routing policy (`routing.ts`): node kinds, typed ports, graph
//! validation and the deterministic dry-run evaluator.
//!
//! A node kind is a stable identity plus typed, labelled ports, a declared
//! config schema and its own behaviour. [`RoutingNodeRegistry`] accepts new
//! kinds without a change to the graph, policy or evaluation code. Routing only
//! chooses a model; a kind never runs code or performs a side effect.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::{contract, view};

/* ------------------------------------------------------------------ */
/* Ports, config schema and node kinds                                 */
/* ------------------------------------------------------------------ */

#[contract]
pub enum RoutingPortType {
    Context,
    Model,
}

#[contract]
pub enum RoutingNodeCategory {
    Input,
    Condition,
    Selector,
    Target,
}

#[view]
pub struct RoutingPort {
    pub id: String,
    pub label: String,
    #[contract(rename = "type")]
    pub kind: RoutingPortType,
}

#[view]
pub struct RoutingConfigOption {
    pub value: String,
    pub label: String,
}

#[contract(rename_all = "kebab-case")]
pub enum RoutingConfigFieldKind {
    Text,
    Textarea,
    Number,
    Checkbox,
    Select,
    MultiSelect,
    Models,
    Harnesses,
    Attributes,
}

/// One field of a node's config form. `placeholder` belongs to text-like
/// kinds, `options` to selects and `multiple` to model/harness pickers.
#[view]
pub struct RoutingConfigField {
    pub key: String,
    pub label: String,
    pub kind: RoutingConfigFieldKind,
    #[contract(optional)]
    pub placeholder: Option<String>,
    #[contract(optional)]
    pub options: Option<Vec<RoutingConfigOption>>,
    #[contract(optional)]
    pub multiple: Option<bool>,
    #[contract(optional)]
    pub help: Option<String>,
    #[contract(optional)]
    pub required: Option<bool>,
}

/// One model reference in a node config, for live-catalog validation.
#[view]
pub struct RoutingModelRef {
    pub field: String,
    pub value: String,
}

#[view]
pub struct RoutingSampleTask {
    pub title: String,
    pub objective: String,
    pub risk: String,
    #[contract(optional)]
    pub project_id: Option<String>,
    #[contract(optional)]
    pub tags: Option<Vec<String>>,
}

/// The prompt and task attributes a policy is evaluated against.
#[view]
pub struct RoutingSample {
    pub prompt: String,
    pub task: RoutingSampleTask,
    #[contract(optional)]
    pub attributes: Option<IndexMap<String, String>>,
}

pub type RoutingTaskContext = RoutingSampleTask;

pub fn routing_sample_from_task(prompt: &str, task: RoutingTaskContext) -> RoutingSample {
    RoutingSample { prompt: prompt.to_string(), task, attributes: None }
}

#[view]
pub struct RoutingValueModel {
    pub adapter: String,
    pub model: String,
    pub label: String,
    /// The live list did not settle support; the choice is kept and labelled.
    #[contract(optional)]
    pub unverified: Option<bool>,
}

/// What flows along an edge: the context, or a chosen model.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RoutingValue {
    Context { context: RoutingSample },
    Model(RoutingValueModel),
}

/// One output a node chose.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutingOutput {
    pub port: String,
    pub value: RoutingValue,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RoutingNodeResult {
    /// Outputs the node chose; a routing kind chooses exactly one.
    pub outputs: Vec<RoutingOutput>,
    /// Set by a terminal kind: the model this path resolves to.
    pub terminal: Option<RoutingValueModel>,
}

pub struct RoutingNodeEvaluatorInput<'a> {
    pub config: &'a Map<String, Value>,
    pub value: &'a RoutingValue,
    pub catalog: &'a RoutingCatalog,
}

/// A node kind's behaviour.
pub trait RoutingNodeBehaviour: Send + Sync {
    /// Readable config problems; the engine blocks save/apply on any of them.
    fn validate_config(&self, config: &Map<String, Value>) -> Vec<String>;
    /// Model references this config names, checked against the live catalog.
    fn model_refs(&self, _config: &Map<String, Value>) -> Vec<RoutingModelRef> {
        Vec::new()
    }
    fn evaluate(&self, input: &RoutingNodeEvaluatorInput) -> RoutingNodeResult;
}

/// What the canvas, form and inspector receive; no behaviour crosses the wire.
#[view]
pub struct RoutingNodeKindDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
    pub category: RoutingNodeCategory,
    /// The one entry point of a policy.
    pub start: bool,
    /// A terminal kind resolves a model and has no outputs.
    pub terminal: bool,
    pub inputs: Vec<RoutingPort>,
    pub outputs: Vec<RoutingPort>,
    pub config: Vec<RoutingConfigField>,
}

pub struct RoutingNodeKind {
    pub descriptor: RoutingNodeKindDescriptor,
    pub behaviour: Box<dyn RoutingNodeBehaviour>,
}

impl RoutingNodeKind {
    pub fn id(&self) -> &str {
        &self.descriptor.id
    }
}

/// The one place node kinds are registered. Registration validates identity
/// and ports up front, so a malformed kind fails at startup.
#[derive(Default)]
pub struct RoutingNodeRegistry {
    kinds: IndexMap<String, RoutingNodeKind>,
}

fn kind_id_pattern() -> &'static (Regex, Regex) {
    static PATTERNS: OnceLock<(Regex, Regex)> = OnceLock::new();
    PATTERNS.get_or_init(|| (Regex::new(r"^[a-z][a-z0-9]*(\.[a-z][a-z0-9-]*)+$").unwrap(), Regex::new(r"^[a-z][a-z0-9-]*$").unwrap()))
}

impl RoutingNodeRegistry {
    pub fn register(&mut self, kind: RoutingNodeKind) -> Result<(), String> {
        let (kind_id, port_id) = kind_id_pattern();
        let d = &kind.descriptor;
        if !kind_id.is_match(&d.id) {
            return Err(format!("Node kind \"{}\" must look like \"group.name\" (lowercase, dot-separated).", d.id));
        }
        if self.kinds.contains_key(&d.id) {
            return Err(format!("Node kind \"{}\" is already registered.", d.id));
        }
        if crate::js::trim(&d.label).is_empty() {
            return Err(format!("Node kind \"{}\" needs a label.", d.id));
        }
        if crate::js::trim(&d.description).is_empty() {
            return Err(format!("Node kind \"{}\" needs a description.", d.id));
        }
        if d.terminal && !d.outputs.is_empty() {
            return Err(format!("Node kind \"{}\" is terminal but declares outputs.", d.id));
        }
        if !d.terminal && d.outputs.is_empty() {
            return Err(format!("Node kind \"{}\" must declare an output or be terminal.", d.id));
        }
        if d.start && !d.inputs.is_empty() {
            return Err(format!("Node kind \"{}\" starts a policy but declares inputs.", d.id));
        }
        let mut seen = HashSet::new();
        for port in d.inputs.iter().chain(&d.outputs) {
            if !port_id.is_match(&port.id) {
                return Err(format!("Node kind \"{}\" has an invalid port id \"{}\".", d.id, port.id));
            }
            if crate::js::trim(&port.label).is_empty() {
                return Err(format!("Port \"{}\" on \"{}\" needs a label.", port.id, d.id));
            }
            if !seen.insert(port.id.clone()) {
                return Err(format!("Node kind \"{}\" declares port \"{}\" more than once.", d.id, port.id));
            }
        }
        self.kinds.insert(d.id.clone(), kind);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&RoutingNodeKind> {
        self.kinds.get(id)
    }

    pub fn all(&self) -> impl Iterator<Item = &RoutingNodeKind> {
        self.kinds.values()
    }

    pub fn describe(&self) -> Vec<RoutingNodeKindDescriptor> {
        self.all().map(|kind| kind.descriptor.clone()).collect()
    }
}

/* ------------------------------------------------------------------ */
/* Config helpers                                                      */
/* ------------------------------------------------------------------ */

/// An object, or an empty one.
pub fn config_record(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn config_string(config: &Map<String, Value>, key: &str) -> String {
    config.get(key).and_then(Value::as_str).map(crate::js::trim).unwrap_or_default().to_string()
}

fn config_string_list(config: &Map<String, Value>, key: &str) -> Vec<String> {
    let raw: Vec<String> = match config.get(key) {
        Some(Value::String(text)) => text.split(',').map(str::to_string).collect(),
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    for entry in raw {
        let entry = crate::js::trim(&entry).to_string();
        if !entry.is_empty() && !out.contains(&entry) {
            out.push(entry);
        }
    }
    out
}

#[view]
pub struct RoutingAttribute {
    pub key: String,
    pub value: String,
}

/// `attributes` as a list of `{ key, value }` or an object of key → value.
pub fn config_attributes(config: &Map<String, Value>) -> Vec<RoutingAttribute> {
    match config.get("attributes") {
        Some(Value::Array(items)) => items
            .iter()
            .map(config_record)
            .map(|entry| RoutingAttribute { key: config_string(&entry, "key"), value: config_string(&entry, "value") })
            .filter(|entry| !entry.key.is_empty())
            .collect(),
        Some(Value::Object(map)) => map
            .iter()
            .filter(|(key, _)| !crate::js::trim(key).is_empty())
            .map(|(key, value)| RoutingAttribute {
                key: crate::js::trim(key).to_string(),
                value: match value {
                    Value::String(text) => crate::js::trim(text).to_string(),
                    other => crate::js::to_string(Some(other)).unwrap_or_else(|| "null".to_string()),
                },
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn options(pairs: &[(&str, &str)]) -> Vec<RoutingConfigOption> {
    pairs.iter().map(|(value, label)| RoutingConfigOption { value: value.to_string(), label: label.to_string() }).collect()
}

const ATTRIBUTES: &[(&str, &str)] = &[
    ("prompt", "Prompt"),
    ("task.title", "Task title"),
    ("task.objective", "Task objective"),
    ("task.risk", "Task risk"),
    ("task.project", "Project id"),
    ("task.tags", "Task tags"),
    ("attribute", "Input attribute"),
];

const OPERATORS: &[(&str, &str)] =
    &[("contains", "contains"), ("equals", "equals"), ("startsWith", "starts with"), ("notContains", "does not contain")];

const RISKS: &[(&str, &str)] = &[("low", "Low"), ("medium", "Medium"), ("high", "High"), ("critical", "Critical")];

fn label_of(table: &'static [(&'static str, &'static str)], value: &str) -> Option<&'static str> {
    table.iter().find(|(key, _)| *key == value).map(|(_, label)| *label)
}

fn has_option(table: &[(&str, &str)], value: &str) -> bool {
    table.iter().any(|(key, _)| *key == value)
}

fn secret_key() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)(secret|token|password|api[_-]?key|credential|authorization|bearer)").unwrap())
}

fn no_secrets(config: &Map<String, Value>, kind: &str) -> Vec<String> {
    config
        .keys()
        .filter(|key| secret_key().is_match(key))
        .map(|key| format!("Node {kind} may not store \"{key}\". Jev credentials come from the existing secret store, never from the graph."))
        .collect()
}

/* ------------------------------------------------------------------ */
/* Bundled kinds                                                       */
/* ------------------------------------------------------------------ */

pub const INPUT_CONTEXT: &str = "input.context";
pub const CONDITION_MATCH: &str = "condition.match";
pub const CONDITION_RISK: &str = "condition.risk";
pub const SELECT_JEV: &str = "select.jev";
pub const MODEL_TARGET: &str = "model.target";
pub const FALLBACK: &str = "model.fallback";

fn port(id: &str, label: &str, kind: RoutingPortType) -> RoutingPort {
    RoutingPort { id: id.into(), label: label.into(), kind }
}

fn field(key: &str, label: &str, kind: RoutingConfigFieldKind) -> RoutingConfigField {
    RoutingConfigField {
        key: key.into(),
        label: label.into(),
        kind,
        placeholder: None,
        options: None,
        multiple: None,
        help: None,
        required: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn descriptor(
    id: &str,
    label: &str,
    description: &str,
    category: RoutingNodeCategory,
    start: bool,
    terminal: bool,
    inputs: Vec<RoutingPort>,
    outputs: Vec<RoutingPort>,
    config: Vec<RoutingConfigField>,
) -> RoutingNodeKindDescriptor {
    RoutingNodeKindDescriptor {
        id: id.into(),
        label: label.into(),
        description: description.into(),
        category,
        start,
        terminal,
        inputs,
        outputs,
        config,
    }
}

fn context_ports(outputs: bool) -> Vec<RoutingPort> {
    if outputs {
        vec![port("match", "Match", RoutingPortType::Context), port("no-match", "No match", RoutingPortType::Context)]
    } else {
        vec![port("in", "Context", RoutingPortType::Context)]
    }
}

/// The entry point: prompt and task attributes flow into the policy.
struct InputContext;

impl RoutingNodeBehaviour for InputContext {
    fn validate_config(&self, config: &Map<String, Value>) -> Vec<String> {
        let mut errors = no_secrets(config, INPUT_CONTEXT);
        if crate::js::length(&config_string(config, "prompt")) > 4000 {
            errors.push("Routing prompt must be 4000 characters or fewer.".into());
        }
        errors
    }

    fn evaluate(&self, input: &RoutingNodeEvaluatorInput) -> RoutingNodeResult {
        let RoutingValue::Context { context } = input.value else { return RoutingNodeResult::default() };
        let mut attributes: IndexMap<String, String> =
            config_attributes(input.config).into_iter().map(|attribute| (attribute.key, attribute.value)).collect();
        for (key, value) in context.attributes.iter().flatten() {
            attributes.insert(key.clone(), value.clone());
        }
        let mut context = context.clone();
        context.attributes = Some(attributes);
        RoutingNodeResult {
            outputs: vec![RoutingOutput {
                port: "next".into(),
                value: RoutingValue::Context { context },
                detail: "Loaded the prompt and task attributes.".into(),
            }],
            terminal: None,
        }
    }
}

fn input_context_kind() -> RoutingNodeKind {
    let mut prompt = field("prompt", "Routing prompt", RoutingConfigFieldKind::Textarea);
    prompt.placeholder = Some("Optional extra routing guidance. The dry run uses its own sample prompt.".into());
    prompt.help = Some("Stored with the policy only. It does not start work or call a model.".into());
    let mut attributes = field("attributes", "Default attributes", RoutingConfigFieldKind::Attributes);
    attributes.help = Some("key=value pairs available to a condition's Input attribute.".into());
    RoutingNodeKind {
        descriptor: descriptor(
            INPUT_CONTEXT,
            "Context / input",
            "The prompt and task attributes every rule is evaluated against.",
            RoutingNodeCategory::Input,
            true,
            false,
            vec![],
            vec![port("next", "Context", RoutingPortType::Context)],
            vec![prompt, attributes],
        ),
        behaviour: Box::new(InputContext),
    }
}

fn match_text(actual: &str, operator: &str, expected: &str) -> bool {
    let haystack = actual.to_lowercase();
    let needle = expected.to_lowercase();
    match operator {
        "equals" => haystack == needle,
        "startsWith" => haystack.starts_with(&needle),
        "notContains" => !haystack.contains(&needle),
        _ => haystack.contains(&needle),
    }
}

fn attribute_value(context: &RoutingSample, attribute: &str, key: &str) -> String {
    match attribute {
        "prompt" => context.prompt.clone(),
        "task.title" => context.task.title.clone(),
        "task.objective" => context.task.objective.clone(),
        "task.risk" => context.task.risk.clone(),
        "task.project" => context.task.project_id.clone().unwrap_or_default(),
        "task.tags" => context.task.tags.clone().unwrap_or_default().join(", "),
        "attribute" => context.attributes.as_ref().and_then(|attributes| attributes.get(key)).cloned().unwrap_or_default(),
        _ => String::new(),
    }
}

/// A deterministic condition with two labelled outputs.
struct ConditionMatch;

impl RoutingNodeBehaviour for ConditionMatch {
    fn validate_config(&self, config: &Map<String, Value>) -> Vec<String> {
        let mut errors = no_secrets(config, CONDITION_MATCH);
        if !has_option(ATTRIBUTES, &config_string(config, "attribute")) {
            errors.push("Choose a supported condition attribute.".into());
        }
        if !has_option(OPERATORS, &config_string(config, "operator")) {
            errors.push("Choose a supported condition operator.".into());
        }
        if config_string(config, "value").is_empty() {
            errors.push("A condition needs a value to compare against.".into());
        }
        if config_string(config, "attribute") == "attribute" && config_string(config, "key").is_empty() {
            errors.push("An Input attribute condition needs an attribute key.".into());
        }
        errors
    }

    fn evaluate(&self, input: &RoutingNodeEvaluatorInput) -> RoutingNodeResult {
        let RoutingValue::Context { context } = input.value else { return RoutingNodeResult::default() };
        let attribute = config_string(input.config, "attribute");
        let operator = config_string(input.config, "operator");
        let expected = config_string(input.config, "value");
        let key = config_string(input.config, "key");
        let matched = match_text(&attribute_value(context, &attribute, &key), &operator, &expected);
        let label = label_of(ATTRIBUTES, &attribute).map(str::to_string).unwrap_or(attribute);
        let verb = label_of(OPERATORS, &operator).map(str::to_string).unwrap_or(operator);
        RoutingNodeResult {
            outputs: vec![RoutingOutput {
                port: if matched { "match" } else { "no-match" }.into(),
                value: input.value.clone(),
                detail: if matched { format!("{label} {verb} \"{expected}\".") } else { format!("{label} does not {verb} \"{expected}\".") },
            }],
            terminal: None,
        }
    }
}

fn condition_match_kind() -> RoutingNodeKind {
    let mut attribute = field("attribute", "Attribute", RoutingConfigFieldKind::Select);
    attribute.options = Some(options(ATTRIBUTES));
    attribute.required = Some(true);
    let mut key = field("key", "Attribute key", RoutingConfigFieldKind::Text);
    key.placeholder = Some("complexity".into());
    key.help = Some("Only used when Attribute is Input attribute.".into());
    let mut operator = field("operator", "Operator", RoutingConfigFieldKind::Select);
    operator.options = Some(options(OPERATORS));
    operator.required = Some(true);
    let mut value = field("value", "Value", RoutingConfigFieldKind::Text);
    value.placeholder = Some("refactor".into());
    value.required = Some(true);
    RoutingNodeKind {
        descriptor: descriptor(
            CONDITION_MATCH,
            "Condition",
            "Compare one task attribute. Match and No match are separate outputs.",
            RoutingNodeCategory::Condition,
            false,
            false,
            context_ports(false),
            context_ports(true),
            vec![attribute, key, operator, value],
        ),
        behaviour: Box::new(ConditionMatch),
    }
}

/// Take Match when the task's risk is one of the selected levels.
struct ConditionRisk;

impl RoutingNodeBehaviour for ConditionRisk {
    fn validate_config(&self, config: &Map<String, Value>) -> Vec<String> {
        let mut errors = no_secrets(config, CONDITION_RISK);
        let risks = config_string_list(config, "risks");
        if risks.is_empty() {
            errors.push("Choose at least one risk level.".into());
        }
        if risks.iter().any(|risk| !has_option(RISKS, risk)) {
            errors.push("The risk gate contains an unsupported risk level.".into());
        }
        errors
    }

    fn evaluate(&self, input: &RoutingNodeEvaluatorInput) -> RoutingNodeResult {
        let RoutingValue::Context { context } = input.value else { return RoutingNodeResult::default() };
        let selected = config_string_list(input.config, "risks");
        let risk = &context.task.risk;
        let matched = selected.contains(risk);
        let list = selected.join(", ");
        RoutingNodeResult {
            outputs: vec![RoutingOutput {
                port: if matched { "match" } else { "no-match" }.into(),
                value: input.value.clone(),
                detail: if matched { format!("Risk \"{risk}\" is in {list}.") } else { format!("Risk \"{risk}\" is not in {list}.") },
            }],
            terminal: None,
        }
    }
}

fn condition_risk_kind() -> RoutingNodeKind {
    let mut risks = field("risks", "Risks", RoutingConfigFieldKind::MultiSelect);
    risks.options = Some(options(RISKS));
    risks.required = Some(true);
    risks.help = Some("At least one risk level.".into());
    RoutingNodeKind {
        descriptor: descriptor(
            CONDITION_RISK,
            "Risk gate",
            "Take Match when the task's risk is one of the selected levels.",
            RoutingNodeCategory::Condition,
            false,
            false,
            context_ports(false),
            context_ports(true),
            vec![risks],
        ),
        behaviour: Box::new(ConditionRisk),
    }
}

/// `harness/model`, split at the first slash.
pub fn parse_qualified_model(value: &str) -> Option<(String, String)> {
    let raw = crate::js::trim(value);
    let slash = raw.find('/')?;
    if slash == 0 || slash == raw.len() - 1 {
        return None;
    }
    let adapter = crate::js::trim(&raw[..slash]);
    let model = crate::js::trim(&raw[slash + 1..]);
    if adapter.is_empty() || model.is_empty() {
        return None;
    }
    Some((adapter.to_string(), model.to_string()))
}

fn model_value(catalog: &RoutingCatalog, adapter: &str, model: &str) -> RoutingValueModel {
    let support = model_support(catalog, adapter, model);
    RoutingValueModel {
        adapter: adapter.into(),
        model: model.into(),
        label: model_label(catalog, adapter, model).unwrap_or_else(|| model.to_string()),
        unverified: (support == RoutingModelSupport::Unverified).then_some(true),
    }
}

/// The Jev decision slot: the first eligible model the live catalog reports.
struct SelectJev;

impl RoutingNodeBehaviour for SelectJev {
    fn validate_config(&self, config: &Map<String, Value>) -> Vec<String> {
        let mut errors = no_secrets(config, SELECT_JEV);
        let eligible = config_string_list(config, "eligible");
        if eligible.is_empty() {
            errors.push("A Jev selector needs at least one eligible model.".into());
        }
        for value in &eligible {
            if parse_qualified_model(value).is_none() {
                errors.push(format!("\"{value}\" must name a model as harness/model."));
            }
        }
        errors
    }

    fn model_refs(&self, config: &Map<String, Value>) -> Vec<RoutingModelRef> {
        config_string_list(config, "eligible").into_iter().map(|value| RoutingModelRef { field: "eligible".into(), value }).collect()
    }

    fn evaluate(&self, input: &RoutingNodeEvaluatorInput) -> RoutingNodeResult {
        if !matches!(input.value, RoutingValue::Context { .. }) {
            return RoutingNodeResult::default();
        }
        let mut fallback: Option<RoutingValueModel> = None;
        for value in config_string_list(input.config, "eligible") {
            let Some((adapter, model)) = parse_qualified_model(&value) else { continue };
            let candidate = model_value(input.catalog, &adapter, &model);
            match model_support(input.catalog, &adapter, &model) {
                RoutingModelSupport::Supported => {
                    return RoutingNodeResult {
                        outputs: vec![RoutingOutput {
                            port: "selected".into(),
                            value: RoutingValue::Model(candidate),
                            detail: format!(
                                "Jev slot selected {adapter}/{model} from the eligible list (first supported by the live catalog)."
                            ),
                        }],
                        terminal: None,
                    };
                }
                RoutingModelSupport::Unverified if fallback.is_none() => fallback = Some(candidate),
                _ => {}
            }
        }
        if let Some(fallback) = fallback {
            let detail = format!(
                "Selected {}/{}; the live catalog could not confirm it, so it is unverified.",
                fallback.adapter, fallback.model
            );
            return RoutingNodeResult {
                outputs: vec![RoutingOutput { port: "selected".into(), value: RoutingValue::Model(fallback), detail }],
                terminal: None,
            };
        }
        RoutingNodeResult {
            outputs: vec![RoutingOutput {
                port: "none".into(),
                value: input.value.clone(),
                detail: "No eligible model is reported by the live catalog.".into(),
            }],
            terminal: None,
        }
    }
}

fn select_jev_kind() -> RoutingNodeKind {
    let mut eligible = field("eligible", "Eligible models", RoutingConfigFieldKind::Models);
    eligible.multiple = Some(true);
    eligible.required = Some(true);
    eligible.help = Some("In priority order. A model the live catalog no longer reports blocks save.".into());
    RoutingNodeKind {
        descriptor: descriptor(
            SELECT_JEV,
            "Jev selector",
            "Jev picks a model from the eligible list and the live catalog. No credential is stored in the policy.",
            RoutingNodeCategory::Selector,
            false,
            false,
            context_ports(false),
            vec![port("selected", "Selected", RoutingPortType::Model), port("none", "No eligible model", RoutingPortType::Context)],
            vec![eligible],
        ),
        behaviour: Box::new(SelectJev),
    }
}

/// The terminal that consumes the selector's model value.
struct ModelTarget;

impl RoutingNodeBehaviour for ModelTarget {
    fn validate_config(&self, config: &Map<String, Value>) -> Vec<String> {
        no_secrets(config, MODEL_TARGET)
    }

    fn evaluate(&self, input: &RoutingNodeEvaluatorInput) -> RoutingNodeResult {
        match input.value {
            RoutingValue::Model(model) => RoutingNodeResult { outputs: vec![], terminal: Some(model.clone()) },
            _ => RoutingNodeResult::default(),
        }
    }
}

fn model_target_kind() -> RoutingNodeKind {
    RoutingNodeKind {
        descriptor: descriptor(
            MODEL_TARGET,
            "Model target",
            "Resolves the policy to the model chosen upstream. It has no side effects.",
            RoutingNodeCategory::Target,
            false,
            true,
            vec![port("in", "Model", RoutingPortType::Model)],
            vec![],
            vec![],
        ),
        behaviour: Box::new(ModelTarget),
    }
}

/// The required safety net: a model when no other rule produced one.
struct Fallback;

impl RoutingNodeBehaviour for Fallback {
    fn validate_config(&self, config: &Map<String, Value>) -> Vec<String> {
        let mut errors = no_secrets(config, FALLBACK);
        let value = config_string(config, "model");
        if value.is_empty() {
            errors.push("A fallback needs a model.".into());
        } else if parse_qualified_model(&value).is_none() {
            errors.push(format!("\"{value}\" must name a model as harness/model."));
        }
        errors
    }

    fn model_refs(&self, config: &Map<String, Value>) -> Vec<RoutingModelRef> {
        let value = config_string(config, "model");
        if value.is_empty() {
            vec![]
        } else {
            vec![RoutingModelRef { field: "model".into(), value }]
        }
    }

    fn evaluate(&self, input: &RoutingNodeEvaluatorInput) -> RoutingNodeResult {
        if !matches!(input.value, RoutingValue::Context { .. }) {
            return RoutingNodeResult::default();
        }
        let Some((adapter, model)) = parse_qualified_model(&config_string(input.config, "model")) else {
            return RoutingNodeResult::default();
        };
        RoutingNodeResult { outputs: vec![], terminal: Some(model_value(input.catalog, &adapter, &model)) }
    }
}

fn fallback_kind() -> RoutingNodeKind {
    let mut model = field("model", "Fallback model", RoutingConfigFieldKind::Models);
    model.required = Some(true);
    model.help = Some("Must be in the live catalog.".into());
    RoutingNodeKind {
        descriptor: descriptor(
            FALLBACK,
            "Fallback",
            "A model the policy can always fall back to. Every policy needs one.",
            RoutingNodeCategory::Target,
            false,
            true,
            context_ports(false),
            vec![],
            vec![model],
        ),
        behaviour: Box::new(Fallback),
    }
}

/// Register every v1 kind. A new kind is one more `register` call.
pub fn register_built_in_routing_nodes(registry: &mut RoutingNodeRegistry) -> Result<(), String> {
    for kind in [input_context_kind(), condition_match_kind(), condition_risk_kind(), select_jev_kind(), model_target_kind(), fallback_kind()] {
        registry.register(kind)?;
    }
    Ok(())
}

pub fn create_routing_registry() -> RoutingNodeRegistry {
    let mut registry = RoutingNodeRegistry::default();
    register_built_in_routing_nodes(&mut registry).expect("the built-in routing kinds are well-formed");
    registry
}

/// The registry the control plane serves to every client.
pub fn routing_node_registry() -> &'static RoutingNodeRegistry {
    static REGISTRY: OnceLock<RoutingNodeRegistry> = OnceLock::new();
    REGISTRY.get_or_init(create_routing_registry)
}

pub fn describe_routing_node_kinds(registry: Option<&RoutingNodeRegistry>) -> Vec<RoutingNodeKindDescriptor> {
    registry.unwrap_or_else(|| routing_node_registry()).describe()
}

/* ------------------------------------------------------------------ */
/* Policy and graph                                                    */
/* ------------------------------------------------------------------ */

#[view]
pub struct RoutingPosition {
    pub x: f64,
    pub y: f64,
}

#[view]
pub struct RoutingNode {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub config: Map<String, Value>,
    pub position: RoutingPosition,
}

#[view]
pub struct RoutingEdge {
    pub id: String,
    pub from_node: String,
    pub from_port: String,
    pub to_node: String,
    pub to_port: String,
}

#[view]
pub struct RoutingPolicyDefinition {
    pub name: String,
    pub description: String,
    /// Optional harness account (profile id) this policy is scoped to.
    pub scope_account_id: Option<String>,
    /// Display/selection order within the project.
    pub position: f64,
    pub nodes: Vec<RoutingNode>,
    pub edges: Vec<RoutingEdge>,
}

#[view]
pub struct RoutingPolicy {
    #[contract(flatten)]
    pub definition: RoutingPolicyDefinition,
    pub id: String,
    pub project_id: String,
    pub version: i64,
    #[contract(optional)]
    pub created_at: Option<Option<String>>,
    #[contract(optional)]
    pub updated_at: Option<Option<String>>,
}

/* ------------------------------------------------------------------ */
/* Catalog                                                             */
/* ------------------------------------------------------------------ */

#[view]
pub struct RoutingCatalogModel {
    pub id: String,
    #[contract(optional)]
    pub label: Option<String>,
    #[contract(optional)]
    pub default: Option<bool>,
}

#[view]
pub struct RoutingCatalogEntry {
    pub adapter: String,
    pub status: crate::harness::HarnessModelStatus,
    pub models: Vec<RoutingCatalogModel>,
    #[contract(optional)]
    pub detail: Option<Option<String>>,
}

pub type RoutingCatalog = IndexMap<String, RoutingCatalogEntry>;

#[contract(rename_all = "kebab-case")]
pub enum RoutingModelSupport {
    Supported,
    Unverified,
    Unsupported,
    UnknownHarness,
}

pub fn model_support(catalog: &RoutingCatalog, adapter: &str, model: &str) -> RoutingModelSupport {
    let Some(entry) = catalog.get(adapter) else { return RoutingModelSupport::UnknownHarness };
    if entry.status != crate::harness::HarnessModelStatus::Ok || entry.models.is_empty() {
        return RoutingModelSupport::Unverified;
    }
    if entry.models.iter().any(|candidate| candidate.id == model) {
        RoutingModelSupport::Supported
    } else {
        RoutingModelSupport::Unsupported
    }
}

pub fn model_label(catalog: &RoutingCatalog, adapter: &str, model: &str) -> Option<String> {
    let found = catalog.get(adapter)?.models.iter().find(|candidate| candidate.id == model)?;
    Some(found.label.clone().unwrap_or_else(|| found.id.clone()))
}

pub fn routing_catalog_from_entries(entries: &[RoutingCatalogEntry]) -> RoutingCatalog {
    let mut catalog = RoutingCatalog::new();
    for entry in entries {
        let adapter = crate::js::trim(&entry.adapter);
        if adapter.is_empty() {
            continue;
        }
        catalog.insert(adapter.to_string(), RoutingCatalogEntry { adapter: adapter.to_string(), ..entry.clone() });
    }
    catalog
}

/* ------------------------------------------------------------------ */
/* Validation                                                          */
/* ------------------------------------------------------------------ */

#[view]
pub struct RoutingIssue {
    pub code: String,
    pub message: String,
    #[contract(optional)]
    pub node_id: Option<String>,
    #[contract(optional)]
    pub edge_id: Option<String>,
}

#[view]
pub struct RoutingValidationReport {
    pub ok: bool,
    pub errors: Vec<RoutingIssue>,
    pub warnings: Vec<RoutingIssue>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RoutingValidationOptions {
    pub catalog: RoutingCatalog,
    /// The project's harness assignment; `None` means it has not narrowed the fleet.
    pub allowed_harnesses: Option<Vec<String>>,
    pub scope_account_id: Option<String>,
}

fn issue(code: &str, message: String) -> RoutingIssue {
    RoutingIssue { code: code.into(), message, node_id: None, edge_id: None }
}

fn node_issue(code: &str, message: String, node: &str) -> RoutingIssue {
    RoutingIssue { node_id: Some(node.into()), ..issue(code, message) }
}

fn edge_issue(code: &str, message: String, edge: &str) -> RoutingIssue {
    RoutingIssue { edge_id: Some(edge.into()), ..issue(code, message) }
}

/// `label || fallback`.
fn or<'a>(label: &'a str, fallback: &'a str) -> &'a str {
    if label.is_empty() {
        fallback
    } else {
        label
    }
}

pub fn validate_routing_policy(
    policy: &RoutingPolicyDefinition,
    registry: &RoutingNodeRegistry,
    options: &RoutingValidationOptions,
) -> RoutingValidationReport {
    let mut errors: Vec<RoutingIssue> = Vec::new();
    let mut warnings: Vec<RoutingIssue> = Vec::new();
    let catalog = &options.catalog;
    let allowed = options.allowed_harnesses.as_ref();
    let name = crate::js::trim(&policy.name);

    if name.is_empty() {
        errors.push(issue("name", "A policy needs a name.".into()));
    }
    if crate::js::length(name) > 120 {
        errors.push(issue("name", "A policy name must be 120 characters or fewer.".into()));
    }
    if crate::js::length(&policy.description) > 2000 {
        errors.push(issue("description", "A policy description must be 2000 characters or fewer.".into()));
    }
    if policy.nodes.is_empty() {
        errors.push(issue("empty", "A policy needs at least an input node.".into()));
    }
    if !policy.position.is_finite() {
        errors.push(issue("position", "The policy order must be a number.".into()));
    }

    let mut nodes: IndexMap<&str, &RoutingNode> = IndexMap::new();
    for node in &policy.nodes {
        if crate::js::trim(&node.id).is_empty() {
            errors.push(issue("node-id", "Every node needs an id.".into()));
            continue;
        }
        if nodes.contains_key(node.id.as_str()) {
            errors.push(node_issue("node-duplicate", format!("Node id \"{}\" appears more than once.", node.id), &node.id));
            continue;
        }
        nodes.insert(&node.id, node);
        if crate::js::trim(&node.label).is_empty() {
            errors.push(node_issue("node-label", format!("Node \"{}\" needs a label.", node.id), &node.id));
        }
        let Some(kind) = registry.get(&node.kind) else {
            errors.push(node_issue("node-kind", format!("Node \"{}\" uses unknown node kind \"{}\".", node.id, node.kind), &node.id));
            continue;
        };
        let d = &kind.descriptor;
        let shown = or(&node.label, &d.label);
        for message in kind.behaviour.validate_config(&node.config) {
            errors.push(node_issue("node-config", format!("{shown}: {message}"), &node.id));
        }
        if !node.position.x.is_finite() || !node.position.y.is_finite() {
            errors.push(node_issue("node-position", format!("Node \"{}\" has an invalid position.", or(&node.label, &node.id)), &node.id));
        }
        if d.terminal && policy.edges.iter().any(|edge| edge.from_node == node.id) {
            errors.push(node_issue(
                "terminal-edge",
                format!("{shown} is a final model choice and cannot have outgoing connections."),
                &node.id,
            ));
        }
        if !d.terminal {
            for output in &d.outputs {
                if !policy.edges.iter().any(|edge| edge.from_node == node.id && edge.from_port == output.id) {
                    errors.push(node_issue(
                        "port-unconnected",
                        format!("{shown}'s \"{}\" output is not connected, so a rule can stop without a model.", output.label),
                        &node.id,
                    ));
                }
            }
        }
        for reference in kind.behaviour.model_refs(&node.config) {
            let Some((adapter, model)) = parse_qualified_model(&reference.value) else { continue };
            if let Some(allowed) = allowed {
                if adapter != "scripted" && !allowed.contains(&adapter) {
                    errors.push(node_issue("model-not-allowed", format!("{shown} names {adapter}, which this project has not assigned."), &node.id));
                    continue;
                }
            }
            match model_support(catalog, &adapter, &model) {
                RoutingModelSupport::UnknownHarness => errors.push(node_issue(
                    "model-unknown-harness",
                    format!("{adapter} is not in the live model catalog. Refresh the harness and retry."),
                    &node.id,
                )),
                RoutingModelSupport::Unsupported => {
                    let alternatives =
                        catalog.get(&adapter).map(|entry| entry.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                    let available = if alternatives.is_empty() { String::new() } else { format!(" Available: {alternatives}.") };
                    errors.push(node_issue("model-unsupported", format!("{adapter} does not currently report \"{model}\".{available}"), &node.id));
                }
                RoutingModelSupport::Unverified => warnings.push(node_issue(
                    "model-unverified",
                    format!("{adapter} has no usable live list right now, so {model} is unverified."),
                    &node.id,
                )),
                RoutingModelSupport::Supported => {}
            }
        }
    }

    let mut edge_ids = HashSet::new();
    for edge in &policy.edges {
        if crate::js::trim(&edge.id).is_empty() {
            errors.push(issue("edge-id", "Every connection needs an id.".into()));
        }
        if !edge_ids.insert(edge.id.as_str()) {
            errors.push(edge_issue("edge-duplicate", format!("Connection id \"{}\" appears more than once.", edge.id), &edge.id));
        }
        let Some(from) = nodes.get(edge.from_node.as_str()) else {
            errors.push(edge_issue(
                "edge-node",
                format!("Connection \"{}\" starts at node \"{}\", which does not exist.", edge.id, edge.from_node),
                &edge.id,
            ));
            continue;
        };
        let Some(to) = nodes.get(edge.to_node.as_str()) else {
            errors.push(edge_issue(
                "edge-node",
                format!("Connection \"{}\" ends at node \"{}\", which does not exist.", edge.id, edge.to_node),
                &edge.id,
            ));
            continue;
        };
        let (Some(from_kind), Some(to_kind)) = (registry.get(&from.kind), registry.get(&to.kind)) else { continue };
        let Some(output) = from_kind.descriptor.outputs.iter().find(|port| port.id == edge.from_port) else {
            errors.push(edge_issue(
                "edge-port",
                format!("Connection \"{}\" leaves \"{}\" through an unknown port \"{}\".", edge.id, or(&from.label, &from.kind), edge.from_port),
                &edge.id,
            ));
            continue;
        };
        let Some(input) = to_kind.descriptor.inputs.iter().find(|port| port.id == edge.to_port) else {
            errors.push(edge_issue(
                "edge-port",
                format!("Connection \"{}\" enters \"{}\" through an unknown port \"{}\".", edge.id, or(&to.label, &to.kind), edge.to_port),
                &edge.id,
            ));
            continue;
        };
        let from_shown = or(&from.label, &from_kind.descriptor.label);
        if output.kind != input.kind {
            errors.push(edge_issue(
                "edge-type",
                format!(
                    "Cannot connect {from_shown}'s \"{}\" ({}) to {}'s \"{}\" ({}).",
                    output.label,
                    output.kind.as_str(),
                    or(&to.label, &to_kind.descriptor.label),
                    input.label,
                    input.kind.as_str()
                ),
                &edge.id,
            ));
        }
        if policy.edges.iter().filter(|other| other.from_node == edge.from_node && other.from_port == edge.from_port).count() > 1 {
            errors.push(edge_issue("output-fanout", format!("{from_shown}'s \"{}\" output can only have one connection.", output.label), &edge.id));
        }
    }

    let starts: Vec<&RoutingNode> =
        policy.nodes.iter().filter(|node| registry.get(&node.kind).is_some_and(|kind| kind.descriptor.start)).collect();
    if starts.is_empty() {
        errors.push(issue("start-missing", "A policy needs one Context / input node to start from.".into()));
    }
    if starts.len() > 1 {
        errors.push(issue("start-multiple", "A policy can only have one Context / input node.".into()));
    }

    // Reachability and cycles are properties of the graph, not of a sample.
    let mut adjacency: HashMap<&str, Vec<&str>> = policy.nodes.iter().map(|node| (node.id.as_str(), Vec::new())).collect();
    for edge in &policy.edges {
        if nodes.contains_key(edge.from_node.as_str()) && nodes.contains_key(edge.to_node.as_str()) {
            adjacency.entry(edge.from_node.as_str()).or_default().push(edge.to_node.as_str());
        }
    }
    if starts.len() == 1 {
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([starts[0].id.as_str()]);
        while let Some(id) = queue.pop_front() {
            if !seen.insert(id) {
                continue;
            }
            queue.extend(adjacency.get(id).into_iter().flatten().copied());
        }
        for node in &policy.nodes {
            if !seen.contains(node.id.as_str()) {
                errors.push(node_issue("unreachable", format!("{} is unreachable from Context / input.", or(&node.label, &node.id)), &node.id));
            }
        }
    }

    // Colours: 0 unvisited, 1 on the stack, 2 done.
    fn visit<'a>(id: &'a str, adjacency: &HashMap<&'a str, Vec<&'a str>>, color: &mut HashMap<&'a str, u8>, stack: &mut Vec<&'a str>, cycle: &mut Option<Vec<&'a str>>) {
        if cycle.is_some() {
            return;
        }
        match color.get(id).copied().unwrap_or(0) {
            1 => {
                let at = stack.iter().position(|item| *item == id).unwrap_or(0);
                let mut found = stack[at..].to_vec();
                found.push(id);
                *cycle = Some(found);
                return;
            }
            2 => return,
            _ => {}
        }
        color.insert(id, 1);
        stack.push(id);
        for next in adjacency.get(id).into_iter().flatten() {
            visit(next, adjacency, color, stack, cycle);
        }
        stack.pop();
        color.insert(id, 2);
    }
    let mut color = HashMap::new();
    let mut cycle = None;
    for node in &policy.nodes {
        visit(&node.id, &adjacency, &mut color, &mut Vec::new(), &mut cycle);
    }
    if let Some(cycle) = cycle {
        let labels: Vec<&str> = cycle.iter().map(|id| nodes.get(id).map(|node| or(&node.label, id)).unwrap_or(id)).collect();
        errors.push(issue("cycle", format!("The policy contains a cycle: {}.", labels.join(" → "))));
    }

    let fallbacks = policy.nodes.iter().filter(|node| node.kind == FALLBACK).count();
    if fallbacks == 0 {
        errors.push(issue("fallback-missing", "A policy needs a Fallback node so it can always choose a model.".into()));
    }
    if fallbacks > 1 {
        warnings.push(issue("fallback-multiple", "More than one Fallback is configured; the dry run shows which one a path reaches.".into()));
    }
    if policy.nodes.iter().any(|node| node.config.keys().any(|key| secret_key().is_match(key))) {
        errors.push(issue("secret", "A node config may not contain credentials. Jev credentials come from the existing secret store.".into()));
    }

    RoutingValidationReport { ok: errors.is_empty(), errors, warnings }
}

/* ------------------------------------------------------------------ */
/* Dry run                                                             */
/* ------------------------------------------------------------------ */

#[view]
pub struct RoutingEvaluationStep {
    pub node_id: String,
    pub kind: String,
    pub label: String,
    /// The output the node chose, or `null` for a terminal kind.
    pub port: Option<String>,
    pub port_label: Option<String>,
    pub detail: String,
}

#[contract(rename_all = "kebab-case")]
pub enum RoutingNodeStateKind {
    Taken,
    NotTaken,
}

#[view]
pub struct RoutingNodeState {
    pub node_id: String,
    pub label: String,
    pub state: RoutingNodeStateKind,
    pub detail: String,
}

#[view]
pub struct RoutingDryRun {
    pub ok: bool,
    pub policy_id: String,
    pub policy_name: String,
    pub policy_version: i64,
    pub adapter: Option<String>,
    pub model: Option<String>,
    pub qualified_model: Option<String>,
    pub model_label: Option<String>,
    pub unverified: bool,
    pub path: Vec<RoutingEvaluationStep>,
    pub nodes: Vec<RoutingNodeState>,
    pub errors: Vec<RoutingIssue>,
    pub warnings: Vec<RoutingIssue>,
}

pub fn dry_run_routing_policy(
    policy: &RoutingPolicy,
    registry: &RoutingNodeRegistry,
    sample: &RoutingSample,
    options: &RoutingValidationOptions,
) -> RoutingDryRun {
    let definition = &policy.definition;
    let validation = validate_routing_policy(definition, registry, options);
    let mut base = RoutingDryRun {
        ok: false,
        policy_id: policy.id.clone(),
        policy_name: definition.name.clone(),
        policy_version: policy.version,
        adapter: None,
        model: None,
        qualified_model: None,
        model_label: None,
        unverified: false,
        path: Vec::new(),
        nodes: definition
            .nodes
            .iter()
            .map(|node| RoutingNodeState {
                node_id: node.id.clone(),
                label: or(&node.label, &node.kind).to_string(),
                state: RoutingNodeStateKind::NotTaken,
                detail: "Not on the path the sample took.".into(),
            })
            .collect(),
        errors: validation.errors.clone(),
        warnings: validation.warnings.clone(),
    };
    if !validation.ok {
        return base;
    }
    let Some(start) = definition.nodes.iter().find(|node| registry.get(&node.kind).is_some_and(|kind| kind.descriptor.start)) else {
        return base;
    };
    let nodes: HashMap<&str, &RoutingNode> = definition.nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let mut path = Vec::new();
    let mut taken = HashSet::new();
    let mut current = Some(start);
    let mut value = RoutingValue::Context { context: sample.clone() };
    let mut terminal: Option<RoutingValueModel> = None;
    let limit = definition.nodes.len() + 1;
    let mut step_index = 0;

    while let Some(node) = current.filter(|_| step_index < limit) {
        step_index += 1;
        let Some(kind) = registry.get(&node.kind) else { break };
        taken.insert(node.id.clone());
        let label = or(&node.label, &kind.descriptor.label).to_string();
        let step = |port: Option<String>, port_label: Option<String>, detail: String| RoutingEvaluationStep {
            node_id: node.id.clone(),
            kind: node.kind.clone(),
            label: label.clone(),
            port,
            port_label,
            detail,
        };
        let result = kind.behaviour.evaluate(&RoutingNodeEvaluatorInput { config: &node.config, value: &value, catalog: &options.catalog });
        if let Some(resolved) = result.terminal {
            path.push(step(None, None, format!("Resolved to {}/{}.", resolved.adapter, resolved.model)));
            terminal = Some(resolved);
            break;
        }
        let Some(output) = result.outputs.into_iter().next() else {
            path.push(step(None, None, "The node produced no output, so the policy cannot continue.".into()));
            break;
        };
        let port_label = kind.descriptor.outputs.iter().find(|candidate| candidate.id == output.port).map(|port| port.label.clone());
        let port_label = port_label.unwrap_or_else(|| output.port.clone());
        path.push(step(Some(output.port.clone()), Some(port_label.clone()), output.detail.clone()));
        value = output.value;
        let Some(edge) = definition.edges.iter().find(|candidate| candidate.from_node == node.id && candidate.from_port == output.port) else {
            path.push(step(Some(output.port.clone()), Some(port_label), "This output is not connected, so the path stops here.".into()));
            break;
        };
        current = nodes.get(edge.to_node.as_str()).copied();
    }

    for state in &mut base.nodes {
        if taken.contains(&state.node_id) {
            state.state = RoutingNodeStateKind::Taken;
            state.detail = "Evaluated for this sample.".into();
        }
    }
    base.path = path;
    let Some(terminal) = terminal else {
        base.errors.push(issue("no-model", "The path did not reach a model target or fallback.".into()));
        return base;
    };
    RoutingDryRun {
        ok: true,
        qualified_model: Some(format!("{}/{}", terminal.adapter, terminal.model)),
        adapter: Some(terminal.adapter),
        model: Some(terminal.model),
        model_label: Some(terminal.label),
        unverified: terminal.unverified == Some(true),
        errors: Vec::new(),
        ..base
    }
}

/* ------------------------------------------------------------------ */
/* Project selection                                                   */
/* ------------------------------------------------------------------ */

#[contract]
pub enum RoutingSelectionMode {
    Automatic,
    Policy,
}

#[view]
pub struct RoutingSelection {
    pub mode: RoutingSelectionMode,
    pub policy_id: Option<String>,
    /// Optional harness account (profile id) the policy is scoped to.
    #[contract(optional)]
    pub account_id: Option<Option<String>>,
}

pub fn automatic_routing() -> RoutingSelection {
    RoutingSelection { mode: RoutingSelectionMode::Automatic, policy_id: None, account_id: None }
}

fn trimmed_string(raw: &Map<String, Value>, key: &str) -> Option<String> {
    raw.get(key).and_then(Value::as_str).map(crate::js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

/// Read `project.configuration.routing`, tolerating older/hand-edited shapes.
pub fn project_routing_selection(configuration: &Value) -> RoutingSelection {
    let config = config_record(configuration);
    let raw = config.get("routing").map(config_record).unwrap_or_default();
    let policy = raw.get("mode").and_then(Value::as_str) == Some("policy");
    let policy_id = trimmed_string(&raw, "policyId");
    let account_id = trimmed_string(&raw, "accountId").map(Some);
    match (policy, policy_id) {
        (true, Some(policy_id)) => RoutingSelection { mode: RoutingSelectionMode::Policy, policy_id: Some(policy_id), account_id },
        _ => RoutingSelection { mode: RoutingSelectionMode::Automatic, policy_id: None, account_id },
    }
}

/// A new configuration with the selection written canonically.
pub fn with_project_routing_selection(configuration: &Value, selection: &RoutingSelection) -> Map<String, Value> {
    let mut config = config_record(configuration);
    let routing = match (&selection.mode, &selection.policy_id) {
        (RoutingSelectionMode::Policy, Some(policy_id)) if !policy_id.is_empty() => {
            let mut routing = Map::new();
            routing.insert("mode".into(), json!("policy"));
            routing.insert("policyId".into(), json!(policy_id));
            if let Some(Some(account)) = &selection.account_id {
                if !account.is_empty() {
                    routing.insert("accountId".into(), json!(account));
                }
            }
            Value::Object(routing)
        }
        _ => json!({ "mode": "automatic" }),
    };
    config.insert("routing".into(), routing);
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, kind: &str, config: Value) -> RoutingNode {
        RoutingNode { id: id.into(), kind: kind.into(), label: id.to_uppercase(), config: config_record(&config), position: RoutingPosition { x: 0.0, y: 0.0 } }
    }

    fn edge(id: &str, from: &str, port: &str, to: &str, to_port: &str) -> RoutingEdge {
        RoutingEdge { id: id.into(), from_node: from.into(), from_port: port.into(), to_node: to.into(), to_port: to_port.into() }
    }

    fn catalog() -> RoutingCatalog {
        routing_catalog_from_entries(&[RoutingCatalogEntry {
            adapter: "claude".into(),
            status: crate::harness::HarnessModelStatus::Ok,
            models: vec![RoutingCatalogModel { id: "sonnet".into(), label: Some("Sonnet".into()), default: None }],
            detail: None,
        }])
    }

    fn policy() -> RoutingPolicy {
        RoutingPolicy {
            definition: RoutingPolicyDefinition {
                name: "Default".into(),
                description: String::new(),
                scope_account_id: None,
                position: 0.0,
                nodes: vec![
                    node("in", INPUT_CONTEXT, json!({})),
                    node("risk", CONDITION_RISK, json!({ "risks": ["high", "critical"] })),
                    node("jev", SELECT_JEV, json!({ "eligible": ["claude/sonnet"] })),
                    node("target", MODEL_TARGET, json!({})),
                    node("fallback", FALLBACK, json!({ "model": "claude/sonnet" })),
                ],
                edges: vec![
                    edge("e1", "in", "next", "risk", "in"),
                    edge("e2", "risk", "match", "jev", "in"),
                    edge("e3", "risk", "no-match", "fallback", "in"),
                    edge("e4", "jev", "selected", "target", "in"),
                    edge("e5", "jev", "none", "fallback", "in"),
                ],
            },
            id: "pol".into(),
            project_id: "p".into(),
            version: 1,
            created_at: None,
            updated_at: None,
        }
    }

    #[test]
    fn a_complete_policy_validates_and_dry_runs() {
        let options = RoutingValidationOptions { catalog: catalog(), ..Default::default() };
        let report = validate_routing_policy(&policy().definition, routing_node_registry(), &options);
        assert!(report.ok, "{:?}", report.errors);
        let sample = routing_sample_from_task(
            "go",
            RoutingSampleTask { title: "t".into(), objective: "o".into(), risk: "high".into(), project_id: None, tags: None },
        );
        let run = dry_run_routing_policy(&policy(), routing_node_registry(), &sample, &options);
        assert!(run.ok);
        assert_eq!(run.qualified_model.as_deref(), Some("claude/sonnet"));
        assert_eq!(run.model_label.as_deref(), Some("Sonnet"));
        assert_eq!(run.path.iter().map(|step| step.node_id.as_str()).collect::<Vec<_>>(), vec!["in", "risk", "jev", "target"]);
    }

    #[test]
    fn validation_names_the_problems() {
        let mut broken = policy().definition;
        broken.edges.retain(|edge| edge.id != "e5");
        broken.nodes.push(node("secret", CONDITION_MATCH, json!({ "apiKey": "x" })));
        let report = validate_routing_policy(&broken, routing_node_registry(), &RoutingValidationOptions { catalog: catalog(), ..Default::default() });
        let codes: Vec<&str> = report.errors.iter().map(|issue| issue.code.as_str()).collect();
        assert!(codes.contains(&"port-unconnected"));
        assert!(codes.contains(&"unreachable"));
        assert!(codes.contains(&"secret"));
    }

    #[test]
    fn selection_round_trips() {
        let config = with_project_routing_selection(
            &json!({ "theme": "dark" }),
            &RoutingSelection { mode: RoutingSelectionMode::Policy, policy_id: Some("pol".into()), account_id: Some(Some("acc".into())) },
        );
        assert_eq!(Value::Object(config.clone()), json!({ "theme": "dark", "routing": { "mode": "policy", "policyId": "pol", "accountId": "acc" } }));
        let selection = project_routing_selection(&Value::Object(config));
        assert_eq!(selection.policy_id.as_deref(), Some("pol"));
        assert_eq!(project_routing_selection(&json!({ "routing": { "mode": "policy" } })).mode, RoutingSelectionMode::Automatic);
    }

    fn entry(adapter: &str, status: crate::harness::HarnessModelStatus, models: &[(&str, &str)]) -> RoutingCatalogEntry {
        RoutingCatalogEntry {
            adapter: adapter.into(),
            status,
            models: models.iter().map(|(id, label)| RoutingCatalogModel { id: (*id).into(), label: Some((*label).into()), default: None }).collect(),
            detail: None,
        }
    }

    fn two_harnesses() -> RoutingCatalog {
        use crate::harness::HarnessModelStatus::Ok;
        routing_catalog_from_entries(&[entry("claude", Ok, &[("sonnet", "Claude Sonnet"), ("opus", "Claude Opus")]), entry("codex", Ok, &[("o3", "o3")])])
    }

    fn sample(risk: &str) -> RoutingSample {
        routing_sample_from_task(
            "Refactor the checkout state machine",
            RoutingSampleTask { title: "Refactor checkout".into(), objective: "Remove the duplicated state".into(), risk: risk.into(), project_id: Some("proj_1".into()), tags: None },
        )
    }

    /// Input → condition Match → Jev → model target; No match → fallback.
    fn branched() -> RoutingPolicy {
        let mut policy = policy();
        policy.definition.nodes = vec![
            node("in", INPUT_CONTEXT, json!({})),
            node("cond", CONDITION_MATCH, json!({ "attribute": "task.risk", "operator": "equals", "value": "high" })),
            node("jev", SELECT_JEV, json!({ "eligible": ["claude/opus", "codex/o3"] })),
            node("target", MODEL_TARGET, json!({})),
            node("fallback", FALLBACK, json!({ "model": "claude/sonnet" })),
        ];
        policy.definition.edges = vec![
            edge("e1", "in", "next", "cond", "in"),
            edge("e2", "cond", "match", "jev", "in"),
            edge("e3", "jev", "selected", "target", "in"),
            edge("e4", "cond", "no-match", "fallback", "in"),
            edge("e5", "jev", "none", "fallback", "in"),
        ];
        policy
    }

    fn options(catalog: RoutingCatalog) -> RoutingValidationOptions {
        RoutingValidationOptions { catalog, ..Default::default() }
    }

    fn error_codes(definition: &RoutingPolicyDefinition) -> Vec<String> {
        validate_routing_policy(definition, routing_node_registry(), &options(two_harnesses())).errors.into_iter().map(|issue| issue.code).collect()
    }

    fn path_ids(run: &RoutingDryRun) -> Vec<&str> {
        run.path.iter().map(|step| step.node_id.as_str()).collect()
    }

    #[test]
    fn the_built_in_registry_has_the_v1_kinds() {
        let registry = create_routing_registry();
        let ids: Vec<&str> = registry.all().map(RoutingNodeKind::id).collect();
        assert_eq!(ids, [INPUT_CONTEXT, CONDITION_MATCH, CONDITION_RISK, SELECT_JEV, MODEL_TARGET, FALLBACK]);
        let labels: Vec<&str> = registry.get(CONDITION_MATCH).unwrap().descriptor.outputs.iter().map(|port| port.label.as_str()).collect();
        assert_eq!(labels, ["Match", "No match"]);
        assert!(registry.get(INPUT_CONTEXT).unwrap().descriptor.inputs.is_empty());
        assert!(registry.get(MODEL_TARGET).unwrap().descriptor.terminal);
    }

    struct ProjectGate;

    impl RoutingNodeBehaviour for ProjectGate {
        fn validate_config(&self, config: &Map<String, Value>) -> Vec<String> {
            match config.get("projectId").and_then(Value::as_str) {
                Some(id) if !id.trim().is_empty() => Vec::new(),
                _ => vec!["A project id is required.".into()],
            }
        }

        fn evaluate(&self, input: &RoutingNodeEvaluatorInput) -> RoutingNodeResult {
            let RoutingValue::Context { context } = input.value else { return RoutingNodeResult::default() };
            let wanted = input.config.get("projectId").and_then(Value::as_str);
            let matched = context.task.project_id.as_deref() == wanted;
            let (port, detail) = if matched { ("match", "Same project.") } else { ("no-match", "Different project.") };
            RoutingNodeResult { outputs: vec![RoutingOutput { port: port.into(), value: input.value.clone(), detail: detail.into() }], terminal: None }
        }
    }

    fn project_gate(id: &str) -> RoutingNodeKind {
        let port = |id: &str, label: &str| RoutingPort { id: id.into(), label: label.into(), kind: RoutingPortType::Context };
        RoutingNodeKind {
            descriptor: RoutingNodeKindDescriptor {
                id: id.into(),
                label: "Project gate".into(),
                description: "Proof that a further kind only needs registration.".into(),
                category: RoutingNodeCategory::Condition,
                start: false,
                terminal: false,
                inputs: vec![port("in", "Context")],
                outputs: vec![port("match", "Match"), port("no-match", "No match")],
                config: vec![RoutingConfigField {
                    key: "projectId".into(),
                    label: "Project".into(),
                    kind: RoutingConfigFieldKind::Text,
                    placeholder: None,
                    options: None,
                    multiple: None,
                    help: None,
                    required: Some(true),
                }],
            },
            behaviour: Box::new(ProjectGate),
        }
    }

    #[test]
    fn a_kind_registered_by_the_caller_is_evaluated_with_no_engine_change() {
        let mut own = create_routing_registry();
        own.register(project_gate("condition.project")).unwrap();
        assert_eq!(own.get("condition.project").unwrap().descriptor.label, "Project gate");
        let mut policy = branched();
        policy.definition.nodes[1] = node("cond", "condition.project", json!({ "projectId": "proj_1" }));
        let run = dry_run_routing_policy(&policy, &own, &sample("high"), &options(two_harnesses()));
        assert!(run.ok, "{:?}", run.errors);
        assert_eq!(run.qualified_model.as_deref(), Some("claude/opus"));
        assert_eq!(path_ids(&run), ["in", "cond", "jev", "target"]);
        assert_eq!(run.path[1].port_label.as_deref(), Some("Match"));
        let duplicate = own.register(project_gate(INPUT_CONTEXT)).unwrap_err();
        assert!(duplicate.contains("already registered"), "{duplicate}");
    }

    #[test]
    fn a_match_takes_jev_to_the_first_eligible_live_model_and_a_miss_reaches_the_fallback() {
        let run = dry_run_routing_policy(&branched(), routing_node_registry(), &sample("high"), &options(two_harnesses()));
        assert!(run.ok, "{:?}", run.errors);
        assert_eq!((run.adapter.as_deref(), run.model.as_deref(), run.qualified_model.as_deref()), (Some("claude"), Some("opus"), Some("claude/opus")));
        assert!(!run.unverified);
        assert_eq!(run.path.iter().map(|step| step.label.as_str()).collect::<Vec<_>>(), ["IN", "COND", "JEV", "TARGET"]);
        assert!(run.path[1].detail.contains("high"), "{}", run.path[1].detail);
        assert!(run.path[2].detail.contains("first supported"), "{}", run.path[2].detail);
        assert_eq!(run.nodes.iter().find(|node| node.node_id == "fallback").unwrap().state, RoutingNodeStateKind::NotTaken);
        let miss = dry_run_routing_policy(&branched(), routing_node_registry(), &sample("low"), &options(two_harnesses()));
        assert!(miss.ok, "{:?}", miss.errors);
        assert_eq!(miss.qualified_model.as_deref(), Some("claude/sonnet"));
        assert_eq!(path_ids(&miss), ["in", "cond", "fallback"]);
        assert_eq!(miss.path[1].port_label.as_deref(), Some("No match"));
    }

    #[test]
    fn an_unavailable_live_list_keeps_an_eligible_model_as_unverified() {
        let mut unavailable = entry("claude", crate::harness::HarnessModelStatus::Unavailable, &[]);
        unavailable.detail = Some(Some("not signed in".into()));
        let mut policy = branched();
        policy.definition.nodes[2] = node("jev", SELECT_JEV, json!({ "eligible": ["claude/private-preview"] }));
        let run = dry_run_routing_policy(&policy, routing_node_registry(), &sample("high"), &options(routing_catalog_from_entries(&[unavailable])));
        assert!(run.ok, "{:?}", run.errors);
        assert_eq!(run.qualified_model.as_deref(), Some("claude/private-preview"));
        assert!(run.unverified);
        assert!(run.warnings.iter().any(|warning| warning.code == "model-unverified"));
    }

    #[test]
    fn validation_rejects_a_port_type_mismatch_with_a_readable_reason() {
        let mut policy = branched().definition;
        policy.edges[2] = edge("e3", "jev", "none", "target", "in");
        let report = validate_routing_policy(&policy, routing_node_registry(), &options(two_harnesses()));
        assert!(!report.ok);
        assert!(report.errors.iter().any(|error| error.code == "edge-type"));
        assert!(report.errors.iter().any(|error| regex::Regex::new(r"(?s)Cannot connect.*context.*model").unwrap().is_match(&error.message)), "{:?}", report.errors);
    }

    #[test]
    fn validation_rejects_cycles_unreachable_rules_and_a_missing_fallback() {
        let mut cycle = branched().definition;
        cycle.nodes.push(node("cond2", CONDITION_MATCH, json!({ "attribute": "prompt", "operator": "contains", "value": "x" })));
        cycle.edges.push(edge("e6", "cond", "match", "cond2", "in"));
        cycle.edges.push(edge("e7", "cond2", "match", "cond2", "in"));
        assert!(error_codes(&cycle).contains(&"cycle".to_string()));
        let mut unreachable = branched().definition;
        unreachable.nodes.push(node("orphan", FALLBACK, json!({ "model": "claude/sonnet" })));
        assert!(error_codes(&unreachable).contains(&"unreachable".to_string()));
        let mut no_fallback = branched().definition;
        no_fallback.nodes.retain(|node| node.id != "fallback");
        no_fallback.edges.retain(|edge| edge.to_node != "fallback");
        let report = validate_routing_policy(&no_fallback, routing_node_registry(), &options(two_harnesses()));
        assert!(report.errors.iter().any(|error| error.code == "fallback-missing"), "{:?}", report.errors);
        assert!(report.errors.iter().any(|error| error.message.contains("Fallback")), "{:?}", report.errors);
    }

    #[test]
    fn validation_rejects_invalid_config_unsupported_models_credentials_fanout_and_loose_outputs() {
        let mut invalid = branched().definition;
        invalid.nodes[1] = node("cond", CONDITION_MATCH, json!({ "attribute": "nope", "operator": "contains", "value": "" }));
        invalid.nodes[4] = node("fallback", FALLBACK, json!({ "model": "claude/retired", "token": "secret" }));
        let codes = error_codes(&invalid);
        for code in ["node-config", "model-unsupported", "secret"] {
            assert!(codes.iter().any(|found| found == code), "{code} in {codes:?}");
        }
        let mut twice = branched().definition;
        twice.nodes.push(node("target2", MODEL_TARGET, json!({})));
        twice.edges.push(edge("e6", "jev", "selected", "target2", "in"));
        assert!(error_codes(&twice).contains(&"output-fanout".to_string()));
        let mut dangling = branched().definition;
        dangling.edges.retain(|edge| !(edge.from_node == "cond" && edge.from_port == "no-match"));
        assert!(error_codes(&dangling).contains(&"port-unconnected".to_string()));
    }

    #[test]
    fn model_support_tells_live_unavailable_and_removed_models_apart() {
        let catalog = two_harnesses();
        assert_eq!(model_support(&catalog, "claude", "opus"), RoutingModelSupport::Supported);
        assert_eq!(model_support(&catalog, "claude", "retired"), RoutingModelSupport::Unsupported);
        assert_eq!(model_support(&catalog, "nope", "opus"), RoutingModelSupport::UnknownHarness);
        let errored = routing_catalog_from_entries(&[entry("claude", crate::harness::HarnessModelStatus::Error, &[])]);
        assert_eq!(model_support(&errored, "claude", "opus"), RoutingModelSupport::Unverified);
    }

    #[test]
    fn the_selection_defaults_to_automatic_and_resetting_writes_automatic() {
        assert_eq!(project_routing_selection(&json!({})), automatic_routing());
        let configuration = with_project_routing_selection(
            &json!({ "conventions": "trunk" }),
            &RoutingSelection { mode: RoutingSelectionMode::Policy, policy_id: Some("rpol_1".into()), account_id: Some(Some("profile_1".into())) },
        );
        assert_eq!(Value::Object(with_project_routing_selection(&Value::Object(configuration), &automatic_routing())), json!({ "conventions": "trunk", "routing": { "mode": "automatic" } }));
    }
}
