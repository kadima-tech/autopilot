import { HARNESS_DEFINITIONS, type HarnessDefinition } from "./harnesses";
import type { CiObservation, WorkstreamPresentation } from "./workstream-presentation";
import type { HarnessSettingKey, HarnessSettingSource, HarnessSettings } from "./harness-settings";
import { z } from "zod";

export * from "./harness-credentials";
export * from "./vault-settings";
export * from "./project-vault";
export * from "./computers";
export * from "./harnesses";
export * from "./harness-settings";
export * from "./accounts";
export * from "./profiles";
export * from "./pr-skill";
export * from "./follow-ups";
export * from "./environments";
import {
  ENVIRONMENT_KEY_MAX,
  ENVIRONMENT_NAME_MAX,
  ENVIRONMENT_REQUIREMENTS_MAX,
  ENVIRONMENT_URL_MAX,
  ENVIRONMENT_VERSION_MAX,
  EnvironmentKind,
  EnvironmentReleaseFlowSchema,
  EnvironmentRequirementSchema,
} from "./environments";
export * from "./routing";
export * from "./applications";
export * from "./tool-approval";
export * from "./github-access";
export * from "./access-grants";
export * from "./investigate";
export * from "./virtual-desktop";
import { VisualEvidence } from "./visual-evidence";
import { APPLICATION_NAME_MAX, applicationIdSchema, type ProjectApplication } from "./applications";
import { DISCOVERY_OPTIONS_MAX, DiscoveryChoiceSchema, DiscoveryDecisionSchema, type ProjectTaskDiscoveryView } from "./discovery";
export { DISCOVERY_ACCESS_ACTION, DISCOVERY_CHOICE_ACTION, DiscoveryRecordSchema } from "./discovery";
import type { ProjectTaskInvestigation } from "./repeat-report";
import type { VirtualDesktopKind, VirtualDesktopOp, VirtualDesktopViewerOp } from "./virtual-desktop";
import { Layout, PluginManifest, PluginSource, type PluginProvides, type PluginServerStatus, type WorkerPluginPackage } from "./workspace";
import type { AccountState } from "./accounts";
import { AttachmentRef, Id, ImageOutput, MAX_ATTACHMENTS, type AttachmentData } from "./attachments";
export * from "./attachments";
import {
  DesignGate,
  DesignHandoffReference,
  DesignIntent,
  DesignOutputMode,
  DesignReviewStatus,
  DesignStage,
} from "./design-review";
import { DESIGN_DECISION_MAX_REASON, DesignDecisionSchema } from "./planning";
import { InitiativeOperationSchema } from "./initiatives";
import { AgentAuthorSchema, AgentThreadRefSchema } from "./agent-threads";
import { ConfigurationScope, MAX_CONFIGURATION_VALUE } from "./configuration";
import {
  ProjectMcpCredentialCommand,
  ProjectMcpOAuthDisconnectCommand,
  ProjectMcpOAuthStartCommand,
  ProjectMcpRemoveCommand,
  ProjectMcpSaveCommand,
} from "./project-mcps";
import type { ChatSurface } from "./chat";
import type { LeasePurpose } from "./worker-protocol";
import type { LeaseChat, LeaseGit, LeaseGitForge, WorkspaceDiffStat, WorkspaceTransport } from "./worker-protocol";
import type { RuntimeApprovalState } from "./runtime-identity";
import {
  LocalCheckoutInput,
  PROJECT_VAULT_MAX_FILE_BYTES,
  PROJECT_VAULT_MAX_PATH,
  type LeaseProjectFile,
  type RepositoryLocalSource,
} from "./project-vault";
import {
  CredentialCiphertextSchema,
  type CredentialCiphertext,
  HarnessCredentialKindSchema,
  RecoveryWrapSchema,
  VaultRecipientSchema,
  type HarnessCredentialKind,
  type HarnessCredentialProbe,
  type HarnessCredentialStatus,
  type LeaseCredential,
  type SealedBoxEnvelope,
} from "./harness-credentials";

export const Risk = z.enum(["low", "medium", "high", "critical"]);
export type Risk = z.infer<typeof Risk>;

export const WorkstreamStatus = z.enum([
  // Conductor's own backlog state: the branch exists, but no change has been
  // made in it yet. It is not "queued" because nothing is waiting to start.
  "backlog",
  "queued",
  // Retired status from older imports and pre-rename call sites. The projector
  // normalizes it to "running"; nothing new emits it.
  "in_progress",
  "running",
  "needs_action",
  "ready_for_review",
  "ready_to_merge",
  "done",
  "failed",
  "cancelled",
]);
export type WorkstreamStatus = z.infer<typeof WorkstreamStatus>;

/**
 * The planning-level state of a task.
 *
 * This is deliberately not the workstream status. One task can be executed by
 * several workstreams (sub-tasks); their statuses describe the progress of the
 * execution, while this describes where the task sits on the project board.
 */
export const ProjectTaskStatus = z.enum([
  "backlog",
  "planned",
  "in_progress",
  "in_review",
  "done",
  "cancelled",
]);
export type ProjectTaskStatus = z.infer<typeof ProjectTaskStatus>;

/**
 * A ticket's board identity.
 *
 * `feature` is an ordinary planning/implementation ticket. `design` is a real
 * ticket too: it uses the same statuses, columns, drag, filter and sync path,
 * but its stage work is the fixed five-stage design loop. A design ticket is
 * always linked to the feature ticket it serves.
 */
export const ProjectTaskKind = z.enum(["feature", "design"]);
export type ProjectTaskKind = z.infer<typeof ProjectTaskKind>;

export const PROJECT_TASK_KINDS: ProjectTaskKind[] = ["feature", "design"];

export const PROJECT_TASK_KIND_LABELS: Record<ProjectTaskKind, string> = {
  feature: "Feature",
  design: "Design",
};

/** Board columns, in the order they are rendered. */
export const PROJECT_TASK_STATUSES: ProjectTaskStatus[] = [
  "backlog",
  "planned",
  "in_progress",
  "in_review",
  "done",
  "cancelled",
];

/**
 * The lifecycle of a rough note.
 *
 * A note is the rough material; a planning task is the commitment. Promotion is
 * the only transition that creates work, and it is always an explicit user
 * action. `archived` remembers the state it came from so restore is honest.
 */
export const ProjectNoteStatus = z.enum([
  "raw",
  "shaping",
  "promoted",
  "archived",
  "dismissed",
]);
export type ProjectNoteStatus = z.infer<typeof ProjectNoteStatus>;

export const PROJECT_NOTE_STATUSES: ProjectNoteStatus[] = [
  "raw",
  "shaping",
  "promoted",
  "archived",
  "dismissed",
];

export const PROJECT_NOTE_STATUS_LABELS: Record<ProjectNoteStatus, string> = {
  raw: "Raw",
  shaping: "Shaping",
  promoted: "Promoted",
  archived: "Archived",
  dismissed: "Dismissed",
};

/** The title and body limits shared by the editor, the commands and promotion. */
export const MAX_PROJECT_NOTE_TITLE = 300;
export const MAX_PROJECT_NOTE_BODY = 30_000;
/** The list never carries a whole body; this is the plain-text excerpt bound. */
export const PROJECT_NOTE_EXCERPT_LENGTH = 220;

/**
 * The lifecycle of a globally captured note.
 *
 * Capture is deliberately separate from the note's own `raw`/`shaping` state:
 * a note is accepted before its destination is known, so the intake record has
 * to survive pending, a failed route and a router that needs the user to decide.
 * Once filed, `project_notes` is the one note store and this row is the routing
 * history that links back to it.
 */
export const NoteCaptureStatus = z.enum(["pending", "filed", "needs_project", "failed"]);
export type NoteCaptureStatus = z.infer<typeof NoteCaptureStatus>;

export const NOTE_CAPTURE_STATUSES: NoteCaptureStatus[] = [
  "pending",
  "filed",
  "needs_project",
  "failed",
];

export const NOTE_CAPTURE_STATUS_LABELS: Record<NoteCaptureStatus, string> = {
  pending: "Routing…",
  filed: "Filed",
  needs_project: "Needs a project",
  failed: "Failed",
};

/** How a destination was chosen. Recorded on the note and the intake row. */
export type NoteRoutingBasis = "shorthand" | "content" | "manual";

export interface NoteRoutingInfo {
  basis: NoteRoutingBasis;
  /** 0–1. Shorthand/manual matches are decisive; inferred matches carry a gap. */
  confidence: number;
  /** The `#token` that selected the project, when one was used. */
  shorthand: string | null;
}

/** A possible destination offered when inference cannot confidently choose. */
export interface NoteRouteCandidate {
  projectId: string;
  projectName: string;
  score: number;
  /** A short, human explanation such as “matches the project name”. */
  reason: string;
}

/**
 * An accepted note before or after it reaches a project.
 *
 * `body` is intentionally present for every row: a failed or unresolved capture
 * is recoverable without a second fetch. The list is bounded server-side.
 */
export interface NoteCaptureView {
  id: string;
  title: string;
  body: string;
  excerpt: string;
  status: NoteCaptureStatus;
  projectId: string | null;
  projectName: string | null;
  projectNoteId: string | null;
  routing: NoteRoutingInfo | null;
  candidates: NoteRouteCandidate[];
  /** Human-readable reason for `needs_project` or `failed`. */
  reason: string | null;
  error: string | null;
  createdAt: string;
  updatedAt: string;
  filedAt: string | null;
  acknowledgedAt: string | null;
}

/** One recorded move of a note between projects. */
export interface ProjectNoteTransfer {
  id: string;
  fromProjectId: string;
  fromProjectName: string | null;
  toProjectId: string;
  toProjectName: string | null;
  movedAt: string;
  movedBy: string;
  /** The note revision created by the move. */
  noteRevision: number;
}

/**
 * The lifecycle stage of a project in the portfolio.
 *
 * This is not the status of its planning tasks or workstreams: those describe
 * execution. The stage describes whether the project is still an idea, being
 * shaped, actively built, maintained, or parked. The projects page groups the
 * whole portfolio by it.
 */
export const ProjectStage = z.enum([
  "concept",
  "planning",
  "active",
  "maintenance",
  "paused",
  "archived",
]);
export type ProjectStage = z.infer<typeof ProjectStage>;

/** Portfolio order: early ideas first, dormant projects last. */
export const PROJECT_STAGES: ProjectStage[] = [
  "concept",
  "planning",
  "active",
  "maintenance",
  "paused",
  "archived",
];

export const PROJECT_STAGE_LABELS: Record<ProjectStage, string> = {
  concept: "Concept",
  planning: "Planning",
  active: "Active",
  maintenance: "Maintenance",
  paused: "Paused",
  archived: "Archived",
};

/**
 * Move one id inside a complete ordered list.
 *
 * Drag and drop produces a target neighbour rather than a numeric index, so the
 * same tiny operation is needed in the browser (optimistic update) and on the
 * server (validating the order it was sent). Keeping it here is what stops the
 * two from drifting apart.
 */
export function reorderProjectTaskIds(
  taskIds: string[],
  movingId: string,
  beforeId?: string | null,
  afterId?: string | null,
): string[] {
  const rest = taskIds.filter((id) => id !== movingId);
  let index = rest.length;
  if (beforeId) {
    const at = rest.indexOf(beforeId);
    if (at >= 0) index = at;
  } else if (afterId) {
    const at = rest.indexOf(afterId);
    if (at >= 0) index = at + 1;
  }
  rest.splice(index, 0, movingId);
  return rest;
}

/**
 * Providers that can be attached to a project.
 *
 * Integrations are project-scoped, so this list is intentionally small: each
 * provider owns its own config schema and sync driver. The project and task
 * model is provider-neutral, so a tracker is added by registering a driver.
 */
/** A tracker's id, as the plugin that provides it registers it (`linear`, `github`, …). */
export const ProjectIntegrationProvider = z
  .string()
  .trim()
  .regex(/^[a-z0-9][a-z0-9._-]{0,39}$/, "A provider is lowercase letters, digits, dots, _ or -");
export type ProjectIntegrationProvider = z.infer<typeof ProjectIntegrationProvider>;

/** A provider-neutral assignee captured on a planning task. */
export interface ProjectTaskAssignee {
  /** Provider user id (Linear user id for an imported ticket). */
  id: string | null;
  name: string;
  email: string | null;
}

/** Where the task's latest state came from. */
export type ProjectTaskSource = "local" | "linear" | "github";

export const RunStatus = z.enum([
  "pending_approval",
  "queued",
  "leased",
  "running",
  "completed",
  "failed",
  "cancelled",
  "stalled",
  "paused",
  /** An interruption was recorded and the same run will be leased again. */
  "recovering",
]);
export type RunStatus = z.infer<typeof RunStatus>;

export const Severity = z.enum(["urgent", "normal", "low"]);

/** Why a forge refused a push: the branch moved, the credential, a GitHub Actions workflow change without that scope, a branch rule or hook, or anything else. */
/**
 * Where a workstream's branch lives.
 *
 * forge: on the repository's forge. The worker fetches it from there and
 *   pushes it back; the control plane keeps the branch name and `head_sha`
 *   and never clones, checks out, packs or diffs the repository.
 * mirror: in the control plane's bare mirror, with a checkout beside it.
 */
export const WorkspaceMode = z.enum(["mirror", "forge"]);
export type WorkspaceMode = z.infer<typeof WorkspaceMode>;

export const PushRefusalKind = z.enum(["branch_moved", "credential", "workflow_scope", "rule", "other"]);
export type PushRefusalKind = z.infer<typeof PushRefusalKind>;
export const AttentionAction = z.enum(["approve", "answer", "inspect", "retry", "merge", "discard", "push"]);

/* ------------------------------------------------------------------ */
/* Attachments                                                         */
/* ------------------------------------------------------------------ */

/** A browser-supplied image: base64 (optionally a data URL), not yet stored. */
/** A chat reference in a command; mirrors `ChatRef` in chat.ts, which imports this module. */
const COMMAND_CHAT_SURFACES = ["workstream", "planning", "breakout", "design", "canvas"] as const;
const ChatRefInput = z.object({ surface: z.enum(COMMAND_CHAT_SURFACES), id: Id });
/**
 * The chat a harness choice is kept for. The supervisor (Head of Product)
 * sends and stops through its own routes, but its harness picker is chosen
 * here like every other chat's.
 */
const ChatChoiceRefInput = z.object({ surface: z.enum([...COMMAND_CHAT_SURFACES, "supervisor"]), id: Id });

/** Widgets a person can decide through `chat.decide`. */
/**
 * How a message sent while a turn is running is delivered. `queue` waits for
 * the turn to end; `steer` stops the running turn and is delivered next.
 */
export const ChatDeliveryMode = z.enum(["queue", "steer"]);
export type ChatDeliveryMode = z.infer<typeof ChatDeliveryMode>;
export const ChatDecisionWidget = z.enum(["approval", "planning.action", "planning.refinement", "design.gate", "design.options"]);
export type ChatDecisionWidget = z.infer<typeof ChatDecisionWidget>;

export const ImageAttachmentInput = z.object({
  name: z.string().min(1).max(200),
  mimeType: z.string().min(1).max(100),
  data: z.string().min(1),
});
export type ImageAttachmentInput = z.infer<typeof ImageAttachmentInput>;

/**
 * The `@⟦name⟧(attachment:id)` mention harnesses such as Conductor write into
 * a user prompt.
 *
 * It sits in the message text where the image would appear, so a transcript
 * copied from one tool to another still says which image the user meant. The
 * id is optional: a plain `@⟦name⟧` is enough when the text is rendered next
 * to a known attachment list.
 */
export interface AttachmentMention {
  name: string;
  attachmentId: string | null;
  /** The exact source text, so a renderer can replace it without guessing. */
  raw: string;
  start: number;
  end: number;
}

/**
 * Sticky so an inline renderer can ask "does a mention start here?" without
 * scanning the text again. A fresh expression is created per call because a
 * sticky regex carries `lastIndex` state.
 */
function attachmentMentionAt(text: string, start: number): AttachmentMention | null {
  if (text[start] !== "@" || text[start + 1] !== "⟦") return null;
  const expression = /@⟦([^⟧\n]+)⟧(?:\(attachment:([^)\s]+)\))?/y;
  expression.lastIndex = start;
  const match = expression.exec(text);
  if (!match) return null;
  return {
    name: match[1]!.trim(),
    attachmentId: match[2] ? match[2].trim() : null,
    raw: match[0],
    start,
    end: start + match[0].length,
  };
}

/** Read the attachment mentions in a message, in source order. */
export function parseAttachmentMentions(text: string): AttachmentMention[] {
  const source = String(text ?? "");
  const mentions: AttachmentMention[] = [];
  let index = 0;
  while (index < source.length) {
    if (source[index] === "@" && source[index + 1] === "⟦") {
      const mention = attachmentMentionAt(source, index);
      if (mention) {
        mentions.push(mention);
        index = mention.end;
        continue;
      }
    }
    index += 1;
  }
  return mentions;
}

/** A mention starting exactly at `start`, or null when the text has none there. */
export function matchAttachmentMention(text: string, start: number): AttachmentMention | null {
  return attachmentMentionAt(String(text ?? ""), start);
}

/** Build the canonical wording, which is also safe to paste back into a prompt. */
export function formatAttachmentMention(name: string, attachmentId?: string | null): string {
  const safeName = String(name ?? "")
    .replace(/[\r\n]+/g, " ")
    .replace(/⟧/g, "]")
    .trim() || "image";
  const safeId = String(attachmentId ?? "")
    .replace(/[)\s]+/g, "")
    .trim();
  return `@⟦${safeName}⟧${safeId ? `(attachment:${safeId})` : ""}`;
}

/**
 * Remove mentions from a prompt while keeping the surrounding sentence.
 *
 * A caller that resolved an image can drop its mention (the image is rendered
 * from the attachment list, not from text). A caller that could not resolve it
 * can keep the readable `@name` so nothing silently disappears.
 */
export function stripAttachmentMentions(
  text: string,
  replacement: (mention: AttachmentMention) => string = () => "",
): string {
  const source = String(text ?? "");
  const mentions = parseAttachmentMentions(source);
  if (mentions.length === 0) return source;

  let output = "";
  let cursor = 0;
  for (const mention of mentions) {
    output += source.slice(cursor, mention.start);
    output += replacement(mention);
    cursor = mention.end;
  }
  output += source.slice(cursor);
  // Collapse the gap left by a removed marker without touching indentation at
  // the start of a line: a prompt may contain an indented code block.
  return output
    .replace(/([^\n])[ \t]{2,}/g, "$1 ")
    .replace(/[ \t]+$/gm, "")
    .trim();
}

/** Find the attachment a mention points at, by id first and then by name. */
export function attachmentForMention(
  mention: AttachmentMention,
  attachments: AttachmentRef[] | undefined,
): AttachmentRef | null {
  if (!attachments?.length) return null;
  if (mention.attachmentId) {
    const byId = attachments.find((attachment) => attachment.id === mention.attachmentId);
    if (byId) return byId;
  }
  const exact = attachments.find((attachment) => attachment.name === mention.name);
  if (exact) return exact;
  const lower = mention.name.toLowerCase();
  return attachments.find((attachment) => attachment.name.toLowerCase() === lower) ?? null;
}

/* ------------------------------------------------------------------ */
/* Events                                                              */
/* ------------------------------------------------------------------ */

const diffstat = z.object({
  files: z.number(),
  additions: z.number(),
  deletions: z.number(),
});

const fileChange = {
  path: z.string(),
  additions: z.number().default(0),
  deletions: z.number().default(0),
};

const toolEdit = z.object({ ...fileChange, diff: z.string().default("") });
/** What one tool call changed in a file: `file.changed`'s counts plus the unified diff. */
export type ToolEdit = z.infer<typeof toolEdit>;

const lineRange = z.object({ start: z.number(), end: z.number() });
/** 1-based, inclusive line numbers. */
export type LineRange = z.infer<typeof lineRange>;

/** A workflow node an event left or reached, as the project's workflow named it then. */
const WorkflowNodeRef = z.object({ id: z.string(), title: z.string(), capability: z.string().optional() });

