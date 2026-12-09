//! Voice mode (`voice.ts`): the voice chat on the supervisor surface, what it
//! can point at, and the message the app posts.

use crate::schema::{Issue, PathSegment};
use crate::workspace::{enabled_contributions, InstalledPlugin, Layout, ViewPlacement};
use crate::{contract, view};
use serde_json::Value;

pub const VOICE_CHAT_ID: &str = "voice";

#[contract]
pub enum VoiceTargetKind {
    Project,
    Board,
    Task,
    Workstream,
    Decision,
    Approval,
    Design,
    Settings,
    #[contract(rename = "needs-you")]
    NeedsYou,
    Notes,
    #[contract(rename = "head-of-product")]
    HeadOfProduct,
    #[contract(rename = "settings-section")]
    SettingsSection,
    View,
}

impl VoiceTargetKind {
    /// The fields a client must send for this kind; the server fills in a missing parent.
    pub fn required(self) -> &'static [&'static str] {
        match self {
            VoiceTargetKind::Project | VoiceTargetKind::Board | VoiceTargetKind::Notes => &["projectId"],
            VoiceTargetKind::Task | VoiceTargetKind::Design => &["projectId", "taskId"],
            VoiceTargetKind::Workstream => &["workstreamId"],
            VoiceTargetKind::Decision => &["projectId", "conversationId", "actionId"],
            VoiceTargetKind::Approval => &["workstreamId", "approvalId"],
            VoiceTargetKind::Settings | VoiceTargetKind::NeedsYou | VoiceTargetKind::HeadOfProduct => &[],
            VoiceTargetKind::SettingsSection => &["section"],
            VoiceTargetKind::View => &["screen"],
        }
    }
}

fn target_needs_ids(value: &Value) -> Vec<Issue> {
    let Some(kind) = value.get("kind").and_then(Value::as_str) else { return Vec::new() };
    let Some(target) = VoiceTargetKind::ALL.iter().find(|candidate| candidate.as_str() == kind) else { return Vec::new() };
    target
        .required()
        .iter()
        .filter(|field| !value.get(**field).and_then(Value::as_str).is_some_and(|id| !id.is_empty()))
        .map(|field| Issue::custom(vec![PathSegment::from(*field)], format!("A {kind} target requires {field}")))
        .collect()
}

/// Something in the app the voice agent talks about, navigates to or decides on.
#[contract(refine = target_needs_ids, derive(Eq))]
pub struct VoiceTarget {
    pub kind: VoiceTargetKind,
    #[contract(min = 1, max = 200)]
    pub project_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub task_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub workstream_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub conversation_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub action_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub approval_id: Option<String>,
    /// A section of the app's Settings, by its layout id (`voice`, `accounts`).
    #[contract(min = 1, max = 80)]
    pub section: Option<String>,
    /// One of the app's views, by its layout id (`engineering`, `planning`).
    #[contract(min = 1, max = 80)]
    pub screen: Option<String>,
    /// A tab of `screen`, by its contribution id (`board`, `notes`).
    #[contract(min = 1, max = 80)]
    pub tab: Option<String>,
}

impl VoiceTarget {
    /// A target of `kind` naming nothing yet.
    pub fn of(kind: VoiceTargetKind) -> Self {
        Self {
            kind,
            project_id: None,
            task_id: None,
            workstream_id: None,
            conversation_id: None,
            action_id: None,
            approval_id: None,
            section: None,
            screen: None,
            tab: None,
        }
    }
}

/// A tab of a view, as voice can open it.
#[view(derive(Eq))]
pub struct VoiceScreenTab {
    pub id: String,
    pub title: String,
}

/// One of the app's views as voice can open it, with the tabs the layout gives it.
#[view(derive(Eq))]
pub struct VoiceScreen {
    pub id: String,
    pub title: String,
    /// What the view is for, from its plugin.
    pub description: String,
    pub placement: ViewPlacement,
    pub tabs: Vec<VoiceScreenTab>,
}

/// The views a `view` target may name: the effective layout's views, each with the tabs in its plugin's slots.
pub fn voice_screens(plugins: &[InstalledPlugin], resolved: &Layout) -> Vec<VoiceScreen> {
    let available = enabled_contributions(plugins);
    let owner_of = |reference: &str| reference.split('/').next().unwrap_or_default().to_owned();
    resolved
        .views
        .iter()
        .map(|view| {
            let owner = owner_of(&view.contribution);
            let mut tabs: Vec<VoiceScreenTab> = Vec::new();
            for (slot, entries) in &resolved.slots {
                if owner_of(slot) != owner {
                    continue;
                }
                for tab in entries.iter().filter_map(|entry| available.get(entry)).filter(|tab| tab.kind == "tab") {
                    if !tabs.iter().any(|known| known.id == tab.id) {
                        tabs.push(VoiceScreenTab { id: tab.id.clone(), title: tab.title.clone() });
                    }
                }
            }
            VoiceScreen {
                id: view.id.clone(),
                title: view
                    .title
                    .clone()
                    .or_else(|| available.get(&view.contribution).map(|contribution| contribution.title.clone()))
                    .unwrap_or_else(|| view.id.clone()),
                description: plugins
                    .iter()
                    .find(|plugin| plugin.manifest.id == owner)
                    .map(|plugin| plugin.manifest.description.clone())
                    .unwrap_or_default(),
                placement: view.placement,
                tabs,
            }
        })
        .collect()
}

