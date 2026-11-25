//! Investigation in the app: the approval beside a command in the run's
//! conversation, the "agent is watching" bar, and the targets and rules in
//! Settings › Access. Wording and rules come from
//! `autopilot_contracts::investigate`; this module holds the app's lenient
//! read models, the calls to the control plane and what the views show.

use autopilot_contracts::investigate::{
    control_plane_view_labels, investigation_rule_label, investigation_rule_line,
    investigation_target_kind_label, investigation_target_state_label, InvestigationRuleLevel,
    CONTROL_PLANE_VIEWS, INVESTIGATION_MODES, INVESTIGATION_REACHES,
};
pub use autopilot_contracts::investigate::{
    InvestigationBehavior, InvestigationMode, InvestigationReach, INVESTIGATION_BEHAVIORS,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{encode, ApiClient, ApiResult};
use crate::chat::ChatWidgetData;
use crate::de;

/* ------------------------------------------------------------------ */
/* The approval in the conversation                                    */
/* ------------------------------------------------------------------ */

/// The approval actions this module renders.
pub const COMMAND_ACTION: &str = "investigate_command";
pub const TARGET_ACTION: &str = "investigate_target";

pub fn is_investigation_approval(data: &ChatWidgetData) -> bool {
    matches!(data.text("action").as_str(), COMMAND_ACTION | TARGET_ACTION)
}

/// One part of a compound command, with how the rules decided it.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalPart {
    pub text: String,
    pub decision: InvestigationBehavior,
    pub reason: String,
}

/// What an investigation approval card shows.
#[derive(Debug, Clone, PartialEq)]
pub struct InvestigationApproval {
    pub target_kind: bool,
    /// The approval offers a reach (the control plane runs on no computer; a write is never remembered).
    pub has_reach: bool,
    /// A write to a live system through one of the user's logins: one write, never remembered.
    pub write: bool,
    /// The approve button's words.
    pub approve_label: String,
    pub title: String,
    /// `<target> · <computer> · <project>`, plus the mode for a command.
    pub where_line: String,
    /// The command (or path) for a command; the agent's scope for a target.
    pub subject: String,
    pub parts: Vec<ApprovalPart>,
    /// The words "Yes, don't ask again" covers; none when no rule can.
    pub prefix_label: Option<String>,
    /// The target's logs, data folder, process and port.
    pub facts: Vec<String>,
}

fn scope_text(scope: Option<&Value>, key: &str) -> String {
    de::text(scope.and_then(|scope| scope.get(key)))
}

