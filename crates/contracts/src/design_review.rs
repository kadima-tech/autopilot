use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::harness::HarnessModelCatalog;
use crate::schema::Schema;
use crate::{constant_table, constants, contract, view};

#[contract]
pub enum DesignStage {
    Brief,
    Critique,
    Directions,
    Spec,
    Handoff,
}

impl DesignStage {
    pub fn label(self) -> &'static str {
        match self {
            DesignStage::Brief => "Brief",
            DesignStage::Critique => "Critique",
            DesignStage::Directions => "Directions",
            DesignStage::Spec => "Spec",
            DesignStage::Handoff => "Handoff",
        }
    }

    pub fn index(self) -> usize {
        DesignStage::ALL.iter().position(|stage| *stage == self).unwrap_or(0)
    }

    pub fn phase(self) -> DesignPhase {
        match self {
            DesignStage::Handoff => DesignPhase::Handoff,
            DesignStage::Directions | DesignStage::Spec => DesignPhase::Designs,
            _ => DesignPhase::Discovery,
        }
    }

    pub fn gate(self) -> Option<DesignGate> {
        design_gates().iter().find(|gate| gate.stage == self).map(|gate| gate.id)
    }
}

/// The three things a reviewer thinks about, over the five fixed stages.
#[contract]
pub enum DesignPhase {
    Discovery,
    Designs,
    Handoff,
}

impl DesignPhase {
    pub fn label(self) -> &'static str {
        match self {
            DesignPhase::Discovery => "Discovery",
            DesignPhase::Designs => "Designs",
            DesignPhase::Handoff => "Handoff",
        }
    }
}

#[contract(rename_all = "kebab-case")]
pub enum DesignOutputMode {
    AnnotatedSpec,
    HtmlPrototype,
    GeneratedImage,
}

impl DesignOutputMode {
    pub fn label(self) -> String {
        design_mode_definitions()
            .iter()
            .find(|definition| definition.id == self)
            .map(|definition| definition.label.clone())
            .unwrap_or_else(|| self.as_str().to_string())
    }
}

/// Why a design ticket exists.
#[contract]
pub enum DesignIntent {
    NewFeature,
    Iteration,
}

impl DesignIntent {
    pub fn label(self) -> &'static str {
        match self {
            DesignIntent::NewFeature => "New feature",
            DesignIntent::Iteration => "Iteration",
        }
    }
}

pub const DESIGN_DEFAULT_COUNT: i64 = 4;
pub const DESIGN_MIN_COUNT: i64 = 1;
pub const DESIGN_MAX_COUNT: i64 = 8;

fn design_count_input(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => crate::js::parse_int(text),
        Value::Bool(flag) => crate::js::parse_int(if *flag { "true" } else { "false" }),
        _ => f64::NAN,
    }
}

pub fn normalize_design_count(value: &Value, fallback: i64) -> i64 {
    let parsed = design_count_input(value);
    if !parsed.is_finite() {
        return fallback;
    }
    (parsed.trunc() as i64).clamp(DESIGN_MIN_COUNT, DESIGN_MAX_COUNT)
}

pub fn is_valid_design_count(value: &Value) -> bool {
    let parsed = design_count_input(value);
    parsed.is_finite() && parsed.fract() == 0.0 && parsed >= DESIGN_MIN_COUNT as f64 && parsed <= DESIGN_MAX_COUNT as f64
}

/// The three-stage funnel a design session moves through.
#[contract]
pub enum DesignSessionStage {
    Explore,
    Select,
    Prototype,
}

impl DesignSessionStage {
    pub fn label(self) -> &'static str {
        match self {
            DesignSessionStage::Explore => "Explore",
            DesignSessionStage::Select => "Select",
            DesignSessionStage::Prototype => "Prototype",
        }
    }
}

/// An explicit carry-forward decision. It is not a gate approval.
#[contract]
pub enum DesignDirectionDecision {
    Keep,
    Discard,
}

#[view]
pub struct DesignDirectionSelectionView {
    pub direction_id: String,
    pub direction_name: String,
    pub decision: DesignDirectionDecision,
    pub note: String,
    /// The directions version this decision belongs to.
    pub version_id: String,
    pub version: i64,
    pub decided_at: String,
}

