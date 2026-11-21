import type { HarnessModelCatalog } from "./index";
import { z } from "zod";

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

export const DESIGN_STAGES: DesignStage[] = ["brief", "critique", "directions", "spec", "handoff"];

export const DESIGN_STAGE_LABELS: Record<DesignStage, string> = {
  brief: "Brief",
  critique: "Critique",
  directions: "Directions",
  spec: "Spec",
  handoff: "Handoff",
};

/**
 * The three things a reviewer actually thinks about.
 *
 * The fixed stages stay in the control plane for history and tests, but the
 * studio presents them as Discovery (brief + critique + directions), Designs
 * (the four visual options) and Handoff. That keeps the visible flow small
 * without inventing a second source of truth.
 */
export type DesignPhase = "discovery" | "designs" | "handoff";

export const DESIGN_PHASES: DesignPhase[] = ["discovery", "designs", "handoff"];

export const DESIGN_PHASE_LABELS: Record<DesignPhase, string> = {
  discovery: "Discovery",
  designs: "Designs",
  handoff: "Handoff",
};

export function designPhaseForStage(stage: DesignStage): DesignPhase {
  if (stage === "handoff") return "handoff";
  if (stage === "directions" || stage === "spec") return "designs";
  return "discovery";
}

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

export const DESIGN_INTENTS: DesignIntent[] = ["new_feature", "iteration"];

export const DESIGN_INTENT_LABELS: Record<DesignIntent, string> = {
  new_feature: "New feature",
  iteration: "Iteration",
};

/**
 * How many directions one iteration asks for.
 *
 * Four is the default, not a rule. The count is chosen per iteration and can
 * change between iterations without starting a new review. The upper bound is
 * deliberately small: this is a comparison set for a human decision, not a
 * generation farm, and the artifact schema caps options at twelve.
 */
export const DESIGN_DEFAULT_COUNT = 4;
export const DESIGN_MIN_COUNT = 1;
export const DESIGN_MAX_COUNT = 8;

export function normalizeDesignCount(value: unknown, fallback = DESIGN_DEFAULT_COUNT): number {
  const parsed = typeof value === "number" ? value : Number.parseInt(String(value ?? ""), 10);
  if (!Number.isFinite(parsed)) return fallback;
  return Math.min(DESIGN_MAX_COUNT, Math.max(DESIGN_MIN_COUNT, Math.trunc(parsed)));
}

export function isValidDesignCount(value: unknown): boolean {
  const parsed = typeof value === "number" ? value : Number.parseInt(String(value ?? ""), 10);
  return Number.isInteger(parsed) && parsed >= DESIGN_MIN_COUNT && parsed <= DESIGN_MAX_COUNT;
}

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

export const DESIGN_SESSION_STAGES: DesignSessionStage[] = ["explore", "select", "prototype"];

export const DESIGN_SESSION_STAGE_LABELS: Record<DesignSessionStage, string> = {
  explore: "Explore",
  select: "Select",
  prototype: "Prototype",
};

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

/**
 * Exactly three human gates. Nothing after a gate is produced until the gate
 * is approved, and handoff has no additional gate.
 */
export const DESIGN_GATES: DesignGateDefinition[] = [
  { id: "g1", stage: "brief", label: "G1 · Brief approved", decision: "Approve the brief" },
  {
    id: "g2",
    stage: "directions",
    label: "G2 · Direction chosen",
    decision: "Choose one direction",
  },
  {
    id: "g3",
    stage: "spec",
    label: "G3 · Spec approved",
    decision: "Approve and pin the spec",
  },
];

export const DesignReviewStatus = z.enum(["in_progress", "approved", "handed_off", "blocked"]);
export type DesignReviewStatus = z.infer<typeof DesignReviewStatus>;

export type DesignArtifactFormat = "markdown" | "html" | "image";
export type DesignHarnessNeed = "text" | "files" | "html" | "image";