export const EventPayloads = {
  "workstream.created": z.object({
    projectId: Id,
    title: z.string(),
    goal: z.string().default(""),
    branch: z.string(),
    baseBranch: z.string(),
    /** Absent for an investigation, which has no repository. */
    repoId: Id.optional(),
  }),
  // Recorded when an existing external workspace becomes an Autopilot
  // workstream. It is the workstream's history: the source state at adoption
  // time, so an imported branch has a timeline entry even though Autopilot has
  // never run on it.
  "workstream.imported": z.object({
    source: z.string(),
    workspaceId: z.string(),
    workspaceName: z.string().default(""),
    branch: z.string(),
    baseBranch: z.string(),
    state: z.string().default(""),
    /** The source tool's status, translated into an Autopilot status. */
    status: WorkstreamStatus.optional(),
    /** Change summary of the imported branch, when its checkout could be read. */
    stats: z
      .object({
        filesChanged: z.number().default(0),
        additions: z.number().default(0),
        deletions: z.number().default(0),
      })
      .optional(),
    /** Harness/model that produced the imported session. */
    adapter: z.string().nullable().optional(),
    harness: z.string().nullable().optional(),
    model: z.string().nullable().optional(),
    sessionId: z.string().nullable().optional(),
    /** Remote URL of the repository, so a linked change request can be read. */
    remoteUrl: z.string().nullable().optional(),
    /** Whether the imported checkout had any committed or working-tree change. */
    hasChanges: z.boolean().optional(),
  }),
  "task.created": z.object({
    taskId: Id,
    title: z.string(),
    objective: z.string().default(""),
    risk: Risk,
    requiresApproval: z.boolean().default(false),
    attachments: z.array(AttachmentRef).default([]),
  }),
  /**
   * A user moved a planning card into In Progress and the board asked the
   * worker-start path to begin work.
   *
   * The actor is the event's `actorId`; this payload records the gesture that
   * triggered it. Sync and automation never append this event, so the history
   * can tell a human start apart from an external status change.
   */
  "project_task.started": z.object({
    projectTaskId: Id,
    projectId: Id,
    trigger: z.string().default("board"),
    mode: z.enum(["workstream", "approval", "design"]).default("workstream"),
    workstreamId: Id.optional(),
    approvalId: Id.optional(),
    message: z.string().default(""),
  }),
  /**
   * The engineering agent recorded the result of discovery on the ticket.
   * `message` is the conversation's account of it, so the run and the ticket
   * say the same thing; the ticket's `discovery` holds the structured result.
   */
  "discovery.recorded": z.object({
    projectTaskId: Id,
    status: z.string(),
    message: z.string().default(""),
    /** A block's access request: the approval the run holds on until the user answers it. */
    approvalId: Id.optional(),
  }),
  /** A human decided an open discovery: split it or accept the risk. */
  "discovery.decided": z.object({
    projectTaskId: Id,
    decision: z.enum(["split", "accept_risk"]),
    message: z.string().default(""),
  }),
  /** The workflow acted on a review's result by itself; the message says why. */
  "review.automated": z.object({
    action: z.enum(["retrigger", "round_limit", "merge", "merge_blocked", "returned", "return_failed"]),
    message: z.string().default(""),
    round: z.number().int().min(0).optional(),
    maxRounds: z.number().int().min(0).optional(),
  }),
  /**
   * A workflow step workstream's node turn (discovery, review, debt) moved
   * on; the message says how, in words.
   */
  "step.status": z.object({
    turnId: Id,
    status: z.enum(["queued", "running", "completed", "failed", "cancelled"]),
    message: z.string().default(""),
    /**
     * The turn's agent events are kept on this workstream. Absent on a step
     * recorded before they were, so its empty activity is told apart.
     */
    recordsTurns: z.boolean().optional(),
  }),
  /**
   * A workflow event was sent along the project's links: from which node and
   * which nodes it reached (none when no link carries it); the message says
   * so in words.
   */
  "workflow.delivered": z.object({
    event: z.string(),
    from: WorkflowNodeRef.optional(),
    reached: z.array(WorkflowNodeRef).default([]),
    message: z.string().default(""),
  }),
  "routing.decided": z.object({
    taskId: Id,
    /**
     * The model-specific reason: a Jev sentence, "requested model", the
     * project policy's detail, or the fallback explanation. `reasons` keeps
     * the harness-level and policy reasons too.
     */
    modelReason: z.string().default(""),
    /** How the model was decided, for attribution in the timeline and UI. */
    mode: z.enum(["explicit", "project", "policy", "inherited", "auto", "off", "fallback"]).optional(),
    routedBy: z.enum(["explicit", "project", "jev", "off", "fallback", "default"]).optional(),
    /** True when Jev could not supply a usable model and the default was used. */
    fallback: z.boolean().default(false),
    fallbackReason: z.string().nullable().default(null),
    /** Jev's confidence in the chosen model, when it answered. */
    confidence: z.number().min(0).max(1).nullable().default(null),
    adapter: z.string(),
    model: z.string(),
    policy: z.string(),
    reasons: z.array(z.string()).default([]),
    overridden: z.boolean().default(false),
    // Present when a project routing policy chose the route. The path is the
    // ordered node ids the dry run took, so a run can be explained later.
    policyId: z.string().optional(),
    policyName: z.string().optional(),
    policyVersion: z.number().optional(),
    nodePath: z.array(z.string()).optional(),
  }),
  "approval.requested": z.object({
    approvalId: Id,
    /** The run this approval gates, when it gates one. */
    runId: Id.optional(),
    action: z.string(),
    title: z.string(),
    detail: z.string().default(""),
    severity: Severity.default("normal"),
    scope: z.record(z.string(), z.unknown()).default({}),
  }),
  "approval.resolved": z.object({
    approvalId: Id,
    decision: z.enum(["approved", "denied"]),
    note: z.string().optional(),
    /** The "always allow" rule stored with this decision. */
    rule: z.string().optional(),
    /** The approach chosen on a discovery choice (1-based). */
    option: z.number().int().min(1).optional(),
  }),
  "session.started": z.object({
    runId: Id,
    /** Harness-native conversation id, resumable on the same adapter. */
    sessionId: z.string().min(1),
    /** False when the harness reports an id it cannot resume. */
    resumable: z.boolean().default(true),
    /** True when this run adopted an earlier session. */
    resumed: z.boolean().default(false),
  }),
  "run.queued": z.object({
    runId: Id,
    taskId: Id,
    attempt: z.number().default(1),
    adapter: z.string(),
    model: z.string(),
  }),
  "run.leased": z.object({
    runId: Id,
    runtimeId: Id,
    epoch: z.number(),
    branch: z.string(),
    worktree: z.string(),
  }),
  "run.started": z.object({
    runId: Id,
    adapter: z.string(),
    model: z.string(),
    /** The exact base commit the run fetched before the harness started. */
    baseSha: z.string().nullable().default(null),
    /** The ref that commit was read from (`refs/remotes/origin/<base>`). */
    baseRef: z.string().default(""),
  }),
  "run.progress": z.object({
    runId: Id,
    message: z.string(),
    step: z.number().optional(),
    total: z.number().optional(),
  }),
  // Harness reasoning is kept on its own event rather than folded into
  // agent.message: the UI treats it as scratchpad context (collapsed, secondary)
  // while agent.message is the user-facing answer.
  "agent.thinking": z.object({
    runId: Id,
    text: z.string(),
  }),
  "agent.message": z.object({
    // Imported history (for example from Conductor) predates any Autopilot
    // run, so these two message events allow runId to be absent. Live worker
    // messages always carry it.
    runId: Id.optional(),
    text: z.string(),
    final: z.boolean().default(false),
    partial: z.boolean().optional(),
  }),
  // A screenshot the agent published while it worked. The bytes live in the
  // attachments table; this event only carries the reference, so replaying the
  // log never re-uploads an image or bloats the event payload.
  "agent.image": z.object({
    runId: Id,
    image: ImageOutput,
    /** Where it came from: the run tool, or a harness-specific capture. */
    source: z.string().default("agent"),
  }),
  // The agent could not capture a screenshot of a visual change (no runnable
  // app, a headless environment, a capture failure). Recorded instead of an
  // image, so completion reports missing visual evidence with the reason
  // rather than attaching a placeholder or saying nothing.
  "agent.image.missing": z.object({
    runId: Id,
    reason: z.string(),
  }),
  "tool.call": z.object({
    runId: Id,
    name: z.string(),
    args: z.record(z.string(), z.unknown()).default({}),
    ok: z.boolean().default(true),
    output: z.string().default(""),
    /** Shared by a call's `started` event and its `completed` one. */
    callId: z.string().optional(),
    /** Absent on events that predate pairing, whose empty `output` may mean "not recorded". */
    phase: z.enum(["started", "completed"]).optional(),
    durationMs: z.number().optional(),
    exitCode: z.number().optional(),
    /** The lines a file read returned. */
    range: lineRange.optional(),
    edit: toolEdit.optional(),
  }),
  "file.changed": z.object({ runId: Id, ...fileChange }),
  "git.commit": z.object({
    runId: Id,
    sha: z.string(),
    subject: z.string(),
    branch: z.string(),
  }),
  "test.result": z.object({
    runId: Id,
    name: z.string(),
    status: z.enum(["passed", "failed", "skipped"]),
    detail: z.string().default(""),
  }),
  "run.completed": z.object({
    runId: Id,
    summary: z.string().default(""),
    diffstat: diffstat.optional(),
    /** What the whole branch changed against its base when the run finished. */
    branchDiffstat: diffstat.optional(),
    /** Screenshots the run published, shown as the task's visual output. */
    images: z.array(ImageOutput).default([]),
    /**
     * Whether the change was visual and whether a screenshot came with it.
     * Absent for runs without a repository diff (scratch or research runs).
     */
    visualEvidence: VisualEvidence.optional(),
    /** Optional recommendations the engineer left at sign-off; not blockers. */
    followUps: z.array(z.string()).optional(),
  }),
  "run.failed": z.object({ runId: Id, error: z.string() }),
  "run.stalled": z.object({ runId: Id, reason: z.string().default("lease expired") }),
  /** A restart or a lost lease interrupted this run; it stays durable and can resume. */
  "run.interrupted": z.object({
    runId: Id,
    reason: z.string().default(""),
    /** False when the recovery budget is spent and the run is parked instead. */
    recoverable: z.boolean().default(true),
    /** Automatic recoveries already used, and the most one run may use. */
    recoveries: z.number().int().default(0),
    maxRecoveries: z.number().int().default(0),
    /** The worktree and branch the resumed run must keep using. */
    branch: z.string().default(""),
    worktree: z.string().default(""),
    /** Where the run can safely continue from, in words. */
    safePoint: z.string().default(""),
    /** Completed steps and the total the worker advertised, when it advertised them. */
    stepsDone: z.number().int().default(0),
    stepsTotal: z.number().int().default(0),
    /** The worker still holds the lease and may carry on: the run stays leased until it resumes or the lease lapses. */
    leaseKept: z.boolean().default(false),
  }),
  /** The same run was leased again after an interruption, on its existing branch and worktree. */
  "run.resumed": z.object({
    runId: Id,
    reason: z.string().default(""),
    runtimeId: z.string().default(""),
    epoch: z.number().int().default(0),
    recovery: z.number().int().default(0),
    maxRecoveries: z.number().int().default(0),
    branch: z.string().default(""),
    worktree: z.string().default(""),
    safePoint: z.string().default(""),
  }),
  /** The harness account hit a usage limit; the run waits for it to reset instead of failing. */
  "run.paused": z.object({
    runId: Id,
    /** What the user reads: which limit, when it resets, and whether it continues by itself. */
    reason: z.string().default(""),
    /** Which limit, e.g. "5-hour limit". */
    limit: z.string().default(""),
    /** When the limit resets (RFC3339); null when neither the harness nor its usage said. */
    resetsAt: z.string().nullable().default(null),
    /** When the run continues by itself; null when it waits for a manual resume. */
    resumeAt: z.string().nullable().default(null),
    autoContinue: z.boolean().default(false),
    /** Automatic continues already used, and the most one run may use. */
    continues: z.number().int().default(0),
    maxContinues: z.number().int().default(0),
  }),
  /** A paused run was continued as a new run, automatically or by the user. */
  "run.continued": z.object({
    runId: Id,
    nextRunId: Id,
    automatic: z.boolean().default(false),
    reason: z.string().default(""),
  }),
  "user.message": z.object({
    runId: Id.optional(),
    text: z.string(),
    attachments: z.array(AttachmentRef).default([]),
    /** Another agent wrote it (agent-threads.ts), not the user. */
    from: AgentAuthorSchema.optional(),
    /** It is that agent's question in an agent-to-agent thread; the transcript shows one line for it. */
    agentThread: AgentThreadRefSchema.optional(),
  }),
  "run.cancelled": z.object({ runId: Id, reason: z.string().default("") }),
  /** A steering message stopped the run; the worker's completion records how it ended. */
  "run.stop.requested": z.object({ runId: Id }),
  /** The run's stored status when it began to be derived from the log. */
  "run.status.baselined": z.object({ runId: Id, status: z.string() }),
  "workstream.integrated": z.object({
    branch: z.string(),
    sha: z.string().default(""),
  }),
  "workstream.archived": z.object({
    reason: z.string().optional(),
  }),
  "workstream.unarchived": z.object({
    reason: z.string().optional(),
  }),
  /**
   * A run ended with commits that did not reach the remote: they exist only
   * in the named runtime's checkout, so the workstream's runs go to it alone.
   */
  "workstream.unpushed.held": z.object({
    runtimeId: Id,
    runtimeName: z.string(),
    sha: z.string(),
    /** Set when the forge refused the push in a way that pushing again would repeat: runs wait until the user retries. */
    refused: z.object({ kind: PushRefusalKind }).optional(),
  }),
  /** The held commits were pushed, or the user gave them up. */
  "workstream.unpushed.cleared": z.object({
    reason: z.enum(["pushed", "discarded"]),
    runtimeName: z.string().default(""),
    sha: z.string().default(""),
  }),
  /** The first claim chose where the workstream's checkout lives. */
  "workstream.workspace.chosen": z.object({ mode: WorkspaceMode }),
  /** The control plane's mirror of the repository is ready; a new branch records its fork point. */
  "workstream.workspace.prepared": z.object({ branchBaseSha: z.string().nullable().default(null) }),
  /** Preparing the mirror failed; the next claim chooses the mode again. */
  "workstream.workspace.failed": z.object({ error: z.string().default("") }),
  /** The workstream's branch is on the forge at this commit, as the worker pushed it. */
  "git.pushed": z.object({ runId: Id.optional(), sha: z.string() }),
  /** The forge's change request as last read; appended only when it changed. */
  "change.observed": z.object({ status: z.record(z.string(), z.unknown()) }),
  /** The branch's CI as last read; appended only when its state, status or conclusion changed. */
  "ci.observed": z.object({
    state: z.string(),
    status: z.string().nullable().default(null),
    conclusion: z.string().nullable().default(null),
    verifiedAt: z.string().nullable().default(null),
  }),
  /**
   * The workstream's stored state when it began to be derived from the log,
   * so a rebuild reproduces what was written directly before.
   */
  "workstream.state.baselined": z.object({
    headSha: z.string().nullable(),
    prStatus: z.record(z.string(), z.unknown()).nullable(),
    unpushed: z
      .object({ runtimeId: Id, runtimeName: z.string(), sha: z.string(), refused: PushRefusalKind.nullable() })
      .nullable(),
    branchBaseSha: z.string().nullable(),
    repoReady: z.boolean(),
    workspaceMode: WorkspaceMode.nullable(),
  }),
  "change.requested": z.object({
    runId: Id,
    title: z.string(),
    body: z.string().default(""),
    draft: z.boolean().default(false),
    /** Optional recommendations beyond this change; shown on the task. */
    followUps: z.array(z.string()).optional(),
  }),
  "change.opened": z.object({
    provider: z.string(),
    number: z.number(),
    url: z.string(),
    head: z.string(),
    base: z.string(),
  }),
  "change.ready": z.object({
    provider: z.string(),
    number: z.number(),
    url: z.string(),
  }),
  "change.failed": z.object({
    runId: Id,
    error: z.string(),
    /** True when the platform opened the change without an explicit agent request. */
    automatic: z.boolean().default(false),
  }),
  "attention.resolved": z.object({
    dedupeKey: z.string(),
    by: z.string().optional(),
  }),
  /**
   * The agent started watching a log or command on an investigation target
   * while the user reproduces the issue. The app shows a "the agent is
   * watching" bar with Stop until `investigate.watch.stopped`.
   */
  "investigate.watch.started": z.object({
    runId: Id,
    watchId: Id,
    targetId: Id,
    target: z.string(),
    computer: z.string(),
    /** What is watched, as the bar names it ("Desktop app log"). */
    stream: z.string(),
  }),
  "investigate.watch.stopped": z.object({
    runId: Id,
    watchId: Id,
    stream: z.string().default(""),
    /** Why it stopped: the user's Stop, the agent, the time limit or the command ending. */
    reason: z.string().default(""),
  }),
} as const;

export type EventType = keyof typeof EventPayloads;

export type EventInput =
  | {
      [K in EventType]: {
        type: K;
        payload: z.infer<(typeof EventPayloads)[K]>;
        workstreamId?: string;
        runId?: string;
        /**
         * Historical timestamp for events adopted from another tool (for
         * example a Conductor chat transcript). Live events omit it and the
         * event store stamps them when they are appended.
         */
        createdAt?: string;
      };
    }[EventType];

export const StoredEvent = z.object({
  seq: z.number(),
  workstreamId: z.string().nullable(),
  runId: z.string().nullable(),
  type: z.string(),
  payload: z.record(z.string(), z.unknown()),
  actorId: z.string(),
  createdAt: z.string(),
});
export type StoredEvent = z.infer<typeof StoredEvent>;

/** A page of one workstream's events (`GET /api/workstreams/:id/events`). */
export interface WorkstreamEventPage {
  /** Oldest first, so a backwards page can be prepended as-is. */
  events: StoredEvent[];
  /** True when events older than `events[0]` still exist. */
  hasMore: boolean;
}

export function parseEvent(input: { type: string; payload: unknown }): EventInput {
  const schema = (EventPayloads as Record<string, z.ZodTypeAny>)[input.type];
  if (!schema) throw new Error(`Unknown event type: ${input.type}`);
  return { type: input.type, payload: schema.parse(input.payload ?? {}) } as EventInput;
}

/**
 * How much text each high-volume event field may carry.
 *
 * Agent output is arbitrary: a harness can print a build log, a full file or a
 * multi-megabyte diff in one tool result. Keeping all of it is not useful — the
 * timeline shows a line count for tool output and a collapsed preview for
 * reasoning — and it is the fastest way to turn a long run into gigabytes of
 * database rows, SSE frames and browser heap. The limits are generous enough to
 * preserve what a person (or a follow-up turn) actually reads, while making one
 * pathological event bounded.
 */
export const EVENT_TEXT_LIMITS: Record<string, Record<string, number>> = {
  "task.created": { objective: 1_000_000 },
  "project_task.started": { message: 2_000 },
  "discovery.recorded": { message: 16_000 },
  "discovery.decided": { message: 8_000 },
  "review.automated": { message: 8_000 },
  "step.status": { message: 16_000 },
  "workflow.delivered": { message: 4_000 },
  "workstream.created": { goal: 1_000_000 },
  "user.message": { text: 1_000_000 },
  "agent.message": { text: 256_000 },
  "agent.thinking": { text: 32_000 },
  "tool.call": { output: 64_000 },
  "run.progress": { message: 8_000 },
  "run.completed": { summary: 16_000 },
  "run.cancelled": { reason: 8_000 },
  "run.failed": { error: 16_000 },
  "run.stalled": { reason: 8_000 },
  "run.interrupted": { reason: 8_000, safePoint: 8_000 },
  "run.resumed": { reason: 8_000, safePoint: 8_000 },
  "run.paused": { reason: 8_000 },
  "run.continued": { reason: 8_000 },
  "approval.requested": { title: 2_000, detail: 16_000 },
  "test.result": { detail: 8_000 },
  "change.requested": { body: 64_000 },
  "change.failed": { error: 16_000 },
};

/** Deep strings in a tool call's arguments: file contents, patches, prompts. */
const TOOL_ARGS_TEXT_LIMIT = 8_000;
const TOOL_ARGS_TOTAL_LIMIT = 64_000;

/**
 * Cap a string while keeping both ends. Harness output usually starts with the
 * command and ends with the failure, so a plain prefix cut hides the reason the
 * turn failed.
 */
export function capEventText(value: string, max: number): string {
  if (value.length <= max) return value;
  const omitted = value.length - max;
  const head = Math.floor(max * 0.7);
  const tail = Math.max(0, max - head);
  return `${value.slice(0, head)}\n… [${omitted} characters truncated] …\n${tail ? value.slice(-tail) : ""}`;
}

function capDeepStrings(value: unknown, max: number, depth = 0): unknown {
  if (typeof value === "string") return capEventText(value, max);
  if (Array.isArray(value)) return value.map((item) => capDeepStrings(item, max, depth + 1));
  if (value && typeof value === "object" && depth < 6) {
    const result: Record<string, unknown> = {};
    for (const [key, item] of Object.entries(value)) {
      result[key] = capDeepStrings(item, max, depth + 1);
    }
    return result;
  }
  return value;
}

function capToolArgs(value: unknown): unknown {
  if (!value || typeof value !== "object") return value;
  // Most tool calls have tiny arguments. If the whole object already fits in a
  // single string's allowance, every string inside it does too.
  if (JSON.stringify(value).length <= TOOL_ARGS_TEXT_LIMIT) return value;
  const capped = capDeepStrings(value, TOOL_ARGS_TEXT_LIMIT) as Record<string, unknown>;
  // A tool call with thousands of small fields can still be large. Keep the
  // shape (the UI does not render arguments) but do not carry an unbounded blob.
  if (JSON.stringify(capped).length <= TOOL_ARGS_TOTAL_LIMIT) return capped;
  return { truncated: true, keys: Object.keys(capped).slice(0, 20) };
}

/**
 * Bound an event payload before it is stored, streamed or rendered.
 *
 * Returns the original object when nothing needed cutting, so the common path
 * does not allocate. This is deliberately applied at every boundary (worker,
 * event store, replay) rather than only in the UI: an old database row and a
 * reconnecting client must see the same bounded record.
 */
export function capEventPayload(
  type: string,
  payload: Record<string, unknown>,
): Record<string, unknown> {
  const limits = EVENT_TEXT_LIMITS[type];
  const tool = type === "tool.call";
  if (!limits && !tool) return payload;

  let changed = false;
  const next: Record<string, unknown> = { ...payload };
  for (const [field, max] of Object.entries(limits ?? {})) {
    const value = next[field];
    if (typeof value !== "string") continue;
    const capped = capEventText(value, max);
    if (capped !== value) {
      next[field] = capped;
      changed = true;
    }
  }
  if (tool && next.args !== undefined) {
    const cappedArgs = capToolArgs(next.args);
    if (cappedArgs !== next.args) {
      next.args = cappedArgs;
      changed = true;
    }
  }
  const edit = tool ? (next.edit as { diff?: unknown } | null | undefined) : undefined;
  if (edit && typeof edit.diff === "string") {
    const diff = capEventText(edit.diff, limits!.output!);
    if (diff !== edit.diff) {
      next.edit = { ...edit, diff };
      changed = true;
    }
  }
  return changed ? next : payload;
}

/** The same bound applied to an already-stored event (for replay and history). */
export function capStoredEvent(event: StoredEvent): StoredEvent {
  const payload = capEventPayload(event.type, event.payload);
  return payload === event.payload ? event : { ...event, payload };
}

/* ------------------------------------------------------------------ */
/* Commands                                                            */
/* ------------------------------------------------------------------ */

/**
 * A repository a project should own.
 *
 * Repositories are a first-class part of a project rather than a synonym for
 * it: one project can contain several checkouts (an app, a service, shared
 * infrastructure), each with its own remote and default branch. A repository
 * without a remote is still valid; it simply integrates locally.
 */