/// The prototype link recorded on a spec artifact.
#[contract]
pub struct DesignPrototypeLink {
    /// Always true: this artifact is a review prototype, not shipped behaviour.
    #[contract(literal = true)]
    pub prototype: bool,
    #[contract(literal = "Prototype")]
    pub label: String,
    #[contract(min = 1, max = 100)]
    pub direction_id: String,
    #[contract(min = 1, max = 300)]
    pub direction_name: String,
    /// The directions version the source direction came from.
    #[contract(min = 1, max = 200)]
    pub source_version_id: String,
    #[contract(positive)]
    pub source_version: i64,
    /// Same as `sourceVersion`; named for the review surface.
    #[contract(positive)]
    pub iteration: i64,
}

#[contract]
pub enum DesignPrototypeState {
    None,
    Available,
    Unavailable,
    Broken,
}

#[contract]
pub enum DesignPrototypeFormat {
    Html,
    Markdown,
}

/// What the review surface can honestly say about a clickable prototype.
#[view]
pub struct DesignPrototypeView {
    pub state: DesignPrototypeState,
    pub label: String,
    pub version_id: Option<String>,
    pub version: Option<i64>,
    pub title: Option<String>,
    pub format: Option<DesignPrototypeFormat>,
    pub clickable: bool,
    pub direction_id: Option<String>,
    pub direction_name: Option<String>,
    pub source_version_id: Option<String>,
    pub source_version: Option<i64>,
    pub iteration: Option<i64>,
    pub reason: Option<String>,
}

/// The session funnel and requested/produced counts shown above the tabs.
#[view]
pub struct DesignSessionView {
    pub stage: DesignSessionStage,
    pub requested_count: i64,
    pub produced_count: i64,
    /// The latest directions version, which is the current iteration.
    pub iteration: i64,
    pub selections: Vec<DesignDirectionSelectionView>,
    /// Directions kept in the latest iteration; what carries into the next stage.
    pub carried_forward: Vec<DesignDirectionSelectionView>,
    pub prototype: DesignPrototypeView,
}

/// Facts about the surface an iteration is improving.
#[contract]
pub struct DesignContext {
    #[contract(default)]
    pub route: String,
    #[contract(default)]
    pub components: Vec<String>,
    #[contract(default)]
    pub screens: Vec<String>,
    #[contract(default)]
    pub patterns: Vec<String>,
    #[contract(default)]
    pub evidence: String,
}

/// How well the current product could be captured for a design pass.
#[contract]
pub enum DesignGroundingStatus {
    Captured,
    Partial,
    Unavailable,
}

#[contract]
pub struct DesignGroundingRepository {
    #[contract(min = 1, max = 200)]
    pub id: String,
    #[contract(min = 1, max = 300)]
    pub name: String,
    #[contract(max = 2000, nullable)]
    pub remote_url: Option<String>,
    #[contract(min = 1, max = 300)]
    pub default_branch: String,
}

/// Where a grounding pack came from.
#[contract]
pub struct DesignGroundingProvenance {
    pub repository: DesignGroundingRepository,
    /// Ref the commit was resolved from, e.g. refs/remotes/origin/main.
    #[contract(min = 1, max = 500)]
    pub r#ref: String,
    #[contract(regex("^[0-9a-f]{7,64}$", "i", "a grounding commit must be a git SHA"))]
    pub commit: String,
    #[contract(min = 7, max = 64)]
    pub short_commit: String,
    #[contract(min = 1, max = 100)]
    pub captured_at: String,
    /// The running app the screenshots were taken from, if any.
    #[contract(max = 2000, nullable)]
    pub runtime_url: Option<String>,
    #[contract(max = 64, nullable)]
    pub runtime_commit: Option<String>,
    /// True only when both commits are known and equal.
    #[contract(nullable)]
    pub commit_matches_runtime: Option<bool>,
}

/// One current-product screen in scope, with its screenshot when captured.
#[contract]
pub struct DesignGroundingScreen {
    #[contract(min = 1, max = 200)]
    pub id: String,
    #[contract(min = 1, max = 300)]
    pub name: String,
    #[contract(max = 2000)]
    pub route: String,
    /// API URL of the captured PNG; null when capture failed.
    #[contract(max = 2000, nullable)]
    pub url: Option<String>,
    /// UI steps used to reach a state-routed screen, when it needed any.
    #[contract(max = 20, items(max = 200))]
    pub clicks: Option<Vec<String>>,
    /// Stored attachment id, so a reviewer can resolve the image.
    #[contract(max = 200, nullable)]
    pub attachment_id: Option<String>,
    #[contract(max = 300)]
    pub alt: String,
    pub captured: bool,
    #[contract(max = 3000, nullable)]
    pub missing_reason: Option<String>,
}