/// Why a `view` target cannot be shown, or `None` when the layout has its screen and tab.
pub fn voice_screen_problem(screens: &[VoiceScreen], screen: Option<&str>, tab: Option<&str>) -> Option<String> {
    let Some(found) = screens.iter().find(|candidate| Some(candidate.id.as_str()) == screen) else {
        return Some(format!("There is no view \"{}\"", screen.unwrap_or_default()));
    };
    match tab {
        Some(tab) if !found.tabs.iter().any(|known| known.id == tab) => Some(format!("The {} view has no tab \"{tab}\"", found.title)),
        _ => None,
    }
}

#[contract]
pub enum VoiceOrigin {
    User,
    System,
}

/// What the app is showing when the user speaks, so "this ticket" and "the board" have something to refer to.
#[contract(derive(Default, Eq))]
pub struct VoiceView {
    /// The view on show, by its layout id (`engineering`, `planning`, `design`, `projects`).
    #[contract(min = 1, max = 80)]
    pub screen: String,
    #[contract(min = 1, max = 200)]
    pub project_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub workstream_id: Option<String>,
    #[contract(min = 1, max = 200)]
    pub task_id: Option<String>,
    #[contract(min = 1, max = 80)]
    pub tab: Option<String>,
    #[contract(min = 1, max = 200)]
    pub conversation_id: Option<String>,
}

/// `POST /api/voice/messages`: a transcribed command, or a notice the app raises itself about `about`.
#[contract]
pub struct VoiceMessage {
    #[contract(trim, min = 1, max = 20000)]
    pub text: String,
    #[contract(min = 1, max = 200)]
    pub request_key: String,
    pub origin: Option<VoiceOrigin>,
    pub about: Option<VoiceTarget>,
    pub view: Option<VoiceView>,
}

/// Why a voice message went to the harness agent instead of a fast tier. `jev_failed` is followed by `:<code>`.
pub const VOICE_ROUTE_REASONS: &[&str] = &["no_key", "jev_failed", "jev_escalated", "low_confidence", "system_notice", "no_fast_match"];

/// The `voice.route` chat event: why a message went to the harness agent (tier 2).
#[view(derive(Default))]
pub struct VoiceRoute {
    /// One of `VOICE_ROUTE_REASONS`.
    pub reason: String,
    /// With `low_confidence`: how sure Jev was, and what it needed to be.
    pub confidence: Option<f64>,
    pub threshold: Option<f64>,
}

/// On a voice chat's final `agent.message`: the tier that answered (0 no model, 1 Jev, 2 the agent), how long it
/// took and, for tier 2, the `VoiceRoute` facts.
#[view(derive(Default))]
pub struct VoiceVia {
    pub tier: u8,
    pub ms: u64,
    pub reason: Option<String>,
    pub confidence: Option<f64>,
    pub threshold: Option<f64>,
}

/// Words that carry no meaning in a command ("Okay, open the board please" is "open the board").
pub const VOICE_FILLER: &[&str] = &["please", "okay", "ok", "um", "uh", "well", "hey", "autopilot", "thanks"];

/// What people call a view when its title is not the word they use, by the view's layout id.
pub const VOICE_VIEW_SYNONYMS: &[(&str, &[&str])] = &[
    ("engineering", &["work", "workstreams"]),
    ("planning", &["plan", "pm", "project manager"]),
    ("design", &["designs"]),
    ("canvas", &["canvases", "flows"]),
    ("projects", &["project list", "portfolio"]),
];

/// What voice says in the same words whether the app or the server answers, with `{…}` for what the speaker fills
/// in. A target's sentence names it; "Showing …" is that sentence with its first letter lowered. `view` and `tab`
/// are said as they are.
pub const VOICE_SENTENCES: &[(&str, &str)] = &[
    ("project", "The project {project}."),
    ("board", "The board of {project}."),
    ("notes", "The notes of {project}."),
    ("head-of-product", "The Head of Product."),
    ("settings", "The settings."),
    ("settings-section", "The {section} settings."),
    ("task", "The ticket {ticket} in {project}, status {status}."),
    ("view", "Opening {screen}."),
    ("tab", "Opening {tab} in {screen}."),
    ("attention", "Workstream \"{workstream}\" in {project} needs you ({kind}): {detail}"),
    ("pending-none", "Nothing is waiting on you."),
    ("pending-one", "One thing is waiting on you."),
    ("pending-many", "{count} things are waiting on you."),
    ("pending-more", "And {count} more."),
];