export const RepositoryInput = z.object({
  name: z.string().trim().optional(),
  remoteUrl: z.string().trim().optional(),
  defaultBranch: z.string().trim().optional(),
  /** A path on the control plane's own disk to seed the mirror from; a checkout on another computer is `localCheckout`. */
  sourcePath: z.string().trim().optional(),
  /** The checkout this repository was added from, on the computer that has it. */
  localCheckout: LocalCheckoutInput.optional(),
});
export type RepositoryInput = z.infer<typeof RepositoryInput>;

const BoardStartTrigger = z.enum(["drag", "reorder", "keyboard", "status_edit", "board"]);

export const CommandPayloads = {
  "task.create": z.object({
    projectId: Id,
    /**
     * Repository inside the project to work in.
     *
     * A project can own several repositories, so the choice cannot be inferred
     * once there is more than one. Omitted keeps the historical behaviour of
     * using the project's first repository.
     */
    repoId: Id.optional(),
    title: z.string().min(1, "Title is required"),
    objective: z.string().default(""),
    risk: Risk.default("low"),
    adapter: z.string().optional(),
    model: z.string().optional(),
    profileId: z.string().optional(),
    requiresApproval: z.boolean().optional(),
    attachments: z.array(ImageAttachmentInput).max(MAX_ATTACHMENTS).default([]),
    /**
     * Spawn this execution from a planning task.
     *
     * The planning task supplies the project (and a default title/objective);
     * one planning task can own several workstreams, so this is a link, not a
     * rename of the workstream.
     */
    projectTaskId: Id.optional(),
    /**
     * A read-only investigation: no repository, branch or change request. The
     * run reports its findings in its final message. Started for a PM's
     * question, so it takes no planning task.
     */
    investigation: z.boolean().default(false),
    /** Limit the workstream's runs to this computer. */
    runtimeId: Id.optional(),
    /**
     * Open a board ticket for this work and start it through the board's
     * start, so the project's workflow (discovery, design gate, tracker claim)
     * decides it like any other ticket. Ignored when `projectTaskId` names one.
     */
    ticket: z.boolean().default(false),
  }),
  "task.retry": z.object({ runId: Id }),
  "run.cancel": z.object({ runId: Id }),
  "run.message": z.object({ runId: Id, text: z.string().min(1) }),
  // A message may be image-only: the text is optional when an image is attached.
  "workstream.forkTranscript": z.object({
    workstreamId: Id,
    /** Close the source workstream once the new one exists. */
    archiveSource: z.boolean().default(true),
    /** Continue on a different harness/model — often the point of starting over. */
    adapter: z.string().optional(),
    model: z.string().optional(),
    /**
     * The harness instance (imported config) to run on. Omitted keeps the last
     * run's when the harness is unchanged; an empty string is the ambient
     * config (or the project's assigned account).
     */
    profileId: z.string().optional(),
  }),
  "workstream.message": z.object({
    workstreamId: Id,
    text: z.string().default(""),
    attachments: z.array(ImageAttachmentInput).max(MAX_ATTACHMENTS).default([]),
    /** Deliver now: interrupt the running turn instead of waiting for it to end. */
    interrupt: z.boolean().optional(),
  }),
  "approval.resolve": z.object({
    approvalId: Id,
    decision: z.enum(["approved", "denied"]),
    note: z.string().optional(),
    /** Also allow matching tool calls in this project from now on. */
    remember: z.boolean().optional(),
    /**
     * Approve this tool call and switch the project to auto-approve: every
     * later tool call, and every one already waiting, is allowed.
     */
    autoApprove: z.boolean().optional(),
    /**
     * An investigation approval's reach: the computer it was asked for, or
     * every computer the project uses. For a target it is the grant's reach;
     * with `remember` it is where the "don't ask again" rule applies.
     */
    reach: z.enum(["computer", "project"]).optional(),
    /**
     * A discovery choice: the number (1-based) of the approach the user
     * chose. Leave it out and give `note` to choose your own approach.
     */
    option: z.number().int().min(1).max(DISCOVERY_OPTIONS_MAX).optional(),
  }),
  "workstream.integrate": z.object({ workstreamId: Id }),
  /**
   * Run one of the project's playbook operations in a workstream's checkout, so
   * a reviewer can run the tests, start the app (`fake` or `real` data) or take
   * a screenshot before approving. `route` names the screen for `capture`.
   */
  "workstream.verify": z.object({
    workstreamId: Id,
    action: z.enum(["test", "run", "fake", "real", "capture"]),
    route: z.string().trim().max(200).optional(),
  }),
  /** Mark a draft pull/merge request ready for review. */
  "workstream.markReady": z.object({ workstreamId: Id }),
  /** Start a follow-up run that brings the latest base in and resolves conflicts. */
  "workstream.fixConflicts": z.object({ workstreamId: Id }),
  "workstream.archive": z.object({ workstreamId: Id }),
  "workstream.unarchive": z.object({ workstreamId: Id }),
  /** Give up the commits one computer holds unpushed, so the next run may start elsewhere from what the remote has. */
  "workstream.unpushed.discard": z.object({ workstreamId: Id }),
  /** Push commits the forge refused once more, after the cause was fixed (e.g. the credential's scope). */
  "workstream.unpushed.retry": z.object({ workstreamId: Id }),
  "workstream.openChange": z.object({
    workstreamId: Id,
    provider: z.string().optional(),
    title: z.string().optional(),
    body: z.string().optional(),
    draft: z.boolean().optional(),
  }),
  "harness.profile.import": z.object({
    harnessId: Id,
    path: z.string().min(1),
    name: z.string().optional(),
    settings: z.record(z.string(), z.unknown()).optional(),
  }),
  "harness.profile.delete": z.object({ profileId: Id }),
  /**
   * Ask the runtime that owns a harness to re-read its live model list.
   *
   * Normal reads come from the freshly validated catalog the runtime reports;
   * this command is the manual refresh for when a provider changed its set.
   */
  "harness.models.refresh": z.object({
    harnessId: Id.optional(),
    runtimeId: Id.optional(),
  }),
  /** Install a harness CLI on one computer's worker (Settings → Computers). */
  "harness.install": z.object({
    harnessId: Id,
    runtimeId: Id,
  }),
  "harness.profile.create": z.object({
    harnessId: Id,
    name: z.string().min(1),
    settings: z.record(z.string(), z.unknown()).optional(),
  }),
  "harness.profile.update": z.object({
    profileId: Id,
    settings: z.record(z.string(), z.unknown()),
  }),
  /**
   * Create or replace the install's credential vault.
   *
   * The native app creates the vault key, recovery key and every wrapped copy;
   * the control plane stores only the recovery ciphertext and the sealed
   * envelopes. Re-sending the same vault is idempotent for a reconnect.
   */
  "harness.vault.save": z.object({
    recoveryWrap: RecoveryWrapSchema,
    recipients: z.array(VaultRecipientSchema).max(200).default([]),
  }),
  /** Add wrapped copies after a fresh-device recovery or a newly approved runtime. */
  "harness.vault.rewrap": z.object({
    recipients: z.array(VaultRecipientSchema).max(200),
  }),
  /**
   * Attach an encrypted credential to a harness profile.
   *
   * There is deliberately no plaintext field: the only accepted value is the
   * AEAD envelope the native app produced.
   */
  "harness.credential.save": z.object({
    profileId: Id,
    kind: HarnessCredentialKindSchema,
    ciphertext: CredentialCiphertextSchema,
  }),
  /**
   * Rotate the vault key in one atomic write.
   *
   * The native app decrypts every credential under the old key, generates a new
   * vault key, re-encrypts every credential, seals the new key to every
   * remaining approved device and re-wraps it for recovery. Only envelopes
   * travel here; neither key nor plaintext ever reaches the control plane.
   */
  "harness.vault.rotate": z.object({
    recoveryWrap: RecoveryWrapSchema,
    recipients: z.array(VaultRecipientSchema).max(200),
    credentials: z
      .array(
        z.object({
          id: Id,
          ciphertext: CredentialCiphertextSchema,
        }),
      )
      .max(500),
    // Refresh-token ciphertexts for live broker accounts. Required when one
    // exists, so a vault rotation cannot silently strand the broker.
    brokerAccounts: z
      .array(
        z.object({
          id: Id,
          ciphertext: CredentialCiphertextSchema,
        }),
      )
      .max(100)
      .optional(),
    // Project vault files under the same key. Required when one exists.
    projectFiles: z
      .array(
        z.object({
          id: Id,
          ciphertext: CredentialCiphertextSchema,
        }),
      )
      .max(5000)
      .optional(),
    // Environment access credentials. Required when one is stored, so a vault
    // rotation cannot silently strand an agent's access.
    accessGrants: z
      .array(
        z.object({
          id: Id,
          ciphertext: CredentialCiphertextSchema,
        }),
      )
      .max(200)
      .optional(),
  }),
  /**
   * Store one local configuration file in the project vault, or replace the
   * one at that path. Ciphertext only: the native app encrypted it under the
   * vault key with `projectVaultAad`.
   */
  "project.vault.file.save": z.object({
    projectId: Id,
    repoId: Id,
    path: z.string().min(1).max(PROJECT_VAULT_MAX_PATH),
    ciphertext: CredentialCiphertextSchema,
    size: z.number().int().min(1).max(PROJECT_VAULT_MAX_FILE_BYTES),
    sha256: z.string().min(64).max(64),
    mode: z.number().int().min(0).max(0o777),
    sourceMachineId: z.string().trim().max(80).optional(),
  }),
  "project.vault.file.remove": z.object({
    projectId: Id,
    fileId: Id,
  }),
  /** Record where a repository is checked out on one computer. */
  "project.repository.linkCheckout": z.object({
    projectId: Id,
    repoId: Id,
    localCheckout: LocalCheckoutInput,
  }),
  /**
   * Create an empty private repository on a forge for a checkout that has no
   * remote. The answer carries the forge's git credential sealed to the calling
   * device, so the app can push the checkout from the computer that has it.
   */
  "forge.repository.create": z.object({
    forge: z.string().trim().min(1).max(80),
    owner: z.string().trim().max(200).optional(),
    name: z.string().trim().min(1).max(200),
    /** The approved client device the push credential is sealed to. */
    deviceId: z.string().trim().max(200).optional(),
  }),
  /** Register this native app as a trusted client device (idempotent by key). */
  "device.register": z.object({
    name: z.string().trim().max(120).default(""),
    host: z.string().trim().max(200).optional(),
    os: z.string().trim().max(80).optional(),
    arch: z.string().trim().max(80).optional(),
    /** `machineIdFromRaw` of this machine, so Settings groups the app with its worker. */
    machineId: z.string().trim().max(80).optional(),
    publicKey: z.string().min(1),
  }),
  "project.create": z.object({
    name: z.string().min(1),
    description: z.string().default(""),
    /** Lifecycle stage in the portfolio. Existing callers keep an active project. */
    stage: ProjectStage.default("active"),
    /** Project-level settings; free-form so new capabilities can be added. */
    configuration: z.record(z.string(), z.unknown()).default({}),
    /**
     * The first repository, supplied either as a nested object or with the
     * legacy flat fields the old "one repository == one project" form used.
     */
    repository: RepositoryInput.optional(),
    repositories: z.array(RepositoryInput).default([]),
    remoteUrl: z.string().trim().optional(),
    defaultBranch: z.string().trim().optional(),
    sourcePath: z.string().trim().optional(),
  }),
  "project.update": z.object({
    projectId: Id,
    name: z.string().min(1).optional(),
    description: z.string().optional(),
    stage: ProjectStage.optional(),
    configuration: z.record(z.string(), z.unknown()).optional(),
  }),
  /** Attach another repository to an existing project. */
  "project.addRepository": z.object({
    projectId: Id,
    repository: RepositoryInput.optional(),
    name: z.string().trim().optional(),
    remoteUrl: z.string().trim().optional(),
    defaultBranch: z.string().trim().optional(),
    sourcePath: z.string().trim().optional(),
  }),
  /**
   * Attach a repository that already exists in another project.
   *
   * Importing a multi-repository product can leave one project per checkout.
   * Assigning the repository row (rather than cloning it again) lets the user
   * group those checkouts after the fact; the workstreams follow the repository.
   */
  "project.assignRepository": z.object({
    projectId: Id,
    repoId: Id,
  }),
  /**
   * Detach a repository. A repository with workstreams is kept: deleting it
   * would silently orphan branches and history.
   */
  "project.removeRepository": z.object({
    projectId: Id,
    repoId: Id,
  }),
  "project.reorder": z.object({
    /** The complete tab order. Missing ids are appended in their current order. */
    projectIds: z.array(Id).min(1),
  }),
  /**
   * Planning tasks live above workstreams. Creating one only records intent;
   * it never starts an agent. A worker is spawned with `task.create` (which
   * carries the optional `projectTaskId`).
   */
  "projectTask.create": z.object({
    projectId: Id,
    title: z.string().min(1, "Title is required"),
    objective: z.string().default(""),
    status: ProjectTaskStatus.default("backlog"),
    /**
     * Ordinary feature tickets are the norm. A design ticket is normally
     * created by the Needs design flag; accepting the kind here keeps imports
     * and tests able to create one explicitly.
     */
    kind: ProjectTaskKind.default("feature"),
    /** The project application the ticket's work belongs to; omitted means the project's only one. */
    applicationId: applicationIdSchema().optional(),
    /** Default-off; setting it creates/links exactly one design ticket. */
    needsDesign: z.boolean().default(false),
    designIntent: DesignIntent.optional(),
    designMode: DesignOutputMode.optional(),
    designPackId: z.string().trim().min(1).optional(),
    /** Breadth of the first directions iteration; four when omitted. */
    designCount: z.number().int().min(1).max(8).optional(),
    /** Facts used to pre-fill an iteration brief. */
    designContext: z
      .object({
        route: z.string().default(""),
        components: z.array(z.string()).default([]),
        screens: z.array(z.string()).default([]),
        patterns: z.array(z.string()).default([]),
        evidence: z.string().default(""),
      })
      .optional(),
    /** Optional external tracker identity, for Linear/GitHub Issues sync. */
    externalSource: z.string().optional(),
    externalId: z.string().optional(),
    externalIdentifier: z.string().optional(),
    externalNumber: z.number().int().optional(),
    externalUrl: z.string().optional(),
    /** Preliminary assignment, pushed to the tracker on the next sync. */
    assigneeId: z.string().optional(),
    assigneeName: z.string().optional(),
    assigneeEmail: z.string().optional(),
  }),
  "projectTask.update": z.object({
    taskId: Id,
    projectId: Id.optional(),
    title: z.string().min(1).optional(),
    objective: z.string().optional(),
    status: ProjectTaskStatus.optional(),
    /** The gesture that caused this write; recorded on a start, never trusted for eligibility. */
    trigger: BoardStartTrigger.default("board"),
    /** The project application the ticket's work belongs to; null clears it. */
    applicationId: applicationIdSchema().nullable().optional(),
    /**
     * Toggling this on a feature ticket creates or links one design ticket;
     * toggling it off before any stage work removes that ticket without an
     * orphan. Once design work has started the flag cannot silently delete it.
     */
    needsDesign: z.boolean().optional(),
    designIntent: DesignIntent.optional(),
    designMode: DesignOutputMode.optional(),
    designPackId: z.string().trim().min(1).nullable().optional(),
    designContext: z
      .object({
        route: z.string().default(""),
        components: z.array(z.string()).default([]),
        screens: z.array(z.string()).default([]),
        patterns: z.array(z.string()).default([]),
        evidence: z.string().default(""),
      })
      .optional(),
    externalSource: z.string().optional(),
    externalId: z.string().optional(),
    externalIdentifier: z.string().optional(),
    externalNumber: z.number().int().optional(),
    externalUrl: z.string().optional(),
    /** Null clears the assignment; omitted leaves it untouched. */
    assigneeId: z.string().nullable().optional(),
    assigneeName: z.string().nullable().optional(),
    assigneeEmail: z.string().nullable().optional(),
  }),
  /**
   * Set or clear the worker harness/account/model this ticket starts on.
   *
   * This records a choice; it never starts, approves, retries or merges work.
   * A null adapter returns the ticket to the project worker default.
   */
  "projectTask.worker": z.object({
    taskId: Id,
    adapter: z.string().trim().min(1).max(80).nullable().optional(),
    model: z.string().trim().min(1).max(160).nullable().optional(),
    profileId: z.string().trim().min(1).max(120).nullable().optional(),
  }),
  /**
   * Assign or unassign a planning task.
   *
   * The assignee is provider-neutral in the contract. For a Linear-backed task
   * the id is the Linear user id, so a local assignment can be pushed back to
   * the ticket without a display-name lookup.
   */
  "projectTask.assign": z.object({
    taskId: Id,
    assigneeId: z.string().nullable().optional(),
    assigneeName: z.string().nullable().optional(),
    assigneeEmail: z.string().nullable().optional(),
  }),
  /**
   * Hide an imported ticket from the board's default view.
   *
   * This is display state, never a workflow state: it does not change status,
   * cancel or delete the ticket, or touch the external issue. Local tickets
   * have no external origin to ignore, so the server rejects them.
   */
  "projectTask.ignore": z.object({
    taskId: Id,
    /** True hides the ticket by default; false restores it. */
    ignored: z.boolean().default(true),
  }),
  /**
   * Move/reorder a task on the board.
   *
   * `taskIds` is the complete destination column order, exactly like
   * `project.reorder`. A drag sends the order it rendered, so the server can
   * persist one coherent column instead of interpreting pixel offsets.
   */
  "projectTask.reorder": z.object({
    taskId: Id,
    status: ProjectTaskStatus,
    taskIds: z.array(Id).min(1),
    /**
     * The gesture that caused the move. Only a board command can reach the
     * start path; sync writes the row directly and planning automation uses a
     * `planning:` actor, so neither can start a worker.
     */
    trigger: BoardStartTrigger.default("board"),
  }),
  "projectTask.delete": z.object({ taskId: Id }),
  /**
   * A human skips the design gate of one ticket, with a reason. Only the
   * current gate is skipped; the design ticket stays, and the skip is stored as
   * a skip, never as an approval.
   */
  "projectTask.skipDesign": z.object({
    taskId: Id,
    reason: z.string().trim().min(1, "Say why the design pass is being skipped").max(2000),
  }),
  /** Re-enable the design pass of a skipped ticket: the block returns. */
  "projectTask.reenableDesign": z.object({ taskId: Id }),
  /**
   * Resolve an open discovery: split the ticket (as suggested or adjusted) or
   * accept the risk and continue. The PM or the ticket's decision form sends
   * it; the engineering agent never does.
   */
  "projectTask.decideDiscovery": DiscoveryDecisionSchema,
  /**
   * Choose among the approaches discovery offered on a ticket, from the
   * ticket page: one by number, or the user's own in `text`. A run waiting
   * on the choice receives it, as from the workstream's card; when nothing
   * waits (the separate Discovery step), the ticket starts with it.
   */
  "projectTask.chooseDiscoveryOption": DiscoveryChoiceSchema,
  /**
   * Rough notes are project-scoped scratch material above the planning board.
   *
   * Every note command carries the project id so a note can never be read or
   * mutated through another project's route. There is deliberately no command
   * that moves a note between projects.
   */
  "projectNote.create": z.object({
    projectId: Id,
    title: z.string().max(MAX_PROJECT_NOTE_TITLE).default(""),
    body: z.string().max(MAX_PROJECT_NOTE_BODY).default(""),
  }),
  "projectNote.update": z.object({
    projectId: Id,
    noteId: Id,
    title: z.string().max(MAX_PROJECT_NOTE_TITLE).optional(),
    body: z.string().max(MAX_PROJECT_NOTE_BODY).optional(),
    /** Optimistic-concurrency guard; a stale value is a conflict, not a save. */
    expectedRevision: z.number().int().positive().optional(),
  }),
  /**
   * A person edits an initiative: rename it, change an owner, add or remove an
   * item, complete or reopen with linked evidence, or sign it off. The same
   * rules as the PM's `initiative` tool decide it; only a person signs off.
   */
  "initiative.edit": z.object({ projectId: Id, change: InitiativeOperationSchema }),
  "projectNote.shape": z.object({
    projectId: Id,
    noteId: Id,
    expectedRevision: z.number().int().positive().optional(),
  }),
  "projectNote.archive": z.object({
    projectId: Id,
    noteId: Id,
    expectedRevision: z.number().int().positive().optional(),
  }),
  "projectNote.restore": z.object({
    projectId: Id,
    noteId: Id,
    expectedRevision: z.number().int().positive().optional(),
  }),
  "projectNote.promote": z.object({
    projectId: Id,
    noteId: Id,
    expectedRevision: z.number().int().positive().optional(),
    title: z.string().trim().min(1, "A ticket title is required").max(MAX_PROJECT_NOTE_TITLE),
    /** Omitted copies the note body, which is the editor's normal outcome. */
    objective: z.string().max(MAX_PROJECT_NOTE_BODY).optional(),
    status: z.enum(["backlog", "planned"]).default("backlog"),
  }),
  /**
   * Create one planning ticket from an approved refinement proposal.
   *
   * `proposalId` is the planning action that was approved. It is recorded on
   * the note→ticket link so the same proposal can never create two tickets,
   * even if two windows race the approval.
   */
  "projectNote.refineCreate": z.object({
    projectId: Id,
    noteId: Id,
    proposalId: Id,
    title: z.string().trim().min(1, "A ticket title is required").max(MAX_PROJECT_NOTE_TITLE),
    outcome: z.string().trim().min(1, "An outcome is required").max(MAX_PROJECT_NOTE_BODY),
    boundaries: z.string().trim().min(1, "Boundaries are required").max(MAX_PROJECT_NOTE_BODY),
    acceptanceCriteria: z
      .string()
      .trim()
      .min(1, "Acceptance criteria are required")
      .max(MAX_PROJECT_NOTE_BODY),
    status: z.enum(["backlog", "planned"]).default("backlog"),
    /** `required` creates the feature and its one linked design ticket. */
    designDecision: DesignDecisionSchema,
    designReason: z.string().trim().min(1).max(DESIGN_DECISION_MAX_REASON),
  }),
  /** Apply an update proposal to the ticket already linked to the note. */
  "projectNote.refineUpdate": z.object({
    projectId: Id,
    noteId: Id,
    taskId: Id,
    title: z.string().trim().min(1, "A ticket title is required").max(MAX_PROJECT_NOTE_TITLE),
    outcome: z.string().trim().min(1, "An outcome is required").max(MAX_PROJECT_NOTE_BODY),
    boundaries: z.string().trim().min(1, "Boundaries are required").max(MAX_PROJECT_NOTE_BODY),
    acceptanceCriteria: z
      .string()
      .trim()
      .min(1, "Acceptance criteria are required")
      .max(MAX_PROJECT_NOTE_BODY),
    designDecision: DesignDecisionSchema,
    designReason: z.string().trim().min(1).max(DESIGN_DECISION_MAX_REASON),
  }),
  /**
   * Create or update a project-scoped integration.
   *
   * `config` is deliberately open-ended: each provider driver validates the
   * fields it needs, so adding a tracker never requires a schema migration or
   * a new command. Credentials in `config` are masked by the read model.
   */
  "project.integration.save": z.object({
    projectId: Id,
    integrationId: Id.optional(),
    provider: ProjectIntegrationProvider.default("linear"),
    name: z.string().trim().optional(),
    enabled: z.boolean().default(true),
    config: z.record(z.string(), z.unknown()).default({}),
  }),
  "project.integration.delete": z.object({
    projectId: Id,
    integrationId: Id,
  }),
  /**
   * Save this project's model-routing switch and/or its Jev credential.
   *
   * The Jev key is written to the project credential store and never
   * returned. `null` (or an empty string) revokes it.
   */
  /**
   * Add, rename or remove one of the project's applications. With no
   * `applicationId`, `name` adds a new one. Removing needs `remove: true`.
   */
  "project.application.save": z.object({
    projectId: Id,
    applicationId: applicationIdSchema().optional(),
    name: z.string().trim().min(1).max(APPLICATION_NAME_MAX).optional(),
    /** The project repository the application lives in; null unlinks it. */
    repoId: z.string().trim().min(1).max(64).nullable().optional(),
    remove: z.boolean().optional(),
  }),
  "project.routing.save": z.object({
    projectId: Id,
    autoRouteModels: z.boolean().optional(),
    jevApiKey: z.string().max(512).nullable().optional(),
  }),
  /**
   * Store the value the user entered in a protected reply for one request.
   *
   * The value is written to the existing credential store and never returned,
   * logged or echoed into the conversation. The card only learns presence.
   */
  "config.value.save": z.object({
    requestId: Id,
    value: z.string().min(1).max(MAX_CONFIGURATION_VALUE),
    scope: ConfigurationScope,
  }),
  /** Delete a stored value so dependent work reports it as missing again. */
  "config.value.revoke": z.object({
    requestId: Id,
  }),
  /**
   * Add (no `mcpId`) or change one of the project's MCP servers, including
   * which agents may use it. The PM's `save_mcp` proposal applies this same
   * command once the project's autonomy allows it.
   */
  "project.mcp.save": ProjectMcpSaveCommand,
  /** Remove one of the project's MCP servers and its stored credentials. */
  "project.mcp.remove": ProjectMcpRemoveCommand,
  /**
   * Ask for one of a server's credentials through the protected reply. The
   * answer is the configuration request to fill with `config.value.save`;
   * no value is ever returned.
   */
  "project.mcp.credential": ProjectMcpCredentialCommand,
  /**
   * Begin signing in to an OAuth MCP server through the browser. The answer
   * is `{ authorizationUrl }` to open; the browser returns to
   * `GET /api/mcp-oauth/callback`, which stores the tokens in the project
   * credential store. No token is ever returned.
   */
  "project.mcp.oauth.start": ProjectMcpOAuthStartCommand,
  /** Forget an OAuth MCP server's tokens; it then shows that it needs a sign-in. */
  "project.mcp.oauth.disconnect": ProjectMcpOAuthDisconnectCommand,
  /** Run one integration, or every enabled integration on the project. */
  "project.integration.sync": z.object({
    projectId: Id,
    integrationId: Id.optional(),
  }),
  "project.importConductor": z.object({
    /** Specific Conductor repository ids. Omitted imports every available project. */
    externalIds: z.array(Id).optional(),
    includeHidden: z.boolean().default(false),
  }),
  // Re-read the catalog and reconcile projects that were imported earlier:
  // refresh their counts, repair stale workstream metadata/state and backfill
  // the import history that the first importer did not record.
  "project.syncConductor": z.object({
    projectIds: z.array(Id).optional(),
  }),
  /**
   * Design review v1 entry point (kept for compatibility).
   *
   * Design is now feature-scoped: starting from a feature ticket resolves to
   * that ticket's one design ticket/review. Starting without a ticket is
   * rejected because project-level reviews are migrated to design tickets.
   */
  "design.review.start": z.object({
    projectId: Id,
    /** The feature ticket the design serves. */
    projectTaskId: Id.optional(),
    title: z.string().trim().min(1, "A review title is required").max(300),
    brief: z.string().trim().min(1, "A design brief is required").max(60000),
    mode: DesignOutputMode,
    intent: DesignIntent.default("new_feature"),
    /** Omitted means the built-in stage prompts. */
    packId: z.string().trim().min(1).optional(),
    /** Breadth of the first directions iteration; four when omitted. */
    designCount: z.number().int().min(1).max(8).optional(),
  }),
  /**
   * Run (or re-run) one fixed-artifact stage.
   *
   * `harness` is a per-run override and must be one of the qualified
   * harnesses for the review's mode and pack. The result records the chosen
   * harness and the reason, so the decision is auditable.
   *
   * `count` sets the directions breadth for this run (and for later runs until
   * changed). It is ignored by other stages.
   */
  "design.stage.run": z.object({
    reviewId: Id,
    stage: DesignStage,
    harness: z.string().trim().min(1).optional(),
    /** Model for this stage; the harness default is used when omitted. */
    model: z.string().trim().max(200).optional(),
    /** An imported account of `harness`; the project's assigned account when omitted. */
    profileId: z.string().trim().min(1).max(200).optional(),
    notes: z.string().max(20000).default(""),
    count: z.number().int().min(1).max(8).optional(),
  }),
  /**
   * Change how many directions the next directions iteration should produce.
   *
   * This edits only unstarted work: it never rewrites an earlier set, and it
   * refuses while a stage is running or after the review is handed off.
   */
  "design.count.set": z.object({
    reviewId: Id,
    count: z.number().int().min(1).max(8),
  }),
  /**
   * Keep or discard one direction in the latest directions iteration.
   *
   * This is a carry-forward decision, not a gate. It is refused once G2 has
   * chosen a direction so reviewed sessions cannot be rewritten.
   */
  "design.direction.decide": z.object({
    reviewId: Id,
    directionId: z.string().trim().min(1),
    decision: z.enum(["keep", "discard"]),
    /** Defaults to the latest directions version. */
    versionId: Id.optional(),
    note: z.string().max(2000).default(""),
  }),
  /**
   * Turn a kept direction into a clickable prototype for review.
   *
   * Records G2 for the direction if it is still pending, then runs the Spec
   * stage in HTML prototype mode. It does not approve G3 or hand off: the
   * human still reviews the prototype and pins it through the normal gate.
   */
  "design.prototype.run": z.object({
    reviewId: Id,
    directionId: z.string().trim().min(1),
    harness: z.string().trim().min(1).optional(),
    model: z.string().trim().max(200).optional(),
    profileId: z.string().trim().min(1).max(200).optional(),
    notes: z.string().max(20000).default(""),
  }),
  /**
   * Decide one of the exactly three human gates. Rejection leaves the stage
   * open so a new version can be run; only approval advances the review.
   */
  "design.gate.decide": z.object({
    reviewId: Id,
    gate: DesignGate,
    decision: z.enum(["approved", "rejected"]),
    versionId: Id,
    /** Required for G2; must be an id declared by the directions version. */
    directionId: z.string().trim().min(1).optional(),
    note: z.string().max(4000).default(""),
    /** The harness the stage this decision continues into runs on; routing decides when omitted. */
    harness: z.string().trim().min(1).optional(),
    model: z.string().trim().max(200).optional(),
    /** An imported account of `harness`; the project's assigned account when omitted. */
    profileId: z.string().trim().min(1).max(200).optional(),
  }),
  /**
   * Start (or continue) the design loop owned by a design ticket.
   *
   * This is an explicit human action, like starting a worker. It runs the next
   * runnable stage, moves the design ticket to in_progress/in_review and never
   * creates a workstream or a run. When a gate is pending the command refuses
   * until the gate is decided.
   */
  "design.ticket.start": z.object({
    taskId: Id,
    harness: z.string().trim().min(1).optional(),
    notes: z.string().max(20000).default(""),
  }),
  /**
   * Reply to the design agent from the studio.
   *
   * The reply becomes the notes for the next runnable stage, so an answer
   * during discovery refines the brief/critique, and an answer while the four
   * designs are pending produces a new, informed set of options.
   */
  "design.message.send": z.object({
    reviewId: Id,
    text: z.string().trim().max(20000).default(""),
    /** Images attached to this reply, sent to the model with it. */
    attachments: z.array(ImageAttachmentInput).max(MAX_ATTACHMENTS).default([]),
    harness: z.string().trim().min(1).optional(),
    model: z.string().trim().max(200).optional(),
    /** An imported account of `harness`; the project's assigned account when omitted. */
    profileId: z.string().trim().min(1).max(200).optional(),
  }).refine((value) => value.text.length > 0 || value.attachments.length > 0, {
    message: "Write a message first",
    path: ["text"],
  }),
  /**
   * Finalize the design step by choosing one of the visual options.
   *
   * This records G2 for the option, compiles the spec from it and pins the
   * spec into handoff in one human action. The implementation ticket is the
   * only thing created; no worker starts.
   */
  "design.design.pick": z.object({
    reviewId: Id,
    optionId: z.string().trim().min(1),
    note: z.string().max(4000).default(""),
    harness: z.string().trim().min(1).optional(),
    model: z.string().trim().max(200).optional(),
    profileId: z.string().trim().min(1).max(200).optional(),
  }),
  "app.settings.update": z.object({
    autoUpdate: z.boolean().optional(),
    harnessFallbackOrder: z.array(z.string().trim().min(1).max(80)).max(32).optional(),
    /** Replaces the global harness defaults; validated by `parseHarnessDefaults`. */
    harnessDefaults: z.record(z.string(), z.unknown()).optional(),
    /** The install-wide Jev key: write-only, never returned; null or empty revokes it. */
    jevApiKey: z.string().max(512).nullable().optional(),
  }),
  "app.update": z.object({}),
  /** Add a plugin to the workspace, or replace the installed version of it. */
  "plugin.install": z
    .object({
      /** The manifest itself, for a plugin with no server code to fetch. */
      manifest: PluginManifest.optional(),
      /** Where to fetch the plugin from; its manifest is read from the source. */
      source: PluginSource.optional(),
      /** Permissions the person installing it approved by name (`APPROVED_PERMISSIONS`). */
      approve: z.array(z.string().trim().min(1).max(80)).max(16).optional(),
    })
    .refine((value) => Boolean(value.manifest) !== Boolean(value.source), "Give a manifest or a source, not both"),
  "plugin.enable": z.object({ pluginId: z.string().trim().min(1) }),
  "plugin.disable": z.object({ pluginId: z.string().trim().min(1) }),
  "plugin.uninstall": z.object({ pluginId: z.string().trim().min(1) }),
  "layout.save": z.object({
    layout: Layout,
    /** The revision the edit was made against; a stale one is refused. */
    revision: z.number().int().nonnegative().optional(),
  }),
  "layout.reset": z.object({}),
  "sandbox.install": z.object({
    /** Runtime that should install the sandbox. Defaults to the local runtime. */
    runtimeId: Id.optional(),
  }),
  /**
   * Move a filed note to another project.
   *
   * The note keeps its body, author and capture time. The source project stops
   * listing it and the move is recorded so both project histories stay honest.
   * Promotion links a ticket to one project, so promoted notes cannot move.
   */
  "projectNote.transfer": z.object({
    projectId: Id,
    noteId: Id,
    targetProjectId: Id,
    expectedRevision: z.number().int().positive().optional(),
  }),
  /**
   * Capture a note from anywhere, with no project required.
   *
   * The command returns the accepted `pending` record immediately; routing
   * happens in the background. An inline `#project` token is optional and is
   * interpreted by the server, never by a picker.
   */
  "note.capture": z.object({
    title: z.string().max(MAX_PROJECT_NOTE_TITLE).default(""),
    body: z.string().trim().min(1, "Write a note first").max(MAX_PROJECT_NOTE_BODY),
  }),
  /** Answer an ambiguous/unknown route by choosing the destination yourself. */
  "note.capture.resolve": z.object({ captureId: Id, projectId: Id }),
  /** Re-run the router for a capture whose processing failed. */
  "note.capture.retry": z.object({ captureId: Id }),
  /** Mark a filed/failed notification as seen. */
  "note.capture.ack": z.object({ captureId: Id }),
  /**
   * Send a message to any chat. `requestKey` makes a retry return the first
   * result instead of sending twice. `interrupt` stops a running workstream
   * turn and delivers now; a chat that cannot queue refuses while busy.
   */
  "chat.send": z.object({
    ref: ChatRefInput,
    text: z.string().max(100000).default(""),
    attachments: z.array(ImageAttachmentInput).max(MAX_ATTACHMENTS).optional(),
    interrupt: z.boolean().optional(),
    adapter: z.string().trim().min(1).max(80).optional(),
    model: z.string().trim().max(200).optional(),
    /** An imported account of `adapter`; the project's assigned account when omitted. */
    profileId: z.string().trim().min(1).max(200).optional(),
    requestKey: z.string().trim().min(1).max(200),
    /**
     * For a chat whose engine keeps pending messages (PM, breakout): `queue`
     * (the default) waits for the running turn, `steer` stops it and is
     * delivered next. `interrupt: true` means `steer`.
     */
    mode: ChatDeliveryMode.optional(),
  }),
  /** Stop the chat's queued or running turn. */
  "chat.stop": z.object({ ref: ChatRefInput }),
  /**
   * Choose the harness, account and model for a chat that has a harness
   * picker. It is kept for that chat until changed and applies to every turn
   * sent without one. No `adapter` returns the chat to its default routing.
   */
  "chat.harness.select": z.object({
    ref: ChatChoiceRefInput,
    adapter: z.string().trim().min(1).max(80).nullable().optional(),
    model: z.string().trim().max(200).nullable().optional(),
    profileId: z.string().trim().min(1).max(200).nullable().optional(),
  }),
  /**
   * Change a message that is still pending: its text, or whether it queues or
   * steers. Refused once delivery has started.
   */
  /**
   * Declare or edit one environment on a project.
   *
   * `environmentId` updates an existing row; omitting it appends a new one.
   * A production environment is protected by default, so it can never be
   * silently converted into an unprotected preview.
   */
  "environment.declare": z.object({
    projectId: Id,
    environmentId: Id.optional(),
    name: z.string().trim().min(1).max(ENVIRONMENT_NAME_MAX),
    kind: EnvironmentKind.default("custom"),
    url: z.string().trim().max(ENVIRONMENT_URL_MAX).optional(),
    /** The integration that reports state; `none` means nothing is connected. */
    provider: z.string().trim().min(1).max(ENVIRONMENT_KEY_MAX).default("none"),
    protected: z.boolean().optional(),
    /** The application (repository) this environment belongs to. */
    repositoryId: Id.nullable().optional(),
    /** How its deployed version and state are read; null clears it. */
    releaseFlow: EnvironmentReleaseFlowSchema.nullable().optional(),
    requiredChecks: z
      .array(EnvironmentRequirementSchema)
      .max(ENVIRONMENT_REQUIREMENTS_MAX)
      .default([]),
    requiredFlags: z
      .array(EnvironmentRequirementSchema)
      .max(ENVIRONMENT_REQUIREMENTS_MAX)
      .default([]),
  }),
  /**
   * Look at the project's repositories again for production, staging and
   * preview environments and the release flow that deploys them. Manually
   * declared environments are never overwritten.
   */
  "environment.detect": z.object({
    projectId: Id,
  }),
  /**
   * Release the reviewed production candidate to one environment.
   *
   * `confirm` must be literally true and the two confirmation strings must
   * name the environment and version the user saw. The server re-reads the
   * candidate and its blockers; a changed candidate is refused rather than
   * releasing something the user did not confirm.
   */
  "environment.release": z.object({
    projectId: Id,
    environmentId: Id,
    version: z.string().trim().min(1).max(ENVIRONMENT_VERSION_MAX),
    commit: z.string().trim().max(120).optional(),
    confirm: z.literal(true),
    confirmEnvironment: z.string().max(ENVIRONMENT_NAME_MAX),
    confirmVersion: z.string().max(ENVIRONMENT_VERSION_MAX),
  }),
  /**
   * Start the release agent: it runs the pre-release checks and, when nothing
   * blocks, rolls out a release the way the project's release runbook says.
   * The press is the user's decision to release now; the agent decides
   * nothing about timing. Refused when the project has no release runbook.
   */
  "release.start": z.object({
    projectId: Id,
    /** The environment to release to; omitted is the project's production environment. */
    environmentId: Id.optional(),
  }),
  "chat.pending.update": z.object({
    ref: ChatRefInput,
    id: Id,
    text: z.string().trim().min(1).max(30000).optional(),
    mode: ChatDeliveryMode.optional(),
  }),
  /** Remove a message that is still pending. Refused once delivery has started. */
  "chat.pending.remove": z.object({ ref: ChatRefInput, id: Id }),
  /**
   * Deliver held pending messages now (after a failed or stopped turn). With
   * `id`, a message whose delivery failed is retried first.
   */
  "chat.pending.deliver": z.object({ ref: ChatRefInput, id: Id.optional() }),
  /**
   * Decide a widget in a chat: an approval, a PM action or refinement, a
   * design gate or a design option. `targetId` is the approval, action,
   * refinement session, design version or option id.
   */
  "chat.decide": z.object({
    ref: ChatRefInput,
    widget: ChatDecisionWidget,
    targetId: Id,
    decision: z.string().trim().min(1).max(40),
    ids: z.array(z.string().min(1)).max(500).optional(),
    note: z.string().max(4000).optional(),
  }),
} as const;