#[contract]
pub struct DesignRequestedScreen {
    #[contract(max = 300)]
    pub name: String,
    #[contract(max = 2000)]
    pub route: String,
}

/// A component that exists in the merged product at the grounding commit.
#[contract]
pub struct DesignGroundingComponent {
    #[contract(min = 1, max = 300)]
    pub name: String,
    #[contract(min = 1, max = 1000)]
    pub path: String,
}

/// A design token read from the product's stylesheet at the grounding commit.
#[contract]
pub struct DesignGroundingToken {
    #[contract(min = 1, max = 200)]
    pub name: String,
    #[contract(max = 500)]
    pub value: String,
    #[contract(min = 1, max = 1000)]
    pub source: String,
}

/// A layout/interaction convention observed in the scoped product source.
#[contract]
pub struct DesignGroundingConvention {
    #[contract(min = 1, max = 500)]
    pub name: String,
    #[contract(min = 1, max = 1000)]
    pub evidence: String,
}

#[contract]
pub enum DesignGroundingMissingKind {
    Commit,
    Screen,
    Component,
    Token,
    Convention,
    Runtime,
    Scope,
}

/// Exactly what could not be grounded.
#[contract]
pub struct DesignGroundingMissing {
    pub kind: DesignGroundingMissingKind,
    #[contract(min = 1, max = 3000)]
    pub detail: String,
    #[contract(max = 2000)]
    pub route: Option<String>,
}

/// The current-product grounding of one design pass: an evidence pack, never a second component library.
#[contract]
pub struct DesignGrounding {
    pub status: DesignGroundingStatus,
    #[contract(nullable)]
    pub provenance: Option<DesignGroundingProvenance>,
    #[contract(max = 50)]
    pub requested_screens: Vec<DesignRequestedScreen>,
    #[contract(max = 50)]
    pub screens: Vec<DesignGroundingScreen>,
    #[contract(max = 200)]
    pub components: Vec<DesignGroundingComponent>,
    #[contract(max = 300)]
    pub tokens: Vec<DesignGroundingToken>,
    #[contract(max = 100)]
    pub conventions: Vec<DesignGroundingConvention>,
    #[contract(max = 100)]
    pub missing: Vec<DesignGroundingMissing>,
    /// A provisional pass must not present invented UI as grounded.
    pub provisional: bool,
    #[contract(max = 50, items(max = 3000))]
    pub notes: Vec<String>,
}

/// What a proposal reuses, changes and adds.
#[contract]
pub struct DesignProposalImpact {
    /// Names that must resolve against the grounding inventory.
    #[contract(max = 100, items(max = 500))]
    pub reuse: Vec<String>,
    #[contract(max = 100, items(max = 500))]
    pub change: Vec<String>,
    #[contract(max = 100, items(max = 500))]
    pub add: Vec<String>,
    #[contract(max = 5000)]
    pub new_pattern_justification: Option<String>,
}

/// A named addition that has to explain why the existing product is not enough.
#[contract]
pub struct DesignNewPattern {
    #[contract(min = 1, max = 500)]
    pub name: String,
    #[contract(min = 1, max = 5000)]
    pub why_existing_insufficient: String,
}

/// The current-state section every design artifact carries, copied from the immutable grounding pack.
#[contract]
pub struct DesignCurrentState {
    #[contract(nullable)]
    pub provenance: Option<DesignGroundingProvenance>,
    #[contract(max = 50)]
    pub screenshots: Vec<DesignGroundingScreen>,
    #[contract(max = 100, items(max = 500))]
    pub reuse: Vec<String>,
    #[contract(max = 100, items(max = 500))]
    pub change: Vec<String>,
    #[contract(max = 100, items(max = 500))]
    pub add: Vec<String>,
    #[contract(max = 50)]
    pub new_patterns: Vec<DesignNewPattern>,
    #[contract(max = 100)]
    pub missing: Vec<DesignGroundingMissing>,
    pub provisional: bool,
    #[contract(max = 5000)]
    pub summary: String,
}

#[contract]
pub enum DesignHarnessNeed {
    Text,
    Files,
    Html,
    Image,
}

