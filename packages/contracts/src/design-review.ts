import { z } from "zod";
import type { HarnessModelCatalog } from "./index";

/**
 * Design review flow v1.
 *
 * The flow is deliberately a control-plane record attached to a project (and,
 * optionally, one planning ticket). It is not a board column and it does not
 * change ticket status: a review can be in review while its ticket is still in
 * backlog, and completing the review only creates the implementation ticket.
 */
export const DesignStage = z.enum(["brief", "critique", "directions", "spec", "handoff"]);
export type DesignStage = z.infer<typeof DesignStage>;

/**
 * The three things a reviewer actually thinks about.
 *
 * The fixed stages stay in the control plane for history and tests, but the
 * studio presents them as Discovery (brief + critique + directions), Designs
 * (the four visual options) and Handoff. That keeps the visible flow small
 * without inventing a second source of truth.
 */
export type DesignPhase = "discovery" | "designs" | "handoff";

export const DesignOutputMode = z.enum(["annotated-spec", "html-prototype", "generated-image"]);
export type DesignOutputMode = z.infer<typeof DesignOutputMode>;

/**
 * Why a design ticket exists.
 *
 * A new feature starts from an idea and the patterns already in the product; an
 * iteration starts from the built UI and must say what changes and what stays.
 * The distinction is recorded on the design ticket and carried into every
 * stage artifact so the same five-stage loop covers both kinds of work.
 */
export const DesignIntent = z.enum(["new_feature", "iteration"]);
export type DesignIntent = z.infer<typeof DesignIntent>;

/**
 * The three-stage funnel a design session moves through.
 *
 * This is a session-level view over the fixed five-stage review record. It
 * never replaces `DesignStage`: Brief/Critique/Directions/Spec/Handoff remain
 * the immutable record and the gate order. Explore produces an iteration's
 * directions, Select records which of them are kept, and Prototype turns one
 * kept direction into a clickable artifact for review.
 */
export const DesignSessionStage = z.enum(["explore", "select", "prototype"]);
export type DesignSessionStage = z.infer<typeof DesignSessionStage>;

/** An explicit carry-forward decision. It is not a gate approval. */
export const DesignDirectionDecision = z.enum(["keep", "discard"]);
export type DesignDirectionDecision = z.infer<typeof DesignDirectionDecision>;

export interface DesignDirectionSelectionView {
  directionId: string;
  directionName: string;
  decision: DesignDirectionDecision;
  note: string;
  /** The directions version this decision belongs to. */
  versionId: string;
  version: number;
  decidedAt: string;
}

/** The prototype link recorded on a spec artifact. */
export interface DesignPrototypeLink {
  /** Always true: this artifact is a review prototype, not shipped behaviour. */
  prototype: true;
  label: "Prototype";
  directionId: string;
  directionName: string;
  /** The directions version the source direction came from. */
  sourceVersionId: string;
  sourceVersion: number;
  /** Same as `sourceVersion`; named for the review surface. */
  iteration: number;
}

export type DesignPrototypeState = "none" | "available" | "unavailable" | "broken";

/**
 * What the review surface can honestly say about a clickable prototype.
 *
 * `unavailable` covers a mode or artifact that cannot be interactive (for
 * example a Markdown spec). `broken` covers an HTML artifact whose recorded
 * source direction/version no longer resolves, so a link must not be shown as
 * working. Neither is ever presented as `available`.
 */
export interface DesignPrototypeView {
  state: DesignPrototypeState;
  label: string;
  versionId: string | null;
  version: number | null;
  title: string | null;
  format: "html" | "markdown" | null;
  clickable: boolean;
  directionId: string | null;
  directionName: string | null;
  sourceVersionId: string | null;
  sourceVersion: number | null;
  iteration: number | null;
  reason: string | null;
}

/** The session funnel and requested/produced counts shown above the tabs. */
export interface DesignSessionView {
  stage: DesignSessionStage;
  requestedCount: number;
  producedCount: number;
  /** The latest directions version, which is the current iteration. */
  iteration: number;
  selections: DesignDirectionSelectionView[];
  /** Directions kept in the latest iteration; what carries into the next stage. */
  carriedForward: DesignDirectionSelectionView[];
  prototype: DesignPrototypeView;
}