export type CommandType = keyof typeof CommandPayloads;
export type CommandInput =
  | {
      [K in CommandType]: {
        type: K;
        payload: z.infer<(typeof CommandPayloads)[K]>;
      };
    }[CommandType];

export function parseCommand(input: { type: string; payload: unknown }): CommandInput {
  const schema = (CommandPayloads as Record<string, z.ZodTypeAny>)[input.type];
  if (!schema) throw new Error(`Unknown command: ${input.type}`);
  return { type: input.type, payload: schema.parse(input.payload ?? {}) } as CommandInput;
}

/* ------------------------------------------------------------------ */
/* Read models                                                         */
/* ------------------------------------------------------------------ */

export interface AttentionItem {
  id: string;
  workstreamId: string;
  dedupeKey: string;
  kind: "approval" | "failure" | "review" | "clarification";
  severity: "urgent" | "normal" | "low";
  title: string;
  detail: string;
  action: z.infer<typeof AttentionAction>;
  approvalId?: string;
  /**
   * The approval's own action (`tool` when a harness asks before a tool call)
   * and, for a tool call, the rule "Always allow" would remember: what the
   * pinned approval card needs to offer "Always allow" and "Auto-approve all".
   */
  approvalAction?: string;
  approvalRule?: string;
  createdAt: string;
}

/**
 * What one run consumed, as the harness or the platform measured it.
 *
 * Every number is nullable on its own: a harness may report tokens but not a
 * price, or nothing at all. Null means "not measured", never zero — the UI must
 * label it rather than render a fabricated total.
 */
export interface RunUsage {
  inputTokens: number | null;
  outputTokens: number | null;
  costUsd: number | null;
  durationMs: number | null;
  /** `harness` reported the numbers, `platform` only measured the duration. */
  source: "harness" | "platform" | "unavailable";
  /** Which numbers are missing and why, when the harness said. */
  detail: string | null;
  recordedAt: string | null;
}

/** The partial reading a worker sends with a completed lease. */
export interface ReportedRunUsage {
  inputTokens?: number | null;
  outputTokens?: number | null;
  costUsd?: number | null;
  durationMs?: number | null;
  detail?: string | null;
}

export type UsagePeriod = "session" | "week" | "month" | "all";

/**
 * A sum over a set of runs. A null sum means no run in the set reported that
 * value; an empty set is null too, not zero.
 */
export interface UsageTotals {
  inputTokens: number | null;
  outputTokens: number | null;
  costUsd: number | null;
  durationMs: number | null;
  runs: number;
  /** Runs with at least one harness-reported token/cost value. */
  measuredRuns: number;
  /** Runs that recorded no token or cost value at all. */
  unavailableRuns: number;
}

/** One run in a usage report, attributed to its project and task. */
export interface UsageRunRow {
  runId: string;
  taskId: string;
  workstreamId: string;
  title: string;
  harness: string;
  model: string | null;
  status: RunStatus;
  inputTokens: number | null;
  outputTokens: number | null;
  costUsd: number | null;
  durationMs: number | null;
  source: RunUsage["source"];
  detail: string | null;
  startedAt: string | null;
  finishedAt: string | null;
}

/** Usage aggregated for one task (all its runs in the period). */
export interface UsageTaskRow {
  taskId: string;
  workstreamId: string;
  title: string;
  harness: string;
  model: string | null;
  runs: number;
  inputTokens: number | null;
  outputTokens: number | null;
  costUsd: number | null;
  durationMs: number | null;
  unavailableRuns: number;
  lastRunAt: string | null;
}

/** Usage aggregated for one harness/model pair. */
export interface UsageHarnessRow {
  harness: string;
  model: string | null;
  runs: number;
  inputTokens: number | null;
  outputTokens: number | null;
  costUsd: number | null;
  durationMs: number | null;
  unavailableRuns: number;
}

/**
 * The recorded consumption for one project (or all projects when `projectId`
 * is null) over a period. It is read from persisted runs, so it survives a
 * restart and never depends on the client having observed the run.
 */
export interface UsageReport {
  projectId: string | null;
  since: string | null;
  until: string;
  totals: UsageTotals;
  runs: UsageRunRow[];
  byTask: UsageTaskRow[];
  byHarness: UsageHarnessRow[];
  /** Newest recorded reading in the report; null when nothing was recorded. */
  updatedAt: string | null;
}

