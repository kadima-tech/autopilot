use serde_json::{json, Value};

use crate::bug_report::{BUG_REPORT_LABEL, BUG_REPORT_MARKER};
use crate::investigate::PROPOSE_ACCESS_COMMAND;
use crate::{contract, js, view, PathSegment};

pub const DISCOVERY_ACCESS_ACTION: &str = "discovery_access";

pub const DISCOVERY_CHOICE_ACTION: &str = "discovery_choice";

pub const DISCOVERY_OPTIONS_MAX: i64 = 6;

pub const DISCOVERY_OPTION_TEXT_MAX: i64 = 2000;

pub const DISCOVERY_OPTIONS_MIN: usize = 2;
pub const DISCOVERY_REPOSITORY_MAX: usize = 200;
pub const DISCOVERY_REPOSITORIES_MAX: usize = 10;
pub const DISCOVERY_PACKAGES_MAX: usize = 8;
pub const DISCOVERY_LIST_MAX: usize = 20;
pub const DISCOVERY_ITEM_MAX: usize = 1000;
pub const DISCOVERY_PACKAGE_TITLE_MAX: usize = 200;
pub const DISCOVERY_PACKAGE_RISK_MAX: usize = 2000;
pub const DISCOVERY_SUMMARY_MAX: usize = 4000;
pub const REPRODUCTION_COMMAND_MAX: usize = 2000;
pub const REPRODUCTION_OUTPUT_MAX: usize = 8000;

pub fn discovery_attention(status: &str) -> Option<(&'static str, &'static str)> {
    match status {
        "blocked" => Some((
            "Discovery blocked · Missing access",
            "The agent could not inspect what it needs. Supply the access, then start the ticket again.",
        )),
        "split_proposed" => Some((
            "Discovery needs a decision",
            "Discovery recommends splitting this ticket. Split it, adjust the split or accept the risk from the ticket.",
        )),
        "options_proposed" => Some((
            "Discovery needs your choice",
            "Discovery found materially different approaches. Choose one in this workstream, or write your own.",
        )),
        "needs_human" => Some((
            "Discovery needs a person",
            "Discovery could not settle this ticket on its own. Proceed anyway from the ticket, or start it again to re-run discovery.",
        )),
        _ => None,
    }
}

pub const DISCOVERY_OPEN_STATUSES: &[&str] = &["blocked", "split_proposed", "needs_human", "options_proposed"];

/// How a failure was observed: an `autopilot investigate run`, a tool call, or a test that fails before the change.
#[contract]
pub enum ReproductionHow {
    Investigate,
    Tool,
    Test,
}

impl ReproductionHow {
    pub fn label(self) -> &'static str {
        match self {
            ReproductionHow::Investigate => "an investigate run",
            ReproductionHow::Tool => "a tool call",
            ReproductionHow::Test => "a test that fails before the change",
        }
    }
}

/// A rough size, as an option states it.
#[contract]
pub enum DiscoveryOptionSize {
    Small,
    Medium,
    Large,
}

pub fn discovery_state_label(status: &str) -> Option<&'static str> {
    Some(match status {
        "discovering" => "Discovering",
        "blocked" => "Needs you · Missing access",
        "proceed" => "Implementing",
        "split_proposed" => "Needs you · Decide how to proceed",
        "risk_accepted" => "Implementing · Risk accepted",
        "split_recorded" => "Split recorded",
        "needs_human" => "Needs you · A person decides",
        "options_proposed" => "Needs you · Choose an approach",
        "option_chosen" => "Implementing · Approach chosen",
        _ => return None,
    })
}

pub const DISCOVERY_WAITING_LABEL: &str = "Needs you · Discovery waits on your approval";

/// One materially different approach discovery found.
#[view]
pub struct DiscoveryOption {
    pub title: String,
    /// What this approach changes.
    pub changes: String,
    /// What a person would still have to do by hand (database operations, console clicks, a
    /// runbook). Empty when nothing.
    pub manual_steps: Vec<String>,
    /// Every repository it touches, by name.
    pub repositories: Vec<String>,
    /// One of [`DiscoveryOptionSize`], as stored.
    pub size: String,
    /// The risk it carries, when it differs from the others.
    pub risk: String,
    /// The user's stated constraints it breaks, quoted as the brief states them.
    pub violates: Vec<String>,
}

/// One option in words, as the workstream's choice card shows it.
#[view]
pub struct DiscoveryOptionCard {
    /// 1-based, the number the user chooses by.
    pub number: i64,
    pub title: String,
    pub size: String,
    pub changes: String,
    /// What is left by hand, or that nothing is.
    pub manual: String,
    /// Whether the option leaves anything for a person to do by hand.
    pub has_manual_steps: bool,
    pub repositories: String,
    pub risk: Option<String>,
    /// The constraints it breaks, or null.
    pub breaks: Option<String>,
}

fn option_size_label(size: &str) -> &'static str {
    match DiscoveryOptionSize::from_wire(size) {
        Some(DiscoveryOptionSize::Small) => "Small",
        Some(DiscoveryOptionSize::Large) => "Large",
        _ => "Medium",
    }
}

pub fn discovery_option_manual_line(option: &DiscoveryOption) -> String {
    if option.manual_steps.is_empty() {
        "No manual steps: nothing is left for a person to do by hand.".to_string()
    } else {
        format!("You would still do by hand: {}", option.manual_steps.join("; "))
    }
}

pub fn discovery_option_violation_line(option: &DiscoveryOption) -> Option<String> {
    (!option.violates.is_empty())
        .then(|| format!("Breaks your constraint: {}", option.violates.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join("; ")))
}

pub fn discovery_option_card(option: &DiscoveryOption, index: usize) -> DiscoveryOptionCard {
    DiscoveryOptionCard {
        number: index as i64 + 1,
        title: option.title.clone(),
        size: option_size_label(&option.size).to_string(),
        changes: format!("Changes: {}", option.changes),
        manual: discovery_option_manual_line(option),
        has_manual_steps: !option.manual_steps.is_empty(),
        repositories: format!(
            "Repositories: {}",
            if option.repositories.is_empty() { "this repository only".to_string() } else { option.repositories.join(", ") }
        ),
        risk: (!option.risk.is_empty()).then(|| format!("Risk: {}", option.risk)),
        breaks: discovery_option_violation_line(option),
    }
}