/** Facts about the surface an iteration is improving. */
export interface DesignContext {
  /** Current route or path, e.g. "/settings/billing". */
  route: string;
  /** Components already on the surface. */
  components: string[];
  /** Screens/states the user can already reach. */
  screens: string[];
  /** Existing product patterns the design should reuse. */
  patterns: string[];
  /** Evidence from the built UI (analytics, screenshots, review notes). */
  evidence: string;
}

/**
 * How well the current product could be captured for a design pass.
 *
 * `captured` means a named commit, every requested screen and a component/token
 * inventory were resolved. `partial` means some evidence exists but something
 * named on the ticket could not be captured. `unavailable` means the pass has no
 * current-product grounding at all and every proposal must stay provisional.
 */
export type DesignGroundingStatus = "captured" | "partial" | "unavailable";

export interface DesignGroundingRepository {
  id: string;
  name: string;
  remoteUrl: string | null;
  defaultBranch: string;
}

/**
 * Where a grounding pack came from.
 *
 * `commit` is the merged product commit the pack describes. `runtimeCommit` is
 * the commit the running app actually reported, when the platform can
 * read it; it lets a reviewer distinguish "captured at main" from "captured
 * from a stale local build". Null means unknown, never "matches".
 */
export interface DesignGroundingProvenance {
  repository: DesignGroundingRepository;
  /** Ref the commit was resolved from, e.g. refs/remotes/origin/main. */
  ref: string;
  commit: string;
  shortCommit: string;
  capturedAt: string;
  /** The running app the screenshots were taken from, if any. */
  runtimeUrl: string | null;
  runtimeCommit: string | null;
  /** True only when both commits are known and equal. */
  commitMatchesRuntime: boolean | null;
}

/** One current-product screen in scope, with its screenshot when captured. */
export interface DesignGroundingScreen {
  id: string;
  name: string;
  route: string;
  /** API URL of the captured PNG; null when capture failed. */
  url: string | null;
  /** UI steps used to reach a state-routed screen, when it needed any. */
  clicks?: string[];
  /** Stored attachment id, so a reviewer can resolve the image. */
  attachmentId: string | null;
  alt: string;
  captured: boolean;
  missingReason: string | null;
}

/** A component that exists in the merged product at the grounding commit. */
export interface DesignGroundingComponent {
  name: string;
  path: string;
}

/** A design token read from the product's stylesheet at the grounding commit. */
export interface DesignGroundingToken {
  name: string;
  value: string;
  source: string;
}

/** A layout/interaction convention observed in the scoped product source. */
export interface DesignGroundingConvention {
  name: string;
  evidence: string;
}

/** Exactly what could not be grounded, so the artifact can say it out loud. */
export interface DesignGroundingMissing {
  kind: "commit" | "screen" | "component" | "token" | "convention" | "runtime" | "scope";
  detail: string;
  route?: string;
}

/**
 * The current-product grounding attached to one design pass.
 *
 * It is an evidence pack, not a design system: every component, token and
 * convention is derived from the named commit and the screenshots are stored
 * as ordinary attachments. It never becomes a second component library.
 */
export interface DesignGrounding {
  status: DesignGroundingStatus;
  provenance: DesignGroundingProvenance | null;
  requestedScreens: Array<{ name: string; route: string }>;
  screens: DesignGroundingScreen[];
  components: DesignGroundingComponent[];
  tokens: DesignGroundingToken[];
  conventions: DesignGroundingConvention[];
  missing: DesignGroundingMissing[];
  /** A provisional pass must not present invented UI as grounded. */
  provisional: boolean;
  notes: string[];
}

/**
 * What a proposal reuses, changes and adds, plus the required justification
 * when it introduces a pattern or surface that does not exist yet.
 */
export interface DesignProposalImpact {
  /** Names that must resolve against the grounding inventory. */
  reuse: string[];
  change: string[];
  add: string[];
  newPatternJustification?: string;
}

/** A named addition that has to explain why the existing product is not enough. */
export interface DesignNewPattern {
  name: string;
  whyExistingInsufficient: string;
}

/**
 * The current-state section every design artifact carries.
 *
 * The screenshots and provenance are copied from the immutable grounding pack,
 * never supplied by the harness, so a model cannot invent a screenshot.
 */