impl InvestigationApproval {
    pub fn from_data(data: &ChatWidgetData) -> Option<Self> {
        if !is_investigation_approval(data) {
            return None;
        }
        let scope = data.data.get("scope");
        let target_kind = data.text("action") == TARGET_ACTION;
        let mut where_parts = vec![
            scope_text(scope, "target"),
            scope_text(scope, "computer"),
            scope_text(scope, "project"),
        ];
        if !target_kind {
            where_parts.push(scope_text(scope, "modeLabel"));
        }
        let parts = scope
            .and_then(|scope| scope.get("parts"))
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .map(|part| ApprovalPart {
                        text: de::text_at(part, "text"),
                        decision: InvestigationBehavior::parse(&de::text_at(part, "decision"))
                            .unwrap_or(InvestigationBehavior::Ask),
                        reason: de::text_at(part, "reason"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut facts = Vec::new();
        let kind = scope_text(scope, "kind");
        let write = scope
            .and_then(|scope| scope.get("write"))
            .and_then(Value::as_bool)
            == Some(true);
        // An empty list of reaches: the approval covers the whole project.
        let reaches_offered = scope
            .and_then(|scope| scope.get("reaches"))
            .and_then(Value::as_array)
            .is_none_or(|reaches| !reaches.is_empty());
        if kind == "login" {
            facts.push(format!(
                "Login · {} · stays on this computer, never copied or stored",
                scope_text(scope, "login")
            ));
        }
        if kind == "control_plane" {
            let labels = control_plane_view_labels();
            facts.extend(
                CONTROL_PLANE_VIEWS
                    .iter()
                    .filter_map(|view| labels.get(view))
                    .map(|label| format!("Reads · {label}")),
            );
        }
        if let Some(logins) = scope
            .and_then(|scope| scope.get("logins"))
            .and_then(Value::as_array)
        {
            let logins: Vec<String> = logins
                .iter()
                .map(|login| de::text(Some(login)))
                .filter(|login| !login.is_empty())
                .collect();
            if !logins.is_empty() {
                facts.push(format!("Runs under your {} login", logins.join(", ")));
            }
        }
        if target_kind {
            for log in scope
                .and_then(|scope| scope.get("logs"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                facts.push(format!("Log · {}", de::text(Some(log))));
            }
            for (label, key) in [
                ("Data folder", "dataDir"),
                ("Process", "process"),
                ("Port", "port"),
            ] {
                let value = scope_text(scope, key);
                if !value.is_empty() && value != "null" {
                    facts.push(format!("{label} · {value}"));
                }
            }
        }
        let title = match data.text("title") {
            title if title.is_empty() => if target_kind {
                "Approve investigation target"
            } else {
                "Approve a command"
            }
            .to_owned(),
            title => title,
        };
        let approve_label = match scope_text(scope, "approveLabel") {
            label if label.is_empty() => if target_kind { "Approve" } else { "Yes" }.to_owned(),
            label => label,
        };
        Some(Self {
            target_kind,
            has_reach: reaches_offered && !write,
            write,
            approve_label,
            title,
            where_line: where_parts
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
            subject: match (
                if target_kind {
                    scope_text(scope, "scope")
                } else {
                    scope_text(scope, "command")
                },
                data.text("detail"),
            ) {
                // The request's page is not loaded: its own text still says what it is.
                (subject, detail) if subject.is_empty() => detail,
                (subject, _) => subject,
            },
            parts,
            prefix_label: Some(scope_text(scope, "prefixLabel")).filter(|label| !label.is_empty()),
            facts,
        })
    }
}

/// Pinned approvals are built from attention items, which carry no scope.
/// An investigation approval needs its scope (where, the command, its parts,
/// the prefix), so take it from the transcript's `approval.requested` entry.
pub fn fill_pinned_scopes(
    pinned: &[crate::chat::ChatEntry],
    entries: &[crate::chat::ChatEntry],
) -> Vec<crate::chat::ChatEntry> {
    pinned
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            let Some(widget) = entry.widget.as_mut() else {
                return entry;
            };
            if !is_investigation_approval(widget) {
                return entry;
            }
            let id = widget.text("approvalId");
            let requested = entries.iter().rev().find_map(|candidate| {
                let data = candidate.widget.as_ref()?;
                (candidate.event_type.as_deref() == Some("approval.requested")
                    && data.text("approvalId") == id)
                    .then_some(data)
            });
            if let (Some(requested), Some(data)) = (requested, widget.data.as_object_mut()) {
                if let Some(scope) = requested.data.get("scope") {
                    data.insert("scope".into(), scope.clone());
                }
            }
            entry
        })
        .collect()
}

/// The reach choices, in the order the select shows them.
pub fn reach_options() -> Vec<&'static str> {
    INVESTIGATION_REACHES
        .iter()
        .map(|reach| reach.label())
        .collect()
}

pub fn reach_at(index: usize) -> InvestigationReach {
    INVESTIGATION_REACHES
        .get(index)
        .copied()
        .unwrap_or_default()
}

pub fn reach_index(reach: InvestigationReach) -> usize {
    INVESTIGATION_REACHES
        .iter()
        .position(|candidate| *candidate == reach)
        .unwrap_or(0)
}

/// The "Yes, don't ask again" button's label.
pub fn dont_ask_again_label(prefix: &str) -> String {
    format!("Yes, don’t ask again for {prefix}")
}

pub const DECLINE_PLACEHOLDER: &str = "Tell the agent what to do instead";

/// The pill a decision is tagged with: Allow green, Ask amber, Deny red.
pub fn behavior_pill(behavior: InvestigationBehavior) -> &'static str {
    match behavior {
        InvestigationBehavior::Allow => "done",
        InvestigationBehavior::Ask => "attention",
        InvestigationBehavior::Deny => "failed",
    }
}