export interface RunView {
  id: string;
  taskId: string;
  workstreamId: string;
  attempt: number;
  status: RunStatus;
  adapter: string;
  model: string | null;
  /** The harness instance (imported config) the run used; null is the ambient config. */
  profileId: string | null;
  runtimeId: string | null;
  branch: string | null;
  /**
   * The exact base commit this run started from:
   * `refs/remotes/origin/<baseBranch>` as it was fetched before the harness
   * ran. Null for a run that never reached its checkout, or one recorded
   * before the base was captured.
   */
  baseSha: string | null;
  worktreePath: string | null;
  summary: string | null;
  error: string | null;
  startedAt: string | null;
  finishedAt: string | null;
  createdAt: string;
  /**
   * How the run paid, recorded before the harness started. Null for a run
   * created before billing was explicit; the app says "not recorded" rather
   * than guessing.
   */
  billing: {
    mode: import("./credential-broker").BillingMode;
    label: string;
    source: import("./credential-broker").BillingSource;
  } | null;
  /** Null for a run recorded before usage tracking existed. */
  usage: RunUsage | null;
}

/**
 * One shell attached to a workstream's checkout.
 *
 * Terminals are live processes, not part of the event log: the read model is
 * enough to render the tab strip and reconnect to the output stream. `status`
 * flips to `exited` when the process ends; `exitCode` is null when it was
 * killed.
 */
export interface TerminalView {
  id: string;
  /** Empty for a shell in a repository's main-branch checkout. */
  workstreamId: string;
  /** The repository whose main-branch checkout the shell works in; null for a workstream's. */
  repositoryId: string | null;
  name: string;
  cwd: string;
  shell: string;
  status: "running" | "exited";
  exitCode: number | null;
  cols: number;
  rows: number;
  createdAt: string;
  updatedAt: string;
}

export interface WorkstreamStats {
  filesChanged: number;
  additions: number;
  deletions: number;
  commits: number;
  testsPassed: number;
  testsFailed: number;
  stepsDone: number;
  stepsTotal: number;
}

export type WorkstreamKind = "work" | "investigation" | "discovery" | "review" | "debt" | "release";

/**
 * How one workstream hands control to another: `next` follows the workflow
 * forward, `continue` carries the same step on in a new workstream, `return`
 * hands control back to an earlier step.
 */
export type WorkstreamLinkRelation = "next" | "continue" | "return";

/** One end of a link between workstreams, as the other side reads it. */
export interface WorkstreamLink {
  workstreamId: string;
  relation: WorkstreamLinkRelation;
}

export interface WorkstreamView {
  id: string;
  projectId: string;
  /** Planning task this workstream was spawned from, when any. */
  projectTaskId?: string | null;
  title: string;
  objective: string;
  status: WorkstreamStatus;
  branch: string;
  baseBranch: string;
  /**
   * The workflow step this workstream is. `work` is engineering and ends in a
   * change request; `investigation` reads and reports findings to the PM that
   * started it (no branch, checkout or change request); `discovery`, `review`
   * and `debt` are a workflow node turn's own workstream and only read.
   * Absent from an older control plane means `work`.
   */
  kind?: WorkstreamKind;
  repoId: string | null;
  /** Repository name inside the project, when the workstream is linked. */
  repoName?: string | null;
  /** Remote URL of the linked repository, when known. */
  repoUrl?: string | null;
  /** Provider that owns the linked repository, when known. */
  repoProvider?: string | null;
  /** Where the workstream came from, when it was imported rather than created here. */
  source: "conductor" | null;
  /**
   * Harness and model recorded by the source tool for an imported session.
   *
   * Autopilot has no run for this workstream yet, so `latestRun` is null; this
   * is what lets the UI show how the branch was produced and lets the next turn
   * continue with the same harness and model.
   */
  importedSession?: ConductorSessionSummary | null;
  createdAt: string;
  updatedAt: string;
  /**
   * Seq of the last event the projection folded in. A newer projection of the
   * same workstream never has a lower version.
   */
  version: number;
  prUrl: string | null;
  prNumber: number | null;
  prProvider: string | null;
  /**
   * Last known provider state for the linked change request.
   *
   * Mergeability belongs to the forge, not to the event log: a branch that once
   * completed can become conflicting or blocked on review. The control plane
   * polls the provider and puts that state here so every view (list, sidebar,
   * detail) answers "can this merge?" from the same source. Null means nothing
   * has been read yet, never "mergeable".
   */
  changeRequest?: ChangeRequestStatus | null;
  /** The branch's CI as last observed (`ci.observed`); null when nothing was read. */
  ci?: CiObservation | null;
  /** Hidden from the normal lists, but kept so it can be restored. */
  archived: boolean;
  latestRun: RunView | null;
  runCount: number;
  attentions: AttentionItem[];
  stats: WorkstreamStats;
  /** How clients show it, decided once (`workstreamPresentation`). */
  presentation: WorkstreamPresentation;
  /** The workstreams that handed control to this one, oldest first. */
  previous?: WorkstreamLink[];
  /** The workstreams this one handed control to, oldest first. */
  next?: WorkstreamLink[];
}

/**
 * One execution attempt group attached to a planning task.
 *
 * A workstream is where the agent actually works; the board shows these as the
 * sub-task progress of one planning item, together with the latest visible
 * result so a reviewer does not have to open the detail view to know what came
 * out of it.
 */
export interface ProjectTaskWorkstreamView {
  id: string;
  title: string;
  status: WorkstreamStatus;
  branch: string;
  updatedAt: string;
  prUrl: string | null;
  prNumber: number | null;
  prProvider: string | null;
  changeRequest: ChangeRequestStatus | null;
  latestRun: RunView | null;
  runCount: number;
  stats: WorkstreamStats;
  /** The answer the last completed run left behind, when there is one. */
  resultSummary: string | null;
  /** Screenshots published by that run. */
  resultImages: ImageOutput[];
  /** That run's visual-evidence decision; null when it recorded none. */
  resultVisualEvidence: VisualEvidence | null;
  resultDiffstat: { files: number; additions: number; deletions: number } | null;
  /** Optional recommendations the engineer left at sign-off; not blockers. */
  resultFollowUps: string[];
  /** The branch's CI as the control plane last observed it; null before any read. */
  ci: CiObservation | null;
}

/** The design ticket linked from a feature ticket. */
export interface ProjectTaskDesignLink {
  id: string;
  title: string;
  status: ProjectTaskStatus;
  stage: DesignStage | null;
  awaitingGate: DesignGate | null;
  intent: DesignIntent | null;
  mode: DesignOutputMode | null;
}

/**
 * Why a feature ticket is waiting on its design.
 *
 * This is derived from the linked design ticket and its one review; it is not
 * a stored flag. A feature with no design link, or whose design is approved,
 * has no block. When a block exists the board hides the card by default unless
 * the viewer opts in.
 */
export interface ProjectTaskDesignBlock {
  /** The linked design ticket the label opens. */
  designTaskId: string;
  designTaskTitle: string;
  /** Current design stage; null when the review has not started. */
  stage: DesignStage | null;
  /** The human gate the design is waiting on, if any. */
  awaitingGate: DesignGate | null;
}

/** A recorded, reversible human decision to skip a ticket's design gate. */
export interface ProjectTaskDesignSkip {
  reason: string;
  skippedBy: string;
  skippedAt: string;
}

/**
 * The design loop state shown on a design ticket.
 *
 * This is derived from the one design review attached to the ticket, so the
 * board, the ticket page and the project Design index cannot disagree.
 */
export interface ProjectTaskDesignView {
  reviewId: string;
  intent: DesignIntent;
  mode: DesignOutputMode;
  packId: string | null;
  stage: DesignStage;
  awaitingGate: DesignGate | null;
  status: DesignReviewStatus;
  pinnedSpecVersionId: string | null;
  featureTaskId: string | null;
  featureTaskTitle: string | null;
}

/** The G3-pinned spec attached to the implementation ticket. */
export interface ProjectTaskDesignSpecSummary {
  reviewId: string;
  versionId: string;
  version: number;
  title: string;
  mode: DesignOutputMode;
  directionId: string | null;
  attachedAt: string;
}

export interface ProjectTaskDesignSpec extends ProjectTaskDesignSpecSummary {
  /** Full artifact body; read with the ticket, not with every board card. */
  body: string;
}

/**
 * A planning task as the kanban board reads it.
 *
 * `status` and `sortOrder` are the board's own state, independent of the
 * workstream statuses nested under it. External tracker fields are nullable so
 * a later Linear/GitHub Issues sync can adopt the same row rather than needing
 * a parallel task model.
 */
/** One ticket a note produced; the note's backlink collection. */
export interface ProjectNoteTicketLink {
  id: string;
  title: string;
  status: ProjectTaskStatus;
}

/** The note a planning task was promoted from, shown on the ticket detail. */
export interface ProjectTaskOriginNote {
  id: string;
  title: string;
  status: ProjectNoteStatus;
}

/** One ticket a note produced; the note's backlink collection. */
export interface ProjectNoteTicketLink {
  id: string;
  title: string;
  status: ProjectTaskStatus;
}

/**
 * A rough note as the collection reads it.
 *
 * `excerpt` is plain text derived from the body so the list never ships a long
 * note whole. The full body is read with `ProjectNoteView` when one is opened.
 */
export interface ProjectNoteSummary {
  id: string;
  projectId: string;
  /** May be empty for a raw note; the editor falls back to the first body line. */
  title: string;
  excerpt: string;
  status: ProjectNoteStatus;
  /** The first ticket this note produced, kept for the single-link read model. */
  promotedTask: {
    id: string;
    title: string;
    status: ProjectTaskStatus;
  } | null;
  /** Every ticket this note produced, newest last. */
  producedTickets: ProjectNoteTicketLink[];
  revision: number;
  createdAt: string;
  updatedAt: string;
  promotedAt: string | null;
  archivedAt: string | null;
  dismissedAt: string | null;
  dismissedReason: string | null;
}

/**
 * Where a note entered the store.
 *
 * `pm-chat` is a note the project manager filed on the user's instruction in a
 * conversation. It is an ordinary raw note from then on; the value only keeps
 * the provenance visible alongside capture and in-project creation.
 */
export type ProjectNoteCapturedVia = "global-capture" | "project-notes" | "pm-chat" | "mcp";

/** A rough note with everything the editor needs. */
export interface ProjectNoteView extends ProjectNoteSummary {
  body: string;
  /** The lifecycle state an archived note returns to on restore. */
  archivedFrom: "raw" | "shaping" | null;
  /** The lifecycle state a dismissed note returns to on restore. */
  dismissedFrom: "raw" | "shaping" | null;
  createdBy: string;
  updatedBy: string;
  /**
   * Present when the note arrived through global capture or the PM chat.
   * Omitted for notes created inside a project, so the existing editor payload
   * is unchanged.
   */
  capturedVia?: ProjectNoteCapturedVia | null;
  /** How the destination was chosen, recorded when the note was filed. */
  routing?: NoteRoutingInfo | null;
  /** Newest-last provenance, present only after a note has moved projects. */
  transfers?: ProjectNoteTransfer[];
}

/**
 * The harness/account/model a ticket's workers use.
 *
 * `explicit` is true only when the ticket itself carries a choice. Otherwise
 * the project worker default applies and is shown as such. `blocking` names
 * what is missing and where to fix it when an explicit choice cannot run.
 */
export interface ProjectTaskWorkerChoice {
  explicit: boolean;
  adapter: string | null;
  model: string | null;
  profileId: string | null;
  /** The resolved choice in words: the ticket's choice or "Project default · …". */
  label: string;
  /** Null when the choice is usable; otherwise the reason and where to fix it. */
  blocking: string | null;
  /** The project default this ticket falls back to when it has no explicit choice. */
  project: {
    adapter: string | null;
    model: string | null;
    profileId: string | null;
    label: string;
  };
}

export interface ProjectTaskView {
  id: string;
  projectId: string;
  title: string;
  objective: string;
  status: ProjectTaskStatus;
  sortOrder: number;
  /** Feature (ordinary work) or design (the optional design loop). */
  kind: ProjectTaskKind;
  /** Default-off flag on a feature ticket. It creates/link one design ticket. */
  needsDesign: boolean;
  /**
   * The project application the ticket's work belongs to (an id from the
   * project's applications). Null means the project's only application.
   */
  applicationId: string | null;
  /** The feature/implementation ticket a design ticket serves. */
  designForTaskId: string | null;
  designForTaskTitle: string | null;
  /** The design ticket linked to a feature ticket, when one exists. */
  designTicket: ProjectTaskDesignLink | null;
  /**
   * Present only while a feature's linked design is not yet approved. Derived
   * from the design review; approving the design clears it with no extra write.
   */
  designBlock: ProjectTaskDesignBlock | null;
  /**
   * Present while a human has skipped this ticket's design gate. It is not an
   * approval: `designBlock` is null and `designSpec` stays empty.
   */
  designSkip: ProjectTaskDesignSkip | null;
  /**
   * What the engineering agent found before it started implementing, and what
   * the user decided about it. Null on tickets that have had no discovery,
   * including every non-engineering ticket.
   */
  discovery: ProjectTaskDiscoveryView | null;
  /** A repeat report's investigation: why the earlier fixes didn't hold. Null on any other ticket. */
  investigation: ProjectTaskInvestigation | null;
  /**
   * Display state: an imported ticket the viewer has ignored.
   *
   * Ignoring never changes the workflow status or the external issue. The board
   * hides these by default and offers a filter to reveal them; only a task with
   * an external source can carry this flag.
   */
  ignored: boolean;
  /** Present only on a design ticket. */
  design: ProjectTaskDesignView | null;
  /** Present on the implementation ticket once G3 pins a spec. */
  designSpec: ProjectTaskDesignSpec | null;
  /** The worker harness/account/model this ticket starts on. */
  worker: ProjectTaskWorkerChoice;
  /**
   * The rough note this ticket was promoted from, when there is one.
   *
   * Loaded by the single-ticket read, not by the board list; the board payload
   * must stay honest about not carrying the note join.
   */
  originNote: ProjectTaskOriginNote | null;
  externalSource: string | null;
  externalId: string | null;
  /** Human-facing ticket key from the provider, e.g. "ENG-123". */
  externalIdentifier: string | null;
  /** Numeric part of the ticket key, e.g. 123. */
  externalNumber: number | null;
  externalUrl: string | null;
  /** The provider workflow state cached at the last sync. */
  externalState: { id: string; name: string; type: string } | null;
  /** Who the ticket is assigned to. Null means unassigned. */
  assignee: ProjectTaskAssignee | null;
  /**
   * Sync metadata for a tracker-backed task. Null for a purely local task, so
   * the board can mark the source without treating every card as external.
   */
  sync: {
    provider: string;
    lastSyncedAt: string | null;
    /** True when local values diverge from the last agreed snapshot. */
    pending: boolean;
    error: string | null;
  } | null;
  /**
   * Which delivery state currently owns this card. `platform` means the local
   * board is authoritative because no tracker is configured, the connection is
   * disabled/unconfigured, or its last sync failed.
   */
  delivery: ProjectTaskDelivery;
  createdAt: string;
  updatedAt: string;
  /** Newest activity first. */
  workstreams: ProjectTaskWorkstreamView[];
  /** Aggregate progress of the sub-tasks; the board status stays manual. */
  stats: {
    filesChanged: number;
    additions: number;
    deletions: number;
    commits: number;
    testsPassed: number;
    testsFailed: number;
  };
  progress: {
    total: number;
    done: number;
    running: number;
    needsAction: number;
  };
}

/**
 * The ticket as a run started from it, persisted on the run once. Not the
 * live ticket: later edits never rewrite it.
 */
export interface RunTaskSnapshot {
  taskId: string;
  title: string;
  /** The full description, untruncated. */
  description: string;
  kind: ProjectTaskKind;
  /** Tracker identity, when the ticket came from one. */
  identifier: string | null;
  url: string | null;
  /** The tracker's workflow state name at that point. */
  state: string | null;
  /** The pinned design spec's identity (not its body), when one was attached. */
  designSpec: { reviewId: string; versionId: string; version: number; title: string } | null;
  designTicket: { id: string; title: string } | null;
  /** The design ticket this ticket serves, when it is one. */
  designFor: { id: string; title: string } | null;
  /** References to the images the run was given. */
  attachments: Array<{
    id: string;
    name: string;
    mimeType: string;
    size: number;
    /** False when the bytes could not be read at run start. Absent on older captures. */
    readable?: boolean;
    /** Why an unreadable attachment was missing from the lease. */
    reason?: string | null;
  }>;
  /** Hash of the content fields; compared with the live ticket for the notice. */
  fingerprint: string;
  capturedAt: string;
}

/** One project instruction entry as the run received it. */
export interface RunContextPlaybookEntry {
  key: string;
  label: string;
  value: string;
  /** The agent-recorded caveat shown with this entry, when there is one. */
  note: string | null;
  /** The run that recorded this entry, when an agent did. */
  recordedBy: string | null;
}

/** One tool the lease advertised. */
export interface RunContextToolGrant {
  id: string;
  name: string;
  permission: string;
  version: number;
  scope: "role" | "project";
  /** What a plugin tool tells the agent, verbatim; absent for the built-in tools. */
  usage: string | null;
}

/** A tool the run did not get, and why. */
export interface RunContextWithheldTool {
  id: string;
  name: string;
  reason: string;
}

/** Where a tool approval rule comes from: built in, the operator's playbook commands, or "always allow". */
export type ToolApprovalRuleSource = "default" | "playbook" | "project";

/** One command or tool a run may use without asking. */
export interface RunContextApprovalRule {
  /** `bash:<words>` or `tool:<Name>`; `toolApprovalRuleLabel` gives the text the user reads. */
  rule: string;
  source: ToolApprovalRuleSource;
}

/** One pinned design file materialised for the run. */
export interface RunContextDesignAsset {
  path: string;
  /** The chosen visual's HTML, when the pinned spec is written text. */
  body: string | null;
}

/** The approved, pinned design this run received. */
export interface RunContextDesign {
  reviewId: string;
  versionId: string;
  version: number;
  title: string;
  mode: string;
  format: string;
  path: string;
  relativePath: string | null;
  /** The artifact itself, captured so a later design edit cannot rewrite it. */
  body: string | null;
  asset: RunContextDesignAsset | null;
}

/**
 * One environment grant as it stood when the run started. Presence, scope and
 * revocation only: the credential's ciphertext never leaves the vault.
 */
export interface RunContextAccessGrant {
  id: string;
  environment: string;
  identity: string;
  kind: string;
  scope: string;
  state: string;
  stateLabel: string;
  revokedAt: string | null;
  lastUsedAt: string | null;
}

/**
 * What a run was given and what it could reach at the moment it was leased.
 *
 * Captured once on the run; a later playbook, tool, credential, repository or
 * design change never rewrites it. The ticket itself stays in `RunTaskSnapshot`.
 */
export interface RunContextSnapshot {
  capturedAt: string;
  prompt: {
    title: string;
    risk: string;
    /** The exact objective handed to the worker, after instructions, discovery and memory. */
    objective: string;
    /** The prompt parts the lease granted, in order. */
    parts: string[];
    /** What plugins added to this role's instructions, verbatim. */
    pluginInstructions: string[];
    /** Plugin tools advertised to the run, with what the agent was told about each. */
    pluginTools: Array<{ id: string; usage: string }>;
  };
  projectInstructions: {
    entries: RunContextPlaybookEntry[];
    /** The entries the run was told to record, when recording was granted. */
    recordOffered: boolean;
    missing: string[];
  };
  harness: {
    adapter: string;
    model: string | null;
    profileId: string | null;
    profileName: string | null;
    runtimeId: string | null;
    runtimeName: string | null;
    resumeSession: boolean;
    conflictFix: boolean;
  };
  tools: {
    granted: RunContextToolGrant[];
    withheld: RunContextWithheldTool[];
    /**
     * Shell commands and harness tools the run could use without a per-call
     * approval when it started. Absent on runs captured before it existed.
     */
    approvals?: {
      /** The project allowed every tool call without asking. */
      autoApprove: boolean;
      rules: RunContextApprovalRule[];
    };
  };
  credentials: {
    billing: { mode: string; label: string; source: string } | null;
    /** The vault credential the lease carried; never its ciphertext. */
    harness: { present: boolean; kind: string | null; envVar: string | null; profileId: string | null } | null;
    /** A subscription broker capability; never its token. */
    broker: { present: boolean; accountId: string | null; harnessId: string | null } | null;
    access: RunContextAccessGrant[];
  };
  repository: {
    id: string | null;
    name: string | null;
    remote: string | null;
    provider: string | null;
    providerLabel: string | null;
    branch: string;
    baseBranch: string;
    baseSha: string | null;
    mode: string;
    /** The branch this run may push, when it has a repository. */
    pushBranch: string | null;
    read: boolean;
    push: boolean;
    openChangeRequest: boolean;
    forgeCredential: boolean;
  };
  design: RunContextDesign | null;
  attachments: Array<{
    id: string;
    name: string;
    mimeType: string;
    size: number;
    readable: boolean;
    reason: string | null;
  }>;
}

/** Whether a run's context snapshot exists, is still pending, or predates capture. */
export type RunContextState = "captured" | "pending" | "missing" | "none";

/** `GET /api/workstreams/:id/task-snapshot`. */
export interface WorkstreamTaskSnapshot {
  runId: string | null;
  runStatus: string | null;
  /** The linked ticket, from the workstream or else the snapshot. */
  taskId: string | null;
  /** Null: no linked ticket, or a run recorded before snapshots existed. */
  snapshot: RunTaskSnapshot | null;
  /** The ticket now, for the link; null when it no longer exists. */
  current: { id: string; projectId: string; title: string } | null;
  /** The ticket's content differs from the snapshot (or it is gone). */
  changed: boolean;
  /** What the run was given; null when it predates capture. */
  context: RunContextSnapshot | null;
  /** `captured`, `pending` (not leased yet), `missing` (predates capture) or `none`. */
  contextState: RunContextState;
  /**
   * Why the run was stopped before it started: the ticket is design-gated and
   * its design is missing, unpinned or unreadable (`design_missing`). Null otherwise.
   */
  designMissing: string | null;
}