export interface DesignCurrentState {
  provenance: DesignGroundingProvenance | null;
  screenshots: DesignGroundingScreen[];
  reuse: string[];
  change: string[];
  add: string[];
  newPatterns: DesignNewPattern[];
  missing: DesignGroundingMissing[];
  provisional: boolean;
  summary: string;
}

export interface DesignModeDefinition {
  id: DesignOutputMode;
  label: string;
  description: string;
  /** What a harness must be able to emit for this mode. */
  needs: DesignHarnessNeed[];
}

export const DesignGate = z.enum(["g1", "g2", "g3"]);
export type DesignGate = z.infer<typeof DesignGate>;

export interface DesignGateDefinition {
  id: DesignGate;
  stage: DesignStage;
  label: string;
  decision: string;
}

export const DesignReviewStatus = z.enum(["in_progress", "approved", "handed_off", "blocked"]);
export type DesignReviewStatus = z.infer<typeof DesignReviewStatus>;

export type DesignArtifactFormat = "markdown" | "html" | "image";
export type DesignHarnessNeed = "text" | "files" | "html" | "image";

export interface DesignDirectionVariant {
  id: string;
  name: string;
  summary: string;
  tradeoffs: string[];
  bestFor: string;
  /** Reuse/change/add summary and any new-pattern justification. */
  impact?: DesignProposalImpact;
}

export interface DesignAnnotation {
  id: string;
  target: string;
  note: string;
}

/**
 * One visual design the studio can show side by side with its siblings.
 *
 * A design direction is the decision-level description; a visual option is what
 * the reviewer actually looks at. They share an id so choosing an option still
 * records the chosen direction at G2. `html` is a self-contained preview the
 * visualizer renders in a sandboxed frame; `body` is the readable fallback when
 * a harness could not emit HTML.
 */
export interface DesignVisualOption {
  id: string;
  name: string;
  summary: string;
  html?: string;
  body?: string;
  annotations?: DesignAnnotation[];
  /** Reuse/change/add summary and any new-pattern justification. */
  impact?: DesignProposalImpact;
}

export interface DesignArtifactImage {
  prompt: string;
  alt: string;
  url: string | null;
  available: boolean;
}

/** The fixed artifact each stage produces. */
export interface DesignArtifact {
  kind: DesignStage;
  format: DesignArtifactFormat;
  title: string;
  body: string;
  directions?: DesignDirectionVariant[];
  /** The artifact-level reuse/change/add summary for the chosen proposal. */
  impact?: DesignProposalImpact;
  /** Concrete visual designs a reviewer can compare and choose from. */
  options?: DesignVisualOption[];
  annotations?: DesignAnnotation[];
  image?: DesignArtifactImage;
  /** The current-product evidence this pass started from. */
  grounding?: DesignGrounding;
  /** The artifact's current-state section, derived from `grounding`. */
  currentState?: DesignCurrentState;
  /** Set on a spec artifact that is a clickable prototype for a direction. */
  prototype?: DesignPrototypeLink;
  meta?: Record<string, unknown>;
}

/**
 * The approved, pinned design an engineering worker must build.
 *
 * This is a reference, not the spec itself: the review record remains the
 * source of truth. `path` is a read-only snapshot materialised into the run's
 * worktree so the harness can read it without new sandbox or network access.
 */
export interface DesignHandoffReference {
  reviewId: string;
  versionId: string;
  /** Pinned version number; the only version this worker may implement. */
  version: number;
  title: string;
  mode: DesignOutputMode;
  format: DesignArtifactFormat;
  /** Absolute path inside the run's worktree. */
  path: string;
  /** `path` relative to the worktree, where a `git` transport worker writes `body`. */
  relativePath?: string;
  /** The artifact itself, sent only to a `git` transport worker, which cannot read `path`. */
  body?: string;
  /** The visual the reviewer chose, when the pinned artifact is written text describing it. */
  mock?: DesignHandoffFile;
}

/** One materialised file of a pinned design; `relativePath` and `body` as on the reference. */
export interface DesignHandoffFile {
  path: string;
  relativePath?: string;
  body?: string;
}