/// A decision on an investigation approval as the chat passes it to its
/// source (`ChatSource::decide(approvalId, decision)`): yes, yes and don't
/// ask again, or no with the user's instructions, each with its reach.
#[derive(Debug, Clone, PartialEq)]
pub struct InvestigationDecision {
    pub approved: bool,
    pub remember: bool,
    pub reach: InvestigationReach,
    pub note: Option<String>,
}

const DECISION_PREFIX: &str = "investigate:";

impl InvestigationDecision {
    pub fn encode(&self) -> String {
        let verb = match (self.approved, self.remember) {
            (true, true) => "always",
            (true, false) => "yes",
            _ => "no",
        };
        let mut out = format!("{DECISION_PREFIX}{verb}:{}", self.reach.as_str());
        if let Some(note) = self.note.as_deref().filter(|note| !note.trim().is_empty()) {
            out.push(':');
            out.push_str(note.trim());
        }
        out
    }

    pub fn decode(decision: &str) -> Option<Self> {
        let rest = decision.strip_prefix(DECISION_PREFIX)?;
        let mut parts = rest.splitn(3, ':');
        let (approved, remember) = match parts.next()? {
            "always" => (true, true),
            "yes" => (true, false),
            "no" => (false, false),
            _ => return None,
        };
        let reach = InvestigationReach::parse(parts.next().unwrap_or_default());
        let note = parts
            .next()
            .map(str::to_owned)
            .filter(|note| !note.is_empty());
        Some(Self {
            approved,
            remember,
            reach,
            note,
        })
    }
}

/// The composer's "answer" target while the user writes instructions for a declined approval.
pub fn decline_question(approval_id: &str) -> String {
    format!("{DECISION_PREFIX}decline:{approval_id}")
}

/// The approval a composer answer declines, when it is one.
pub fn declined_approval(question: &str) -> Option<&str> {
    question
        .strip_prefix(DECISION_PREFIX)?
        .strip_prefix("decline:")
}

/// The chat-view key that remembers a card's chosen reach (set = every computer).
pub fn reach_key(approval_id: &str) -> String {
    format!("{DECISION_PREFIX}reach:{approval_id}")
}

/* ------------------------------------------------------------------ */
/* Read models                                                         */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TargetView {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_name: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub runtime_id: String,
    #[serde(deserialize_with = "de::string")]
    pub computer: String,
    #[serde(deserialize_with = "de::string")]
    pub scope: String,
    #[serde(deserialize_with = "de::vec")]
    pub logs: Vec<String>,
    #[serde(deserialize_with = "de::string")]
    pub reach: String,
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_used_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_used_for: Option<String>,
    /// A live system: its grant's environment and the variable its credential is put in.
    #[serde(deserialize_with = "de::opt_string")]
    pub environment: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub env_var: Option<String>,
    /// A login target: which login.
    #[serde(deserialize_with = "de::opt_string")]
    pub login: Option<String>,
}

impl TargetView {
    pub fn reach(&self) -> InvestigationReach {
        InvestigationReach::parse(&self.reach)
    }

    /// "Mac Studio · This computer".
    pub fn reach_line(&self) -> String {
        format!("{} · {}", self.computer, self.reach().label())
    }