#[contract]
pub enum DesignArtifactFormat {
    Markdown,
    Html,
    Image,
}

#[view]
pub struct DesignModeDefinition {
    pub id: DesignOutputMode,
    pub label: String,
    pub description: String,
    pub needs: Vec<DesignHarnessNeed>,
}

pub fn design_mode_definitions() -> &'static [DesignModeDefinition] {
    constant_table!("DESIGN_MODE_DEFINITIONS", Vec<DesignModeDefinition>)
}

#[contract]
pub enum DesignGate {
    G1,
    G2,
    G3,
}

#[view]
pub struct DesignGateDefinition {
    pub id: DesignGate,
    pub stage: DesignStage,
    pub label: String,
    pub decision: String,
}

pub fn design_gates() -> &'static [DesignGateDefinition] {
    constant_table!("DESIGN_GATES", Vec<DesignGateDefinition>)
}

/// The gate a design waits at, from the stages it has a version of and the gates that were approved.
pub fn awaiting_gate(handed_off: bool, produced: impl Fn(DesignStage) -> bool, approved: impl Fn(DesignGate) -> bool) -> Option<DesignGate> {
    if handed_off {
        return None;
    }
    if !approved(DesignGate::G1) {
        return produced(DesignStage::Brief).then_some(DesignGate::G1);
    }
    if !produced(DesignStage::Critique) || !produced(DesignStage::Directions) {
        return None;
    }
    if !approved(DesignGate::G2) {
        return Some(DesignGate::G2);
    }
    (produced(DesignStage::Spec) && !approved(DesignGate::G3)).then_some(DesignGate::G3)
}

#[contract]
pub enum DesignReviewStatus {
    InProgress,
    Approved,
    HandedOff,
    Blocked,
}

#[contract]
pub struct DesignDirectionVariant {
    #[contract(trim, min = 1, max = 100)]
    pub id: String,
    #[contract(trim, min = 1, max = 300)]
    pub name: String,
    #[contract(min = 1, max = 5000)]
    pub summary: String,
    #[contract(max = 20, items(max = 5000))]
    pub tradeoffs: Vec<String>,
    #[contract(min = 1, max = 5000)]
    pub best_for: String,
    /// Reuse/change/add summary and any new-pattern justification.
    pub impact: Option<DesignProposalImpact>,
}

#[contract]
pub struct DesignAnnotation {
    #[contract(min = 1, max = 100)]
    pub id: String,
    #[contract(min = 1, max = 500)]
    pub target: String,
    #[contract(min = 1, max = 20000)]
    pub note: String,
}

/// One visual design the studio shows side by side with its siblings.
#[contract]
pub struct DesignVisualOption {
    #[contract(trim, min = 1, max = 100)]
    pub id: String,
    #[contract(trim, min = 1, max = 300)]
    pub name: String,
    #[contract(min = 1, max = 5000)]
    pub summary: String,
    #[contract(max = 2000000)]
    pub html: Option<String>,
    #[contract(max = 2000000)]
    pub body: Option<String>,
    #[contract(max = 100)]
    pub annotations: Option<Vec<DesignAnnotation>>,
    /// Reuse/change/add summary and any new-pattern justification.
    pub impact: Option<DesignProposalImpact>,
}

#[contract]
pub struct DesignArtifactImage {
    #[contract(max = 5000)]
    pub prompt: String,
    #[contract(max = 1000)]
    pub alt: String,
    #[contract(max = 2000, nullable)]
    pub url: Option<String>,
    pub available: bool,
}

/// A harness may emit Markdown or HTML; the image format is the platform's own.
#[contract]
pub struct DesignArtifact {
    pub kind: DesignStage,
    #[contract(schema = Schema::enumeration(&["markdown", "html"]))]
    pub format: DesignArtifactFormat,
    #[contract(trim, min = 1, max = 500)]
    pub title: String,
    #[contract(trim, min = 1, max = 2000000)]
    pub body: String,
    /// The artifact-level reuse/change/add summary for the chosen proposal.
    pub impact: Option<DesignProposalImpact>,
    #[contract(max = 10)]
    pub directions: Option<Vec<DesignDirectionVariant>>,
    /// Concrete visual designs a reviewer can compare and choose from.
    #[contract(max = 12)]
    pub options: Option<Vec<DesignVisualOption>>,
    #[contract(max = 100)]
    pub annotations: Option<Vec<DesignAnnotation>>,
    pub image: Option<DesignArtifactImage>,
    /// The current-product evidence this pass started from.
    pub grounding: Option<DesignGrounding>,
    /// The artifact's current-state section, derived from `grounding`.
    pub current_state: Option<DesignCurrentState>,
    /// Set on a spec artifact that is a clickable prototype for a direction.
    pub prototype: Option<DesignPrototypeLink>,
    pub meta: Option<Map<String, Value>>,
}