/**
 * What a board card renders.
 *
 * The objective and the pinned spec body are often kilobytes (imported tickets
 * carry whole descriptions), and a planner can hold thousands of tasks — so
 * they are fetched with the task itself, when one is opened, not with every
 * card.
 */
export type ProjectTaskSummary = Omit<ProjectTaskView, "objective" | "designSpec" | "originNote"> & {
  /** Pinned spec metadata, without the (potentially large) artifact body. */
  designSpecSummary: ProjectTaskDesignSpecSummary | null;
};

/**
 * Why a planning task's status is where it is.
 *
 * A tracker is authoritative only while its project-scoped connection is
 * enabled, configured and not reporting a failure. Otherwise the Autopilot
 * board is the source of truth; the read model says so explicitly instead of
 * pretending a broken integration is still driving the card.
 */
export type DeliverySource = "platform" | ProjectIntegrationProvider;

export interface ProjectTaskDelivery {
  /** Who currently owns delivery-state changes for this task. */
  source: DeliverySource;
  /** Short label for the active source: "Platform", "Linear", "GitHub Issues". */
  label: string;
  /** The tracker this task belongs to (or would be exported to), when known. */
  provider: ProjectIntegrationProvider | null;
  /** True only while a configured tracker is actually driving this task. */
  active: boolean;
  /** Why the platform is authoritative; null while a tracker is active. */
  reason: string | null;
  /**
   * True when the fallback exists specifically because a tracker credential
   * must be reauthorized. Surfaces use it to offer the in-place reconnect
   * action instead of only showing a disabled connection.
   */
  needsReauthorization: boolean;
}

/** The trackers in effect, by id, with the name each is shown under ("Linear", "GitHub Issues"). */
export type TrackerLabels = Readonly<Record<string, string>>;

function trackerUsable(integration: ProjectIntegrationView): boolean {
  const authState =
    integration.auth?.state ?? (integration.configured ? "connected" : "disconnected");
  return (
    integration.enabled &&
    integration.configured &&
    authState === "connected" &&
    integration.status.state !== "error"
  );
}

function unavailableReason(label: string, integration: ProjectIntegrationView | undefined): string {
  if (!integration) {
    return `No ${label} connection is configured for this project; the Autopilot board is the source of truth.`;
  }
  if (!integration.enabled) {
    return `The ${label} connection is disabled; the Autopilot board is the source of truth.`;
  }
  const authState =
    integration.auth?.state ?? (integration.configured ? "connected" : "disconnected");
  if (authState === "needs_reauth") {
    const detail = integration.auth?.message ? ` ${integration.auth.message}` : "";
    return `${label} needs reauthorization before it can sync tickets.${detail} The Autopilot board is the source of truth until then.`;
  }
  if (!integration.configured) {
    return `The ${label} connection is not configured; the Autopilot board is the source of truth.`;
  }
  const detail = integration.status.message ? `: ${integration.status.message}` : "";
  return `The ${label} connection is not usable${detail}; the Autopilot board is the source of truth.`;
}

/**
 * Which delivery state wins right now.
 *
 * The platform is deliberately the fallback, not an error: a project with no
 * tracker, a disabled connection or an unusable credential keeps a fully
 * editable local board. Only a task linked to a working tracker hands status
 * ownership to that provider.
 */
export function projectTaskDelivery(
  task: { externalSource: string | null },
  integrations: ProjectIntegrationView[],
  trackers: TrackerLabels,
): ProjectTaskDelivery {
  const label = (provider: string) => trackers[provider] ?? provider;
  const external = task.externalSource && task.externalSource in trackers ? task.externalSource : null;
  if (task.externalSource && !external) {
    return {
      source: "platform",
      label: "Platform",
      provider: null,
      active: false,
      reason: `"${task.externalSource}" is not a supported tracker; the Autopilot board is the source of truth.`,
      needsReauthorization: false,
    };
  }

  if (external) {
    const integration = integrations.find((candidate) => candidate.provider === external);
    if (integration && trackerUsable(integration)) {
      return {
        source: external,
        label: label(external),
        provider: external,
        active: true,
        reason: null,
        needsReauthorization: false,
      };
    }
    return {
      source: "platform",
      label: "Platform",
      provider: external,
      active: false,
      reason: unavailableReason(label(external), integration),
      needsReauthorization: integration?.auth?.state === "needs_reauth",
    };
  }

  const usable = integrations.filter(trackerUsable);
  if (usable.length === 1) {
    return {
      source: "platform",
      label: "Platform",
      provider: usable[0]!.provider,
      active: false,
      reason: `No ticket is linked yet; the Autopilot board is the source of truth until ${label(usable[0]!.provider)} adopts this card.`,
      needsReauthorization: false,
    };
  }
  if (usable.length > 1) {
    return {
      source: "platform",
      label: "Platform",
      provider: null,
      active: false,
      reason:
        "More than one tracker is configured and this card has no ticket; the Autopilot board is the source of truth.",
      needsReauthorization: false,
    };
  }
  const broken = integrations.find((candidate) => candidate.auth?.state === "needs_reauth");
  if (broken) {
    return {
      source: "platform",
      label: "Platform",
      provider: broken.provider,
      active: false,
      reason: unavailableReason(broken.provider, broken),
      needsReauthorization: true,
    };
  }
  return {
    source: "platform",
    label: "Platform",
    provider: null,
    active: false,
    reason:
      integrations.length > 0
        ? "The configured tracker connection is not usable; the Autopilot board is the source of truth."
        : "No issue tracker is configured; the Autopilot board is the source of truth.",
    needsReauthorization: false,
  };
}

/**
 * One repository inside a project.
 *
 * A project is no longer defined by a repository: it owns a collection of
 * them. The workstream still targets exactly one repository, which is why this
 * read model carries the counts per repository as well as provider metadata.
 */
export interface ProjectRepositoryView {
  id: string;
  name: string;
  remoteUrl: string | null;
  hasRemote: boolean;
  /** Provider that owns the remote: github, gitlab, or local. */
  provider: string;
  /** Owner/group parsed from the remote, when one exists. */
  organization: string | null;
  defaultBranch: string;
  sortOrder: number;
  /** Non-archived workstreams working in this repository. */
  workstreamCount: number;
  activeWorkstreams: number;
  /** The computers this repository is checked out on, as their apps reported. */
  localSources: RepositoryLocalSource[];
}

/**
 * Whether a stored credential can still be used.
 *
 * This is deliberately separate from `status` (the last sync outcome): a
 * connection can have a perfectly readable config and still be unable to
 * authenticate. Exactly one of these states is reported, so the UI never has
 * to guess "configured but broken" from a generic sync error.
 */
export type ProjectIntegrationAuthState = "connected" | "needs_reauth" | "disconnected";

export interface ProjectIntegrationAuth {
  state: ProjectIntegrationAuthState;
  /** Secret-free reason when the state is not `connected`; null when healthy. */
  message: string | null;
  /** True when an in-place OAuth reconnect can repair this connection. */
  reconnectable: boolean;
}

/**
 * One tracker connection attached to a project.
 *
 * `config` is the provider's own settings with secrets removed; the UI only
 * needs to know whether credentials exist, never the credential itself.
 */
export interface ProjectIntegrationView {
  id: string;
  projectId: string;
  provider: ProjectIntegrationProvider;
  name: string;
  enabled: boolean;
  config: Record<string, unknown>;
  /** Whether the provider has the credentials it needs. */
  configured: boolean;
  /** Durable authentication state, independent of the last sync result. */
  auth: ProjectIntegrationAuth;
  /** Last sync outcome, kept readable even when it failed. */
  status: {
    state: "idle" | "ok" | "error" | "syncing";
    message: string | null;
    /** Counts from the most recent successful pass. */
    stats?: Record<string, number>;
  };
  lastSyncedAt: string | null;
  createdAt: string;
  updatedAt: string;
}

/**
 * What the tracker in effect computes for one connection, from its config,
 * credentials and last status. The plugin runtime stores it on the row
 * (`project_integrations.published`) whenever one of those changes, so the
 * Rust server can serve the view without running the plugin. Never a secret.
 */
export interface PublishedIntegration {
  config: Record<string, unknown>;
  configured: boolean;
  auth: ProjectIntegrationAuth;
  /** What `auth` becomes at `at` without any write (an OAuth token expiring). */
  authFrom: { at: string; auth: ProjectIntegrationAuth } | null;
}

/**
 * What the plugins in effect provide, written to `plugin_runtime` after
 * every reload for the Rust server, which runs no plugins.
 */
export interface PluginsInEffect {
  /** The keys of the plugin tools in effect. */
  tools: string[];
  /** The trackers in effect, in registry order. */
  trackers: { provider: string; label: string }[];
  /** The forges in effect, in registration order; the local fallback is implied. */
  forges: { id: string; label: string; remoteHostsContaining: string[] }[];
  /** Each installed plugin's server status after the last reload and what it registered, by plugin id. */
  plugins: Record<string, { server?: PluginServerStatus; provides?: PluginProvides }>;
}

/**
 * A project's harness assignment, stored in `project.configuration`.
 *
 * `allowedHarnesses` is nullable on purpose: absent means the project has not
 * narrowed the fleet yet, so it keeps using every harness a runtime reports.
 * An explicit array — including an empty one — is the project's policy and is
 * enforced when a task is created.
 *
 * `harnessAccounts` pins an imported account (a harness profile) per adapter,
 * so two projects can route the same harness through different signed-in
 * identities. The map is keyed by the adapter — matching `allowedHarnesses` —
 * because a project assigns one account per harness.
 *
 * `harnessModels` is the parallel model choice. Its values are harness-native
 * model ids, or `HARNESS_DEFAULT_MODEL` for the explicit "harness default"
 * option. An absent entry means no model has been chosen yet; it is not a
 * silent default.
 */
export interface ProjectHarnessPolicy {
  allowedHarnesses: string[] | null;
  defaultHarness: string | null;
  harnessAccounts: Record<string, string>;
  harnessModels: Record<string, string>;
  /**
   * Ask Jev to choose the model when the task has no explicit or saved model.
   *
   * Routing is the default for unset models. A project can opt out with
   * `autoRouteModels: false`; its saved `harnessModels` choices are kept.
   */
  autoRouteModels: boolean;
  /**
   * When the chosen harness (a ticket's, the worker default, the PM's pin or
   * one named on an action) is not assigned or not online, run on another
   * allowed harness and record why. On unless `harnessFallback: false`.
   */
  harnessFallback: boolean;
}

/** Where a Jev key comes from: the project's own, the one saved for the whole install, or `JEV_API_KEY`. */
export type JevKeySource = "project" | "install" | "environment";

/**
 * How this project's model routing is configured, for the UI and the routing
 * record. The Jev API key itself is never part of this view.
 */
export interface ProjectRoutingView {
  autoRouteModels: boolean;
  jev: {
    configured: boolean;
    source: JevKeySource | null;
    /** The decision model requested from Jev. */
    model: string;
    /** Documented production endpoint, possibly overridden by JEV_API_URL. */
    endpoint: string;
    /** The router's hard budget; a slower Jev call falls back. */
    timeoutMs: number;
  };
}

function projectConfiguration(configuration: unknown): Record<string, unknown> {
  if (!configuration || typeof configuration !== "object" || Array.isArray(configuration)) return {};
  return configuration as Record<string, unknown>;
}

function stringList(value: unknown): string[] | null {
  const raw =
    typeof value === "string"
      ? value.split(",")
      : Array.isArray(value)
        ? value
        : null;
  if (raw === null) return null;
  return Array.from(
    new Set(
      raw
        .filter((entry): entry is string => typeof entry === "string")
        .map((entry) => entry.trim())
        .filter(Boolean),
    ),
  );
}

/**
 * Read a per-harness account assignment map.
 *
 * Only string values survive: a malformed entry is ignored rather than
 * disabling the project's whole harness policy. The `accounts` alias keeps a
 * hand-edited config readable; saves write `harnessAccounts`.
 */
function stringMap(value: unknown): Record<string, string> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  const result: Record<string, string> = {};
  for (const [rawKey, rawValue] of Object.entries(value)) {
    const adapter = rawKey.trim();
    if (!adapter || typeof rawValue !== "string") continue;
    const profileId = rawValue.trim();
    if (profileId) result[adapter] = profileId;
  }
  return result;
}

/**
 * Read the harness policy out of a project's free-form configuration.
 *
 * The old and alternate keys are accepted on read so a project created by an
 * earlier client (or a hand-edited config) still gets the expected assignment;
 * saves always write the canonical `allowedHarnesses`/`defaultHarness` pair and
 * the `harnessAccounts` map.
 */
export function projectHarnessPolicy(configuration: unknown): ProjectHarnessPolicy {
  const config = projectConfiguration(configuration);
  const rawAllowed = config.allowedHarnesses ?? config.harnesses ?? config.allowedAdapters;
  const rawDefault = config.defaultHarness ?? config.defaultAdapter;
  const rawAccounts = config.harnessAccounts ?? config.accounts;
  const rawModels = config.harnessModels ?? config.models;
  return {
    allowedHarnesses: stringList(rawAllowed),
    defaultHarness: typeof rawDefault === "string" && rawDefault.trim() ? rawDefault.trim() : null,
    harnessAccounts: stringMap(rawAccounts),
    harnessModels: stringMap(rawModels),
    // Routing is on unless the project explicitly turned it off. An absent
    // key is not the same as "use the harness default", so the default is true.
    autoRouteModels: config.autoRouteModels !== false && config.autoRoute !== false,
    harnessFallback: config.harnessFallback !== false,
  };
}

/**
 * Whether a project may run a given adapter.
 *
 * The scripted adapter is the platform's deterministic test double, not an
 * external harness, so it stays available even under an explicit policy. That
 * keeps diagnostics and the repository's own tests usable.
 */
export function projectAllowsHarness(policy: ProjectHarnessPolicy, adapter: string): boolean {
  if (adapter === "scripted") return true;
  return policy.allowedHarnesses === null || policy.allowedHarnesses.includes(adapter);
}

/**
 * The imported account (profile id) this project pins for an adapter.
 *
 * Null means the project has no per-account assignment and the runner keeps its
 * existing behaviour: the task's own profile when one was chosen, otherwise the
 * ambient config on the machine.
 */
export function projectHarnessAccount(policy: ProjectHarnessPolicy, adapter: string): string | null {
  return policy.harnessAccounts?.[adapter] ?? null;
}

/**
 * The model this project pins for an adapter.
 *
 * `null` means no choice has been saved. The explicit harness-default option is
 * returned as `HARNESS_DEFAULT_MODEL`, so callers can tell the two apart.
 */
export function projectHarnessModel(policy: ProjectHarnessPolicy, adapter: string): string | null {
  return normalizeHarnessModel(policy.harnessModels?.[adapter], adapter);
}

export interface ProjectView {
  id: string;
  name: string;
  slug: string;
  /** Lifecycle stage in the portfolio. */
  stage: ProjectStage;
  /** Optional project-level description, independent of any repository. */
  description?: string;
  /**
   * Every repository that belongs to this project, in display order.
   *
   * Optional in the type so older cached/serialized snapshots (and tests) that
   * predate the multi-repository model still parse; the API always returns it.
   */
  repositories?: ProjectRepositoryView[];
  repositoryCount?: number;
  /** Primary repository name, kept for the one-repository call sites. */
  repoName: string | null;
  /** Whether any repository has a remote a provider could push to. */
  hasRemote: boolean;
  /** Provider of the primary repository: github, gitlab, or local. */
  provider: string | null;
  /**
   * Owner/group the primary repository belongs to (github.com/kadima-tech/… →
   * "kadima-tech"). Null is the local-only bucket, not "no organisation yet".
   */
  organization: string | null;
  /** Explicit tab order. Lower first; ties fall back to creation time. */
  sortOrder: number;
  /** Where this project came from, when it was imported. */
  source: "conductor" | null;
  /** Projects with in-flight work or open Conductor workspaces. */
  active: boolean;
  activeWorkstreams: number;
  /** Planning tasks attached to this project. */
  taskCount?: number;
  /**
   * Project-level configuration, currently free-form.
   *
   * It lives on the project rather than on a repository so settings that apply
   * to the whole combination (conventions, harness defaults, future metadata)
   * have a home that is not an arbitrary repository row.
   */
  configuration?: Record<string, unknown>;
  /** The applications the project contains; empty means one implicit application. */
  applications?: ProjectApplication[];
  /** `configuration` with harness settings resolved against the global defaults. */
  effectiveConfiguration?: Record<string, unknown>;
  /** Where each harness setting in `effectiveConfiguration` came from. */
  configurationSources?: Partial<Record<HarnessSettingKey, HarnessSettingSource>>;
  /**
   * Automatic model routing for this project: the switch and whether a Jev
   * credential is available. The key itself never appears here.
   */
  routing?: ProjectRoutingView;
  /**
   * Tracker connections that belong to this project. They are project-scoped
   * because two projects commonly point at different Linear teams.
   */
  integrations?: ProjectIntegrationView[];
  /** Open/total Conductor workspaces, refreshed on import and boot sync. */
  openWorkspaces: number;
  totalWorkspaces: number;
  /** Most recent activity seen in the source workspace catalog. */
  lastActiveAt: string | null;
  createdAt?: string;
  updatedAt?: string;
}

/**
 * Harness-native session metadata captured from the source tool.
 *
 * `adapter` is the Autopilot adapter that drives the same harness. It is null
 * when the source used a harness Autopilot cannot run, in which case `harness`
 * still preserves what the user saw there.
 */
export interface ConductorSessionSummary {
  /** Conductor's session row id. */
  id: string;
  /** The harness as Conductor names it (`claude`, `codex`, `acp`, `cursor`, …). */
  harness: string;
  /** Autopilot adapter for that harness, when one exists. */
  adapter: string | null;
  model: string | null;
  /** Harness-native conversation id, when Conductor recorded one. */
  sessionId: string | null;
}

/** Working-tree change summary read from the imported checkout. */
export interface ConductorChangeSummary {
  filesChanged: number;
  additions: number;
  deletions: number;
}

/**
 * One Conductor workspace (a git worktree on its own branch) captured while
 * reading the catalog. Only the open/unarchived rows become Autopilot
 * workstreams at import time.
 */
export interface ConductorWorkspaceSummary {
  id: string;
  name: string;
  branch: string;
  baseBranch: string | null;
  path: string | null;
  state: string;
  archived: boolean;
  updatedAt: string | null;
  /** Conductor's own derived or manual status (`backlog`, `in-progress`, …). */
  status?: string;
  /** Active/latest harness session for this workspace. */
  session?: ConductorSessionSummary | null;
  /** Repository remote, carried on the workspace so the importer can link changes. */
  remoteUrl?: string | null;
  /** Change summary when the workspace checkout could be read. */
  changes?: ConductorChangeSummary | null;
}

/**
 * A repository discovered in a Conductor installation.
 *
 * Conductor calls its worktrees "workspaces"; for now Autopilot treats one
 * repository as one project, so several Conductor workspaces map to one
 * candidate. The open count is what makes "actively working on" meaningful
 * before the user has created any Autopilot workstreams.
 */
export interface ConductorProjectCandidate {
  externalId: string;
  name: string;
  slug: string;
  organization: string | null;
  remoteUrl: string | null;
  /** Conductor's main checkout, used to seed the mirror without a network clone. */
  rootPath: string | null;
  rootPathExists: boolean;
  defaultBranch: string;
  workspaceCount: number;
  openWorkspaceCount: number;
  /** Individual workspaces, so import can create a workstream per open one. */
  workspaces: ConductorWorkspaceSummary[];
  lastActiveAt: string | null;
  hidden: boolean;
  available: boolean;
  alreadyImported: boolean;
  existingProjectId: string | null;
  reason: string | null;
}

export interface ConductorImportStatus {
  available: boolean;
  dbPath: string | null;
  detail: string;
  candidates: ConductorProjectCandidate[];
  organizations: string[];
  counts: {
    projects: number;
    openProjects: number;
    alreadyImported: number;
  };
  checkedAt: string;
}

/** Install-wide preferences, stored in the database so they survive restarts. */
export interface AppSettings {
  /** Apply available updates automatically while no run is active. */
  autoUpdate: boolean;
  /** Harness adapters every chat surface tries, in order, when nothing else picks one. */
  harnessFallbackOrder?: string[];
  /** Harness setup every project inherits unless it overrides a value. */
  harnessDefaults?: HarnessSettings;
  /** Whether a Jev key is available to everything that spans projects (voice); never the key. */
  jev?: { configured: boolean; source: Exclude<JevKeySource, "project"> | null };
}

/* ------------------------------------------------------------------ */
/* Harnesses                                                           */
/* ------------------------------------------------------------------ */

/**
 * Harnesses are external agent CLIs the platform can drive. Detection is a
 * property of the *machine*, not of the platform: a runtime probes what is
 * actually installed and reports it, so routing is chosen from reality rather
 * than from a hard-coded list compiled into the server.
 */
/**
 * A configuration field a harness understands.
 *
 * Rendered generically by the UI, typed here so both the control plane and the
 * adapter agree on the value without either hard-coding a form.
 */
export interface HarnessSettingField {
  key: string;
  label: string;
  type: "text" | "select" | "boolean" | "number";
  options?: string[];
  default?: string | number | boolean;
  help?: string;
  placeholder?: string;
}