    /// "Live system", "Your login", … as the row's tag.
    pub fn kind_label(&self) -> &'static str {
        investigation_target_kind_label(&self.kind)
    }

    /// Whether the user picks this target's reach: a live system and the
    /// control plane cover the whole project.
    pub fn has_reach(&self) -> bool {
        !matches!(self.kind.as_str(), "system" | "control_plane")
    }

    /// Where the row says it reaches: the computer and reach, the grant a
    /// live system reads through, or the control plane.
    pub fn where_line(&self) -> String {
        match self.kind.as_str() {
            "system" => {
                let environment = self.environment.as_deref().unwrap_or("its grant");
                match self.env_var.as_deref().filter(|var| !var.is_empty()) {
                    Some(var) => format!("Through {environment} · ${var} · writes always ask"),
                    None => format!("Through {environment} · writes always ask"),
                }
            }
            "control_plane" => "This Autopilot install · reads only".to_owned(),
            "login" => format!("{} · writes always ask", self.reach_line()),
            _ => self.reach_line(),
        }
    }

    pub fn state_label(&self) -> &'static str {
        investigation_target_state_label(&self.state)
    }

    /// "Last used 3 min ago · read: app.log", or that it never was.
    pub fn last_used_line(&self, now: i64) -> String {
        match &self.last_used_at {
            Some(at) => {
                let when = crate::present::relative_time(at, now);
                match &self.last_used_for {
                    Some(what) if !what.is_empty() => format!("Last used {when} · {what}"),
                    _ => format!("Last used {when}"),
                }
            }
            None => "Not used yet".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuleView {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub level: String,
    #[serde(deserialize_with = "de::string")]
    pub behavior: String,
    #[serde(deserialize_with = "de::string")]
    pub pattern: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub project_name: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub runtime_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub computer: Option<String>,
}

impl RuleView {
    pub fn behavior(&self) -> InvestigationBehavior {
        InvestigationBehavior::parse(&self.behavior).unwrap_or(InvestigationBehavior::Ask)
    }

    pub fn level(&self) -> InvestigationRuleLevel {
        match self.level.as_str() {
            "project" => InvestigationRuleLevel::Project,
            "computer" => InvestigationRuleLevel::Computer,
            _ => InvestigationRuleLevel::User,
        }
    }

    pub fn reach(&self) -> InvestigationReach {
        if self.runtime_id.as_deref().is_some_and(|id| !id.is_empty()) {
            InvestigationReach::Computer
        } else {
            InvestigationReach::Project
        }
    }

    /// The command or path the rule names.
    pub fn label(&self) -> String {
        investigation_rule_label(&self.pattern)
    }

    /// "User rule · This computer", with the project and computer it names.
    pub fn line(&self) -> String {
        let mut line = investigation_rule_line(self.level(), self.runtime_id.as_deref());
        if let Some(project) = self.project_name.as_deref().filter(|name| !name.is_empty()) {
            line.push_str(&format!(" · {project}"));
        }
        if let Some(computer) = self.computer.as_deref().filter(|name| !name.is_empty()) {
            line.push_str(&format!(" · {computer}"));
        }
        line
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectMode {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub mode: String,
}

impl ProjectMode {
    pub fn mode_index(&self) -> usize {
        INVESTIGATION_MODES
            .iter()
            .position(|mode| mode.as_str() == self.mode)
            .unwrap_or(0)
    }
}

pub fn mode_options() -> Vec<&'static str> {
    INVESTIGATION_MODES
        .iter()
        .map(|mode| mode.label())
        .collect()
}

pub fn mode_at(index: usize) -> InvestigationMode {
    INVESTIGATION_MODES.get(index).copied().unwrap_or_default()
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ComputerOption {
    #[serde(deserialize_with = "de::string")]
    pub runtime_id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InvestigationOverview {
    #[serde(deserialize_with = "de::vec")]
    pub targets: Vec<TargetView>,
    #[serde(deserialize_with = "de::vec")]
    pub rules: Vec<RuleView>,
    #[serde(deserialize_with = "de::vec")]
    pub projects: Vec<ProjectMode>,
    #[serde(deserialize_with = "de::vec")]
    pub computers: Vec<ComputerOption>,
}

/// A watch running on a workstream: what the bar names.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WatchView {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub stream: String,
    #[serde(deserialize_with = "de::string")]
    pub computer: String,
}

impl WatchView {
    /// What follows "The agent is watching" on the bar: ` · <stream> · <computer>`.
    pub fn bar_detail(&self) -> String {
        format!(" · {} · {}", self.stream, self.computer)
    }
}

pub const WATCHING: &str = "The agent is watching";

/// Whether a stored event changes what the watching bar shows.
pub fn touches_watches(kind: &str) -> bool {
    matches!(
        kind,
        "investigate.watch.started" | "investigate.watch.stopped"
    )
}

/// What Settings › Access says after each change.
pub mod notes {
    pub const TARGET_REACH: &str = "Target reach updated.";
    pub const TARGET_REVOKED: &str = "Target revoked. Future target reads need approval.";
    pub const RULE_REACH: &str = "Rule reach updated.";
    pub const RULE_REVOKED: &str = "Rule revoked. Future uncovered commands ask again.";
    pub const RULE_ADDED: &str = "Rule added.";
    pub const MODE: &str = "Mode updated.";
}

/* ------------------------------------------------------------------ */
/* Calls                                                               */
/* ------------------------------------------------------------------ */

impl ApiClient {
    pub fn investigations(&self) -> ApiResult<InvestigationOverview> {
        self.get_json::<InvestigationOverview>("/api/investigations")
    }

    pub fn set_target_reach(&self, id: &str, reach: InvestigationReach) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/investigations/targets/{}", encode(id)),
            json!({ "reach": reach.as_str() }),
        )
        .map(|_| ())
    }

    pub fn revoke_target(&self, id: &str) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/investigations/targets/{}/revoke", encode(id)),
            json!({}),
        )
        .map(|_| ())
    }

    pub fn add_investigation_rule(&self, rule: &NewRule) -> ApiResult<()> {
        self.send_json("POST", "/api/investigations/rules", rule.payload())
            .map(|_| ())
    }

    pub fn set_rule_reach(&self, id: &str, reach: InvestigationReach) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/investigations/rules/{}", encode(id)),
            json!({ "reach": reach.as_str() }),
        )
        .map(|_| ())
    }

    pub fn revoke_rule(&self, id: &str) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/investigations/rules/{}/revoke", encode(id)),
            json!({}),
        )
        .map(|_| ())
    }

    pub fn set_investigation_mode(
        &self,
        project_id: &str,
        mode: InvestigationMode,
    ) -> ApiResult<()> {
        self.send_json(
            "POST",
            "/api/investigations/mode",
            json!({ "projectId": project_id, "mode": mode.as_str() }),
        )
        .map(|_| ())
    }

    pub fn active_watches(&self, workstream_id: &str) -> ApiResult<Vec<WatchView>> {
        #[derive(Deserialize)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            watches: Vec<WatchView>,
        }
        self.get_json::<Body>(&format!(
            "/api/workstreams/{}/investigations/watches",
            encode(workstream_id)
        ))
        .map(|body| body.watches)
    }

    pub fn stop_watch(&self, id: &str) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/investigations/watches/{}/stop", encode(id)),
            json!({}),
        )
        .map(|_| ())
    }
}