export interface DesignVersionView {
  id: string;
  reviewId: string;
  stage: DesignStage;
  version: number;
  artifact: DesignArtifact;
  mode: DesignOutputMode;
  packId: string | null;
  harness: string;
  harnessReason: string;
  /** Which executor produced the artifact. v1 is the built-in compiler. */
  generator: string;
  /** The exact stage prompt recorded for provenance. */
  prompt: string;
  notes: string;
  status: "draft" | "approved";
  approvedAt: string | null;
  approvedBy: string | null;
  createdAt: string;
}

export interface DesignGateDecisionView {
  id: string;
  reviewId: string;
  gate: DesignGate;
  versionId: string;
  decision: "approved" | "rejected";
  directionId: string | null;
  note: string;
  actorId: string;
  createdAt: string;
}

export interface DesignReviewSummary {
  id: string;
  projectId: string;
  /** The design ticket that owns this review. */
  projectTaskId: string | null;
  projectTaskTitle: string | null;
  /** The feature/implementation ticket this design serves. */
  designForTaskId: string | null;
  designForTaskTitle: string | null;
  intent: DesignIntent;
  title: string;
  mode: DesignOutputMode;
  modeLabel: string;
  packId: string | null;
  packName: string | null;
  status: DesignReviewStatus;
  stage: DesignStage;
  /** The requested directions count for the next/current iteration. */
  designCount: number;
  session: DesignSessionView;
  awaitingGate: DesignGate | null;
  pinnedSpecVersionId: string | null;
  handoffProjectTaskId: string | null;
  updatedAt: string;
}

export interface DesignReviewView extends DesignReviewSummary {
  brief: string;
  /** Current-product evidence attached to this pass; null before a pass starts. */
  grounding?: DesignGrounding | null;
  stageVersions: Record<DesignStage, DesignVersionView[]>;
  versions: DesignVersionView[];
  gates: DesignGateDecisionView[];
  nextStage: DesignStage | null;
  chosenDirectionId: string | null;
  chosenDirectionVersionId: string | null;
  pinnedSpec: DesignVersionView | null;
  handoffVersionId: string | null;
  lastError: string | null;
  executions?: DesignExecutionView[];
  /** A chronological transcript derived from the immutable review record. */
  conversation?: DesignConversationEntry[];
  createdAt: string;
}

/**
 * A question the design agent stopped to ask instead of guessing.
 *
 * The reviewer answers inline: by picking from `options` (one, or several when
 * `multiple`), in their own words when `allowText` is not false, or both.
 */
export interface DesignQuestion {
  id: string;
  prompt: string;
  options?: string[];
  multiple?: boolean;
  /** Defaults to true. */
  allowText?: boolean;
  /** What the agent will assume if the question goes unanswered. */
  assumption?: string;
}

export const DESIGN_MAX_QUESTIONS = 8;

export const DesignQuestionSchema = z.object({
  id: z.string().trim().min(1).max(100),
  prompt: z.string().trim().min(1).max(4000),
  options: z.array(z.string().trim().min(1).max(500)).max(12).optional(),
  multiple: z.boolean().optional(),
  allowText: z.boolean().optional(),
  assumption: z.string().max(2000).optional(),
});

/** design-artifact.json when the agent needs the reviewer before it can produce the stage. */
export const DesignQuestionsOutputSchema = z.object({
  questions: z.array(DesignQuestionSchema).min(1).max(DESIGN_MAX_QUESTIONS),
});

export type DesignConversationRole = "user" | "agent" | "system";
export type DesignConversationKind =
  | "brief"
  | "message"
  | "stage"
  | "question"
  | "gate"
  | "handoff"
  | "error";

/**
 * One row of the design studio transcript.
 *
 * Design has no separate chat database: the review record is the source of
 * truth. User notes, artifacts, gate decisions and failures are projected into
 * this shape so the conversation cannot drift from what was actually decided.
 */
export interface DesignConversationEntry {
  id: string;
  role: DesignConversationRole;
  kind: DesignConversationKind;
  body: string;
  stage: DesignStage | null;
  versionId: string | null;
  /** The design turn this user message triggered, when the record still knows it. */
  turnId?: string | null;
  /** Structured questions a turn stopped on; the reviewer answers them inline. */
  questions?: DesignQuestion[];
  /** Whether a later turn has already followed these questions. */
  answered?: boolean;
  createdAt: string;
}