/// How many waiting items are said one by one before "and N more".
pub const VOICE_PENDING_SPOKEN: usize = 3;

/// `VOICE_SENTENCES[kind]` with its `{…}` filled in; a name without a value is dropped.
pub fn voice_sentence(kind: &str, values: &[(&str, &str)]) -> String {
    let template = VOICE_SENTENCES.iter().find(|(known, _)| *known == kind).map_or("", |(_, sentence)| sentence);
    let mut said = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        said.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else { break };
        let name = &rest[open + 1..open + close];
        said.push_str(values.iter().find(|(known, _)| *known == name).map_or("", |(_, value)| value));
        rest = &rest[open + close + 1..];
    }
    said.push_str(rest);
    said
}

impl VoiceVia {
    /// Why the message reached the agent, when the server said.
    pub fn route(&self) -> Option<VoiceRoute> {
        self.reason.clone().map(|reason| VoiceRoute { reason, confidence: self.confidence, threshold: self.threshold })
    }
}

pub const VOICE_TOOLS: &[&str] = &["status", "pending", "show", "instruct_pm", "start_work", "stop_work", "decide"];

/// The Head of Product's tools: it reads any project, directs and asks its
/// PM, and never starts, stops or approves anything itself.
pub const HEAD_OF_PRODUCT_TOOLS: &[&str] = &["status", "pending", "instruct_pm", "ask_pm"];

/// `SUPERVISOR_CHAT_TOOLS`: the prefix one chat on the supervisor surface
/// calls its tools by, and those tools.
pub fn supervisor_chat_tools(chat_id: &str) -> Option<(&'static str, &'static [&'static str])> {
    match chat_id {
        VOICE_CHAT_ID => Some(("voice", VOICE_TOOLS)),
        crate::supervisor::SUPERVISOR_ID => Some(("supervisor", HEAD_OF_PRODUCT_TOOLS)),
        _ => None,
    }
}

/// `SUPERVISOR_TOOL_USAGE[tool]`: what the agent is told about one of its tools.
pub fn supervisor_tool_usage(tool: &str) -> &'static str {
    crate::constants::value("SUPERVISOR_TOOL_USAGE").get(tool).and_then(Value::as_str).unwrap_or_default()
}

pub fn voice_objective() -> &'static str {
    crate::constants::text("VOICE_OBJECTIVE")
}

pub fn voice_system_notice() -> &'static str {
    crate::constants::text("VOICE_SYSTEM_NOTICE")
}

pub fn voice_likely_note() -> &'static str {
    crate::constants::text("VOICE_LIKELY_NOTE")
}

/// The `ui.focus` chat event: the app navigates to `target` and highlights it.
#[view]
pub struct VoiceFocus {
    pub target: VoiceTarget,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_target_kind_needs_exactly_its_own_ids() {
        for kind in VoiceTargetKind::ALL {
            let mut full = json!({ "kind": kind.as_str() });
            for field in kind.required() {
                full[*field] = json!("id_1");
            }
            let target = crate::parse::<VoiceTarget>(&full).unwrap();
            assert_eq!(target.kind, *kind);
            for field in kind.required() {
                let mut partial = full.clone();
                partial.as_object_mut().unwrap().remove(*field);
                let err = crate::parse::<VoiceTarget>(&partial).unwrap_err();
                assert_eq!(err.message(), format!("A {} target requires {field}", kind.as_str()));
                assert_eq!(err.issues[0].path, vec![PathSegment::from(*field)]);
            }
        }
    }

    #[test]
    fn a_notice_carries_its_origin_and_a_checked_target() {
        let notice = json!({ "text": " Waiting ", "requestKey": "k", "origin": "system", "about": { "kind": "approval", "workstreamId": "ws_1", "approvalId": "apv_1" } });
        let message = crate::parse::<VoiceMessage>(&notice).unwrap();
        assert_eq!(message.text, "Waiting");
        assert_eq!(message.origin, Some(VoiceOrigin::System));
        assert_eq!(message.about.unwrap().approval_id.as_deref(), Some("apv_1"));
        let old = crate::parse::<VoiceMessage>(&json!({ "text": "Hi", "requestKey": "k" })).unwrap();
        assert_eq!(old.view, None, "a body from before `view` still parses");
        let bad = json!({ "text": "Hi", "requestKey": "k", "about": { "kind": "approval", "workstreamId": "ws_1" } });
        let err = crate::parse::<VoiceMessage>(&bad).unwrap_err();
        assert_eq!(err.issues[0].path, vec![PathSegment::from("about"), PathSegment::from("approvalId")]);
    }