/// The approved, pinned design an engineering worker must build: a reference, not the spec itself.
#[view]
pub struct DesignHandoffReference {
    pub review_id: String,
    pub version_id: String,
    pub version: i64,
    pub title: String,
    pub mode: DesignOutputMode,
    pub format: DesignArtifactFormat,
    /// Absolute path inside the run's worktree.
    pub path: String,
    /// `path` relative to the worktree, where a `git` transport worker writes `body`.
    #[contract(optional)]
    pub relative_path: Option<String>,
    /// The artifact itself, sent only to a `git` transport worker.
    #[contract(optional)]
    pub body: Option<String>,
    /// The visual the reviewer chose, when the pinned artifact is written text describing it.
    #[contract(optional)]
    pub mock: Option<DesignHandoffFile>,
}

/// One materialised file of a pinned design.
#[view]
pub struct DesignHandoffFile {
    pub path: String,
    #[contract(optional)]
    pub relative_path: Option<String>,
    #[contract(optional)]
    pub body: Option<String>,
}

#[contract]
pub enum DesignVersionStatus {
    Draft,
    Approved,
}

#[view]
pub struct DesignVersionView {
    pub id: String,
    pub review_id: String,
    pub stage: DesignStage,
    pub version: i64,
    pub artifact: DesignArtifact,
    pub mode: DesignOutputMode,
    pub pack_id: Option<String>,
    pub harness: String,
    pub harness_reason: String,
    /// Which executor produced the artifact. v1 is the built-in compiler.
    pub generator: String,
    /// The exact stage prompt recorded for provenance.
    pub prompt: String,
    pub notes: String,
    pub status: DesignVersionStatus,
    pub approved_at: Option<String>,
    pub approved_by: Option<String>,
    pub created_at: String,
}

#[contract]
pub enum DesignGateDecision {
    Approved,
    Rejected,
}

#[view]
pub struct DesignGateDecisionView {
    pub id: String,
    pub review_id: String,
    pub gate: DesignGate,
    pub version_id: String,
    pub decision: DesignGateDecision,
    pub direction_id: Option<String>,
    pub note: String,
    pub actor_id: String,
    pub created_at: String,
}

#[view]
pub struct DesignReviewSummary {
    pub id: String,
    pub project_id: String,
    /// The design ticket that owns this review.
    pub project_task_id: Option<String>,
    pub project_task_title: Option<String>,
    /// The feature/implementation ticket this design serves.
    pub design_for_task_id: Option<String>,
    pub design_for_task_title: Option<String>,
    pub intent: DesignIntent,
    pub title: String,
    pub mode: DesignOutputMode,
    pub mode_label: String,
    pub pack_id: Option<String>,
    pub pack_name: Option<String>,
    pub status: DesignReviewStatus,
    pub stage: DesignStage,
    /// The requested directions count for the next/current iteration.
    pub design_count: i64,
    pub session: DesignSessionView,
    pub awaiting_gate: Option<DesignGate>,
    pub pinned_spec_version_id: Option<String>,
    pub handoff_project_task_id: Option<String>,
    pub updated_at: String,
}

#[view]
pub struct DesignReviewView {
    #[contract(flatten)]
    pub summary: DesignReviewSummary,
    pub brief: String,
    /// Current-product evidence attached to this pass; null before a pass starts.
    #[contract(optional)]
    pub grounding: Option<Option<DesignGrounding>>,
    pub stage_versions: IndexMap<DesignStage, Vec<DesignVersionView>>,
    pub versions: Vec<DesignVersionView>,
    pub gates: Vec<DesignGateDecisionView>,
    pub next_stage: Option<DesignStage>,
    pub chosen_direction_id: Option<String>,
    pub chosen_direction_version_id: Option<String>,
    pub pinned_spec: Option<DesignVersionView>,
    pub handoff_version_id: Option<String>,
    pub last_error: Option<String>,
    #[contract(optional)]
    pub executions: Option<Vec<DesignExecutionView>>,
    /// A chronological transcript derived from the immutable review record.
    #[contract(optional)]
    pub conversation: Option<Vec<DesignConversationEntry>>,
    pub created_at: String,
}