/* ------------------------------------------------------------------ */
/* Skill packs                                                         */
/* ------------------------------------------------------------------ */

/**
 * A skill pack is prompt/stage metadata, not an installable third-party
 * plugin. Packs can only declare stages and harness needs from the fixed v1
 * vocabulary; a stage they do not declare falls back to the built-in prompt.
 */
export interface DesignSkillPack {
  id: string;
  name: string;
  summary: string;
  source: "reference";
  stages: DesignStage[];
  modes: DesignOutputMode[];
  needs: DesignHarnessNeed[];
  prompts: Partial<Record<DesignStage, string>>;
  /**
   * Preferred breadth when the caller has not asked for a count. It is never a
   * hard minimum: the session's requested count wins so one direction is valid.
   */
  defaultDirections?: number;
  reference: string | null;
}

export interface DesignExecutionView {
  id: string;
  stage: DesignStage;
  status: "queued" | "running" | "completed" | "failed" | "cancelled";
  harness: string;
  /** Model the stage ran with; empty means the harness default. */
  model?: string;
  notes: string;
  progress: string;
  error: string | null;
  /** Set when the turn completed by asking the reviewer instead of producing an artifact. */
  questions?: DesignQuestion[];
  createdAt: string;
  finishedAt?: string | null;
}

const DesignGroundingRepositorySchema = z.object({
  id: z.string().min(1).max(200),
  name: z.string().min(1).max(300),
  remoteUrl: z.string().max(2000).nullable(),
  defaultBranch: z.string().min(1).max(300),
});

export const DesignGroundingProvenanceSchema = z.object({
  repository: DesignGroundingRepositorySchema,
  ref: z.string().min(1).max(500),
  commit: z.string().regex(/^[0-9a-f]{7,64}$/i, "a grounding commit must be a git SHA"),
  shortCommit: z.string().min(7).max(64),
  capturedAt: z.string().min(1).max(100),
  runtimeUrl: z.string().max(2000).nullable(),
  runtimeCommit: z.string().max(64).nullable(),
  commitMatchesRuntime: z.boolean().nullable(),
});

export const DesignGroundingScreenSchema = z.object({
  id: z.string().min(1).max(200),
  name: z.string().min(1).max(300),
  route: z.string().max(2000),
  url: z.string().max(2000).nullable(),
  clicks: z.array(z.string().max(200)).max(20).optional(),
  attachmentId: z.string().max(200).nullable(),
  alt: z.string().max(300),
  captured: z.boolean(),
  missingReason: z.string().max(3000).nullable(),
});

export const DesignGroundingMissingSchema = z.object({
  kind: z.enum(["commit", "screen", "component", "token", "convention", "runtime", "scope"]),
  detail: z.string().min(1).max(3000),
  route: z.string().max(2000).optional(),
});

export const DesignGroundingSchema = z.object({
  status: z.enum(["captured", "partial", "unavailable"]),
  provenance: DesignGroundingProvenanceSchema.nullable(),
  requestedScreens: z.array(z.object({ name: z.string().max(300), route: z.string().max(2000) })).max(50),
  screens: z.array(DesignGroundingScreenSchema).max(50),
  components: z.array(z.object({ name: z.string().min(1).max(300), path: z.string().min(1).max(1000) })).max(200),
  tokens: z.array(z.object({ name: z.string().min(1).max(200), value: z.string().max(500), source: z.string().min(1).max(1000) })).max(300),
  conventions: z.array(z.object({ name: z.string().min(1).max(500), evidence: z.string().min(1).max(1000) })).max(100),
  missing: z.array(DesignGroundingMissingSchema).max(100),
  provisional: z.boolean(),
  notes: z.array(z.string().max(3000)).max(50),
});

export const DesignProposalImpactSchema = z.object({
  reuse: z.array(z.string().max(500)).max(100),
  change: z.array(z.string().max(500)).max(100),
  add: z.array(z.string().max(500)).max(100),
  newPatternJustification: z.string().max(5000).optional(),
});