export const DESIGN_MODE_DEFINITIONS: DesignModeDefinition[] = [
  {
    id: "annotated-spec",
    label: "Annotated low-fi spec",
    description:
      "A Markdown specification with wireframe sections, numbered annotations and acceptance criteria. Opens in the review surface and is easy to pin.",
    needs: ["text"],
  },
  {
    id: "html-prototype",
    label: "Interactive HTML prototype",
    description:
      "A self-contained HTML prototype previewed in a sandboxed frame. Useful for validating the flow and states before implementation.",
    needs: ["text", "files", "html"],
  },
  {
    id: "generated-image",
    label: "Generated image",
    description:
      "A rendered visual direction. Only offered when a configured harness can actually generate images; otherwise it stays visibly unavailable.",
    needs: ["image"],
  },
];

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

/* ------------------------------------------------------------------ */
/* The editable design canvas                                          */
/* ------------------------------------------------------------------ */

/**
 * One alternative on the canvas. A room groups the frames of one design
 * direction (or of a screen the user added) and is playable on its own.
 */
export interface DesignCanvasRoom {
  id: string;
  /** The short legend stamp (`A`, `B`, …). */
  label: string;
  name: string;
  /** The design option this room was drawn from, when it was generated. */
  source: string | null;
}

/** One screen in a room: a heading, an action and a destination frame. */
export interface DesignCanvasFrame {
  id: string;
  room: string;
  /** The frame tag (workspace, invite team, …). */
  name: string;
  /** World coordinates on the infinite canvas. */
  x: number;
  y: number;
  title: string;
  action: string;
  body: string;
  /** The frame this action leads to, or null when it is unlinked. */
  next: string | null;
  note: string;
  /** Who wrote the annotation; empty when there is none. */
  noteAuthor: string;
  /** Project styling, or a local override. */
  style: "system" | "local";
  /** The agent option/frame this was drawn from, when it was generated. */
  source: string | null;
}

/** The whole editable canvas. The latest version is the current document. */
export interface DesignCanvasDocument {
  revision: number;
  rooms: DesignCanvasRoom[];
  frames: DesignCanvasFrame[];
  currentRoom: string;
  /**
   * The design stage version this document was last derived from. A newer
   * directions version becomes a reviewable proposal, never a silent rewrite.
   */
  baseVersionId: string | null;
}

/** One attributable snapshot of the canvas: a user edit, an agent accept or a restore. */
export interface DesignCanvasVersionView {
  id: string;
  reviewId: string;
  version: number;
  title: string;
  author: string;
  authorKind: "user" | "agent";
  document: DesignCanvasDocument;
  restoredFrom: string | null;
  createdAt: string;
}

/** A newer agent output offered to the canvas, before the user accepts it. */
export interface DesignCanvasProposalView {
  sourceVersionId: string;
  stage: DesignStage;
  version: number;
  title: string;
  document: DesignCanvasDocument;
}