/** Settings every harness accepts, because Autopilot maps them itself. */
export const COMMON_HARNESS_SETTINGS: HarnessSettingField[] = [
  {
    key: "model",
    label: "Model",
    type: "text",
    placeholder: "harness default",
    help: "Passed as the harness's model flag; empty uses whatever it is configured with.",
  },
  {
    key: "extraArgs",
    label: "Extra arguments",
    type: "text",
    placeholder: "--verbose",
    help: "Appended verbatim to the harness command. Escape hatch for anything not modelled here.",
  },
  {
    key: "openshell",
    label: "Run inside OpenShell",
    type: "boolean",
    default: false,
    help: "Run the harness in an NVIDIA OpenShell sandbox. The harness's own sandbox can then be disabled (danger-full-access / bypass) because OpenShell enforces the boundary outside the agent.",
  },
  {
    key: "openshellImage",
    label: "OpenShell image",
    type: "text",
    placeholder: "ghcr.io/you/autopilot-agent:latest",
    help: "OCI image containing this harness and its tools. OpenShell sandboxes start from an image, so the host's CLI is not available inside.",
  },
  {
    key: "openshellPolicy",
    label: "OpenShell policy file",
    type: "text",
    placeholder: "/path/to/policy.yaml",
    help: "Use an explicit policy instead of the generated default. The policy controls filesystem and egress access.",
  },
  {
    key: "openshellAllowHosts",
    label: "Extra allowed hosts",
    type: "text",
    placeholder: "api.example.com,registry.example.com",
    help: "Comma-separated hosts added to the generated policy's network allowlist. Ignored when a policy file is supplied.",
  },
];

export interface HarnessSpec {
  id: string;
  name: string;
  /** Executable names to look for on PATH, in order of preference. */
  binaries: string[];
  /** Adapter that drives it; null when one is not implemented yet. */
  adapter: string | null;
  homepage: string;
  /** Arguments that print a version, and return non-zero when unusable. */
  versionArgs: string[];
  /**
   * Absolute locations to probe in addition to PATH.
   *
   * GUI apps ship their CLI inside the bundle and only link it onto PATH when
   * the user runs an "install command line tool" step — so a harness can be
   * genuinely installed and still be invisible to a PATH scan.
   */
  extraPaths?: string[];
  /**
   * npm package that installs the CLI (`npm install -g <package>`), when the
   * vendor publishes one. Settings offers "Install" on a computer for these
   * and for an `installScript`; the others link to `homepage`. The worker
   * image installs the same packages (deploy/docker/Dockerfile).
   */
  npmPackage?: string;
  /**
   * The vendor's own installer script (an https URL), for a CLI that is not
   * on npm. The worker downloads it, checks it is a shell script and runs it
   * with only the user's environment and toolchain, never the runtime's
   * credentials. `npmPackage` wins when a harness declares both.
   */
  installScript?: string;
  /**
   * Harness-specific settings, on top of COMMON_HARNESS_SETTINGS.
   *
   * These exist because the CLIs genuinely differ: Codex has sandbox modes,
   * Claude has permission modes, Antigravity has reasoning effort. Pretending a
   * single form covers them would either hide real controls or expose invented
   * ones.
   */
  settings?: HarnessSettingField[];
}

/**
 * Every harness, in catalog order. Each one is declared in its own module
 * under `harnesses/`; this is the same list typed as the install/settings part.
 */
/** The harness catalog: the registry itself, as the specs every surface lists. */
export const HARNESS_CATALOG: HarnessSpec[] = HARNESS_DEFINITIONS;

/**
 * A harness as observed on one machine. `broken` is a real outcome: a binary
 * can be on PATH and still fail to start (half-installed, missing platform
 * payload), and that must be visible rather than silently routed around.
 */
export type HarnessStatus = "ready" | "missing" | "broken";

/**
 * One model a harness currently reports as usable.
 *
 * `id` is the harness-native string the run must pass back (for example
 * `sonnet` or `opencode/big-pickle`); `label` is presentation only. Discovery
 * is live, so this list is never assembled from a compiled catalogue.
 */
export interface HarnessModel {
  id: string;
  label: string;
  description?: string | null;
  /** The harness itself reports this as its default. */
  default?: boolean;
}

export type HarnessModelStatus = "ok" | "unavailable" | "error";

/**
 * A harness's live model catalog.
 *
 * `stale` is deliberately separate from `status`: a failed refresh keeps the
 * last known good list so a provider hiccup does not erase a user's choices,
 * but the UI must say the list may be stale. `checkedAt` is when the list was
 * actually read, not when this record was last copied.
 */
export interface HarnessModelCatalog {
  status: HarnessModelStatus;
  models: HarnessModel[];
  stale: boolean;
  checkedAt: string | null;
  detail: string | null;
}

/** The explicit "use whatever this harness is configured with" choice. */
export const HARNESS_DEFAULT_MODEL = "default";

/** True for an explicit harness-default choice, as opposed to no choice at all. */
export function isHarnessDefaultModel(value: string | null | undefined): boolean {
  const raw = (value ?? "").trim();
  if (!raw) return false;
  const tail = raw.includes("/") ? raw.slice(raw.lastIndexOf("/") + 1) : raw;
  return tail === HARNESS_DEFAULT_MODEL || tail === "harness-default";
}

/**
 * Normalise a stored model for one adapter.
 *
 * Older records use `<adapter>/<model>`; newer ones store the native id. Both
 * resolve to the same thing here, and explicit defaults collapse to the single
 * `HARNESS_DEFAULT_MODEL` sentinel. An empty string means "not chosen", which
 * is not the same as choosing the harness default.
 */
export function normalizeHarnessModel(
  value: string | null | undefined,
  adapter?: string | null,
): string | null {
  const raw = (value ?? "").trim();
  if (!raw) return null;
  if (isHarnessDefaultModel(raw)) return HARNESS_DEFAULT_MODEL;
  if (adapter && raw.startsWith(`${adapter}/`)) return raw.slice(adapter.length + 1) || null;
  return raw;
}

/** The value stored on a run/lease for a choice made for `adapter`. */
export function qualifiedHarnessModel(adapter: string, value: string | null | undefined): string {
  const normalized = normalizeHarnessModel(value, adapter);
  if (!normalized) return "";
  return normalized === HARNESS_DEFAULT_MODEL ? `${adapter}/${HARNESS_DEFAULT_MODEL}` : normalized;
}

/** An empty catalog, used when a runtime old enough to predate discovery reports. */
export function emptyHarnessModelCatalog(
  detail = "No model list has been reported for this harness.",
  status: HarnessModelStatus = "unavailable",
): HarnessModelCatalog {
  return { status, models: [], stale: false, checkedAt: null, detail };
}

export interface DetectedHarness {
  id: string;
  name: string;
  installed: boolean;
  status: HarnessStatus;
  path: string | null;
  /** Other installations found on PATH, in precedence order. */
  others: string[];
  version: string | null;
  adapter: string | null;
  detail: string;
  homepage: string;
  checkedAt: string;
  /**
   * Live models this installation currently supports.
   *
   * Optional so a runtime running an older build still parses. The control
   * plane treats a missing catalog as `unavailable`, never as an empty success.
   */
  models?: HarnessModelCatalog;
  /**
   * Whether the CLI has its own sign-in on this machine (a login file or an
   * API key in the worker's environment). Absent when the harness cannot tell,
   * which reads as signed in. A harness that is installed but not signed in
   * still runs with an account from Settings → Accounts, since its credential
   * travels with each run.
   */
  signedIn?: boolean;
}

/**
 * A sandbox runtime the worker can put a harness inside.
 *
 * This is separate from harness detection: OpenShell is not an agent CLI, it is
 * the boundary the agent runs inside. A machine can have every harness ready
 * and still have no usable sandbox (no gateway, no container runtime), so the
 * two capabilities are reported independently.
 */
export interface DetectedSandbox {
  id: "openshell";
  name: string;
  installed: boolean;
  status: HarnessStatus;
  path: string | null;
  version: string | null;
  /** Human-readable gateway state, as `openshell status` reports it. */
  gateway: string | null;
  detail: string;
  homepage: string;
  checkedAt: string;
}

/**
 * How a harness meters a subscription.
 *
 * These are the shapes actually offered by the CLIs today: Claude and Codex use
 * a short rolling window plus a weekly cap, some plans are weekly-only, and
 * credit/API plans have a single balance that does not reset on a schedule.
 */
export type HarnessAllowanceKind = "windowed" | "weekly" | "total" | "unknown";

/**
 * One meter in a harness's allowance.
 *
 * Percentage windows and absolute balances are the same record because the UI
 * renders them the same way; only one of `usedPercent` and `remaining` is set.
 */
export interface HarnessUsageWindow {
  key: string;
  label: string;
  /** Percentage of the window consumed, 0–100. */
  usedPercent: number | null;
  /** When this window resets, RFC3339. Null for balances that do not reset. */
  resetsAt: string | null;
  /** Length of the rolling window, when the provider reports it. */
  windowSeconds: number | null;
  /** Remaining credits/balance for total allowances. */
  remaining: number | null;
  limit: number | null;
  /** Currency, credits, tokens, requests… */
  unit: string | null;
  /** A plan with no capped balance (e.g. Codex unlimited credits). */
  unlimited?: boolean;
}

/**
 * What a harness reports about its own subscription and remaining allowance.
 *
 * Read from the harness's local sign-in, the same way the harness itself knows.
 * It is deliberately a snapshot: a failed refresh keeps the last values and
 * marks them stale rather than blanking the display.
 */
export interface HarnessUsage {
  status: "ok" | "unavailable" | "error";
  allowance: HarnessAllowanceKind;
  /** Raw plan id from the provider, e.g. "max", "pro", "plus". */
  subscription: string | null;
  /** Display label for the plan, e.g. "Claude Max". */
  plan: string | null;
  windows: HarnessUsageWindow[];
  stale: boolean;
  detail: string | null;
  fetchedAt: string | null;
}

/**
 * One runnable account/config for a harness on one machine.
 *
 * A CLI can have several identities as separate config directories (Claude Code
 * is the canonical example). Before this type the sidebar collapsed them into a
 * single harness row, which hid both the account and its allowance.
 */
export interface HarnessInstance {
  id: string;
  harnessId: string;
  runtimeId: string | null;
  name: string;
  /** Signed-in account, when the harness exposes one (email, organization…). */
  account: string | null;
  /** Config directory this instance reads, or null for the ambient config. */
  configPath: string | null;
  /** Imported profile pointed at this config, filled by the control plane. */
  profileId: string | null;
  /**
   * How this instance's profile credential stands on this runtime.
   *
   * `none` when the profile carries no vault credential; `ready` when the
   * runtime decrypted it; `unreadable` when it could not; `unavailable` while
   * no approved runtime has reported yet. Older control planes omit it.
   */
  credentialStatus?: HarnessCredentialStatus;
  credentialDetail?: string | null;
  /**
   * The account/credential this instance's allowance belongs to.
   *
   * Several runtimes using one credential share this key, so the UI shows one
   * window instead of one per machine. Older control planes omit it.
   */
  usageKey?: string | null;
  usage: HarnessUsage;
}

/* ------------------------------------------------------------------ */
/* Repository providers                                                 */
/* ------------------------------------------------------------------ */

export interface ProviderCapabilities {
  /** Can push branches to a remote. */
  push: boolean;
  /** Can open reviewable change requests (PR / MR). */
  changeRequests: boolean;
}

export interface ProviderStatus {
  id: string;
  label: string;
  available: boolean;
  /** Who is authenticated, or what is missing. */
  detail: string;
  account: string | null;
  host: string | null;
  capabilities: ProviderCapabilities;
}

/**
 * The provider's view of a change request.
 *
 * `mergeableState` is normalized by the provider rather than exposed raw: the
 * UI and the integration decision must agree on what "conflicting" means even
 * though GitHub calls it `dirty` and GitLab calls it `cannot_be_merged`.
 */
export interface ChangeRequestStatus {
  provider: string;
  number: number;
  url: string;
  /** Provider lifecycle state: open/opened/closed/merged, verbatim. */
  state: string;
  merged: boolean;
  /**
   * A draft cannot merge even when the provider reports the branch itself as
   * mergeable. Optional so cached readings from before draft tracking still
   * parse; a missing value means "not a draft".
   */
  draft?: boolean;
  mergeable: boolean | null;
  /** mergeable | conflicting | blocked | behind | unstable | draft | unknown | merged */
  mergeableState: string;
  headBranch: string | null;
  headSha: string | null;
  baseSha: string | null;
  mergeCommitSha: string | null;
}

/**
 * The one reading of a provider's mergeability that the UI and the merge
 * command both use. Forges disagree on vocabulary (GitHub says `dirty`,
 * GitLab says `cannot_be_merged`); normalising it here keeps them aligned.
 */
const CONFLICT_MERGE_STATES = new Set(["conflicting", "dirty", "cannot_be_merged", "conflict"]);
const MERGEABLE_MERGE_STATES = new Set(["mergeable", "clean", "can_be_merged", "unstable", "behind", "has_hooks"]);

export function isConflictingMergeState(state: string | null | undefined): boolean {
  return CONFLICT_MERGE_STATES.has((state ?? "").toLowerCase());
}

export function isMergeableMergeState(state: string | null | undefined): boolean {
  return MERGEABLE_MERGE_STATES.has((state ?? "").toLowerCase());
}

export type ChangeRequestReadiness = "merged" | "draft" | "conflict" | "blocked" | "ready" | "unknown";

/** A draft is not a reviewable change yet, regardless of mergeability. */
export function isChangeRequestDraft(change: ChangeRequestStatus | null | undefined): boolean {
  if (!change) return false;
  return change.draft === true || (change.mergeableState || "").toLowerCase() === "draft";
}

/**
 * Readiness is deliberately conservative: only a state the provider explicitly
 * calls mergeable is `ready`. A missing/`unknown` answer is never treated as a
 * green light while the forge recomputes the merge, and a draft is never
 * treated as ready even if the provider says the branch could merge.
 */
export function changeRequestReadiness(change: ChangeRequestStatus | null | undefined): ChangeRequestReadiness {
  if (!change) return "unknown";
  if (change.merged) return "merged";
  if (isChangeRequestDraft(change)) return "draft";
  const state = (change.mergeableState || "unknown").toLowerCase();
  if (isConflictingMergeState(state)) return "conflict";
  if (change.mergeable === false) return state === "unknown" ? "unknown" : "blocked";
  if (isMergeableMergeState(state)) return "ready";
  if (state === "unknown" || state === "") return "unknown";
  return "blocked";
}

export function isChangeRequestMergeable(change: ChangeRequestStatus | null | undefined): boolean {
  return changeRequestReadiness(change) === "ready";
}

/** Why the merge action is unavailable, or null when it may proceed. */
export function changeRequestBlocker(
  change: ChangeRequestStatus | null | undefined,
  noun = "change request",
): string | null {
  if (!change) return null;
  const readiness = changeRequestReadiness(change);
  if (readiness === "merged" || readiness === "ready" || readiness === "unknown") return null;
  if (readiness === "draft") {
    return `This ${noun} is still a draft on ${change.provider}; mark it ready for review before merging.`;
  }
  if (readiness === "conflict") {
    return `This ${noun} is conflicting on ${change.provider}; resolve the conflict before merging.`;
  }
  return `This ${noun} is not mergeable on ${change.provider} (state: ${(change.mergeableState || "blocked").toLowerCase()}).`;
}

/**
 * The number of a linked PR/MR, preferring the stored number over the URL so a
 * provider link with a locale prefix still resolves.
 */
export function changeRequestNumber(prNumber: number | null | undefined, prUrl: string | null | undefined): number | null {
  if (prNumber != null) {
    const number = Number(prNumber);
    if (Number.isFinite(number) && number > 0) return number;
  }
  const match = /(?:pulls?|merge_requests)\/(\d+)/.exec(String(prUrl ?? ""));
  return match?.[1] ? Number(match[1]) : null;
}


/**
 * A config location found on a machine: an existing harness profile the user
 * could import. `CLAUDE_CONFIG_DIR`-style directories are how these CLIs
 * already support multiple identities, so importing one is a first-class action
 * rather than a settings file edit.
 */
export interface HarnessConfigCandidate {
  harnessId: string;
  path: string;
  label: string;
  kind: "dir" | "file";
  files: number;
  alreadyImported: boolean;
}

/**
 * An imported harness configuration.
 *
 * Contents are snapshotted at import time so a run is reproducible even if the
 * source directory changes, and `configDirEnv` records how the harness is told
 * to use it (CLAUDE_CONFIG_DIR, XDG_CONFIG_HOME, CODEX_HOME, …).
 */
export interface HarnessProfile {
  id: string;
  harnessId: string;
  name: string;
  sourcePath: string | null;
  configDirEnv: string | null;
  fileCount: number;
  /** Values for this harness's settings fields. */
  settings: Record<string, unknown>;
  /** Attached headless credentials; metadata only, never ciphertext or a value. */
  credentials: HarnessCredentialSummary[];
  /**
   * Where this profile's credential stands across the fleet. `none` when no
   * credential is attached; `ready` when at least one runtime decrypted it;
   * `unreadable` when a runtime reported a failure; `unavailable` until an
   * approved runtime has checked.
   */
  credentialStatus?: HarnessCredentialStatus;
  credentialDetail?: string | null;
  /** What kind of account this is and whether it is usable; see `isConfiguredAccount`. Filled where harnesses are listed. */
  account?: AccountState;
  createdAt: string;
}

/** One credential attached to a profile. The value lives only as ciphertext. */
export interface HarnessCredentialSummary {
  kind: HarnessCredentialKind;
  envVar: string;
  createdAt: string;
}

/** A detected harness as the control plane presents it, with provenance. */
export interface HarnessView extends DetectedHarness {
  /** Runtime that reported it; null when it is catalogue-only (never seen). */
  runtimeId: string | null;
  /** Existing config locations on the reporting machines. */
  configCandidates: HarnessConfigCandidate[];
  /** Configurations already imported for this harness. */
  profiles: HarnessProfile[];
  /** The configured accounts a run can use, one row each, with usage where a machine reported it. */
  instances: HarnessInstance[];
  /**
   * Sign-ins and config folders found on the reporting machines that are not
   * configured accounts. They are candidates to set up, never offered for a run.
   */
  found?: HarnessInstance[];
  /** Fields this harness accepts, common + specific. Drives the settings form. */
  settingsFields: HarnessSettingField[];
  /** Sandbox runtime available on the machine that reported this harness. */
  sandbox?: DetectedSandbox | null;
  /**
   * The harness's declaration (its module in `harnesses/`), so clients read
   * sign-in methods, login commands and names from one place instead of
   * keeping their own copies. Null for a harness no module declares.
   */
  definition?: HarnessDefinition | null;
}

export interface RuntimeView {
  id: string;
  name: string;
  host: string | null;
  /** `machineIdFromRaw` reported by the worker; null for workers older than computers. */
  machineId: string | null;
  os: string | null;
  arch: string | null;
  status: "online" | "offline";
  lastSeen: string | null;
  createdAt: string;
  capabilities: Record<string, unknown>;
  activeRuns: number;
  /** How many agents this computer runs at once: runs, PM turns and design stages together. */
  maxConcurrent: number;
  /** The limit set for it in the app; null when it follows the worker's own setting or the default. */
  maxConcurrentSetting: number | null;
  /** Canonical X25519 public key; null until the runtime presents one. */
  publicKey: string | null;
  /** Derived from the presented public key; null until the runtime presents one. */
  fingerprint: string | null;
  approvalState: RuntimeApprovalState;
  approvedBy: string | null;
  approvedAt: string | null;
  /** Set when a known id returned with a different key; the approval does not carry over. */
  keyChangedAt: string | null;
  rejectedAt: string | null;
  removedAt: string | null;
}

export interface Snapshot {
  cursor: number;
  projects: ProjectView[];
  workstreams: WorkstreamView[];
  runtimes: RuntimeView[];
  now: string;
}

/* ------------------------------------------------------------------ */
/* Worker wire protocol                                                */
/* ------------------------------------------------------------------ */

/**
 * A run-scoped capability the worker can hand to the harness.
 *
 * The token authorises exactly one lease: it is not a user session, and it
 * expires with the lease. Tools are advertised as plain HTTP + environment so
 * any harness with a shell can use them, regardless of whether it supports MCP.
 */
export interface AgentToolAccess {
  /** Project-scoped PM tools; never available to code runs. */
  planningUrl?: string;
  /**
   * Endpoint that accepts a pull-request title and description. Null when the
   * repository has no review remote; the prompt then never advertises a PR.
   */
  openChangeUrl: string | null;
  /** Endpoint that stores a screenshot/image produced by the run. */
  imageUrl: string;
  /** Candidate-learning endpoint; a proposal only, never a durable memory write. */
  memoryUrl?: string;
  /** Where the harness asks before a tool call (`requestToolApproval`); absent on older control planes. */
  approvalUrl?: string;
  /** Bearer token scoped to the current run. */
  token: string;
}

export type WorkerHello = {
  type: "hello";
  runtimeId: string;
  token: string;
  name: string;
  host: string;
  os: string;
  arch: string;
  /** `machineIdFromRaw` of this machine; absent from workers older than computers. */
  machineId?: string;
  /**
   * Canonical `x25519:` public key. Required by a control plane that speaks
   * per-device approval; a worker older than this field is refused like any
   * other machine that cannot prove its own identity.
   */
  publicKey?: string;
  /** Fingerprint derived by `runtimeFingerprint`; the control plane re-derives it. */
  fingerprint?: string;
  /**
   * A new id for every worker process. It lets the control plane tell a
   * reconnecting process that still owns its runs from a restarted one that
   * cannot have them.
   */
  incarnation?: string;
  /**
   * Run ids this process is actually executing. A worker that finished a run
   * while the control plane was down reports none, so its stale lease is
   * resumed at once instead of waiting for the TTL.
   * Kept for a control plane that does not read `activeLeases`.
   */
  activeRuns?: string[];
  /**
   * Lease ids this process is actually executing. Exact where `activeRuns` is
   * not: an old turn of a run can run beside a newer lease of the same run.
   */
  activeLeases?: string[];
  capabilities: {
    adapters: string[];
    models: string[];
    cwdWorktrees: boolean;
    /** Runs this runtime is willing to execute concurrently. */
    maxConcurrent?: number;
    /** Harnesses detected on this machine at registration time. */
    harnesses?: DetectedHarness[];
    /** Existing harness config locations found on this machine. */
    configCandidates?: HarnessConfigCandidate[];
    /** Sandbox runtime available for harnesses that opt into it. */
    sandbox?: DetectedSandbox | null;
    /** Detected accounts/configs, including their subscription and usage. */
    instances?: HarnessInstance[];
    /** Worker protocol version (`WORKER_PROTOCOL_VERSION`); absent means 1. */
    protocol?: number;
    /** Supports the read-only portfolio role; older workers must not receive it. */
    supervisorChat?: boolean;
    /** Runs the voice role with tool grants on the supervisor surface; older workers must not receive it. */
    voiceChat?: boolean;
    /** Workspace transports this runtime can run leases with; absent means `["shared"]`. */
    workspaces?: WorkspaceTransport[];
    /** Runs `LeaseGit.mode: "forge"` leases; older workers must not receive one. */
    forgeWorkspace?: boolean;
    /** Prepares a checkout on demand for `workspace.exec` (`checkout`); older workers must not receive one. */
    checkoutOnDemand?: boolean;
    /** Runs `investigate.exec` and `investigate.stop`; older workers must not receive one. */
    investigate?: boolean;
    /** Opens `investigate.exec` grant credentials into the command's environment; older workers must not receive one. */
    investigateLive?: boolean;
    /** Writes an approved credential into a run's checkout (`credential.file.write`); older workers must not receive one. */
    credentialFiles?: boolean;
    /** Runs `desktop.exec`: it can start a virtual desktop for a run; older workers must not receive one. */
    desktop?: boolean;
    /** The kinds of virtual desktop it can start; absent with `desktop` means only `macos`, the one kind older workers have. */
    desktopKinds?: string[];
    /** The commit the worker was built from, when its supervisor knows it. */
    commit?: string;
    /** Why its supervisor cannot update it to the latest main (local changes, another branch, a failed build). */
    updateNote?: string;
  };
};