pub fn discovery_option_text(option: &DiscoveryOption, index: usize) -> String {
    let card = discovery_option_card(option, index);
    let facts = [Some(card.changes), Some(card.manual), Some(card.repositories), card.risk, card.breaks];
    std::iter::once(format!("{}. {} ({})", card.number, card.title, card.size))
        .chain(facts.into_iter().flatten().map(|fact| format!("   {fact}")))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn discovery_choice_brief(options: &[DiscoveryOption], constraints: &[String], option: Option<f64>, text: &str) -> String {
    let chosen = option.and_then(|number| {
        let index = number - 1.0;
        (index >= 0.0 && index.fract() == 0.0).then(|| options.get(index as usize)).flatten().map(|chosen| (number, chosen))
    });
    let mut lines = vec![match chosen {
        Some((number, chosen)) => format!("The user chose option {}:\n{}", crate::js::number(number), discovery_option_text(chosen, number as usize - 1)),
        None => format!("The user chose none of the listed options and wrote their own approach:\n{text}"),
    }];
    if chosen.is_some() && !text.is_empty() {
        lines.push(format!("The user added: {text}"));
    }
    if !constraints.is_empty() {
        lines.push(format!("Their constraints still hold: {}", constraints.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join("; ")));
    }
    lines.push("Implement this approach as the ticket's plan. Do not run discovery again and do not record another recommendation. If it turns out it cannot be done this way, say so and stop rather than switching to another approach.".into());
    lines.join("\n\n")
}

pub fn discovery_choice_problem(options: &[DiscoveryOption], option: Option<i64>, text: Option<&str>) -> Option<String> {
    let Some(option) = option else {
        return text.map(crate::js::trim).filter(|text| !text.is_empty()).is_none().then(|| "Choose one of the approaches, or write your own.".to_string());
    };
    (option < 1 || option > options.len() as i64).then(|| format!("There is no option {option}; choose 1 to {}.", options.len()))
}

pub fn discovery_choice(options: &[DiscoveryOption], option: Option<i64>, text: Option<&str>, decided_by: &str, decided_at: &str) -> ProjectTaskDiscoveryChoice {
    let chosen = option.filter(|option| *option >= 1).and_then(|option| options.get(option as usize - 1).map(|chosen| (option, chosen)));
    ProjectTaskDiscoveryChoice {
        option: chosen.map(|(option, _)| option),
        title: chosen.map_or_else(|| "Your own approach".to_string(), |(_, chosen)| chosen.title.clone()),
        text: text.map(crate::js::trim).unwrap_or_default().to_string(),
        decided_by: decided_by.to_string(),
        decided_at: decided_at.to_string(),
    }
}

pub fn discovery_choice_line(option: Option<&str>, title: &str, text: &str) -> String {
    let Some(option) = option else { return format!("Your own approach: {text}") };
    let head = format!("{option}. {title}");
    if text.is_empty() {
        head
    } else {
        format!("{head} — {text}")
    }
}

/// One work package in a split, with the risk it removes.
#[contract]
pub struct DiscoveryPackageInput {
    #[contract(trim, min = 1, max = DISCOVERY_PACKAGE_TITLE_MAX)]
    pub title: String,
    #[contract(trim, min = 1, max = DISCOVERY_PACKAGE_RISK_MAX)]
    pub risk: String,
}

/// A work package as the ticket keeps it.
#[view]
pub struct DiscoveryPackage {
    pub title: String,
    /// The risk this package removes.
    pub risk: String,
    /// The repository this package targets, when discovery named one.
    #[contract(optional)]
    pub repo_id: Option<String>,
    #[contract(optional)]
    pub repo_name: Option<String>,
}

/// A recorded reproduction: what showed the failure, and later what showed it gone.
#[view]
pub struct ProjectTaskReproduction {
    /// One of [`ReproductionHow`].
    pub how: String,
    /// The investigation target (or computer) it ran on, for an investigate run.
    pub target: Option<String>,
    /// What was run; the hand-off runs the same thing again.
    pub command: String,
    /// The output that showed the failure, before the change.
    pub before: String,
    /// The same reproduction's output after the change; null until the hand-off.
    pub after: Option<String>,
    pub proved_at: Option<String>,
}

/// What the user chose among the options: one of them, or their own approach.
#[view]
pub struct ProjectTaskDiscoveryChoice {
    /// The chosen option's number (1-based); null when the user wrote their own approach.
    pub option: Option<i64>,
    /// The chosen option's title, or "Your own approach".
    pub title: String,
    /// What the user wrote: their own approach, or a note beside an option.
    pub text: String,
    pub decided_by: String,
    pub decided_at: String,
}

/// What the user decided on an open split, by whom and when.
#[view]
pub struct ProjectTaskDiscoveryDecision {
    pub kind: String,
    pub decided_by: String,
    pub decided_at: String,
    /// The risks the user accepted; empty for a split.
    pub accepted: Vec<String>,
    /// The packages recorded as tickets; empty when the risk was accepted.
    pub packages: Vec<DiscoveryPackage>,
    /// The tickets the split created, in package order.
    pub created_task_ids: Vec<String>,
}

/// A ticket's discovery result, as the board and the ticket page read it.
#[view]
pub struct ProjectTaskDiscovery {
    pub status: String,
    pub inspected: Vec<String>,
    pub could_not_inspect: Vec<String>,
    pub risks: Vec<String>,
    pub summary: String,
    pub recommendation: Option<String>,
    pub missing_access: Option<String>,
    pub asked: Vec<String>,
    pub unrequestable: Option<String>,
    /// What the run tried before it blocked, so the user sees more than a name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<String>,
    pub packages: Vec<DiscoveryPackage>,
    pub bug: bool,
    pub reproduction: Option<ProjectTaskReproduction>,
    pub decision: Option<ProjectTaskDiscoveryDecision>,
    pub options: Vec<DiscoveryOption>,
    pub constraints: Vec<String>,
    pub choice: Option<ProjectTaskDiscoveryChoice>,
    pub workstream_id: Option<String>,
    pub updated_at: String,
    pub failed: bool,
    pub label: String,
    pub open: bool,
}

impl ProjectTaskDiscovery {
    pub fn stored(&self) -> Value {
        let mut value = serde_json::to_value(self).expect("a discovery serialises");
        if let Some(map) = value.as_object_mut() {
            map.shift_remove("label");
            map.shift_remove("open");
        }
        value
    }
}

pub fn fresh_discovery(status: &str, workstream_id: Option<&str>, bug: bool, updated_at: &str) -> ProjectTaskDiscovery {
    ProjectTaskDiscovery {
        status: status.to_string(),
        inspected: Vec::new(),
        could_not_inspect: Vec::new(),
        risks: Vec::new(),
        summary: String::new(),
        recommendation: None,
        missing_access: None,
        asked: Vec::new(),
        unrequestable: None,
        tried: Vec::new(),
        packages: Vec::new(),
        bug,
        reproduction: None,
        decision: None,
        options: Vec::new(),
        constraints: Vec::new(),
        choice: None,
        workstream_id: workstream_id.map(str::to_string),
        updated_at: updated_at.to_string(),
        failed: false,
        label: discovery_state_label(status).unwrap_or("undefined").to_string(),
        open: DISCOVERY_OPEN_STATUSES.contains(&status),
    }
}

fn quoted(items: &[String]) -> String {
    items.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join("; ")
}

fn non_empty(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

pub fn reproduction_source(reproduction: &ProjectTaskReproduction) -> String {
    let how = ReproductionHow::from_wire(&reproduction.how).map_or("undefined", ReproductionHow::label);
    match non_empty(&reproduction.target) {
        Some(target) => format!("{how} on {target}"),
        None => how.to_string(),
    }
}

pub fn reproduction_after_problem(reproduction: &ProjectTaskReproduction, after: Option<&str>) -> Option<String> {
    let output = crate::js::trim(after.unwrap_or_default());
    if output.is_empty() {
        return Some(format!(
            "Discovery reproduced the failure with `{}`. Run that same reproduction again and pass its output with --reproduced (or --reproduced-file), so the pull request shows it passing.",
            reproduction.command
        ));
    }
    if output == crate::js::trim(&reproduction.before) {
        return Some("The reproduction's output is the same as when it failed, so it does not show the failure gone. Fix it, run the reproduction again and pass the new output.".into());
    }
    None
}

fn fenced(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}\n{}\n{fence}", crate::js::trim(text))
}

pub fn reproduction_handoff(reproduction: &ProjectTaskReproduction, after: &str) -> String {
    [
        "## Reproduction".to_string(),
        format!("Reproduced with {}:", reproduction_source(reproduction)),
        fenced(&reproduction.command),
        "**Before the change**".into(),
        fenced(&reproduction.before),
        "**After the change**".into(),
        fenced(after),
    ]
    .join("\n\n")
}

pub fn discovery_message(discovery: &ProjectTaskDiscovery) -> String {
    let status = discovery.status.as_str();
    let mut lines = vec![format!("Discovery · {}", discovery_state_label(status).unwrap_or("undefined"))];
    if !discovery.summary.is_empty() {
        lines.push(discovery.summary.clone());
    }
    if status == "blocked" {
        lines.push(format!("Missing access: {}", discovery.missing_access.as_deref().unwrap_or("not named")));
        if !discovery.tried.is_empty() {
            lines.push(format!("Tried: {}", discovery.tried.join("; ")));
        }
        if !discovery.asked.is_empty() {
            lines.push(format!("Asked for: {}", discovery.asked.join("; ")));
        }
        if let Some(unrequestable) = non_empty(&discovery.unrequestable) {
            lines.push(format!("No access request can give it: {unrequestable}"));
        }
        lines.push("The run waits for your answer. No recommendation is recorded and nothing is implemented until it can inspect.".into());
    }
    if let Some(reproduction) = &discovery.reproduction {
        lines.push(format!("Reproduced with {}: {}", reproduction_source(reproduction), reproduction.command));
    } else if discovery.bug && status == "blocked" {
        lines.push("The failure could not be reproduced without that access.".into());
    }
    for (label, items) in [("Inspected", &discovery.inspected), ("Could not inspect", &discovery.could_not_inspect), ("Risks", &discovery.risks)] {
        if !items.is_empty() {
            lines.push(format!("{label}: {}", items.join("; ")));
        }
    }
    if status == "split_proposed" {
        lines.push("Recommendation: split into work packages. Implementation is paused.".into());
        lines.extend(discovery.packages.iter().enumerate().map(|(index, package)| format!("{}. {} — removes: {}", index + 1, package.title, package.risk)));
        lines.push("Open the ticket to split as suggested, adjust the split, or accept the risk and proceed.".into());
    }
    if !discovery.options.is_empty() {
        if !discovery.constraints.is_empty() {
            lines.push(format!("Your constraints: {}", quoted(&discovery.constraints)));
        }
        lines.push(
            if status == "options_proposed" { "Approaches to choose from. Implementation is paused until you choose." } else { "Approaches discovery found:" }.into(),
        );
        lines.extend(discovery.options.iter().enumerate().map(|(index, option)| discovery_option_text(option, index)));
    }
    if let Some(choice) = &discovery.choice {
        let option = choice.option.map(|option| option.to_string());
        lines.push(format!("Chosen: {}", discovery_choice_line(option.as_deref(), &choice.title, &choice.text)));
    }
    lines.join("\n")
}

pub fn ticket_is_bug(labels: Option<&Value>, objective: Option<&Value>) -> bool {
    if objective.and_then(Value::as_str).is_some_and(|objective| objective.contains(BUG_REPORT_MARKER)) {
        return true;
    }
    let Some(Value::Array(labels)) = labels else { return false };
    labels.iter().any(|label| {
        let name = label.as_str().or_else(|| label.get("name").and_then(Value::as_str)).unwrap_or("");
        name.to_lowercase().split(|c: char| !c.is_ascii_lowercase()).any(|word| [BUG_REPORT_LABEL, "defect", "regression"].contains(&word))
    })
}

pub const DISCOVERY_RECORD_COMMAND: &str = "autopilot discovery record";
pub const DISCOVERY_WAIT_COMMAND: &str = "autopilot discovery wait";
pub const REPO_FIND_COMMAND: &str = "autopilot repo find";
pub const REPO_LINK_COMMAND: &str = "autopilot repo link";

const CONSTRAINTS_HEADING: &str = "## Constraints you stated\n";

pub fn user_constraints(objective: &str) -> Vec<String> {
    let start = if objective.starts_with(CONSTRAINTS_HEADING) {
        Some(0)
    } else {
        objective.find(&format!("\n\n{CONSTRAINTS_HEADING}")).map(|at| at + 2)
    };
    let Some(start) = start else { return Vec::new() };
    let body = &objective[start + CONSTRAINTS_HEADING.len()..];
    let section = &body[..body.find("\n\n## ").unwrap_or(body.len())];
    section
        .split('\n')
        .filter_map(|line| {
            let line = js::trim(line);
            let inner = line.strip_prefix("- \"")?.strip_suffix('"')?;
            (!inner.contains('\n') && !inner.contains('\r')).then(|| js::trim(inner).to_string())
        })
        .filter(|constraint| !constraint.is_empty())
        .collect()
}

pub fn with_user_constraints(objective: &str, constraints: &[String]) -> String {
    let (start, heading) = if objective.starts_with(CONSTRAINTS_HEADING) {
        (Some(0), 0)
    } else {
        (objective.find(&format!("\n\n{CONSTRAINTS_HEADING}")), 2)
    };
    let stripped = match start {
        Some(start) => {
            let body = start + heading + CONSTRAINTS_HEADING.len();
            let end = objective[body..].find("\n\n## ").map_or(objective.len(), |at| body + at);
            format!("{}{}", &objective[..start], &objective[end..])
        }
        None => objective.to_string(),
    };
    let base = js::trim(&stripped);
    let quoted: Vec<String> =
        constraints.iter().map(|constraint| constraint.split(js::is_whitespace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")).filter(|c| !c.is_empty()).collect();
    if quoted.is_empty() {
        return base.to_string();
    }
    let mut lines = vec![
        CONSTRAINTS_HEADING.trim_end_matches('\n').to_string(),
        String::new(),
        "The user stated these. They hold for every approach; an approach that breaks one is the user's call, never yours.".to_string(),
        String::new(),
    ];
    lines.extend(quoted.iter().map(|constraint| format!("- \"{constraint}\"")));
    let section = lines.join("\n");
    if base.is_empty() {
        section
    } else {
        format!("{base}\n\n{section}")
    }
}

/// One approach, as the agent records it among the options.
#[contract]
pub struct DiscoveryOptionInput {
    #[contract(trim, min = 1, max = DISCOVERY_PACKAGE_TITLE_MAX)]
    pub title: String,
    #[contract(trim, min = 1, max = DISCOVERY_OPTION_TEXT_MAX as usize)]
    pub changes: String,
    #[contract(max = DISCOVERY_LIST_MAX, items(trim, min = 1, max = DISCOVERY_ITEM_MAX), default)]
    pub manual_steps: Vec<String>,
    #[contract(max = DISCOVERY_REPOSITORIES_MAX, items(trim, min = 1, max = DISCOVERY_REPOSITORY_MAX), default)]
    pub repositories: Vec<String>,
    pub size: DiscoveryOptionSize,
    #[contract(trim, max = DISCOVERY_OPTION_TEXT_MAX as usize, default)]
    pub risk: String,
    #[contract(max = DISCOVERY_LIST_MAX, items(trim, min = 1, max = DISCOVERY_ITEM_MAX), default)]
    pub violates: Vec<String>,
}

/// How the agent observed the failure.
#[contract]
pub struct ReproductionInput {
    pub how: ReproductionHow,
    #[contract(trim, max = DISCOVERY_ITEM_MAX)]
    pub target: Option<String>,
    #[contract(trim, min = 1, max = REPRODUCTION_COMMAND_MAX)]
    pub command: String,
    #[contract(trim, min = 1, max = REPRODUCTION_OUTPUT_MAX)]
    pub observed: String,
}

#[contract]
pub enum DiscoveryRecommendation {
    Proceed,
    Split,
    Options,
    Blocked,
}

/// What the engineering agent records with `autopilot discovery record`.
#[contract]
pub struct DiscoveryRecordInput {
    pub recommendation: DiscoveryRecommendation,
    #[contract(trim, max = DISCOVERY_SUMMARY_MAX, default)]
    pub summary: String,
    #[contract(max = DISCOVERY_LIST_MAX, items(trim, min = 1, max = DISCOVERY_ITEM_MAX), default)]
    pub inspected: Vec<String>,
    #[contract(max = DISCOVERY_LIST_MAX, items(trim, min = 1, max = DISCOVERY_ITEM_MAX), default)]
    pub could_not_inspect: Vec<String>,
    #[contract(max = DISCOVERY_LIST_MAX, items(trim, min = 1, max = DISCOVERY_ITEM_MAX), default)]
    pub risks: Vec<String>,
    #[contract(trim, max = DISCOVERY_ITEM_MAX)]
    pub missing_access: Option<String>,
    /// For a block without an access request: why no `autopilot investigate request` can give the access.
    #[contract(trim, max = DISCOVERY_ITEM_MAX)]
    pub unrequestable: Option<String>,
    /// For a block: each thing tried before blocking (a search, a read, a command) and what it returned.
    #[contract(max = DISCOVERY_LIST_MAX, items(trim, min = 1, max = DISCOVERY_ITEM_MAX))]
    pub tried: Option<Vec<String>>,
    /// For a block on a missing command-line tool: which user-space install was tried (where, from what) and why it failed.
    #[contract(trim, max = DISCOVERY_ITEM_MAX)]
    pub install_attempt: Option<String>,
    #[contract(max = DISCOVERY_PACKAGES_MAX, default)]
    pub packages: Vec<DiscoveryPackageInput>,
    #[contract(max = DISCOVERY_OPTIONS_MAX as usize, default)]
    pub options: Vec<DiscoveryOptionInput>,
    pub reproduction: Option<ReproductionInput>,
}

/// What the ticket's discovery holds when a record is checked against it.
#[view]
pub struct DiscoveryRecordContext {
    pub constraints: Vec<String>,
    pub asked: Vec<String>,
    pub bug: bool,
    /// The run may request access, so a block must follow a request.
    pub can_ask: bool,
}

pub fn discovery_record_block(applies: bool, current: Option<(&str, &str)>) -> Option<String> {
    if !applies {
        return Some("Discovery applies to engineering tickets only; this run is not on one.".into());
    }
    match current {
        Some(("discovering", _)) => None,
        Some((_, label)) => Some(format!("Discovery is already recorded ({label}). It is recorded once per run.")),
        None => Some("Discovery has not started on this ticket.".into()),
    }
}

fn constraint_key(text: &str) -> String {
    let text = js::trim(text);
    let text = text.strip_prefix('"').unwrap_or(text);
    text.strip_suffix('"').unwrap_or(text).to_lowercase()
}

pub fn discovery_options_problem(options: &[DiscoveryOptionInput], constraints: &[String]) -> Option<String> {
    if options.len() < DISCOVERY_OPTIONS_MIN {
        return Some("Options need at least two materially different approaches. With one clear approach, record proceed.".into());
    }
    let known: Vec<String> = constraints.iter().map(|c| c.to_lowercase()).collect();
    options.iter().enumerate().find_map(|(index, option)| {
        let unknown = option.violates.iter().find(|c| !known.contains(&constraint_key(c)))?;
        Some(if constraints.is_empty() {
            format!("Option {} says it breaks \"{unknown}\", but the brief states no constraints. Leave violates empty and say it in risk instead.", index + 1)
        } else {
            format!(
                "Option {} says it breaks \"{unknown}\", which is not one of the user's constraints. Quote the constraint exactly as the brief states it: {}.",
                index + 1,
                quoted(constraints)
            )
        })
    })
}

pub fn normalized_violations(option: &DiscoveryOptionInput, constraints: &[String]) -> Vec<String> {
    option
        .violates
        .iter()
        .map(|c| {
            let key = constraint_key(c);
            constraints.iter().rev().find(|known| known.to_lowercase() == key).unwrap_or(c).clone()
        })
        .collect()
}

pub fn discovery_option(option: &DiscoveryOptionInput, constraints: &[String]) -> DiscoveryOption {
    DiscoveryOption {
        title: option.title.clone(),
        changes: option.changes.clone(),
        manual_steps: option.manual_steps.clone(),
        repositories: option.repositories.clone(),
        size: option.size.as_str().to_string(),
        risk: option.risk.clone(),
        violates: normalized_violations(option, constraints),
    }
}

pub fn discovery_record_problem(input: &DiscoveryRecordInput, constraints: &[String]) -> Option<String> {
    if input.recommendation == DiscoveryRecommendation::Blocked {
        return non_empty(&input.missing_access).is_none().then(|| "A blocked discovery must name the missing access (missingAccess).".into());
    }
    if input.inspected.is_empty() {
        return Some("Say what you inspected before recommending anything.".into());
    }
    if !input.could_not_inspect.is_empty() {
        return Some("You listed something you could not inspect, so there is no verified picture to recommend on. Record recommendation \"blocked\" and name the missing access.".into());
    }
    if input.recommendation == DiscoveryRecommendation::Split && input.packages.len() < 2 {
        return Some("A split recommendation needs at least two work packages, each with the risk it removes.".into());
    }
    if input.recommendation == DiscoveryRecommendation::Options {
        return discovery_options_problem(&input.options, constraints);
    }
    None
}

pub fn reproduction_problem(input: &DiscoveryRecordInput, bug: bool) -> Option<String> {
    if !bug || input.recommendation == DiscoveryRecommendation::Blocked || input.reproduction.is_some() {
        return None;
    }
    Some("This ticket is a bug: reproduce the failure before recommending anything. Add reproduction {how, target?, command, observed} with the output that shows it (an investigate run, a tool call, or a test that fails before the change). If you cannot reproduce it, record recommendation \"blocked\" and name in missingAccess the access you need to.".into())
}

pub fn unasked_block_problem(input: &DiscoveryRecordInput, asked: &[String]) -> Option<String> {
    if input.recommendation != DiscoveryRecommendation::Blocked || !asked.is_empty() || non_empty(&input.unrequestable).is_some() {
        return None;
    }
    Some(
        [
            "You have not asked for this access, so it is not missing yet. Ask for it first with `autopilot investigate request`; the user approves it and the command waits for their answer:",
            "- an app or a computer: --target \"<app>\" --computer <name> --scope \"<what and why>\" (also when the computer is offline now)",
            "- Autopilot's own runs, checkouts and tool errors: --kind control-plane --scope \"<why>\"",
            "- a database, API or deployment: --kind system --target \"<name>\" --grant <environment> --scope \"<why>\"",
            &format!("- an environment no grant covers yet (a cloud project, a database, an API): {PROPOSE_ACCESS_COMMAND}"),
            "- one of the user's logins: --kind login --login <gcloud|aws|…> --scope \"<why>\"",
            &format!("- a repository the project has not linked: find it with `{REPO_FIND_COMMAND} <name>`, read it read-only, and if the work needs it linked ask with `{REPO_LINK_COMMAND} <owner/name>`"),
            "Record blocked once the user declined, or the access they approved still cannot reach what you need (for example the computer is still offline). If no request can give this access, say why in unrequestable.",
        ]
        .join("\n"),
    )
}

fn names_a_repository(text: &str) -> bool {
    static REPOSITORY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\brepo(s|sitory|sitories)?\b").expect("the repository pattern compiles"));
    REPOSITORY.is_match(text)
}

pub fn repository_block_problem(input: &DiscoveryRecordInput) -> Option<String> {
    if input.recommendation != DiscoveryRecommendation::Blocked || input.tried.as_ref().is_some_and(|tried| !tried.is_empty()) {
        return None;
    }
    let texts = input.missing_access.iter().chain(&input.could_not_inspect).chain(input.unrequestable.iter());
    if !texts.into_iter().any(|text| names_a_repository(text)) {
        return None;
    }
    Some(format!(
        "This block is about a repository, and a repository is never missing or unreachable from its name alone. Search for it first: `{REPO_FIND_COMMAND} <name>` lists what the project's forge account reaches, and the forge's own CLI can search further. Read what you find read-only, outside this checkout. If the work needs it linked, ask with `{REPO_LINK_COMMAND} <owner/name>`. Then record blocked again with `tried` listing each search or read and what it returned, and missingAccess naming the exact repository or the access that would reach it."
    ))
}

const COMMON_CLIS: &[&str] = &[
    "aws", "az", "cargo", "curl", "doctl", "flyctl", "gcloud", "gh", "git", "glab", "go", "helm", "java", "jq", "kubectl", "node", "npm", "pip", "pnpm", "python",
    "python3", "rustc", "rustup", "terraform", "vercel", "wrangler", "yarn", "yq",
];
const MISSING_WORDS: &[&str] = &["missing", "not installed", "isn't installed", "not found", "not on path", "not on the path", "not in path", "binary", "executable"];
const CREDENTIAL_WORDS: &[&str] = &["token", "auth", "login", "logged", "credential", "secret", "key", "permission", "scope", "password", "account"];

/// Whether a block names a command-line tool that is not installed, rather than a credential or access the user grants.
pub fn names_missing_tool(missing_access: &str) -> bool {
    let text = missing_access.to_lowercase();
    if CREDENTIAL_WORDS.iter().any(|word| text.contains(word)) {
        return false;
    }
    let words: Vec<&str> = text.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).filter(|word| !word.is_empty()).collect();
    let names_cli = words.iter().any(|word| COMMON_CLIS.contains(word) || word.ends_with("-cli"));
    let says_missing = MISSING_WORDS.iter().any(|word| text.contains(word)) || text.contains("command not found");
    (says_missing && (names_cli || text.contains("cli") || text.contains("command"))) || (names_cli && words.len() <= 2)
}

pub fn missing_tool_block_problem(input: &DiscoveryRecordInput) -> Option<String> {
    let missing = non_empty(&input.missing_access)?;
    if input.recommendation != DiscoveryRecommendation::Blocked || !names_missing_tool(missing) || non_empty(&input.install_attempt).is_some() {
        return None;
    }
    Some(format!(
        "\"{missing}\" is a tool that is not installed, which never blocks a run by itself. Install a user-space copy into $AUTOPILOT_TOOLCHAIN_HOME (already on PATH; no sudo, nothing machine-wide) and continue with it. If the tool then needs a credential, block on that credential by name instead, not on the tool. If the install truly fails, add installAttempt saying what you tried and why it failed."
    ))
}

pub fn check_discovery_record(raw: &Value, context: &DiscoveryRecordContext) -> Result<DiscoveryRecordInput, String> {
    let input: DiscoveryRecordInput = crate::parse(raw).map_err(|err| {
        let issue = err.issues.first();
        let path = issue
            .map(|issue| {
                issue.path.iter().map(|segment| match segment {
                    PathSegment::Key(key) => key.clone(),
                    PathSegment::Index(index) => index.to_string(),
                })
                .collect::<Vec<_>>()
                .join(".")
            })
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| "input".into());
        js::trim(&format!("Invalid discovery record: {path} {}", issue.map_or("", |issue| issue.message.as_str()))).to_string()
    })?;
    let problem = discovery_record_problem(&input, &context.constraints)
        .or_else(|| repository_block_problem(&input))
        .or_else(|| missing_tool_block_problem(&input))
        .or_else(|| reproduction_problem(&input, context.bug))
        .or_else(|| context.can_ask.then(|| unasked_block_problem(&input, &context.asked)).flatten());
    problem.map_or(Ok(input), Err)
}

pub fn recorded_discovery(input: DiscoveryRecordInput, context: &DiscoveryRecordContext, workstream_id: &str, updated_at: &str) -> ProjectTaskDiscovery {
    let recommendation = input.recommendation;
    let blocked = recommendation == DiscoveryRecommendation::Blocked;
    let status = match recommendation {
        DiscoveryRecommendation::Proceed => "proceed",
        DiscoveryRecommendation::Split => "split_proposed",
        DiscoveryRecommendation::Options => "options_proposed",
        DiscoveryRecommendation::Blocked => "blocked",
    };
    let options = if recommendation == DiscoveryRecommendation::Options {
        input
            .options
            .iter()
            .map(|option| discovery_option(option, &context.constraints))
            .collect()
    } else {
        Vec::new()
    };
    let packages = if recommendation == DiscoveryRecommendation::Split {
        input.packages.into_iter().map(|package| DiscoveryPackage { title: package.title, risk: package.risk, repo_id: None, repo_name: None }).collect()
    } else {
        Vec::new()
    };
    ProjectTaskDiscovery {
        inspected: input.inspected,
        could_not_inspect: input.could_not_inspect,
        risks: input.risks,
        summary: input.summary,
        recommendation: (!blocked).then(|| recommendation.as_str().to_string()),
        missing_access: input.missing_access.filter(|_| blocked).map(|missing| match non_empty(&input.install_attempt) {
            Some(attempt) => js::truncate(&format!("{missing} (install tried: {attempt})"), DISCOVERY_ITEM_MAX),
            None => missing,
        }),
        asked: context.asked.clone(),
        unrequestable: input.unrequestable.filter(|_| blocked),
        tried: input.tried.filter(|_| blocked).unwrap_or_default(),
        packages,
        options,
        constraints: context.constraints.clone(),
        reproduction: input.reproduction.map(|reproduction| ProjectTaskReproduction {
            how: reproduction.how.as_str().to_string(),
            target: reproduction.target.filter(|target| !target.is_empty()),
            command: reproduction.command,
            before: reproduction.observed,
            after: None,
            proved_at: None,
        }),
        ..fresh_discovery(status, Some(workstream_id), context.bug, updated_at)
    }
}

pub fn discovery_record_next(status: &str) -> &'static str {
    match status {
        "proceed" => "Recorded. Continue into implementation.",
        "split_proposed" => "Recorded. The user decides whether to split. Stop now and do not implement anything.",
        "options_proposed" => "Recorded. The user is asked to choose an approach.",
        _ => "Recorded. The user is asked for this access.",
    }
}