pub const DESIGN_MAX_QUESTIONS: usize = 8;

/// A question the design agent stopped to ask instead of guessing.
#[contract]
pub struct DesignQuestion {
    #[contract(trim, min = 1, max = 100)]
    pub id: String,
    #[contract(trim, min = 1, max = 4000)]
    pub prompt: String,
    #[contract(max = 12, items(trim, min = 1, max = 500))]
    pub options: Option<Vec<String>>,
    pub multiple: Option<bool>,
    /// Defaults to true.
    pub allow_text: Option<bool>,
    /// What the agent will assume if the question goes unanswered.
    #[contract(max = 2000)]
    pub assumption: Option<String>,
}

/// design-artifact.json when the agent needs the reviewer first.
#[contract]
pub struct DesignQuestionsOutput {
    #[contract(min = 1, max = DESIGN_MAX_QUESTIONS)]
    pub questions: Vec<DesignQuestion>,
}

pub fn design_questions_text(questions: &[DesignQuestion]) -> String {
    questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let mut lines = vec![format!("{}. {}", index + 1, question.prompt)];
            if let Some(options) = question.options.as_ref().filter(|options| !options.is_empty()) {
                lines.push(format!("   Options: {}", options.join(" · ")));
            }
            if let Some(assumption) = question.assumption.as_deref().map(crate::js::trim).filter(|text| !text.is_empty()) {
                lines.push(format!("   If unanswered: {assumption}"));
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[contract]
pub enum DesignConversationRole {
    User,
    Agent,
    System,
}

#[contract]
pub enum DesignConversationKind {
    Brief,
    Message,
    Stage,
    Question,
    Gate,
    Handoff,
    Error,
}

/// One row of the design studio transcript, projected from the review record.
#[view]
pub struct DesignConversationEntry {
    pub id: String,
    pub role: DesignConversationRole,
    pub kind: DesignConversationKind,
    pub body: String,
    pub stage: Option<DesignStage>,
    pub version_id: Option<String>,
    /// The design turn this user message triggered, when the record still knows it.
    #[contract(optional)]
    pub turn_id: Option<Option<String>>,
    /// Structured questions a turn stopped on; the reviewer answers them inline.
    #[contract(optional)]
    pub questions: Option<Vec<DesignQuestion>>,
    /// Whether a later turn has already followed these questions.
    #[contract(optional)]
    pub answered: Option<bool>,
    pub created_at: String,
}

#[contract]
pub enum DesignPackSource {
    Reference,
}

/// Prompt/stage metadata from a fixed vocabulary, not a third-party plugin.
#[view]
pub struct DesignSkillPack {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub source: DesignPackSource,
    pub stages: Vec<DesignStage>,
    pub modes: Vec<DesignOutputMode>,
    pub needs: Vec<DesignHarnessNeed>,
    pub prompts: IndexMap<DesignStage, String>,
    #[contract(optional)]
    pub default_directions: Option<i64>,
    pub reference: Option<String>,
}

pub const DEFAULT_DESIGN_PACK_ID: &str = "discovery-shotgun";

pub fn design_skill_packs() -> &'static [DesignSkillPack] {
    constant_table!("DESIGN_SKILL_PACKS", Vec<DesignSkillPack>)
}

pub fn design_skill_pack(id: Option<&str>) -> Option<&'static DesignSkillPack> {
    let id = id.filter(|id| !id.is_empty())?;
    design_skill_packs().iter().find(|pack| pack.id == id)
}

pub fn design_stage_prompt(stage: DesignStage) -> &'static str {
    constants::value("DESIGN_STAGE_PROMPTS")[stage.as_str()].as_str().expect("every stage has a prompt")
}

#[contract]
pub enum DesignExecutionStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[view]
pub struct DesignExecutionView {
    pub id: String,
    pub stage: DesignStage,
    pub status: DesignExecutionStatus,
    pub harness: String,
    /// Model the stage ran with; empty means the harness default.
    #[contract(optional)]
    pub model: Option<String>,
    pub notes: String,
    pub progress: String,
    pub error: Option<String>,
    /// Set when the turn completed by asking the reviewer instead of producing an artifact.
    #[contract(optional)]
    pub questions: Option<Vec<DesignQuestion>>,
    pub created_at: String,
    #[contract(optional)]
    pub finished_at: Option<Option<String>>,
}