/// A rule added in Settings › Access.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRule {
    pub behavior: InvestigationBehavior,
    pub pattern: String,
    /// None: every project (a user rule).
    pub project_id: Option<String>,
    /// Some: this computer only.
    pub runtime_id: Option<String>,
}

impl NewRule {
    /// A rule for one project is a project rule; one for every project is the user's.
    pub fn level(&self) -> InvestigationRuleLevel {
        if self.project_id.is_some() {
            InvestigationRuleLevel::Project
        } else {
            InvestigationRuleLevel::User
        }
    }

    pub fn payload(&self) -> Value {
        json!({
            "level": self.level().as_str(),
            "behavior": self.behavior.as_str(),
            "pattern": self.pattern.trim(),
            "projectId": self.project_id,
            "runtimeId": self.runtime_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::WidgetKind;

    fn approval(action: &str, scope: Value) -> ChatWidgetData {
        ChatWidgetData {
            kind: WidgetKind::Approval,
            data: json!({ "approvalId": "apv_1", "action": action, "title": "", "scope": scope }),
        }
    }

    #[test]
    fn a_command_approval_shows_where_what_and_each_part() {
        let data = approval(
            COMMAND_ACTION,
            json!({
                "target": "Desktop app", "computer": "Mac Studio", "project": "Autopilot", "modeLabel": "Ask mode",
                "command": "tail -n 20 app.log && appctl restart",
                "parts": [
                    { "text": "tail -n 20 app.log", "decision": "allow", "reason": "Read-only command inside the target" },
                    { "text": "appctl restart", "decision": "ask", "reason": "Not covered by a rule" }
                ],
                "prefix": "Run(appctl restart:*)", "prefixLabel": "appctl restart"
            }),
        );
        let card = InvestigationApproval::from_data(&data).unwrap();
        assert_eq!(card.title, "Approve a command");
        assert_eq!(
            card.where_line,
            "Desktop app · Mac Studio · Autopilot · Ask mode"
        );
        assert_eq!(card.parts[1].decision, InvestigationBehavior::Ask);
        assert_eq!(
            dont_ask_again_label(card.prefix_label.as_deref().unwrap()),
            "Yes, don’t ask again for appctl restart"
        );
    }

    #[test]
    fn a_pinned_investigation_approval_takes_its_scope_from_the_transcript() {
        use crate::chat::{ChatEntry, ChatEntryKind};
        let pinned = ChatEntry {
            key: "attention:1".into(),
            kind: ChatEntryKind::Widget,
            widget: Some(approval(COMMAND_ACTION, json!({ "rule": "" }))),
            ..Default::default()
        };
        let requested = ChatEntry {
            key: "e1".into(),
            kind: ChatEntryKind::Widget,
            event_type: Some("approval.requested".into()),
            widget: Some(approval(
                COMMAND_ACTION,
                json!({ "command": "appctl restart", "target": "Desktop app" }),
            )),
            ..Default::default()
        };
        let filled = fill_pinned_scopes(&[pinned], &[requested]);
        let card = InvestigationApproval::from_data(&filled[0].widget_data()).unwrap();
        assert_eq!(card.subject, "appctl restart");
    }

    #[test]
    fn a_target_approval_lists_its_paths() {
        let data = approval(
            TARGET_ACTION,
            json!({ "target": "MyApp", "computer": "Mac Studio", "project": "Autopilot", "scope": "Read logs", "logs": ["~/a.log"], "port": 3000, "dataDir": null }),
        );
        let card = InvestigationApproval::from_data(&data).unwrap();
        assert!(card.target_kind);
        assert!(card.has_reach);
        assert_eq!(card.approve_label, "Approve");
        assert_eq!(card.subject, "Read logs");
        assert_eq!(
            card.facts,
            vec!["Log · ~/a.log".to_owned(), "Port · 3000".to_owned()]
        );
        assert!(InvestigationApproval::from_data(&approval("tool", json!({}))).is_none());
    }

    #[test]
    fn rules_and_targets_read_as_settings_shows_them() {
        let rule: RuleView = serde_json::from_value(json!({ "id": "irl_1", "level": "user", "behavior": "allow", "pattern": "Run(appctl restart:*)", "runtimeId": "rt_1", "computer": "Mac Studio" })).unwrap();
        assert_eq!(rule.label(), "appctl restart");
        assert_eq!(rule.line(), "User rule · This computer · Mac Studio");
        assert_eq!(rule.reach(), InvestigationReach::Computer);
        let target: TargetView = serde_json::from_value(json!({ "id": "itg_1", "name": "Desktop app", "computer": "Mac Studio", "reach": "project", "state": "approved" })).unwrap();
        assert_eq!(
            target.reach_line(),
            "Mac Studio · All my computers in this project"
        );
        assert_eq!(target.where_line(), target.reach_line());
        let system: TargetView = serde_json::from_value(json!({ "id": "itg_2", "name": "Production database", "kind": "system", "computer": "Mac Studio", "reach": "project", "state": "approved", "environment": "Prod DB", "envVar": "DATABASE_URL" })).unwrap();
        assert_eq!(system.kind_label(), "Live system");
        assert_eq!(
            system.where_line(),
            "Through Prod DB · $DATABASE_URL · writes always ask"
        );
        assert!(!system.has_reach());
        let login: TargetView = serde_json::from_value(json!({ "id": "itg_3", "name": "gcloud login", "kind": "login", "login": "gcloud", "computer": "Mac Studio", "reach": "computer", "state": "approved" })).unwrap();
        assert_eq!(
            login.where_line(),
            "Mac Studio · This computer · writes always ask"
        );
        assert!(login.has_reach());
        assert_eq!(target.state_label(), "Reads retained");
        assert_eq!(target.last_used_line(0), "Not used yet");
        assert_eq!(
            reach_options(),
            vec!["This computer", "All my computers in this project"]
        );
        assert_eq!(
            reach_at(reach_index(InvestigationReach::Project)),
            InvestigationReach::Project
        );
    }

    #[test]
    fn a_new_rule_names_its_level() {
        let rule = NewRule {
            behavior: InvestigationBehavior::Deny,
            pattern: " Run(appctl clear-data) ".into(),
            project_id: Some("proj_1".into()),
            runtime_id: None,
        };
        assert_eq!(
            rule.payload(),
            json!({ "level": "project", "behavior": "deny", "pattern": "Run(appctl clear-data)", "projectId": "proj_1", "runtimeId": null })
        );
    }

    #[test]
    fn decisions_round_trip_through_the_chat() {
        let decision = InvestigationDecision {
            approved: false,
            remember: false,
            reach: InvestigationReach::Computer,
            note: Some("Keep collecting logs: please".into()),
        };
        assert_eq!(
            decision.encode(),
            "investigate:no:computer:Keep collecting logs: please"
        );
        assert_eq!(
            InvestigationDecision::decode(&decision.encode()),
            Some(decision)
        );
        let always = InvestigationDecision {
            approved: true,
            remember: true,
            reach: InvestigationReach::Project,
            note: None,
        };
        assert_eq!(
            InvestigationDecision::decode(&always.encode()),
            Some(always)
        );
        assert_eq!(InvestigationDecision::decode("approve"), None);
        assert_eq!(declined_approval(&decline_question("apv_1")), Some("apv_1"));
        assert_eq!(declined_approval("What should I do?"), None);
    }

    #[test]
    fn the_watching_bar_names_stream_and_computer() {
        let watch = WatchView {
            id: "iwt_1".into(),
            stream: "Desktop app log".into(),
            computer: "Mac Studio".into(),
        };
        assert_eq!(
            format!("{WATCHING}{}", watch.bar_detail()),
            "The agent is watching · Desktop app log · Mac Studio"
        );
        assert!(touches_watches("investigate.watch.stopped"));
    }

    #[test]
    fn a_login_write_and_a_control_plane_approval_read_as_what_they_are() {
        let write = InvestigationApproval::from_data(&approval(
            "investigate_command",
            json!({ "target": "Desktop app", "computer": "Mac Studio", "command": "gcloud run jobs execute migrate", "write": true, "logins": ["gcloud"], "approveLabel": "Yes, this one write", "prefix": null }),
        ))
        .unwrap();
        assert!(write.write && !write.has_reach);
        assert_eq!(write.approve_label, "Yes, this one write");
        assert_eq!(write.facts, vec!["Runs under your gcloud login".to_owned()]);
        let control = InvestigationApproval::from_data(&approval(
            "investigate_target",
            json!({ "target": "Autopilot control plane", "kind": "control_plane", "computer": "Control plane", "scope": "Why capture fails", "reaches": [] }),
        ))
        .unwrap();
        assert!(!control.has_reach);
        assert_eq!(control.facts.len(), 3);
        let login = InvestigationApproval::from_data(&approval(
            "investigate_target",
            json!({ "target": "gcloud login", "kind": "login", "login": "gcloud", "computer": "Mac Studio", "reaches": ["computer", "project"], "approveLabel": "Allow this login" }),
        ))
        .unwrap();
        assert!(login.has_reach);
        assert_eq!(login.approve_label, "Allow this login");
        assert!(login.facts[0].starts_with("Login · gcloud"));
    }
}