export interface DesignCanvasView {
  /** The current document: the newest version, or the seed before any edit. */
  document: DesignCanvasDocument;
  versions: DesignCanvasVersionView[];
  proposal: DesignCanvasProposalView | null;
  /** True while no version has been recorded; the document is still the seed. */
  seeded: boolean;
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
  /** The editable canvas beside the stage versions; one document, one history. */
  canvas?: DesignCanvasView;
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

/** The questions as readable Markdown, for the transcript and older clients. */
export function designQuestionsText(questions: readonly DesignQuestion[]): string {
  return questions
    .map((question, ix) => {
      const lines = [`${ix + 1}. ${question.prompt}`];
      if (question.options?.length) lines.push(`   Options: ${question.options.join(" · ")}`);
      if (question.assumption?.trim()) lines.push(`   If unanswered: ${question.assumption.trim()}`);
      return lines.join("\n");
    })
    .join("\n");
}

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

const REFERENCE_DESIGN_SKILL_PACKS: DesignSkillPack[] = [
  {
    id: "elephant-goldfish",
    name: "Google Elephant-Goldfish Model",
    summary:
      "Frame the whole problem like an elephant, then critique it from a deliberately forgetful, adversarial point of view that cannot coast on the author's assumptions. Covers Brief and Critique; the remaining stages use the built-in prompts.",
    source: "reference",
    stages: ["brief", "critique"],
    modes: ["annotated-spec", "html-prototype"],
    needs: ["text", "files"],
    prompts: {
      brief: `You are running the Brief stage with the Elephant-Goldfish reference pack.

1. Describe the whole problem space (the elephant): users, current behaviour, constraints, and what happens if nothing changes.
2. State the decision this design must make. Do not jump to a solution.
3. List explicit non-goals for v1.
4. Name the risks that a person outside the project would challenge first.
5. End with the evidence a reviewer should be able to check at G1.

Keep the artifact concrete. Prefer named surfaces, states and constraints over adjectives.`,
      critique: `You are running the Critique stage with the Elephant-Goldfish reference pack.

Forget the author's framing. Assume the brief is incomplete and that the design can fail in ordinary use.

1. Attack the brief from the user's side: zero state, empty state, error state, long content, slow path, keyboard-only use.
2. Point out assumptions that are not evidenced.
3. Name what the brief hides or defers that a reviewer must decide now.
4. State which direction the evidence actually supports, if any.
5. Mark findings as blocker / follow-up / answered-by-brief.

Be adversarial about the idea, never about the person. Do not invent requirements that the brief already answers.`,
    },
    reference: null,
  },
  {
    id: "design-shotgun",
    defaultDirections: 4,
    name: "Design Shotgun",
    summary:
      "Generate the requested number of materially different directions with visual previews, compare them against the same criteria, then feed the comparison into the critique. Covers Directions and Critique; other stages use the built-in prompts.",
    source: "reference",
    stages: ["directions", "critique"],
    modes: ["annotated-spec", "html-prototype"],
    needs: ["text", "files"],
    prompts: {
      directions: `You are running the Directions stage with the Design Shotgun reference pack.

Produce the number of directions the request asks for (four unless the request says otherwise) that differ in structure, not cosmetics. If the request asks for fewer than four, keep the structural contrast between the ones you keep:
- one that fits the existing surface with the fewest new concepts;
- one that changes the interaction model;
- one that changes who does the work or when the decision is made.

For each direction record: name, one-sentence premise, tradeoffs, best-fit user/situation, and the cheapest test that would falsify it.

Finish with a comparison table and a recommendation. The combination is not three skins of one idea.`,
      critique: `You are running the Critique stage with the Design Shotgun reference pack.

Compare the proposed directions against the brief instead of reviewing each in isolation.

1. Which direction survives the constraints, and which constraints are actually load-bearing?
2. Where do the directions accidentally share the same failure?
3. What feedback would change the recommendation?
4. Which direction is cheapest to prototype, and which is cheapest to maintain?
5. Name one thing to remove from the recommended direction before Spec.

Mark each finding blocker / follow-up / answered-by-brief.`,
    },
    reference: null,
  },
  {
    id: "image-explorations",
    name: "Image explorations (reference)",
    summary:
      "A reference pack that intentionally requires generated-image output. It is listed in the pack picker so an unrunnable pack is visible as unavailable instead of being hidden or faked.",
    source: "reference",
    stages: ["directions", "spec"],
    modes: ["generated-image"],
    needs: ["image"],
    prompts: {
      directions: "Render three visual directions as images and compare their composition.",
      spec: "Render the chosen direction as a high-fidelity image with annotations.",
    },
    reference: null,
  },
];

/** The default composes framing and exploration; another registered pack can replace it. */
export const DEFAULT_DESIGN_PACK_ID = "discovery-shotgun";
export const DESIGN_SKILL_PACKS: DesignSkillPack[] = [
  {
    id: DEFAULT_DESIGN_PACK_ID,
    defaultDirections: DESIGN_DEFAULT_COUNT,
    name: "Elephant–Goldfish + Design Shotgun",
    summary: "Frame the whole problem, challenge assumptions with fresh eyes, then produce the requested number of materially different visual designs and hand the chosen one to engineering.",
    source: "reference",
    stages: ["brief", "critique", "directions", "spec"],
    modes: ["annotated-spec", "html-prototype"],
    needs: ["text", "files"],
    prompts: {
      brief: REFERENCE_DESIGN_SKILL_PACKS[0]!.prompts.brief!,
      critique: REFERENCE_DESIGN_SKILL_PACKS[0]!.prompts.critique!,
      directions: `${REFERENCE_DESIGN_SKILL_PACKS[1]!.prompts.directions!}

Return the requested number of materially different design options, not that many textual sketches. Each direction must also include an options entry with the same id, a name, a one-sentence summary and a self-contained HTML preview in the html field. The previews must differ in layout and interaction model, not just colour. State the user question each option answers and any open question you could not settle yourself.`,
      spec: "Formalize the G2-selected design option as the implementation spec. Carry forward the Elephant–Goldfish constraints and critique, the Design Shotgun comparison, and the user's feedback. Include layout, interaction, all states, accessibility, acceptance criteria and explicit changes vs stays for iterations. Produce a self-contained prototype when the output mode is html-prototype.",
    },
    reference: null,
  },
  ...REFERENCE_DESIGN_SKILL_PACKS,
];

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

/**
 * Built-in prompts are the fallback for the whole flow and for any stage a
 * selected pack does not declare. The fixed artifact type is the contract;
 * these prompts describe the thinking that must happen inside it.
 */
const DESIGN_GROUNDING_PROMPT = `

Current-product grounding is attached to this pass as a grounding pack: a named merged commit, screenshots of the screens in scope, and the components, tokens and conventions those screens use. Read it before proposing anything.
- Start from the current state. Reuse the named components, tokens and conventions; do not redesign them or invent a parallel system.
- For every direction or option set impact.reuse, impact.change and impact.add. Every reuse name must appear in the grounding inventory. If impact.add is non-empty, impact.newPatternJustification must explain why the existing patterns are insufficient.
- Never claim a screenshot, component or token that is not in the grounding pack. If grounding.status is partial or unavailable, say exactly what is missing in the artifact and keep it provisional; do not present invented UI as grounded.`;

export const DESIGN_STAGE_PROMPTS: Record<DesignStage, string> = {
  brief: `Run the Brief stage.

Produce the fixed Brief artifact: the problem, who it is for, the current behaviour that changes, explicit non-goals for v1, success criteria a reviewer can check, constraints, and open questions.

Do not propose a final direction yet. This artifact is what G1 approves; after approval it is immutable.${DESIGN_GROUNDING_PROMPT}`,
  critique: `Run the Critique stage.

Produce the fixed Critique artifact: an adversarial read of the approved brief. Cover missing requirements, failure and edge states, evidence gaps, and the questions that must be answered before directions are compared.

Mark each finding blocker / follow-up / answered-by-brief.${DESIGN_GROUNDING_PROMPT}`,
  directions: `Run the Directions stage.

Produce exactly the number of design directions this request asks for (the requested count is recorded in the request; four when it does not name one). One is valid when it is the honest breadth for the decision. Each direction names its premise, tradeoffs and best-fit situation. Each option must include a self-contained HTML preview in the html field so the reviewer can see the design rather than read about it. Finish with a comparison and a recommendation. The reviewer keeps or discards directions, then picks one at G2.${DESIGN_GROUNDING_PROMPT}`,
  spec: `Run the Spec stage.

Produce the fixed Spec artifact for the design option the reviewer picked, in the review's chosen output mode. Prefer the selected option's own HTML as the spec body when the output mode is html-prototype. Include the layout/flow, states (empty, loading, error, long content), accessibility and keyboard behaviour, data/API changes, non-goals, and testable acceptance criteria.

The reviewer's pick pins this exact version. Later drafts never replace the pinned version used by handoff.${DESIGN_GROUNDING_PROMPT}`,
  handoff: `Run the Handoff stage.

Produce the fixed Handoff artifact for the G3-approved pinned spec: the pinned version id, the chosen direction, the scope delivered by the implementation ticket, acceptance criteria, and explicit follow-ups that are out of scope.

Create exactly one engineering planning ticket. Never start a worker or implementation from this flow.${DESIGN_GROUNDING_PROMPT}`,
};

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

/** The reference pack metadata for a registered id, or null. */
export function designSkillPack(id: string | null | undefined): DesignSkillPack | null {
  if (!id) return null;
  return DESIGN_SKILL_PACKS.find((pack) => pack.id === id) ?? null;
}

export function designModeLabel(mode: DesignOutputMode): string {
  return DESIGN_MODE_DEFINITIONS.find((entry) => entry.id === mode)?.label ?? mode;
}

export function designStageIndex(stage: DesignStage): number {
  return DESIGN_STAGES.indexOf(stage);
}

export function designGateForStage(stage: DesignStage): DesignGate | null {
  return DESIGN_GATES.find((gate) => gate.stage === stage)?.id ?? null;
}