#[view]
pub struct DesignHarnessCapability {
    pub adapter: String,
    pub name: String,
    /// Detection state as the runtime reported it.
    pub status: crate::harness::HarnessStatus,
    /// Whether the project's harness policy permits this adapter.
    pub allowed: bool,
    pub modes: Vec<DesignOutputMode>,
    pub needs: Vec<DesignHarnessNeed>,
    /// Human-readable reason this harness is or is not qualified.
    pub reason: String,
    /// Live model list; omitted by older control planes and treated as unavailable.
    #[contract(optional)]
    pub models: Option<HarnessModelCatalog>,
}

#[view]
pub struct DesignModeOffering {
    pub id: DesignOutputMode,
    pub label: String,
    pub description: String,
    pub available: bool,
    pub reason: String,
    pub qualified_harnesses: Vec<DesignHarnessCapability>,
}

#[view]
pub struct DesignPackModeOffering {
    pub id: DesignOutputMode,
    pub available: bool,
    pub reason: String,
}

#[view]
pub struct DesignPackOffering {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub source: DesignPackSource,
    pub registered: bool,
    pub available: bool,
    pub reason: String,
    pub stages: Vec<DesignStage>,
    pub modes: Vec<DesignOutputMode>,
    pub needs: Vec<DesignHarnessNeed>,
    pub reference: Option<String>,
    pub available_modes: Vec<DesignPackModeOffering>,
    pub qualified_harnesses: Vec<DesignHarnessCapability>,
}

#[view]
pub struct DesignBuiltinOffering {
    pub label: String,
    pub available: bool,
    pub reason: String,
    pub available_modes: Vec<DesignPackModeOffering>,
}

#[view]
pub struct DesignCapabilityView {
    pub modes: Vec<DesignModeOffering>,
    pub packs: Vec<DesignPackOffering>,
    pub harnesses: Vec<DesignHarnessCapability>,
    /// Built-in prompts are always offered when at least one mode is available.
    pub builtin: DesignBuiltinOffering,
    pub generated_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_design_waits_at_the_first_gate_whose_work_is_there() {
        use DesignGate::*;
        use DesignStage::*;
        let gate = |stages: &[DesignStage], gates: &[DesignGate]| awaiting_gate(false, |stage| stages.contains(&stage), |gate| gates.contains(&gate));
        assert_eq!(gate(&[], &[]), None);
        assert_eq!(gate(&[Brief], &[]), Some(G1));
        assert_eq!(gate(&[Brief, Critique], &[G1]), None);
        assert_eq!(gate(&[Brief, Critique, Directions], &[G1]), Some(G2));
        assert_eq!(gate(&[Brief, Critique, Directions], &[G1, G2]), None);
        assert_eq!(gate(&[Brief, Critique, Directions, Spec], &[G1, G2]), Some(G3));
        assert_eq!(gate(&[Brief, Critique, Directions, Spec], &[G1, G2, G3]), None);
        assert_eq!(awaiting_gate(true, |_| true, |_| false), None);
    }
    use serde_json::json;

    #[test]
    fn design_counts_clamp_like_parse_int() {
        assert_eq!(normalize_design_count(&json!("12abc"), 4), 8);
        assert_eq!(normalize_design_count(&json!(" 2"), 4), 2);
        assert_eq!(normalize_design_count(&json!(null), 4), 4);
        assert_eq!(normalize_design_count(&json!(0.7), 4), 1);
        assert!(is_valid_design_count(&json!("3")));
        assert!(!is_valid_design_count(&json!(2.5)));
    }

    #[test]
    fn tables_read_from_the_constants() {
        assert_eq!(design_gates().len(), 3);
        assert_eq!(DesignStage::Spec.gate(), Some(DesignGate::G3));
        assert_eq!(DesignOutputMode::HtmlPrototype.label(), "Interactive HTML prototype");
        assert_eq!(design_skill_pack(Some(DEFAULT_DESIGN_PACK_ID)).unwrap().default_directions, Some(4));
        assert!(design_stage_prompt(DesignStage::Brief).starts_with("Run the Brief stage."));
    }
}