/// The approval card a recorded discovery opens.
#[view]
pub struct DiscoveryRequest {
    /// [`DISCOVERY_ACCESS_ACTION`] or [`DISCOVERY_CHOICE_ACTION`].
    pub action: String,
    pub title: String,
    pub detail: String,
    pub scope: Value,
}

pub fn discovery_request(project_task_id: &str, discovery: &ProjectTaskDiscovery) -> Option<DiscoveryRequest> {
    match discovery.status.as_str() {
        "blocked" => {
            let missing = discovery.missing_access.as_deref().unwrap_or("Access it could not name");
            let mut lines = vec![
                format!("The agent needs: {missing}"),
                "The run waits for you: give the access and continue, or answer with what it should know or do instead.".to_string(),
            ];
            if !discovery.tried.is_empty() {
                lines.push(format!("It tried: {}", discovery.tried.join("; ")));
            }
            if !discovery.could_not_inspect.is_empty() {
                lines.push(format!("It could not inspect: {}", discovery.could_not_inspect.join("; ")));
            }
            Some(DiscoveryRequest {
                action: DISCOVERY_ACCESS_ACTION.into(),
                title: "The agent needs access to continue".into(),
                detail: lines.join("\n"),
                scope: json!({
                    "projectTaskId": project_task_id,
                    "missingAccess": missing,
                    "approveLabel": "I've given the access, continue",
                    "answerLabel": "Answer",
                    "declineLabel": "Decline",
                }),
            })
        }
        "options_proposed" => {
            let summary = if discovery.summary.is_empty() { "Discovery found materially different ways to solve this ticket." } else { &discovery.summary };
            Some(DiscoveryRequest {
                action: DISCOVERY_CHOICE_ACTION.into(),
                title: "Choose how to solve this ticket".into(),
                detail: format!("{summary}\nThe run waits for you: choose an approach, or write your own."),
                scope: json!({
                    "projectTaskId": project_task_id,
                    "options": discovery.options.iter().enumerate().map(|(index, option)| discovery_option_card(option, index)).collect::<Vec<_>>(),
                    "constraints": discovery.constraints,
                    "answerLabel": "Write your own",
                    "approveLabel": "Choose",
                    "declineLabel": null,
                }),
            })
        }
        _ => None,
    }
}