/** Protocol v2 lease messages: unprefixed, naming the chat surface. */
export type WorkerLeaseMessageV2 =
  | { type: "heartbeat"; surface: ChatSurface; runId: string; leaseId: string; epoch: number }
  | { type: "event"; surface: ChatSurface; runId: string; leaseId: string; epoch: number; event: { type: string; payload: unknown } }
  | {
      type: "complete";
      surface: ChatSurface;
      runId: string;
      leaseId: string;
      epoch: number;
      status: "completed" | "failed" | "cancelled";
      summary?: string;
      error?: string;
      /** Parsed contents of the lease's declared `chat.output` file. */
      output?: unknown;
      /**
       * Git transport: the commit pushed to `git.pushRef`, or the lease's
       * `headSha` when nothing changed. For a forge workspace, the head of the
       * branch on the forge; absent when the branch does not exist there.
       */
      headSha?: string;
      /** Forge workspace: the branch against its base (`git diff <base>...HEAD`). */
      diffStat?: WorkspaceDiffStat;
      /** Forge workspace: the paths that diff touches, at most `MAX_REPORTED_CHANGED_PATHS`. */
      changedPaths?: string[];
      /** Forge workspace, conflict-fix run: whether the latest base merges into the head without a conflict; null when git could not tell. */
      mergesCleanly?: boolean | null;
      /**
       * Git transport: the worktree's head when it holds commits that did not
       * reach the remote (the push failed or was skipped). They exist only on
       * this runtime, which keeps them for the workstream's next run.
       */
      unpushedHead?: string;
      /** Why the forge refused the push, and whether pushing again unchanged can succeed. */
      pushRefused?: { kind: PushRefusalKind; retryable: boolean };
      /** What the harness reported it consumed; absent when the protocol predates tracking. */
      usage?: ReportedRunUsage;
    };

/**
 * What a runtime needs to prepare a workstream's checkout for one
 * `workspace.exec`, under a checkout lease: valid for `ttlMs` from when it
 * arrives and only for that request. `git` is a lease's own git block: a
 * mirror block carries a read-only token for the control plane's git
 * endpoint, a forge block the forge credential sealed to the runtime, with no
 * way to renew it.
 */
export interface WorkspaceCheckout {
  leaseId: string;
  ttlMs: number;
  baseBranch: string;
  /** The branch tip the control plane recorded; the prepared checkout must hold exactly it. */
  expectedHead: string | null;
  git: LeaseGit;
}

/**
 * Where a `workspace.exec` ran, or why not: in the checkout the runtime
 * had, in one prepared for the request, or refused (no checkout, no usable
 * forge credential, a checkout not at the recorded tip, the checkout in use
 * by a run, or preparing failed).
 */
export type ExecCheckout = "existing" | "prepared" | "no_checkout" | "credential_unavailable" | "stale" | "busy" | "error";

export type WorkerToControl =
  | WorkerLeaseMessageV2
  | { type: "design.heartbeat"; runId: string; leaseId: string; epoch: number }
  | { type: "design.event"; runId: string; leaseId: string; epoch: number; event: { type: string; payload: unknown } }
  | { type: "design.complete"; runId: string; leaseId: string; epoch: number; status: "completed" | "failed" | "cancelled"; artifact?: unknown; summary?: string; error?: string }
  | { type: "planning.heartbeat"; runId: string; leaseId: string; epoch: number }
  | { type: "planning.event"; runId: string; leaseId: string; epoch: number; event: { type: string; payload: unknown } }
  | { type: "planning.complete"; runId: string; leaseId: string; epoch: number; status: "completed" | "failed" | "cancelled"; summary?: string; error?: string }
  | {
      /**
       * Which profile credentials this runtime could decrypt after receiving
       * the sealed vault key. Never carries a plaintext or a ciphertext.
       */
      type: "credentials.report";
      profiles: Array<{
        profileId: string;
        ready: boolean;
        /** Safe, plaintext-free reason when `ready` is false. */
        detail?: string | null;
      }>;
    }
  | {
      /**
       * The allowance of each configured account, read with the account's own
       * credential (a vault secret, or an access token the broker minted for
       * it). Never carries the credential.
       */
      type: "credentials.usage";
      profiles: ProfileUsageReport[];
    }
  | {
      /**
       * Ask the broker for an access token to read one subscription account's
       * allowance. Answered by `broker.token.result`; only an approved runtime
       * gets a token, and only for an account in its `brokerProfiles`.
       */
      type: "broker.token";
      requestId: string;
      profileId: string;
    }
  | WorkerHello
  | { type: "workspace.probe"; installId: string | null }
  | {
      type: "workspace.exec.result";
      requestId: string;
      ok: boolean;
      /** The exit status line, or why the command could not run. */
      detail: string;
      /** The tail of the command's output. */
      output?: string;
      /** The PNG a `capture` wrote. */
      screenshot?: { name: string; mimeType: string; data: string };
      /** Where it ran, or why not; absent from a worker that predates on-demand checkouts. */
      checkout?: ExecCheckout;
      /** The command's exit status, when it exited; absent from older workers. */
      exitCode?: number;
    }
  | {
      /** A line of progress while a `workspace.exec` prepares its checkout. */
      type: "workspace.exec.progress";
      requestId: string;
      detail: string;
    }
  | { type: "heartbeat"; runId: string; leaseId: string; epoch: number }
  | {
      type: "sandbox.install.result";
      requestId: string;
      ok: boolean;
      detail: string;
      /** Post-install detection, so the control plane updates without waiting for a rescan. */
      sandbox?: DetectedSandbox | null;
    }
  | {
      type: "harness.install.result";
      requestId: string;
      ok: boolean;
      detail: string;
    }
  | {
      type: "models.refresh.result";
      requestId: string;
      /** Fresh catalogs keyed by harness id. */
      catalogs: Record<string, HarnessModelCatalog>;
      /** False when no probe could be attempted; catalogs may still carry stale data. */
      ok: boolean;
      detail?: string;
    }
  | {
      type: "event";
      runId: string;
      leaseId: string;
      epoch: number;
      event: { type: string; payload: unknown };
    }
  | {
      type: "complete";
      runId: string;
      leaseId: string;
      epoch: number;
      status: "completed" | "failed" | "cancelled";
      summary?: string;
      error?: string;
      headSha?: string;
      /** What the harness reported it consumed; absent when the protocol predates tracking. */
      usage?: ReportedRunUsage;
    };

/**
 * The encrypted material an approved runtime receives on connect and again
 * whenever the vault changes. It carries one sealed copy of the vault key and
 * the credential ciphertexts whose profiles may run there; never a plaintext
 * or the vault key itself.
 */
export interface VaultDelivery {
  /**
   * One sealed copy of the install's vault key for this exact approved
   * runtime key. Only ciphertext; the runtime opens it with the private half
   * it never sends. Absent when the runtime is not approved, has no key, or
   * the vault has no matching wrap.
   */
  vaultKey?: SealedBoxEnvelope | null;
  /**
   * Credentials whose profile may run on this runtime, as ciphertext only.
   * The runtime decrypts each once in memory to report readiness and discards
   * the plaintext; a lease carries the ciphertext again.
   */
  credentials?: HarnessCredentialProbe[];
  /**
   * Configured accounts whose subscription the credential broker holds. The
   * runtime asks for a short-lived token (`broker.token`) to read their
   * allowance; nothing secret travels here.
   */
  brokerProfiles?: BrokerUsageProfile[];
}

/** A broker-held account a runtime may read the allowance of. */
export interface BrokerUsageProfile {
  profileId: string;
  harnessId: string;
}

/** One configured account's allowance as a runtime read it. */
export interface ProfileUsageReport {
  profileId: string;
  usage: HarnessUsage;
}

export type ControlToWorker =
  | {
      /**
       * The installed plugins whose worker half this runtime may load, whole:
       * one no longer listed is dropped. Sent to approved connections only,
       * after the hello and whenever the plugins in effect change.
       */
      type: "plugins.update";
      plugins: WorkerPluginPackage[];
    }
  | ({
      type: "hello.ok";
      runtimeId: string;
      heartbeatMs: number;
      /** Worker protocol version this control plane speaks; absent means 1. */
      protocol?: number;
      /** File the runtime reads and echoes back to prove it shares the control plane's data directory. */
      workspaceProbe?: string;
      /**
       * This runtime's approval state after the hello. Pending runtimes stay
       * connected but receive no leases; the worker says so in its own log.
       */
      approval?: {
        state: RuntimeApprovalState;
        fingerprint: string | null;
        keyChanged: boolean;
      };
    } & VaultDelivery)
  | ({
      /**
       * A vault copy or credential set changed after this runtime connected.
       *
       * Not a lease and carries no plaintext: the runtime unwraps the sealed
       * vault key, re-probes readiness, and discards the plaintext. Sent to
       * approved connections only, so an unwrapped runtime keeps waiting.
       */
      type: "vault.update";
    } & VaultDelivery)
  | {
      /**
       * Ask a runtime to install the sandbox runtime on its host.
       *
       * This is deliberately a control message, not part of a run lease:
       * installation is a machine capability and must work while the runtime is
       * idle (which is exactly when a user is setting the machine up).
       */
      type: "sandbox.install";
      requestId: string;
    }
  | {
      /**
       * Re-read the live model list from one harness (or every harness) on the
       * runtime. This is a read-only probe; it never starts a harness session.
       */
      type: "models.refresh";
      requestId: string;
      harnessId?: string;
    }
  | {
      /**
       * Install one harness CLI on this runtime's machine from its npm package
       * (`HarnessSpec.npmPackage`) or the vendor's installer script
       * (`HarnessSpec.installScript`). The runtime re-registers before answering,
       * so the control plane already lists the harness when the result arrives.
       */
      type: "harness.install";
      requestId: string;
      harnessId: string;
    }
  | {
      type: "lease";
      /** Protocol v1 surface marker, still sent beside `chat` for workers that predate v2. */
      purpose?: LeasePurpose;
      /** Protocol v2: how to run this turn. Always sent; v1 workers ignore it. */
      chat?: LeaseChat;
      leaseId: string;
      epoch: number;
      runId: string;
      workstreamId: string;
      adapter: string;
      model: string;
      task: {
        title: string;
        objective: string;
        risk: string;
        /**
         * What is new for the agent this turn (the user's latest messages).
         * When the objective goes to a context file it is still given inline,
         * so the agent sees it without reading the file: a resumed session that
         * already read the file once, or a read cut short, would otherwise miss it.
         */
        message?: string;
        /** Images travel with the work, so a worker does not need to call back. */
        attachments?: AttachmentData[];
        /** Approved, pinned design attached to the ticket, when there is one. */
        design?: DesignHandoffReference;
      };
      /**
       * A harness conversation to continue, from the previous run on this
       * workstream with the same adapter. Null means start a fresh session.
       */
      resumeSessionId?: string | null;
      /**
       * This run resolves a merge conflict. The prompt gets the one narrow
       * exception that lets it fetch, merge and stage the resolution; the
       * platform still creates the merge commit and pushes.
       */
      conflictFix?: boolean;
      /**
       * The approval (`commit_limit`) that lets this one run commit more files
       * than the per-run limit. Generated directories new to the branch are
       * still left out. Absent: the limit applies as usual.
       */
      commitLimitOverride?: string;
      /**
       * Tools the harness may call while it works. Null when the repository has
       * no review remote, so the prompt never advertises an impossible action.
       */
      tools?: AgentToolAccess | null;
      /** Harness configuration to apply for this run, if the task chose one. */
      profile: {
        /** Env var the harness reads its config dir from (CLAUDE_CONFIG_DIR, XDG_CONFIG_HOME, …). */
        configDirEnv: string | null;
        /** Subdirectory the harness expects inside that config dir, if any. */
        subdir: string | null;
        files: Record<string, string>;
        /** Harness-specific settings resolved for this run. */
        settings: Record<string, unknown>;
        /** The config directory the profile was imported from; its sign-in is the run's credential store. */
        sourcePath?: string | null;
      } | null;
      /**
       * How this run pays, resolved before it is leased. The adapter labels it
       * and a subscription run refuses to start without a healthy broker
       * account. A failed refresh never changes it to credits.
       */
      billing?: import("./credential-broker").LeaseBilling;
      /** Set only for a subscription run; the refresh token is never included. */
      broker?: import("./credential-broker").LeaseBrokerCapability;
      /**
       * The profile's vault credential for this one run.
       *
       * Ciphertext only: the runtime already holds the sealed vault key from
       * `hello.ok`, unwraps it in memory, and hands the plaintext to this
       * harness child process alone. Absent for profiles without a credential.
       */
      credential?: LeaseCredential | null;
      /**
       * The repository's project vault files, for a workstream's own checkout.
       * Ciphertext only, opened with the same vault key as `credential`.
       */
      projectFiles?: LeaseProjectFile[];
      /**
       * The project's MCP servers granted to this run's agent. Absent when the
       * project manages none, so the harness keeps its own configuration.
       */
      mcp?: import("./project-mcps").LeaseMcp;
      /** Sent only with `workspace.transport: "git"`. */
      git?: LeaseGit;
      /** The playbook's command that installs dependencies in a fresh checkout; without it the worker works one out from the lockfile. */
      setup?: string;
      workspace: {
        /** The control plane's path. A `git` transport worker works in its own data directory instead. */
        path: string;
        /** Absent means `shared`. */
        transport?: WorkspaceTransport;
        /**
         * The forge remote and its credential sealed to this runtime, for a
         * worktree the worker shares with the control plane. A `git` lease
         * carries the same access inside `git`; this makes the run's own
         * `git fetch`/`ls-remote` work in either transport.
         */
        forge?: LeaseGitForge;
        /** The run branch this worktree is on. */
        branch: string;
        /** The workstream branch this run branch was forked from. */
        baseRef: string;
        /** The branch the workstream will merge into (main, master, …). */
        baseBranch: string;
        repoPath: string;
      };
    }
  | {
      type: "cancel";
      runId: string;
      /** The run was interrupted to steer it: a forge workspace keeps and pushes its unfinished work. Absent means discard. */
      keepWork?: boolean;
    }
  | {
      /**
       * These workstreams finished (merged or archived): remove the worktrees
       * this `git` transport runtime keeps for them, keeping only each one's
       * HEAD commit under `refs/autopilot/released/<id>`. Sent when a
       * workstream is merged or archived and, for the ones that finished while
       * it was away, when a runtime connects. The repository cache stays; a
       * later run re-creates the worktree.
       */
      type: "workspaces.release";
      workstreamIds: string[];
    }
  | {
      /**
       * Run one playbook command in a workstream's checkout and report back with
       * `workspace.exec.result`. `workspace` is the checkout's path when the
       * control plane knows it (a shared data directory); a `git` runtime
       * resolves its own worktree when it is absent.
       */
      type: "workspace.exec";
      requestId: string;
      workstreamId: string;
      action: "test" | "run" | "fake" | "real" | "capture";
      command: string;
      workspace?: string;
      route?: string;
      /** `run`, `fake` and `real` start the app and return; the others wait for the exit. */
      detached: boolean;
      /** Prepare the checkout first, under a checkout lease; sent only to a runtime that advertised `checkoutOnDemand`. */
      checkout?: WorkspaceCheckout;
    }
  | {
      /**
       * Run one investigation command through the shell on this computer,
       * outside any checkout, and answer with `workspace.exec.result` (with
       * `exitCode`). `cwd` is the target's folder (`~` is this computer's
       * home); absent means the home folder. With `stream`, each output line
       * is sent as `workspace.exec.progress` while it runs, until it exits,
       * `timeoutMs` passes or `investigate.stop` arrives. Output is capped
       * and redacted on the worker.
       */
      type: "investigate.exec";
      requestId: string;
      command: string;
      cwd?: string;
      timeoutMs: number;
      stream: boolean;
      /** Extra environment for the command (the project hook reads the command it decides). */
      env?: Record<string, string>;
      /**
       * Credentials from #398 grants, as vault ciphertext: the worker opens
       * each into its variable and redacts its value; one that does not open
       * stops the command before it runs. Sent only to `investigateLive` runtimes.
       */
      credentials?: Array<{ envVar: string; ciphertext: CredentialCiphertext }>;
    }
  | {
      /** Stop a running `investigate.exec`; it answers with its result so far. */
      type: "investigate.stop";
      requestId: string;
    }
  | {
      /**
       * One operation on a run's virtual desktop (`autopilot desktop <op>`),
       * answered with `workspace.exec.result`: `output` says what happened and
       * a screenshot travels as `screenshot`. The worker owns the desktop and,
       * when the run ends, suspends and keeps a Linux one for the workstream
       * (and deletes any other). Sent only to a runtime that advertised
       * `desktop`. A viewer operation (`state`, `resume`, `frame`, `input`,
       * `suspend`, `release`) names the workstream's kept desktop instead of a run.
       */
      type: "desktop.exec";
      requestId: string;
      /** The run whose desktop it is; empty for a viewer operation. */
      runId: string;
      /** The workstream a viewer operation is about; empty from the agent's tool. */
      workstreamId?: string;
      op: VirtualDesktopOp | VirtualDesktopViewerOp;
      /** Which kind of desktop `start` boots. */
      kind: VirtualDesktopKind;
      /** The image `start` boots. */
      image: string;
      /** The operation's arguments: `x`/`y`/`button`/`double` (click), `text` (type), `key`, `command` (exec), `path` (open). */
      args: Record<string, unknown>;
      timeoutMs: number;
    }
  | {
      /**
       * Write one approved credential into a file of a run's checkout, answered
       * with `workspace.exec.result`. The value is sealed to this runtime's key;
       * the worker opens it, writes it at `path` inside the run's worktree
       * (refusing a path that leaves it or that git tracks), keeps the file out
       * of commits and pushes, and redacts the value from what the run reports.
       * The answer names the path and size, never the value. Sent only to a
       * runtime that advertised `credentialFiles`.
       */
      type: "credential.file.write";
      requestId: string;
      /** The run whose checkout receives the file; it must be running on this worker. */
      runId: string;
      /** The credential's name, for the worker's messages. */
      credential: string;
      /** Relative to the run's worktree. */
      path: string;
      sealed: SealedBoxEnvelope;
    }
  | {
      /** Delete the kept virtual desktops of workstreams that were merged, archived or discarded. */
      type: "desktops.release";
      workstreamIds: string[];
    }
  | {
      /** The answer to `broker.token`: a short-lived access token, or why there is none. */
      type: "broker.token.result";
      requestId: string;
      ok: boolean;
      accessToken?: string;
      accountId?: string | null;
      planType?: string | null;
      error?: string;
    }
  | {
      type: "error";
      message: string;
      /** A stale-lease refusal names the lease it refused, so the worker abandons only that turn. */
      runId?: string;
      leaseId?: string;
      epoch?: number;
    };

/** The build the server runs (`GET /api/version`, `apps/server/src/domain/app_update.rs`). */
export interface AppVersion {
  sha: string;
  branch: string;
  startedAt: string;
}

export * from "./planning";

export * from "./configuration";

export * from "./initiatives";
export * from "./memory";
export * from "./memory-content";
export * from "./note-text";
export * from "./stream";
export * from "./workstream-attention";

export * from "./design-review";

export * from "./mcp";
export * from "./project-mcps";
export * from "./workstream-presentation";

export * from "./bug-report";
export * from "./credential-broker";

export * from "./prompt-parts";
export * from "./chat";
export * from "./pm-reports";
export * from "./agent-threads";
export * from "./visual-evidence";
export * from "./worker-protocol";
export * from "./command-line";
export * from "./git-access";
export * from "./runtime-identity";
export * from "./tools";

export * from "./supervisor";
export * from "./voice";
export * from "./workspace";
export * from "./project-workflow";
export * from "./workflow-events";
export * from "./node-turns";
export * from "./node-harness";

/** How many agents a computer runs at once when nothing says otherwise. */
export const DEFAULT_AGENTS_PER_COMPUTER = 4;
/** The most a computer may be set to run at once. */
export const MAX_AGENTS_PER_COMPUTER = 64;

/**
 * How many agents a computer runs at once: the limit set for it in the app,
 * else what its worker asks for, else the deployment's default, else
 * `DEFAULT_AGENTS_PER_COMPUTER`. There is no limit per account or per
 * harness; adding a computer adds capacity.
 */
export function agentsPerComputer(setting: unknown, capabilities: unknown, deploymentDefault?: unknown): number {
  const whole = (value: unknown) => {
    const number = Number(value);
    return value !== null && value !== undefined && value !== "" && Number.isFinite(number) && number > 0
      ? Math.min(Math.floor(number), MAX_AGENTS_PER_COMPUTER)
      : null;
  };
  const advertised = capabilities && typeof capabilities === "object" ? (capabilities as Record<string, unknown>).maxConcurrent : null;
  return whole(setting) ?? whole(advertised) ?? whole(deploymentDefault) ?? DEFAULT_AGENTS_PER_COMPUTER;
}