export const DesignCurrentStateSchema = z.object({
  provenance: DesignGroundingProvenanceSchema.nullable(),
  screenshots: z.array(DesignGroundingScreenSchema).max(50),
  reuse: z.array(z.string().max(500)).max(100),
  change: z.array(z.string().max(500)).max(100),
  add: z.array(z.string().max(500)).max(100),
  newPatterns: z.array(z.object({
    name: z.string().min(1).max(500),
    whyExistingInsufficient: z.string().min(1).max(5000),
  })).max(50),
  missing: z.array(DesignGroundingMissingSchema).max(100),
  provisional: z.boolean(),
  summary: z.string().max(5000),
});

/** Validate the runtime's output before it can become a reviewable version. */
export const DesignArtifactSchema = z.object({
  kind: DesignStage,
  format: z.enum(["markdown", "html"]),
  title: z.string().trim().min(1).max(500),
  body: z.string().trim().min(1).max(2000000),
  impact: DesignProposalImpactSchema.optional(),
  directions: z.array(z.object({
    id: z.string().trim().min(1).max(100),
    name: z.string().trim().min(1).max(300),
    summary: z.string().min(1).max(5000),
    tradeoffs: z.array(z.string().max(5000)).max(20),
    bestFor: z.string().min(1).max(5000),
    impact: DesignProposalImpactSchema.optional(),
  })).max(10).optional(),
  options: z.array(z.object({
    id: z.string().trim().min(1).max(100),
    name: z.string().trim().min(1).max(300),
    summary: z.string().min(1).max(5000),
    html: z.string().max(2000000).optional(),
    body: z.string().max(2000000).optional(),
    annotations: z.array(z.object({ id: z.string().min(1).max(100), target: z.string().min(1).max(500), note: z.string().min(1).max(20000) })).max(100).optional(),
    impact: DesignProposalImpactSchema.optional(),
  })).max(12).optional(),
  annotations: z.array(z.object({ id: z.string().min(1).max(100), target: z.string().min(1).max(500), note: z.string().min(1).max(20000) })).max(100).optional(),
  image: z.object({
    prompt: z.string().max(5000),
    alt: z.string().max(1000),
    url: z.string().max(2000).nullable(),
    available: z.boolean(),
  }).optional(),
  grounding: DesignGroundingSchema.optional(),
  currentState: DesignCurrentStateSchema.optional(),
  prototype: z.object({
    prototype: z.literal(true),
    label: z.literal("Prototype"),
    directionId: z.string().min(1).max(100),
    directionName: z.string().min(1).max(300),
    sourceVersionId: z.string().min(1).max(200),
    sourceVersion: z.number().int().positive(),
    iteration: z.number().int().positive(),
  }).optional(),
  meta: z.record(z.string(), z.unknown()).optional(),
});

/* ------------------------------------------------------------------ */
/* Capability offerings                                                */
/* ------------------------------------------------------------------ */

export interface DesignHarnessCapability {
  adapter: string;
  name: string;
  /** Detection state as the runtime reported it. */
  status: "ready" | "missing" | "broken";
  /** Whether the project's harness policy permits this adapter. */
  allowed: boolean;
  modes: DesignOutputMode[];
  needs: DesignHarnessNeed[];
  /** Human-readable reason this harness is or is not qualified. */
  reason: string;
  /** Live model list; omitted by older control planes and treated as unavailable. */
  models?: HarnessModelCatalog;
}

export interface DesignModeOffering {
  id: DesignOutputMode;
  label: string;
  description: string;
  available: boolean;
  reason: string;
  qualifiedHarnesses: DesignHarnessCapability[];
}

export interface DesignPackModeOffering {
  id: DesignOutputMode;
  available: boolean;
  reason: string;
}

export interface DesignPackOffering {
  id: string;
  name: string;
  summary: string;
  source: "reference";
  registered: boolean;
  available: boolean;
  reason: string;
  stages: DesignStage[];
  modes: DesignOutputMode[];
  needs: DesignHarnessNeed[];
  reference: string | null;
  availableModes: DesignPackModeOffering[];
  qualifiedHarnesses: DesignHarnessCapability[];
}

export interface DesignCapabilityView {
  modes: DesignModeOffering[];
  packs: DesignPackOffering[];
  harnesses: DesignHarnessCapability[];
  /** Built-in prompts are always offered when at least one mode is available. */
  builtin: {
    label: string;
    available: boolean;
    reason: string;
    availableModes: DesignPackModeOffering[];
  };
  generatedAt: string;
}