    #[test]
    fn the_view_and_the_new_target_kinds_round_trip() {
        let body = json!({ "text": "Open this", "requestKey": "k", "view": { "screen": "planning", "projectId": "proj_1", "taskId": "ptask_1", "tab": "board" } });
        let message = crate::parse::<VoiceMessage>(&body).unwrap();
        assert_eq!(message.view.as_ref().unwrap().task_id.as_deref(), Some("ptask_1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), body);
        assert!(crate::parse::<VoiceMessage>(&json!({ "text": "Hi", "requestKey": "k", "view": { "projectId": "proj_1" } })).is_err());

        for target in [
            json!({ "kind": "notes", "projectId": "proj_1" }),
            json!({ "kind": "head-of-product" }),
            json!({ "kind": "settings-section", "section": "voice" }),
        ] {
            let parsed = crate::parse::<VoiceTarget>(&target).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), target);
        }
        let via: VoiceVia = serde_json::from_value(json!({ "tier": 1, "ms": 412 })).unwrap();
        assert_eq!((via.tier, via.ms, via.route()), (1, 412, None));
    }

    #[test]
    fn a_target_sentence_is_filled_in_by_name() {
        assert_eq!(voice_sentence("board", &[("project", "Atlas")]), "The board of Atlas.");
        assert_eq!(voice_sentence("tab", &[("tab", "Board"), ("screen", "Planning")]), "Opening Board in Planning.");
        assert_eq!(voice_sentence("settings", &[]), "The settings.");
        assert_eq!(voice_sentence("pending-many", &[("count", "5")]), "5 things are waiting on you.");
        assert_eq!(voice_sentence("calendar", &[]), "");
    }

    #[test]
    fn a_tier_two_reply_says_why_it_reached_the_agent() {
        let via: VoiceVia =
            serde_json::from_value(json!({ "tier": 2, "ms": 9000, "reason": "low_confidence", "confidence": 0.42, "threshold": 0.6, "later": true })).unwrap();
        let route = via.route().unwrap();
        assert_eq!((route.reason.as_str(), route.confidence, route.threshold), ("low_confidence", Some(0.42), Some(0.6)));
        let early: VoiceRoute = serde_json::from_value(json!({ "tier": 2, "reason": "jev_failed:timeout", "projectIds": [] })).unwrap();
        assert_eq!((early.reason.as_str(), early.confidence), ("jev_failed:timeout", None));
    }

    #[test]
    fn a_view_target_names_a_screen_the_layout_has_and_a_tab_of_it() {
        let target = json!({ "kind": "view", "screen": "planning", "tab": "board", "projectId": "proj_1" });
        let parsed = crate::parse::<VoiceTarget>(&target).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), target);
        let err = crate::parse::<VoiceTarget>(&json!({ "kind": "view", "tab": "board" })).unwrap_err();
        assert_eq!(err.message(), "A view target requires screen");

        let plugins: Vec<InstalledPlugin> = crate::workspace::builtin_plugins()
            .iter()
            .map(|manifest| InstalledPlugin { manifest: manifest.clone(), enabled: true, builtin: true, server: None, provides: None })
            .collect();
        let screens = voice_screens(&plugins, crate::workspace::default_layout());
        let ids: Vec<&str> = screens.iter().map(|screen| screen.id.as_str()).collect();
        assert_eq!(ids, ["engineering", "design", "planning", "projects", "settings"]);
        let planning = &screens[2];
        assert_eq!((planning.title.as_str(), planning.placement), ("Planning", ViewPlacement::Main));
        assert_eq!(planning.description, "The PM, the board, notes and memory.");
        let tabs: Vec<&str> = planning.tabs.iter().map(|tab| tab.id.as_str()).collect();
        assert_eq!(tabs, ["conversation", "breakouts", "board", "notes", "memory", "mcps", "terminal", "settings"]);
        assert_eq!(screens[4].tabs.iter().map(|tab| tab.title.as_str()).next_back(), Some("Plugins"), "a tab another plugin adds to the view's slot counts");

        assert_eq!(voice_screen_problem(&screens, Some("planning"), Some("board")), None);
        assert_eq!(voice_screen_problem(&screens, Some("design"), None), None);
        assert_eq!(voice_screen_problem(&screens, Some("calendar"), None).as_deref(), Some("There is no view \"calendar\""));
        assert_eq!(voice_screen_problem(&screens, Some("design"), Some("board")).as_deref(), Some("The Design view has no tab \"board\""));
        assert_eq!(voice_screen_problem(&screens, None, None).as_deref(), Some("There is no view \"\""));
    }
}