pub fn discovery_waiting(action: &str, approval_id: &str) -> String {
    let what = if action == DISCOVERY_CHOICE_ACTION { "Nobody has chosen an approach yet." } else { "Nobody has answered the access request yet." };
    format!("{what} Keep the run open: run `{DISCOVERY_WAIT_COMMAND} {approval_id}` to keep waiting.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_constraints_are_read_from_the_brief_section() {
        let brief = "Do it\n\n## Constraints you stated\n- \"no downtime\"\n  - \" keep the API \"  \n- \"\"\nnot a constraint\n\n## Next\n- \"ignored\"";
        assert_eq!(user_constraints(brief), vec!["no downtime".to_string(), "keep the API".to_string()]);
        assert_eq!(user_constraints("## Constraints you stated\n- \"one\""), vec!["one".to_string()]);
        assert!(user_constraints("text ## Constraints you stated\n- \"x\"").is_empty());
    }

    #[test]
    fn a_missing_tool_is_not_missing_access() {
        for tool in ["gh", "`gh`", "gh CLI", "gh is not installed", "gh missing on the worker", "jq: command not found", "terraform binary", "the wrangler CLI is not on PATH", "gh is missing, so the failing R2 regression shard 10/15 log could not be read"] {
            assert!(names_missing_tool(tool), "{tool}");
        }
        for access in ["GitHub auth to read Actions logs", "gh token with actions:read", "AWS credentials for prod", "The staging database", "Read access to the R2 bucket", "Sentry"] {
            assert!(!names_missing_tool(access), "{access}");
        }

        let context = DiscoveryRecordContext { constraints: vec![], asked: vec!["Control plane".into()], bug: false, can_ask: true };
        let blocked = json!({ "recommendation": "blocked", "missingAccess": "gh is not installed", "couldNotInspect": ["CI shard 10/15 log"] });
        let refused = check_discovery_record(&blocked, &context).unwrap_err();
        assert!(refused.contains("$AUTOPILOT_TOOLCHAIN_HOME") && refused.contains("installAttempt"), "{refused}");

        let tried = json!({ "recommendation": "blocked", "missingAccess": "gh is not installed", "installAttempt": "gh 2.105.0 release download into $AUTOPILOT_TOOLCHAIN_HOME: network blocked", "couldNotInspect": ["CI log"] });
        let input = check_discovery_record(&tried, &context).unwrap();
        let recorded = recorded_discovery(input, &context, "ws_1", "now");
        assert_eq!(recorded.missing_access.as_deref(), Some("gh is not installed (install tried: gh 2.105.0 release download into $AUTOPILOT_TOOLCHAIN_HOME: network blocked)"));

        let credential = json!({ "recommendation": "blocked", "missingAccess": "GitHub auth to read Actions logs", "couldNotInspect": ["CI log"] });
        assert!(check_discovery_record(&credential, &context).is_ok());
    }

    #[test]
    fn option_cards_and_choices_read_as_the_typescript_wording() {
        let option = DiscoveryOption {
            title: "Resolve mode".into(),
            changes: "the runner".into(),
            manual_steps: vec![],
            repositories: vec!["api".into(), "web".into()],
            size: "bogus".into(),
            risk: String::new(),
            violates: vec!["no downtime".into()],
        };
        let card = discovery_option_card(&option, 1);
        assert_eq!(card.number, 2);
        assert_eq!(card.size, "Medium");
        assert_eq!(card.manual, "No manual steps: nothing is left for a person to do by hand.");
        assert_eq!(card.repositories, "Repositories: api, web");
        assert_eq!(card.risk, None);
        assert_eq!(card.breaks.as_deref(), Some("Breaks your constraint: \"no downtime\""));
        assert_eq!(discovery_choice_line(Some("2"), "Resolve mode", "and test"), "2. Resolve mode — and test");
        assert_eq!(discovery_choice_line(None, "", "mine"), "Your own approach: mine");
        assert_eq!(discovery_state_label("options_proposed"), Some("Needs you · Choose an approach"));
        assert_eq!(discovery_state_label("nope"), None);
    }

    #[test]
    fn a_choice_brief_reads_as_the_typescript_wording() {
        let option = DiscoveryOption {
            title: "Resolve mode".into(),
            changes: "the runner".into(),
            manual_steps: vec!["merge it".into()],
            repositories: vec![],
            size: "small".into(),
            risk: "slow".into(),
            violates: vec![],
        };
        assert_eq!(
            discovery_option_text(&option, 0),
            "1. Resolve mode (Small)\n   Changes: the runner\n   You would still do by hand: merge it\n   Repositories: this repository only\n   Risk: slow"
        );
        let brief = discovery_choice_brief(std::slice::from_ref(&option), &["no downtime".into()], Some(1.0), "and test");
        assert!(brief.starts_with("The user chose option 1:\n1. Resolve mode (Small)"), "{brief}");
        assert!(brief.contains("\n\nThe user added: and test\n\nTheir constraints still hold: \"no downtime\"\n\nImplement"), "{brief}");
        assert!(discovery_choice_brief(&[option], &[], Some(3.0), "mine").starts_with("The user chose none of the listed options and wrote their own approach:\nmine\n\nImplement"));
    }

    #[test]
    fn attention_matches_the_typescript_wording() {
        let vectors = crate::workstream_attention::tests::vectors();
        for case in vectors["discovery"].as_array().unwrap() {
            let got = discovery_attention(case["status"].as_str().unwrap()).map(|(title, detail)| serde_json::json!({ "title": title, "detail": detail }));
            assert_eq!(got.unwrap_or(serde_json::Value::Null), case["attention"], "{case}");
        }
    }

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../data/fixtures/discovery.json")).expect("discovery.json parses")
    }

    #[test]
    fn handoffs_prove_the_reproduction_as_typescript_does() {
        for case in vectors()["handoffs"].as_array().unwrap() {
            let reproduction: ProjectTaskReproduction = serde_json::from_value(case["reproduction"].clone()).unwrap();
            let after = case["after"].as_str();
            let problem = reproduction_after_problem(&reproduction, after);
            assert_eq!(json!(problem), case["problem"], "{case}");
            let section = problem.is_none().then(|| reproduction_handoff(&reproduction, crate::js::trim(after.unwrap_or("null"))));
            assert_eq!(json!(section), case["section"], "{case}");
        }
    }

    #[test]
    fn records_are_refused_or_recorded_as_typescript_does() {
        let vectors = vectors();
        for case in vectors["records"].as_array().unwrap() {
            let context: DiscoveryRecordContext = serde_json::from_value(case["context"].clone()).unwrap();
            let got = match check_discovery_record(&case["raw"], &context) {
                Err(error) => json!({ "error": error }),
                Ok(input) => {
                    let discovery = recorded_discovery(input, &context, "ws_1", "2026-01-01T00:00:00.000Z");
                    json!({
                        "discovery": discovery,
                        "message": discovery_message(&discovery),
                        "next": discovery_record_next(&discovery.status),
                        "request": discovery_request("ptask_1", &discovery),
                    })
                }
            };
            assert_eq!(got, case["answer"], "{}", case["case"]);
        }
    }

    #[test]
    fn record_blocks_waiting_messages_and_bugs_read_as_typescript_does() {
        let vectors = vectors();
        for case in vectors["blocks"].as_array().unwrap() {
            let current = case["current"].as_object().map(|current| (current["status"].as_str().unwrap(), current["label"].as_str().unwrap()));
            assert_eq!(json!(discovery_record_block(case["applies"].as_bool().unwrap(), current)), case["block"], "{case}");
        }
        for case in vectors["waiting"].as_array().unwrap() {
            assert_eq!(discovery_waiting(case["action"].as_str().unwrap(), case["approvalId"].as_str().unwrap()), case["waiting"].as_str().unwrap());
        }
        for case in vectors["messages"].as_array().unwrap() {
            let discovery: ProjectTaskDiscovery = serde_json::from_value(case["discovery"].clone()).unwrap();
            assert_eq!(discovery_message(&discovery), case["message"].as_str().unwrap(), "{case}");
            assert_eq!(json!(discovery), case["discovery"], "the view keeps every field");
        }
        for case in vectors["bugs"].as_array().unwrap() {
            let ticket = &case["ticket"];
            assert_eq!(ticket_is_bug(ticket.get("labels"), ticket.get("objective")), case["bug"].as_bool().unwrap(), "{ticket}");
        }
    }

    #[test]
    fn a_block_about_a_repository_says_what_was_tried_and_the_access_card_shows_it() {
        let context = DiscoveryRecordContext { constraints: vec![], asked: vec!["Link repository veedstudio/veed-public-sdk-generation".into()], bug: false, can_ask: true };
        let by_name = json!({ "recommendation": "blocked", "missingAccess": "The veed-sdk repo isn't linked to this project, so discovery couldn't see its release process." });
        let refused = check_discovery_record(&by_name, &context).unwrap_err();
        assert!(refused.contains("never missing or unreachable from its name alone") && refused.contains("autopilot repo find <name>"), "{refused}");
        let unrelated = json!({ "recommendation": "blocked", "missingAccess": "Read access to the staging database" });
        assert!(check_discovery_record(&unrelated, &context).is_ok(), "only a block about a repository needs tried");
        let searched = json!({
            "recommendation": "blocked",
            "missingAccess": "Link veedstudio/veed-public-sdk-generation, which holds the SDK release workflow",
            "tried": ["autopilot repo find veed-sdk: 7 found, none named exactly veed-sdk", "read .github/workflows/publish-sdks.yml of veedstudio/veed-public-sdk-generation"],
        });
        let input = check_discovery_record(&searched, &context).unwrap();
        let discovery = recorded_discovery(input, &context, "ws_1", "2026-12-19T00:00:00.000Z");
        assert_eq!(discovery.tried.len(), 2);
        assert!(discovery_message(&discovery).contains("Tried: autopilot repo find veed-sdk: 7 found"));
        let card = discovery_request("task_1", &discovery).unwrap();
        assert!(card.detail.contains("It tried: autopilot repo find veed-sdk"), "{}", card.detail);
        let unasked = DiscoveryRecordContext { asked: vec![], ..context };
        assert!(check_discovery_record(&searched, &unasked).unwrap_err().contains("autopilot repo link <owner/name>"));
        let proceed = json!({ "recommendation": "proceed", "inspected": ["the repo"], "tried": ["x"] });
        assert!(recorded_discovery(check_discovery_record(&proceed, &unasked).unwrap(), &unasked, "ws_1", "now").tried.is_empty());
    }

    fn plain_option(title: &str) -> DiscoveryOption {
        DiscoveryOption {
            title: title.into(),
            changes: "Marks the migration applied.".into(),
            manual_steps: vec![],
            repositories: vec![],
            size: "small".into(),
            risk: String::new(),
            violates: vec![],
        }
    }

    #[test]
    fn constraints_ride_in_the_brief_once_and_a_redelegation_replaces_them() {
        let said = vec!["No database operations by hand".to_string(), "Keep  the\nAPI stable".to_string()];
        let brief = with_user_constraints("Unblock deploys.", &said);
        assert!(brief.starts_with("Unblock deploys.\n\n## Constraints you stated\n"), "{brief}");
        assert_eq!(user_constraints(&brief), ["No database operations by hand", "Keep the API stable"]);
        let again = with_user_constraints(&format!("{brief}\n\n## Notes\n\nMore."), &["Only one".to_string()]);
        assert_eq!(again.matches("## Constraints you stated").count(), 1);
        assert!(again.contains("## Notes\n\nMore.\n\n## Constraints you stated"), "{again}");
        assert_eq!(user_constraints(&again), ["Only one"]);
        assert_eq!(with_user_constraints("Unblock deploys.", &[]), "Unblock deploys.");
        assert!(user_constraints("No section here").is_empty());
    }

    #[test]
    fn an_option_says_what_is_left_by_hand_its_repositories_and_the_constraint_it_breaks() {
        let mut manual = plain_option("No-op migration plus a runbook");
        manual.manual_steps = vec!["Run migrate resolve on dev".into()];
        manual.violates = vec!["No database operations by hand".into()];
        let text = discovery_option_text(&manual, 0);
        assert!(text.starts_with("1. No-op migration plus a runbook (Small)"), "{text}");
        assert!(text.contains("You would still do by hand: Run migrate resolve on dev"), "{text}");
        assert!(text.contains("Repositories: this repository only"), "{text}");
        assert!(text.contains("Breaks your constraint: \"No database operations by hand\""), "{text}");
        let mut clean = plain_option("No-op migration plus a runbook");
        clean.repositories = vec!["iam-service".into(), "migration-runner".into()];
        let text = discovery_option_text(&clean, 1);
        assert!(text.contains("No manual steps") && text.contains("Repositories: iam-service, migration-runner") && !text.contains("Breaks"), "{text}");
    }

    #[test]
    fn a_choice_names_an_option_or_is_the_users_own_approach() {
        let options = [plain_option("No-op migration plus a runbook"), plain_option("Resolve mode")];
        assert_eq!(discovery_choice_problem(&options, Some(2), None), None);
        assert!(discovery_choice_problem(&options, Some(3), None).unwrap().contains("no option 3"));
        assert!(discovery_choice_problem(&options, None, Some("  ")).unwrap().contains("write your own"));
        assert_eq!(discovery_choice_problem(&options, None, Some("Do it in the deploy job")), None);
        assert_eq!(
            serde_json::to_value(discovery_choice(&options, Some(2), Some(""), "u", "t")).unwrap(),
            json!({ "option": 2, "title": "Resolve mode", "text": "", "decidedBy": "u", "decidedAt": "t" })
        );
        assert_eq!(discovery_choice(&options, None, Some("Mine"), "u", "t").title, "Your own approach");
    }
}
