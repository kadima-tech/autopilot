import type { DesignStageExecution } from "./design-review";
import { Investigations, type InvestigateHub } from "./investigate";
import {
  createConfiguredScreenCapture,
  createDesignGroundingCollector,
  type DesignGroundingCollector,
} from "./design-grounding";
import { AsyncLocalStorage } from "node:async_hooks";
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import {
  HARNESS_DEFAULT_MODEL,
  MAX_PROJECT_NOTE_BODY,
  MAX_PROJECT_NOTE_TITLE,
  MAX_RUN_IMAGES,
  MAX_CAPTURE_NOTE,
  isVisualPath,
  visualEvidenceFor,
  type VisualEvidence,
  AUTO_APPROVE_TOOLS_KEY,
  PlanningSettingsSchema,
  changeRequestNumber,
  changeRequestReadiness,
  emptyHarnessModelCatalog,
  githubApprovalReach,
  githubPlatformMessage,
  projectHarnessAccount,
  projectAutoApprovesTools,
  projectHarnessPolicy,
  refinementTicketObjective,
  routingSampleFromTask,
  toolApprovalAllowed,
  toolApprovalReach,
  toolApprovalSubject,
  toolDenialMessage,
  type ToolApprovalDecision,
  type AttachmentRef,
  type ChangeRequestStatus,
  type ChatRef,
  type CommandInput,
  type EventInput,
  type ImageOutput,
  type ProjectHarnessPolicy,
  type ProjectIntegrationProvider,
  type ProjectTaskStatus,
  type ReportedRunUsage,
  type RepositoryInput,
} from "@autopilot/contracts";
import { APPLICATIONS_MAX, newApplicationId, projectApplication, projectApplications, type ProjectApplication, PERMISSION_WORKER_EXECUTE, projectAllowsHarness, repositoryNameFromRemote, unapprovedPermissions, type SealedBoxEnvelope } from "@autopilot/contracts";
import type { ExecCheckout, WorkspaceCheckout } from "@autopilot/contracts";
import type { CommandPayload, CommandPayloadInput } from "@autopilot/contracts/command-payload";
import { ticketApplication } from "./applications";
import type { Db } from "../db";
import { toIso } from "../db";
import { activeRunRefusal, countActiveRuns, type AppUpdater } from "./app-update";
import { cleanFollowUps, DISCOVERY_ACCESS_ACTION, DISCOVERY_CHOICE_ACTION, isAccessApprovalAction, isInvestigateApprovalAction, keepProjectWorkflow } from "@autopilot/contracts";
import {
  authorizeWrite,
  completeWrite,
  precheckAccessApproval,
  proposeAccess,
  readAccess,
  requestWrite,
  resolveAccessApproval,
  writeStatus,
  type AccessRun,
} from "./access-grants";
import { effectiveConfiguration, loadHarnessFallbackOrder, saveAppSettings } from "./app-settings";
import { desktopTool, type DesktopHub } from "./virtual-desktop";
import { configuredAccounts, noteCredentialOutcome } from "./accounts";
import {
  revokeConfigurationValue,
  saveConfigurationValue,
  type SaveConfigurationValueInput,
} from "./configuration";
import {
  attachmentRefs,
  insertAttachments,
  attachmentDigest,
  attachmentPayloads,
  linkAttachments,
  prepareAttachments,
  type PreparedAttachment,
} from "./attachments";
import { withTicketImages } from "./ticket-images";
import {
  loadConductorImportStatus,
  normalizeRemoteUrl,
  organizationFromRemote,
  syncConductorWorkspaces,
} from "./conductor";
import { approvalGatesRun, continuationRequiresApproval, requiresExecutionApproval } from "./approvals";
import { archivedChangeComment, resolveChangeRequest, type ChangeRequestSource } from "./change-request";
import { closeSupersededChangeRequest } from "./change-sync";
import { withDesignReference } from "./design-handoff";
import { runSuppliedDesign } from "./run-task-snapshot";
import { createProfile, deleteProfile, importProfile, listProfiles, profilePayload, updateSettings } from "./harness-profiles";
import {
  getVault,
  rewrapVault,
  rotateVault,
  saveCredential,
  saveVault,
} from "./harness-credentials";
import { registerClientDevice } from "./client-devices";
import {
  checkHarnessAccess,
  harnessAvailability,
  OPENSHELL_UNAVAILABLE,
  openShellAvailable,
  resolveHarness,
  resolveHarnessAccount,
  type HarnessRequest,
  type HarnessResolution,
} from "./chat/harness-resolver";
import { HARNESS_SPECS, withFallbackOrder } from "./chat/specs";
import { resolvePolicyRoute } from "./routing";
import type { ChatEngine } from "./chat/engine";
import { newId } from "./ids";
import { InitiativeRefusal, applyInitiativeOperation } from "./initiatives";
import {
  autoContinueEnabled,
  decideRunPause,
  pauseWasSuperseded,
  rescheduleWindowPauses,
  supersededPauseEvent,
  supersedePauses,
} from "./run-pause";
import { MAX_AUTO_CONTINUES } from "./usage-limit";
import { observeCheckpointEvent, readRunCheckpoint, reopenParkedRun } from "./run-checkpoint";
import {
  chooseModelWithJev,
  loadJevCredential,
  projectRoutingView,
  saveJevApiKey,
  type JevDeps,
} from "./jev-routing";
import { validateModelChoice } from "./model-selection";
import {
  branchNotOnForgeMessage,
  forgeReport,
  unpushedAfterRun,
  unpushedDiscardedMessage,
  unpushedRetriedMessage,
  unpushedWorkOf,
  type UnpushedWork,
  type WorkspaceReport,
} from "./forge-workspace";
import { ForgeRefNotFoundError } from "./providers/types";
import { decideIntegration } from "./integration";
import {
  advanceProjectTaskForDelivery,
  isPartialDelivery,
  ticketForProjectTask,
  withDeliveryTicket,
} from "./delivery";
import {
  decideDesignDirection,
  decideDesignGate,
  designHarnessFields,
  pickDesignOption,
  runDesignPrototype,
  runDesignStage,
  sendDesignMessage,
  setDesignCount,
  startDesignReview,
  startDesignTicket,
} from "./design-review";
import { clearDesignTicket, designWorkStarted, ensureDesignTicket, reenableDesignGate, requestDesignTicket, skipDesignGate } from "./design-tickets";
import {
  decideDiscovery,
  chooseDiscoveryOption,
  discoveryAccessAnswer,
  discoveryAccessRequest,
  discoveryAccessWaiting,
  discoveryChoiceAnswer,
  discoveryChoiceRequest,
  discoveryChoiceWaiting,
  discoveryFromRow,
  accessRequestLine,
  discoveryStartBlock,
  noteAccessRequest,
  proveReproduction,
  recordDiscovery,
  reopenDiscovery,
} from "./discovery";
import { deliverWorkflowEvent, discoveryGate, workflowEntryNodeId, workflowNodeIdForAgent } from "./workflow-dispatch";
import "./discovery-lead";
import { ticketAccessChanged } from "./discovery-requests";
import { ENGINEERING_AGENT, ensureEngineeringHandler, setDiscoveryEngineeringStart } from "./ci-responder";
import {
  INVESTIGATION_START_NOTE,
  investigationDue,
  investigationHandsOff,
  investigationPullRequestBlock,
  recordInvestigationNote,
} from "./repeat-report";
import {
  checkRepoSwitch,
  projectRepos,
  repoSwitchAccepted,
  repoSwitchMessage,
  repoSwitchObjective,
  repoSwitchOf,
  saveRepoSwitch,
  type RepoSwitchRequest,
} from "./repo-switch";
import { loadWorkstreamState, workstreamStateLines } from "./workstream-brief";
import { trackerDriver, trackerForTask, type TrackerWorkLink } from "./trackers";
import { syncProjectIntegrations as syncIntegrationsForProject } from "./integration-sync";
import { getProjectNoteView, projectNoteTitle } from "./project-notes";
import { transferProjectNote } from "./note-transfer";
import type { NoteCaptureService } from "./note-capture";
import { getProjectTaskView, listProjectTaskViews, mergeColumnOrder } from "./project-tasks";
import { disconnectProjectMcpOAuth, removeProjectMcp, requestProjectMcpCredential, saveProjectMcp } from "./project-mcps";
import { startMcpOAuth } from "./mcp-oauth";
import {
  activeProjectTaskWork,
  boardStartRequiresApproval,
  projectTaskDesignBlock,
  projectTaskDesignBlockMessage,
  agentCapacity,
  agentCapacityRefusal,
  type AgentSlots,
} from "./project-task-start";
import { planningSettingsFrom, storedTaskWorker, taskWorkerRequest } from "./task-worker";
import {
  deleteProjectIntegration,
  loadProjectIntegrationView,
  parseJson,
  saveProjectIntegration as persistProjectIntegration,
} from "./project-integrations";
import { imagesFromEvents } from "./run-images";
import { getProvider, parseRepoSlug, providerForRemote, sealedForgeAccess, type RepositoryChoice } from "./providers";
import { isLocalPath, localPathRefusal, removeVaultFile, saveLocalSource, saveVaultFile } from "./project-vault";
import { checkToolAccess, leaseHasPinnedTools } from "./tools";
import { toolApprovalPolicy } from "./tool-approval-policy";
import { baseRefFor, forgeRefused, GitTimeoutError, type RepoManager } from "./repo-manager";
import { noteForgeAuthFailure } from "./forge-auth";
import { failUnleasedRun } from "./chat/sources/workstream";
import {
  installPlugin,
  resetLayout,
  saveLayout,
  setPluginEnabled,
  uninstallPlugin,
  type WorkspaceResult,
} from "./workspace";
import { keepPlaybookRecords, projectPlaybook, recordPlaybookEntry, verifyCommand } from "./project-playbook";
import {
  checkoutProvisioner,
  loadCheckoutRequest,
  WORKSPACE_EXEC_TIMEOUT_MS,
  VerifyActivity,
  type CheckoutLeases,
  type VerifyRuntime,
  type VerifyState,
} from "./checkout-provisioning";
import { blankPngReason, pngInfo, pngProblem } from "./png-evidence";
import { AUTO_CAPTURE_TIMEOUT_MS, automaticCaption, captureFailureNote, capturePlan } from "./run-capture";
import { projectSlug, slugify } from "./slug";
import type { EventStore } from "./store";
import { listProjectViews, loadProjectView, parseImportedSession, projectStageFrom } from "./views";
import type { EnvironmentService } from "./environments";
import type { PluginRuntime } from "../plugins/runtime";
import { PLANNING_SURFACES } from "./planning";

/** An access tool's result: a failure also names the exact step the user owes, when it stopped for them. */
export interface AccessToolResult extends CommandResult {
  needsYou?: string;
}

export interface CommandResult {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: string;
}

/** What a start may say beyond the card itself: the repository to work in and a narrower objective. */
export interface ProjectTaskStartOverrides {
  repoId?: string;
  objective?: string;
  /**
   * The start replaces a worker that is ending (a repository switch), so it
   * takes that worker's slot instead of asking for another one.
   */
  replacesWorker?: boolean;
  /**
   * The workflow already delivered `ticket.ready` for this start. Set when
   * discovery judged the package ready, so the start does not offer it again.
   */
  fromWorkflow?: boolean;
}

interface ProjectTaskStartOutcome {
  started: boolean;
  state: "started" | "approval" | "already_running" | "refused";
  kind?: "feature" | "design";
  message?: string;
  error?: string;
  workstreamId?: string;
  approvalId?: string;
  requiresApproval?: boolean;
}

export type ModelRoutingMode = "explicit" | "project" | "policy" | "inherited" | "auto" | "off" | "fallback";

/**
 * The prompt/task context follows one createTask call through its async
 * chain. Main's routing call site does not pass a context argument, so the
 * store lets Jev see the prompt without threading it through every signature.
 */
const routingContext = new AsyncLocalStorage<ModelRoutingContext>();
export type ModelRoutingSource = "explicit" | "project" | "jev" | "off" | "fallback" | "default";

/** Why a run got the model it did, for the task row, event and UI. */
export interface ModelRoutingAttribution {
  modelReason: string;
  mode: ModelRoutingMode;
  routedBy: ModelRoutingSource;
  fallback: boolean;
  fallbackReason: string | null;
  confidence: number | null;
  notice?: string;
}

export interface RoutingDecision extends ModelRoutingAttribution {
  adapter: string;
  model: string;
  reason: string;
}

export type RoutingResult = RoutingDecision | { error: string };

/** The prompt/task context a router may use; it never contains credentials. */
export interface ModelRoutingContext {
  projectId?: string;
  harnessName?: string;
  title?: string;
  objective?: string;
  prompt?: string;
  risk?: string;
}

/** A harness is attached to the run and can still call run-scoped tools. */
function runIsLive(status: unknown): boolean {
  return status === "leased" || status === "running";
}

interface RuntimeSink {
  cancelRun(runId: string): void;
  installSandbox(runtimeId?: string): Promise<{ ok: boolean; detail: string }>;
  refreshModels(harnessId?: string, runtimeId?: string): Promise<{ ok: boolean; detail: string }>;
  installHarness(runtimeId: string, harnessId: string): Promise<{ ok: boolean; detail: string }>;
  /** Run one playbook command in a workstream's checkout. */
  execInWorkspace?(input: {
    runtimeId?: string | null;
    workstreamId: string;
    action: "test" | "run" | "fake" | "real" | "capture";
    command: string;
    workspace?: string;
    workspaceOnRuntime?: boolean;
    route?: string;
    /** Override the runtime's command timeout, for a bounded run step. */
    timeoutMs?: number;
    checkout?: WorkspaceCheckout;
    onProgress?: (detail: string) => void;
  }): Promise<{
    ok: boolean;
    detail: string;
    output?: string;
    screenshot?: { name: string; mimeType: string; data: string };
    checkout?: ExecCheckout;
  }>;
  /** The approved, connected runtimes a Verify step can run on. */
  verifyRuntimes?(): Promise<VerifyRuntime[]>;
  /** Checkout leases for Verify steps prepared on demand. */
  readonly checkoutLeases?: CheckoutLeases;
  /** Push a fresh sealed vault copy and credential probes to approved connections. */
  pushVault(): Promise<void>;
  /** Tell connected `git` transport runtimes to remove their worktrees for these finished (merged or archived) workstreams. */
  releaseWorkspaces(workstreamIds: string[]): void;
  /** Ask for a dispatch pass. */
  wake(): void;
  /** The connected computers' agent slots, when the runtime knows them. */
  agentSlots?(): AgentSlots[];
}

type Row = Record<string, any>;

function repositoryHasIdentity(input: RepositoryInput): boolean {
  return Boolean(input.name?.trim() || input.remoteUrl?.trim() || input.sourcePath?.trim() || input.localCheckout);
}

/**
 * Normalise the three accepted shapes of a project creation payload.
 *
 * New callers use `repositories` (or `repository`); the old flat
 * `remoteUrl/defaultBranch` form still creates the same single repository so an
 * existing client cannot silently create a project with no checkout.
 */
export function projectRepositoryInputs(payload: Record<string, any>): RepositoryInput[] {
  const list: RepositoryInput[] = Array.isArray(payload.repositories) ? [...payload.repositories] : [];
  if (payload.repository) list.unshift(payload.repository);
  if (list.length === 0 && (payload.remoteUrl?.trim() || payload.sourcePath?.trim())) {
    list.push({
      remoteUrl: payload.remoteUrl,
      defaultBranch: payload.defaultBranch,
      sourcePath: payload.sourcePath,
    });
  }
  return list.filter(repositoryHasIdentity);
}

/** Insert a prepared repository row and, when it was added from a checkout, where that checkout is. */
async function insertRepository(db: Db, repo: Row): Promise<void> {
  await db.rows(
    `insert into repos
       (id, project_id, name, mirror_path, remote_url, source_path, default_branch, sort_order)
     values ($1,$2,$3,$4,$5,$6,$7,$8)`,
    [
      repo.id,
      repo.project_id,
      repo.name,
      repo.mirror_path,
      repo.remote_url,
      repo.source_path,
      repo.default_branch,
      repo.sort_order,
    ],
  );
  if (repo.local_checkout) await saveLocalSource(db, String(repo.id), repo.local_checkout);
}

/** The run asking for a tool approval and where its conversation is: a workstream, or a design review. */
interface ToolApprovalRequester {
  runId: string;
  projectId: string;
  workstreamId: string | null;
  reviewId: string | null;
  taskId: string | null;
  /** A PM, breakout or canvas agent's conversation, which has neither a workstream nor a review. */
  chat?: ApprovalChat | null;
}

/** A planning conversation's chat, where its turns' tool approvals are shown and decided. */
type ApprovalChatSurface = (typeof PLANNING_SURFACES)[number];

function isApprovalChatSurface(surface: unknown): surface is ApprovalChatSurface {
  return (PLANNING_SURFACES as readonly unknown[]).includes(surface);
}

/** Where a chat turn's approvals are shown and resolved; kept on the approval's scope. */
interface ApprovalChat {
  surface: ApprovalChatSurface;
  id: string;
  projectId: string;
}

/** The PM, breakout or canvas chat an approval was asked from, as its scope records it. */
function approvalChat(scope: unknown): ApprovalChat | null {
  const parsed = typeof scope === "string" ? parseJson(scope) : scope;
  const chat = parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>).chat : null;
  if (!chat || typeof chat !== "object") return null;
  const { surface, id, projectId } = chat as Record<string, unknown>;
  return isApprovalChatSurface(surface) && typeof id === "string" && typeof projectId === "string" ? { surface, id, projectId } : null;
}

/** The note on a tool call that switching auto-approve on released. */
const AUTO_APPROVED_NOTE = "auto-approved";
/** Run statuses whose worktree may be in use (SQL list); a queued run checks its worktree out when it starts. */
const IN_FLIGHT_RUN_STATUSES = "'leased','running','recovering'";

/**
 * Where a `workspace.exec` ran, from the runtime's answer. A worker that
 * predates on-demand checkouts says nothing, and is only ever sent a step for
 * a checkout it already has.
 */
function verifyStateOf(result: { ok: boolean; detail: string; checkout?: ExecCheckout }, prepared: boolean): VerifyState {
  switch (result.checkout) {
    case "existing":
    case "prepared":
    case "no_checkout":
    case "credential_unavailable":
    case "stale":
    case "error":
      return result.checkout;
    case "busy":
      return "skipped";
    default:
      if (/^This computer has no checkout/.test(result.detail)) return "no_checkout";
      // No answer from the runtime at all (it disconnected or timed out).
      return prepared ? "error" : "existing";
  }
}

let activeCommands: CommandService | null = null;

/** A discovery turn that finished ready starts engineering once, on the live command service. Shares the engineering container's `ticket.ready` handler with the CI fix node. */
function registerEngineeringStart(): void {
  setDiscoveryEngineeringStart(async (ctx) => {
    if (!activeCommands) return null;
    const taskId = typeof ctx.payload.taskId === "string" ? ctx.payload.taskId : "";
    if (!taskId) return null;
    const repoId = typeof ctx.payload.repoId === "string" ? ctx.payload.repoId : undefined;
    const actorId = typeof ctx.payload.actorId === "string" ? ctx.payload.actorId : "discovery";
    const trigger = typeof ctx.payload.trigger === "string" ? ctx.payload.trigger : "discovery";
    return activeCommands.startProjectTask(taskId, actorId, trigger, { fromWorkflow: true, ...(repoId ? { repoId } : {}) });
  });
  ensureEngineeringHandler();
}

export class CommandService {
  /** Runs stopped on purpose to deliver a steering message. */
  private interrupted = new Set<string>();

  private hub: RuntimeSink | null = null;
  /** The Verify step running for each workstream, as its panel polls it. */
  readonly verifyActivity = new VerifyActivity();
  private designExecution: DesignStageExecution = {};
  /** Transport/env overrides for the Jev client; tests inject a fake fetch. */
  private routingDeps: JevDeps = {};
  /**
   * Worker starts are serialized per control plane.
   *
   * Two board requests for the same ticket can both pass the read-only
   * eligibility check before either workstream exists. Holding one small queue
   * across "check + create" makes the second request see the first start and
   * return the readable already-running state instead of spawning a duplicate.
   */
  private boardStartQueue: Promise<void> = Promise.resolve();

  attachDesignExecution(execution: DesignStageExecution) { this.designExecution = { ...this.designExecution, ...execution }; }

  /** Inject a fake Jev transport/env in tests; production keeps the defaults. */
  attachModelRouting(deps: JevDeps) { this.routingDeps = { ...deps }; }

  /**
   * The design execution carries both the queue and the current-product
   * collector. The collector is rebuilt per call so it always sees the running
   * commit (the app may have updated since the last design pass) and the latest
   * product URL. An injected collector wins so tests can supply a fake.
   */
  private designStageExecution(): DesignStageExecution {
    if (this.designExecution.grounding) return this.designExecution;
    let runtimeCommit: string | null = null;
    try {
      if (typeof this.updates?.snapshot === "function") runtimeCommit = this.updates.snapshot().sha || null;
    } catch {
      runtimeCommit = null;
    }
    const grounding: DesignGroundingCollector = createDesignGroundingCollector({
      db: this.db,
      repos: this.repos,
      runtimeUrl: process.env.AUTOPILOT_WORKBENCH_URL?.trim() || null,
      runtimeCommit,
      capture: createConfiguredScreenCapture(),
      runtimes: this.hub,
    });
    return { ...this.designExecution, grounding };
  }

  private noteCaptures: NoteCaptureService | null = null;

  /** Global note capture owns intake/routing; commands only delegate to it. */
  attachNoteCapture(service: NoteCaptureService) {
    this.noteCaptures = service;
  }

  private environments: EnvironmentService | null = null;

  private plugins: PluginRuntime | null = null;

  /** The plugin runtime, which fetches a plugin's code and runs its server half. */
  attachPlugins(runtime: PluginRuntime) {
    this.plugins = runtime;
  }

  /**
   * The installed set changed: start, stop or restart what that affects
   * before any client re-reads it, so the configuration it sees already says
   * how each plugin is doing.
   */
  private async pluginsChanged(result: WorkspaceResult): Promise<CommandResult> {
    if (!result.ok) return result;
    await this.plugins?.reload();
    return this.workspaceChanged(result);
  }

  /**
   * The run a tool token belongs to, as a plugin tool call needs it. Null
   * when the token is not a live run's.
   */
  async runToolCaller(token: string): Promise<{ leaseId: string; projectId: string; role: "engineering"; workstreamId: string } | null> {
    const access = await this.activeRunForToken(token, "The run has already finished");
    if (!access.ok) return null;
    return {
      leaseId: String(access.lease.id),
      projectId: String(access.ws.project_id ?? ""),
      role: "engineering",
      workstreamId: String(access.ws.id),
    };
  }

  /** Environment inventory, observations and the guarded production release. */
  attachEnvironments(service: EnvironmentService) {
    this.environments = service;
  }

  constructor(
    private db: Db,
    private store: EventStore,
    private repos: RepoManager,
    private updates: AppUpdater,
  ) {
    this.investigations = new Investigations(db, store, () => {
      const hub = this.hub as (RuntimeSink & Partial<InvestigateHub>) | null;
      return hub && typeof hub.investigateExec === "function" ? (hub as unknown as InvestigateHub) : null;
    });
    activeCommands = this;
    registerEngineeringStart();
  }

  /** Investigation targets, rules and watches (`autopilot investigate`, Settings › Access). */
  readonly investigations: Investigations;

  attachHub(hub: RuntimeSink) {
    this.hub = hub;
  }

  private chat: ChatEngine | null = null;

  /** Once attached, chat commands and the legacy message commands run through the chat engine. */
  attachChatEngine(engine: ChatEngine) {
    this.chat = engine;
  }

  /** The user's message to a workstream, through the chat engine when it runs. */
  private async messageToWorkstream(
    workstreamId: string,
    text: string,
    actorId: string,
    attachments: unknown[] = [],
    interrupt = false,
  ): Promise<CommandResult> {
    if (this.chat) {
      return await this.viaChat((engine) => engine.send({ surface: "workstream", id: workstreamId }, { text, attachments, interrupt, actorId }));
    }
    return await this.messageWorkstream(workstreamId, text, attachments, actorId, interrupt);
  }

  private async viaChat(fn: (engine: ChatEngine) => Promise<Record<string, unknown>>): Promise<CommandResult> {
    if (!this.chat) return { ok: false, error: "The chat engine is not running" };
    try {
      return { ok: true, result: await fn(this.chat) };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  private async serializeBoardStart<T>(fn: () => Promise<T>): Promise<T> {
    const previous = this.boardStartQueue;
    let release!: () => void;
    this.boardStartQueue = new Promise<void>((resolve) => {
      release = resolve;
    });
    await previous;
    try {
      return await fn();
    } finally {
      release();
    }
  }

  async execute(input: CommandInput, actorId = "local-user"): Promise<CommandResult> {
    try {
      switch (input.type) {
        case "task.create":
          return await this.createTask(input.payload, actorId);
        case "task.retry":
          return await this.retryTask(input.payload.runId, actorId);
        case "run.cancel":
          return await this.cancelRun(input.payload.runId, actorId);
        case "run.message":
          return await this.messageRun(input.payload.runId, input.payload.text, actorId);
        case "workstream.forkTranscript":
          return await this.forkTranscript(input.payload, actorId);
        case "workstream.message":
          return await this.messageToWorkstream(
            input.payload.workstreamId,
            input.payload.text,
            actorId,
            input.payload.attachments,
            input.payload.interrupt === true,
          );
        case "chat.send": {
          const { ref, ...message } = input.payload;
          return await this.viaChat((engine) => engine.send(ref, { ...message, actorId }));
        }
        case "chat.stop":
          return await this.viaChat((engine) => engine.stop(input.payload.ref));
        case "chat.harness.select": {
          const { ref, ...choice } = input.payload;
          return await this.viaChat((engine) => engine.selectHarness(ref, choice));
        }
        case "chat.pending.update": {
          const { ref, id, text, mode } = input.payload;
          return await this.viaChat((engine) => engine.updatePending(ref, id, { text, mode }));
        }
        case "chat.pending.remove":
          return await this.viaChat((engine) => engine.removePending(input.payload.ref, input.payload.id));
        case "chat.pending.deliver":
          return await this.viaChat((engine) => engine.deliverPending(input.payload.ref, input.payload.id));
        case "chat.decide": {
          const { ref, ...decision } = input.payload;
          return await this.viaChat((engine) => engine.decide(ref, { ...decision, actorId }));
        }
        case "approval.resolve":
          return await this.resolveApproval(
            input.payload.approvalId,
            input.payload.decision,
            input.payload.note,
            actorId,
            input.payload.remember === true,
            input.payload.autoApprove === true,
            input.payload.reach,
            input.payload.option,
          );
        case "workstream.integrate":
          return await this.integrate(input.payload.workstreamId, actorId);
        case "workstream.verify":
          return await this.verifyWorkstream(input.payload);
        case "workstream.markReady":
          return await this.markChangeRequestReady(input.payload.workstreamId, actorId);
        case "workstream.fixConflicts":
          return await this.fixConflicts(input.payload.workstreamId, actorId);
        case "workstream.archive":
          return await this.setArchived(input.payload.workstreamId, true, actorId);
        case "workstream.unarchive":
          return await this.setArchived(input.payload.workstreamId, false, actorId);
        case "workstream.unpushed.discard":
          return await this.discardUnpushed(input.payload.workstreamId, actorId);
        case "workstream.unpushed.retry":
          return await this.retryUnpushed(input.payload.workstreamId, actorId);
        case "workstream.openChange":
          return await this.openChange(input.payload, actorId);
        case "project.create":
          return await this.createProject(input.payload);
        case "project.update":
          return await this.updateProject(input.payload, actorId);
        case "project.addRepository":
          return await this.addRepository(input.payload);
        case "project.assignRepository":
          return await this.assignRepository(input.payload);
        case "project.removeRepository":
          return await this.removeRepository(input.payload);
        case "project.repository.linkCheckout":
          return await this.linkCheckout(input.payload);
        case "forge.repository.create":
          return await this.createForgeRepository(input.payload);
        case "project.vault.file.save": {
          const saved = await saveVaultFile(this.db, input.payload);
          return saved.ok ? { ok: true, result: { file: saved.file } } : { ok: false, error: saved.error };
        }
        case "project.vault.file.remove": {
          const removed = await removeVaultFile(this.db, input.payload);
          return removed.ok ? { ok: true, result: { fileId: removed.fileId } } : { ok: false, error: removed.error };
        }
        case "project.reorder":
          return await this.reorderProjects(input.payload.projectIds);
        case "projectTask.create": {
          const result = await this.createProjectTask(input.payload);
          if (result.ok) this.boardChanged();
          return result;
        }
        case "projectTask.update": {
          const result = await this.updateProjectTask(input.payload, {
            allowAutoStart: !actorId.startsWith("planning:"),
            actorId,
            trigger: input.payload.trigger,
          });
          if (result.ok) this.boardChanged();
          return result;
        }
        case "projectTask.reorder": {
          const result = await this.reorderProjectTask(
            input.payload.taskId,
            input.payload.status,
            input.payload.taskIds,
            actorId,
            input.payload.trigger,
          );
          if (result.ok) this.boardChanged();
          return result;
        }
        case "projectTask.delete": {
          const result = await this.deleteProjectTask(input.payload.taskId);
          if (result.ok) {
            this.boardChanged();
            if (result.result?.noteProjectId) {
              this.notesChanged(String(result.result.noteProjectId));
            }
          }
          return result;
        }
        case "projectTask.skipDesign": {
          const skipped = await skipDesignGate(this.db, input.payload, actorId);
          if (!skipped.ok) return { ok: false, error: skipped.error };
          this.boardChanged();
          this.projectsChanged();
          return { ok: true, result: { taskId: input.payload.taskId } };
        }
        case "projectTask.reenableDesign": {
          const enabled = await reenableDesignGate(this.db, input.payload.taskId);
          if (!enabled.ok) return { ok: false, error: enabled.error };
          this.boardChanged();
          this.projectsChanged();
          return { ok: true, result: { taskId: input.payload.taskId } };
        }
        case "projectTask.decideDiscovery":
          return await this.decideProjectTaskDiscovery(input.payload, actorId);
        case "projectTask.chooseDiscoveryOption":
          return await this.chooseProjectTaskDiscoveryOption(input.payload, actorId);
        case "projectTask.worker":
          return await this.setProjectTaskWorker(input.payload);
        case "projectTask.assign":
          return await this.assignProjectTask(input.payload);
        case "projectTask.ignore":
          return await this.setProjectTaskIgnored(input.payload);
        case "initiative.edit": {
          // A person edits the same record the PM keeps, under the same rules.
          try {
            const projectId = String(input.payload.projectId);
            const result = await applyInitiativeOperation(this.db, projectId, input.payload.change, {
              kind: "user",
              id: actorId,
              // A single-user install: the person at this app is "You".
              name: actorId === "local-user" ? "You" : actorId,
            });
            this.store.bus.emit("message", { kind: "planning", projectId, conversationId: "" });
            return { ok: true, result: { message: result.message, initiative: result.initiative } };
          } catch (err) {
            if (err instanceof InitiativeRefusal) return { ok: false, error: err.message };
            throw err;
          }
        }
        case "projectNote.create": {
          const result = await this.createProjectNote(input.payload);
          if (result.ok) this.notesChanged(String(input.payload.projectId));
          return result;
        }
        case "projectNote.update": {
          const result = await this.updateProjectNote(input.payload, "update");
          if (result.ok) this.notesChanged(String(input.payload.projectId));
          return result;
        }
        case "projectNote.shape": {
          const result = await this.updateProjectNote(input.payload, "shape");
          if (result.ok) this.notesChanged(String(input.payload.projectId));
          return result;
        }
        case "projectNote.archive": {
          const result = await this.updateProjectNote(input.payload, "archive");
          if (result.ok) this.notesChanged(String(input.payload.projectId));
          return result;
        }
        case "projectNote.restore": {
          const result = await this.updateProjectNote(input.payload, "restore");
          if (result.ok) this.notesChanged(String(input.payload.projectId));
          return result;
        }
        case "projectNote.transfer": {
          const result = await transferProjectNote(this.db, {
            noteId: String(input.payload.noteId),
            fromProjectId: String(input.payload.projectId),
            targetProjectId: String(input.payload.targetProjectId),
            expectedRevision:
              input.payload.expectedRevision == null
                ? null
                : Number(input.payload.expectedRevision),
            actorId,
          });
          if (result.ok) {
            this.notesChanged(result.fromProjectId);
            this.notesChanged(result.targetProjectId);
            // The capture tray points at this note too; its destination moved.
            this.store.bus.emit("message", { kind: "note-captures" });
          }
          return result;
        }
        case "note.capture": {
          if (!this.noteCaptures) return { ok: false, error: "Note capture is not available." };
          const result = await this.noteCaptures.capture(input.payload, actorId);
          return result.ok ? { ok: true, result } : result;
        }
        case "note.capture.resolve": {
          if (!this.noteCaptures) return { ok: false, error: "Note capture is not available." };
          const result = await this.noteCaptures.resolve(
            String(input.payload.captureId),
            String(input.payload.projectId),
            actorId,
          );
          return result.ok ? { ok: true, result } : result;
        }
        case "note.capture.retry": {
          if (!this.noteCaptures) return { ok: false, error: "Note capture is not available." };
          const result = await this.noteCaptures.retry(String(input.payload.captureId));
          return result.ok ? { ok: true, result } : result;
        }
        case "note.capture.ack": {
          if (!this.noteCaptures) return { ok: false, error: "Note capture is not available." };
          const capture = await this.noteCaptures.acknowledge(String(input.payload.captureId));
          return capture ? { ok: true, result: { capture } } : { ok: false, error: "Unknown note capture" };
        }
        case "environment.declare": {
          if (!this.environments) return { ok: false, error: "Environment inventory is not available." };
          const result = await this.environments.declare(input.payload);
          if (!result.ok) return { ok: false, error: result.error };
          this.boardChanged();
          return { ok: true, result: { environment: result.environment } };
        }
        case "environment.release": {
          if (!this.environments) return { ok: false, error: "Environment inventory is not available." };
          const result = await this.environments.release({ ...input.payload, actorId });
          if (!result.ok) {
            return {
              ok: false,
              error: result.error,
              ...(result.release
                ? {
                    result: {
                      release: result.release,
                      ...(result.blockers ? { blockers: result.blockers } : {}),
                    },
                  }
                : {}),
            };
          }
          this.boardChanged();
          return { ok: true, result: { release: result.release } };
        }
        case "projectNote.promote": {
          const result = await this.promoteProjectNote(input.payload);
          if (result.ok) {
            this.notesChanged(String(input.payload.projectId));
            this.boardChanged();
          }
          return result;
        }
        case "projectNote.refineCreate": {
          const result = await this.createTicketFromRefinement(input.payload);
          if (result.ok) {
            this.notesChanged(String(input.payload.projectId));
            this.boardChanged();
          }
          return result;
        }
        case "projectNote.refineUpdate": {
          const result = await this.updateTicketFromRefinement(input.payload);
          if (result.ok) {
            this.notesChanged(String(input.payload.projectId));
            this.boardChanged();
          }
          return result;
        }
        case "project.integration.save": {
          const result = await this.saveProjectIntegration(input.payload);
          if (result.ok) {
            this.projectsChanged();
            this.boardChanged();
          }
          return result;
        }
        case "project.integration.delete": {
          const result = await this.removeProjectIntegration(input.payload);
          if (result.ok) {
            this.projectsChanged();
            this.boardChanged();
          }
          return result;
        }
        case "project.integration.sync":
          return await this.syncProjectIntegrations(input.payload);
        case "project.application.save":
          return await this.saveProjectApplication(input.payload);
        case "project.routing.save":
          return await this.saveProjectRouting(input.payload);
        case "config.value.save":
          return await this.storeConfigurationValue(input.payload.requestId, input.payload.value, input.payload.scope, actorId);
        case "config.value.revoke":
          return await this.revokeConfigurationValue(input.payload.requestId);
        case "project.mcp.save":
          return await this.saveProjectMcp(input.payload);
        case "project.mcp.remove":
          return await this.removeProjectMcp(input.payload);
        case "project.mcp.credential":
          return await this.requestProjectMcpCredential(input.payload);
        case "project.mcp.oauth.start":
          return await this.startProjectMcpOAuth(input.payload);
        case "project.mcp.oauth.disconnect":
          return await this.disconnectProjectMcpOAuth(input.payload);
        case "project.importConductor":
          return await this.importConductorProjects(input.payload);
        case "project.syncConductor":
          return await this.resyncConductorWorkspaces(input.payload);
        case "design.ticket.start": {
          const startedTicket = await startDesignTicket(this.db, input.payload, this.designStageExecution());
          if (!startedTicket.ok) return { ok: false, error: startedTicket.error };
          this.boardChanged();
          return { ok: true, result: { review: startedTicket.review, version: startedTicket.version } };
        }
        case "design.review.start": {
          const started = await startDesignReview(this.db, input.payload, this.designStageExecution());
          if (!started.ok) return { ok: false, error: started.error };
          this.boardChanged();
          return { ok: true, result: { review: started.review } };
        }
        case "design.stage.run": {
          const run = await runDesignStage(this.db, input.payload, this.designStageExecution());
          if (!run.ok) return { ok: false, error: run.error };
          if (run.contactedBoard) {
            this.boardChanged();
            this.projectsChanged();
          }
          return { ok: true, result: { review: run.review, version: run.version } };
        }
        case "design.count.set": {
          const changed = await setDesignCount(this.db, input.payload);
          if (!changed.ok) return { ok: false, error: changed.error };
          return { ok: true, result: { review: changed.review } };
        }
        case "design.direction.decide": {
          const decided = await decideDesignDirection(this.db, input.payload, actorId);
          if (!decided.ok) return { ok: false, error: decided.error };
          return { ok: true, result: { review: decided.review } };
        }
        case "design.prototype.run": {
          const prototyped = await runDesignPrototype(
            this.db,
            input.payload,
            this.designStageExecution(),
          );
          if (!prototyped.ok) return { ok: false, error: prototyped.error };
          if (prototyped.contactedBoard) {
            this.boardChanged();
            this.projectsChanged();
          }
          return { ok: true, result: { review: prototyped.review, version: prototyped.version } };
        }
        case "design.message.send": {
          if (this.chat) {
            const { reviewId, text, attachments, harness, model, profileId } = input.payload;
            return await this.viaChat((engine) =>
              engine.send({ surface: "design", id: reviewId }, { text, attachments, ...(harness ? { adapter: harness } : {}), ...(model ? { model } : {}), ...(profileId ? { profileId } : {}), actorId }),
            );
          }
          return await this.sendDesignMessageNow(input.payload);
        }
        case "design.design.pick": {
          const picked = await pickDesignOption(this.db, input.payload, actorId);
          if (!picked.ok) return { ok: false, error: picked.error };
          this.boardChanged();
          this.projectsChanged();
          return { ok: true, result: { review: picked.review } };
        }
        case "design.gate.decide": {
          const decided = await decideDesignGate(this.db, input.payload, actorId);
          if (!decided.ok) return { ok: false, error: decided.error };
          let review = decided.review;
          let continuationError: string | undefined;
          if (this.designExecution.enqueue && review && review.status !== "handed_off") {
            const stage = input.payload.decision === "rejected"
              ? review.versions.find(v => v.id === input.payload.versionId)?.stage
              : review.nextStage;
            if (stage) {
              const continued = await runDesignStage(this.db, {
                reviewId: review.id, stage,
                ...designHarnessFields(input.payload),
                notes: input.payload.decision === "rejected" ? input.payload.note : "",
              }, this.designStageExecution());
              if (continued.ok) review = continued.review;
              else continuationError = continued.error;
            }
          }
          this.boardChanged();
          return { ok: true, result: { review, ...(continuationError ? { continuationError } : {}) } };
        }
        case "app.settings.update":
          return await this.saveSettings(input.payload);
        case "app.update":
          return await this.applyAppUpdate();
        case "plugin.install": {
          // With a runtime, the source is fetched first so the stored manifest
          // is the one the code at that revision carries.
          const manifest = this.plugins ? await this.plugins.prepare(input.payload) : input.payload.manifest;
          if (!manifest) return { ok: false, error: "This control plane cannot fetch a plugin from a source" };
          if (unapprovedPermissions(manifest, input.payload.approve).includes(PERMISSION_WORKER_EXECUTE)) {
            return {
              ok: false,
              error: `"${manifest.name}" runs its own programs on your worker computers. Install it again with that allowed if you trust where it comes from.`,
            };
          }
          return await this.pluginsChanged(await installPlugin(this.db, manifest));
        }
        case "plugin.enable":
          return await this.pluginsChanged(await setPluginEnabled(this.db, input.payload.pluginId, true));
        case "plugin.disable":
          return await this.pluginsChanged(await setPluginEnabled(this.db, input.payload.pluginId, false));
        case "plugin.uninstall": {
          const result = await uninstallPlugin(this.db, input.payload.pluginId);
          if (result.ok) await this.plugins?.forget(input.payload.pluginId);
          return await this.pluginsChanged(result);
        }
        case "layout.save":
          return this.workspaceChanged(await saveLayout(this.db, input.payload.layout, input.payload.revision));
        case "layout.reset":
          return this.workspaceChanged(await resetLayout(this.db));
        case "sandbox.install": {
          if (!this.hub) return { ok: false, error: "No runtime is attached to install OpenShell" };
          const installed = await this.hub.installSandbox(input.payload.runtimeId);
          if (!installed.ok) return { ok: false, error: installed.detail };
          return { ok: true, result: { message: installed.detail } };
        }
        case "harness.profile.import":
          return await this.importHarnessProfile(input.payload);
        case "harness.profile.create": {
          const created = await createProfile(this.db, {
            harnessId: input.payload.harnessId,
            name: input.payload.name,
            settings: input.payload.settings,
          });
          if (!created.ok) return { ok: false, error: created.error ?? "Could not create the profile" };
          return { ok: true, result: { profile: created.profile } };
        }
        case "harness.profile.update": {
          const updated = await updateSettings(this.db, input.payload.profileId, input.payload.settings);
          if (!updated.ok) return { ok: false, error: updated.error ?? "Could not save settings" };
          return { ok: true, result: { profile: updated.profile } };
        }
        case "harness.profile.delete": {
          const removed = await deleteProfile(this.db, input.payload.profileId);
          return removed ? { ok: true, result: { profileId: input.payload.profileId } } : { ok: false, error: "Unknown profile" };
        }
        case "harness.vault.save": {
          const saved = await saveVault(this.db, {
            recoveryWrap: input.payload.recoveryWrap,
            recipients: input.payload.recipients,
          });
          if (saved.ok) void this.hub?.pushVault().catch(() => undefined);
          return saved.ok ? { ok: true, result: { vault: saved.vault } } : { ok: false, error: saved.error };
        }
        case "harness.vault.rewrap": {
          const saved = await rewrapVault(this.db, { recipients: input.payload.recipients });
          if (saved.ok) void this.hub?.pushVault().catch(() => undefined);
          return saved.ok ? { ok: true, result: { vault: saved.vault } } : { ok: false, error: saved.error };
        }
        case "harness.credential.save": {
          const saved = await saveCredential(this.db, {
            profileId: input.payload.profileId,
            kind: input.payload.kind,
            ciphertext: input.payload.ciphertext,
          });
          if (saved.ok) void this.hub?.pushVault().catch(() => undefined);
          return saved.ok
            ? { ok: true, result: { credential: saved.credential } }
            : { ok: false, error: saved.error };
        }
        case "harness.vault.rotate": {
          const rotated = await rotateVault(this.db, {
            recoveryWrap: input.payload.recoveryWrap,
            recipients: input.payload.recipients,
            credentials: input.payload.credentials,
            brokerAccounts: input.payload.brokerAccounts,
            accessGrants: input.payload.accessGrants,
            projectFiles: input.payload.projectFiles,
          });
          if (rotated.ok) void this.hub?.pushVault().catch(() => undefined);
          return rotated.ok
            ? { ok: true, result: { vault: rotated.vault } }
            : { ok: false, error: rotated.error };
        }
        case "device.register": {
          const registered = await registerClientDevice(this.db, {
            name: input.payload.name,
            host: input.payload.host,
            os: input.payload.os,
            arch: input.payload.arch,
            machineId: input.payload.machineId,
            publicKey: input.payload.publicKey,
            actorId: "local-user",
          });
          return registered.ok
            ? { ok: true, result: { device: registered.device } }
            : { ok: false, error: registered.error };
        }
        case "harness.install": {
          if (!this.hub) return { ok: false, error: "No runtime is attached to install the harness on" };
          const installed = await this.hub.installHarness(input.payload.runtimeId, input.payload.harnessId);
          if (!installed.ok) return { ok: false, error: installed.detail };
          return { ok: true, result: { message: installed.detail } };
        }
        case "harness.models.refresh": {
          if (!this.hub) return { ok: false, error: "No runtime is attached to refresh harness models" };
          const refreshed = await this.hub.refreshModels(input.payload.harnessId, input.payload.runtimeId);
          if (!refreshed.ok) return { ok: false, error: refreshed.detail };
          return { ok: true, result: { message: refreshed.detail || "Model list refreshed." } };
        }
        default:
          return { ok: false, error: `Unhandled command: ${(input as any).type}` };
      }
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  /**
   * The forge git credential of a live run's own repository, as it is now,
   * sealed to the key of the runtime that holds the lease. The run token is
   * the authority: it names no repository, so it reaches only its own.
   */
  async forgeAccessForRun(rawToken: string | undefined): Promise<{ ok: true; access: SealedBoxEnvelope } | { ok: false; error: string }> {
    const active = await this.activeRunForToken(rawToken, "This run already finished; its token no longer renews a forge credential");
    if (!active.ok) return active;
    const repo = active.ws.repo_id ? await this.db.one<Row>(`select remote_url from repos where id = $1`, [active.ws.repo_id]) : null;
    const url = typeof repo?.remote_url === "string" ? repo.remote_url.trim() : "";
    if (!url) return { ok: false, error: "This run's workstream has no repository on a forge" };
    const runtime = await this.db.one<Row>(`select public_key from runtimes where id = $1`, [active.lease.runtime_id]);
    const access = await sealedForgeAccess(url, runtime?.public_key ? String(runtime.public_key) : null);
    if (!access) {
      const provider = await providerForRemote(url);
      return { ok: false, error: `The control plane has no ${provider.label} credential it can hand this computer. Reconnect ${provider.label}, then retry.` };
    }
    return { ok: true, access };
  }

  /** Who holds a workstream's unpushed commits, or null. */
  private async runtimeName(runtimeId: string): Promise<string> {
    const runtime = await this.db.one<Row>(`select name from runtimes where id = $1`, [runtimeId]);
    return String(runtime?.name ?? runtimeId);
  }

  /** Record who holds the workstream's unpushed commits after a run ended, and say so when that changed. */
  private async recordUnpushedWork(ws: Row, next: UnpushedWork | null, actorId = "worker"): Promise<void> {
    const current = unpushedWorkOf(ws);
    if (current?.runtimeId === next?.runtimeId && current?.sha === next?.sha && current?.refused === next?.refused) return;
    const event: EventInput = next
      ? {
          type: "workstream.unpushed.held",
          payload: {
            runtimeId: next.runtimeId,
            runtimeName: await this.runtimeName(next.runtimeId),
            sha: next.sha,
            ...(next.refused ? { refused: { kind: next.refused } } : {}),
          },
        }
      : { type: "workstream.unpushed.cleared", payload: { reason: "pushed", runtimeName: await this.runtimeName(current!.runtimeId), sha: current!.sha } };
    await this.store.append(ws.id, [event], actorId);
  }

  /**
   * Push commits the forge refused once more, after the cause was fixed. The
   * refusal is lifted and a waiting run may lease; with none waiting, the
   * failed run is retried so the push happens without a new message.
   */
  private async retryUnpushed(workstreamId: string, actorId: string): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };
    const held = unpushedWorkOf(ws);
    if (!held?.refused) return { ok: false, error: "No push of this workstream is waiting to be retried" };
    await this.recordUnpushedWork(ws, { ...held, refused: null }, actorId);
    const waiting = await this.db.one<Row>(`select id from runs where workstream_id = $1 and status = 'queued' limit 1`, [workstreamId]);
    let started = false;
    if (waiting) {
      await this.db.rows(`update runs set waiting = null where workstream_id = $1 and status = 'queued'`, [workstreamId]);
      this.hub?.wake();
    } else {
      const last = await this.db.one<Row>(`select id, status from runs where workstream_id = $1 order by created_at desc limit 1`, [workstreamId]);
      if (last && (last.status === "failed" || last.status === "cancelled")) {
        const retried = await this.retryTask(String(last.id), actorId);
        if (!retried.ok) return retried;
        started = true;
      }
    }
    const runtimeName = await this.runtimeName(held.runtimeId);
    return { ok: true, result: { workstreamId, runtimeName, sha: held.sha, message: unpushedRetriedMessage(runtimeName, held.sha, started || Boolean(waiting)) } };
  }

  /**
   * Give up the commits one computer holds unpushed. Nothing expires them:
   * only this, or that computer pushing them, lets the workstream run elsewhere.
   */
  private async discardUnpushed(workstreamId: string, actorId: string): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };
    const held = unpushedWorkOf(ws);
    if (!held) return { ok: false, error: "No computer holds unpushed commits of this workstream" };
    const runtimeName = await this.runtimeName(held.runtimeId);
    await this.db.rows(`update runs set waiting = null where workstream_id = $1 and status = 'queued'`, [workstreamId]);
    await this.store.append(
      workstreamId,
      [{ type: "workstream.unpushed.cleared", payload: { reason: "discarded", runtimeName, sha: held.sha } }],
      actorId,
    );
    this.hub?.wake();
    return { ok: true, result: { workstreamId, runtimeName, sha: held.sha, message: unpushedDiscardedMessage(runtimeName, held.sha) } };
  }

  /** The active lease, run and workstream a run-scoped tool token belongs to. */
  private async activeRunForToken(
    rawToken: string | undefined,
    finishedError: string,
  ): Promise<{ ok: true; lease: Row; run: Row; ws: Row } | { ok: false; error: string }> {
    const token = String(rawToken ?? "").trim();
    if (!token) return { ok: false, error: "Missing run token" };

    const lease = await this.db.one<Row>(
      `select * from leases
        where tool_token = $1 and status = 'active' and expires_at > now()
        order by created_at desc limit 1`,
      [token],
    );
    if (!lease) return { ok: false, error: "This run token is invalid or expired" };

    const run = await this.db.one<Row>(`select * from runs where id = $1`, [lease.run_id]);
    if (!run) return { ok: false, error: "The run for this token no longer exists" };
    if (!runIsLive(run.status)) return { ok: false, error: finishedError };

    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [run.workstream_id]);
    if (!ws) return { ok: false, error: "Unknown workstream" };
    return { ok: true, lease, run, ws };
  }

  /**
   * Who a run token belongs to when a harness asks for a tool approval: an
   * engineering run on its workstream, a design turn on its review, or a PM,
   * breakout or canvas turn on its conversation (the token is on the turn).
   * All read the same project policy and the same `approvals` rows; only where
   * the card is shown differs.
   */
  private async toolApprovalRequester(
    rawToken: string | undefined,
    finishedError: string,
  ): Promise<{ ok: true; requester: ToolApprovalRequester } | { ok: false; error: string }> {
    const access = await this.activeRunForToken(rawToken, finishedError);
    if (access.ok) {
      const { run, ws } = access;
      return {
        ok: true,
        requester: { runId: String(run.id), projectId: String(ws.project_id), workstreamId: String(ws.id), reviewId: null, taskId: run.task_id ?? null },
      };
    }
    const token = String(rawToken ?? "").trim();
    const turn = token
      ? await this.db.one<Row>(
          `select t.id, t.chat_id, t.surface, t.status, coalesce(r.project_id, c.project_id) as project_id from chat_turns t
             left join design_reviews r on t.surface = 'design' and r.id = t.chat_id
             left join planning_conversations c on t.surface <> 'design' and c.id = t.chat_id
            where (t.surface = 'design' or t.surface = any($2::text[])) and t.token = $1 and coalesce(r.project_id, c.project_id) is not null
            order by t.created_at desc limit 1`,
          [token, PLANNING_SURFACES],
        )
      : null;
    if (!turn) return access;
    if (turn.status !== "running") return { ok: false, error: finishedError };
    const projectId = String(turn.project_id);
    if (isApprovalChatSurface(turn.surface)) {
      return {
        ok: true,
        requester: { runId: String(turn.id), projectId, workstreamId: null, reviewId: null, taskId: null, chat: { surface: turn.surface, id: String(turn.chat_id), projectId } },
      };
    }
    return {
      ok: true,
      requester: { runId: String(turn.id), projectId, workstreamId: null, reviewId: String(turn.chat_id), taskId: null },
    };
  }

  /** Record approval events where the asking run's conversation is: its workstream, its design review, or its canvas chat. */
  private async appendApprovalEvents(
    where: { workstreamId: string | null; reviewId: string | null; runId: string | null; chat?: ApprovalChat | null },
    events: EventInput[],
    actorId: string,
  ): Promise<void> {
    if (where.workstreamId) {
      await this.store.append(where.workstreamId, events, actorId);
      return;
    }
    if (where.chat) {
      for (const event of events) {
        await this.store.appendChat({ surface: where.chat.surface, id: where.chat.id }, where.runId, event.type, event.payload as Record<string, unknown>, { actorId });
      }
      this.store.bus.emit("message", { kind: "planning", projectId: where.chat.projectId, conversationId: where.chat.id });
      return;
    }
    if (!where.reviewId) return;
    for (const event of events) {
      await this.store.appendChat({ surface: "design", id: where.reviewId }, where.runId, event.type, event.payload as Record<string, unknown>, { actorId });
    }
    this.store.bus.emit("message", { kind: "design" });
  }

  /**
   * A harness asks whether it may run a tool call (a shell command, a fetch).
   *
   * Calls covered by the project's policy (`toolApprovalPolicy`: the default
   * rules, the operator's playbook commands and "always allow"), and every call
   * in a project that auto-approves, are allowed at once. Anything else becomes
   * a `tool` approval the user decides in the app; the harness hook polls
   * `toolApprovalStatus` meanwhile.
   *
   * A rule is decided once per run: a call whose rule is already waiting shares
   * that approval, one the user approved in this run is allowed, and one they
   * denied is answered again without a new card, naming the missing grant.
   *
   * An intercepted GitHub operation (`GITHUB_INTERCEPTS`) is decided before
   * any of that: a platform-tracked one is refused with the platform's way to
   * do it, and an approval-gated one always asks, whatever auto-approve and
   * the project's rules say.
   */
  async requestToolApproval(input: {
    token?: string;
    tool?: unknown;
    input?: unknown;
  }): Promise<CommandResult> {
    const access = await this.toolApprovalRequester(input.token, "The run has already finished; it cannot run tools");
    if (!access.ok) return access;
    const { requester } = access;

    const tool = typeof input.tool === "string" ? input.tool.trim().slice(0, 120) : "";
    if (!tool) return { ok: false, error: "A tool name is required" };
    const toolInput =
      input.input && typeof input.input === "object" && !Array.isArray(input.input)
        ? (input.input as Record<string, unknown>)
        : {};
    const subject = toolApprovalSubject(tool, toolInput);
    const allow = { ok: true, result: { decision: "allow" satisfies ToolApprovalDecision } } as const;

    if (subject.intercept?.handling === "platform") {
      return {
        ok: true,
        result: { decision: "deny" satisfies ToolApprovalDecision, message: githubPlatformMessage(subject.intercept) },
      };
    }
    if (subject.intercept?.handling === "approval") {
      return this.askToolApproval(
        requester,
        { tool, rule: null, input: toolInput, alwaysAsk: true, operation: subject.intercept.operation },
        subject.summary,
        `${subject.detail}\n\n${githubApprovalReach(subject.intercept)}`,
      );
    }

    const project = await this.db.one<Row>(`select configuration from projects where id = $1`, [requester.projectId]);
    const policy = await toolApprovalPolicy(this.db, requester.projectId, await effectiveConfiguration(this.db, project?.configuration));
    if (policy.autoApprove) return allow;
    if (toolApprovalAllowed(subject, policy.rules.map((entry) => entry.rule))) return allow;

    if (subject.rule) {
      // A call auto-approve released was never the user's decision, so it
      // stops holding once auto-approve is off.
      const earlier = await this.db.one<Row>(
        `select id, status, note from approvals
          where run_id = $1 and action = 'tool' and scope->>'rule' = $2
            and not (status = 'approved' and note is not distinct from $3)
          order by (status = 'pending') desc, requested_at desc limit 1`,
        [requester.runId, subject.rule, AUTO_APPROVED_NOTE],
      );
      if (earlier?.status === "pending") {
        return { ok: true, result: { decision: "pending" satisfies ToolApprovalDecision, approvalId: String(earlier.id) } };
      }
      if (earlier?.status === "approved") return allow;
      if (earlier?.status === "denied") {
        return {
          ok: true,
          result: {
            decision: "deny" satisfies ToolApprovalDecision,
            message: toolDenialMessage(subject.rule, { note: earlier.note, repeated: true }),
          },
        };
      }
    }

    return this.askToolApproval(
      requester,
      { tool, rule: subject.rule, input: toolInput },
      subject.summary,
      `${subject.detail}\n\n${toolApprovalReach(subject.rule)}`,
    );
  }

  /** Record a pending `tool` approval and tell the workstream; the harness hook polls its status. */
  private async askToolApproval(
    requester: ToolApprovalRequester,
    scope: Record<string, unknown>,
    title: string,
    detail: string,
  ): Promise<CommandResult> {
    const approvalId = newId("apv");
    await this.db.rows(
      `insert into approvals (id, workstream_id, review_id, task_id, run_id, action, scope, status)
       values ($1,$2,$3,$4,$5,'tool',$6::jsonb,'pending')`,
      [approvalId, requester.workstreamId, requester.reviewId, requester.taskId, requester.runId, JSON.stringify(requester.chat ? { ...scope, chat: requester.chat } : scope)],
    );
    await this.appendApprovalEvents(
      requester,
      [
        {
          type: "approval.requested",
          payload: {
            approvalId,
            runId: requester.runId,
            action: "tool",
            title,
            detail,
            severity: "normal",
            scope,
          },
        },
      ],
      "worker",
    );
    return { ok: true, result: { decision: "pending" satisfies ToolApprovalDecision, approvalId } };
  }

  /**
   * The agent's tools for an external environment: propose an identity, read
   * through a retained grant, and ask to write. The credential is delivered
   * only by `read`, and only to the runtime holding this run's lease.
   */
  async accessTool(input: { token?: string; op: string; body: Record<string, unknown> }): Promise<AccessToolResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished");
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const accessRun: AccessRun = {
      workstreamId: String(ws.id),
      runId: String(run.id),
      taskId: run.task_id ? String(run.task_id) : null,
      projectId: String(ws.project_id),
      runtimeId: lease.runtime_id ? String(lease.runtime_id) : null,
    };
    const ctx = { db: this.db, store: this.store };
    const { body } = input;
    const wrap = (result: { ok: boolean; error?: string; needsYou?: string } & Record<string, unknown>): AccessToolResult => {
      if (!result.ok) return { ok: false, error: result.error, needsYou: result.needsYou };
      const { ok: _ok, ...rest } = result;
      return { ok: true, result: rest };
    };
    switch (input.op) {
      case "propose":
        return wrap(await proposeAccess(ctx, accessRun, body as never));
      case "read":
        return wrap(await readAccess(ctx, accessRun, body));
      case "write":
        return wrap(await requestWrite(ctx, accessRun, body));
      case "write-status":
        return wrap(await writeStatus(ctx, accessRun, String(body.approvalId ?? "")));
      case "write-authorize":
        return wrap(await authorizeWrite(ctx, accessRun, String(body.approvalId ?? "")));
      case "write-complete":
        return wrap(await completeWrite(ctx, accessRun, String(body.approvalId ?? ""), body.result));
      default:
        return { ok: false, error: `Unknown access operation: ${input.op}` };
    }
  }

  /**
   * The agent's investigation tool (`autopilot investigate …`): targets,
   * requests, reads, commands and watches on the user's computers, decided
   * by the permission rules and run through the worker there.
   */
  async investigateTool(input: { token?: string; op: string; body: Record<string, unknown> }): Promise<AccessToolResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished");
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const denied = await this.verifyRunToolAccess(lease, "investigate", String(ws.project_id));
    if (denied) return denied;
    const who = {
      workstreamId: String(ws.id),
      runId: String(run.id),
      taskId: run.task_id ? String(run.task_id) : null,
      projectId: String(ws.project_id),
      runtimeId: lease.runtime_id ? String(lease.runtime_id) : null,
    };
    const inv = this.investigations;
    const { body } = input;
    let result: { ok: boolean; error?: string; needsYou?: string } & Record<string, unknown>;
    switch (input.op) {
      case "targets":
        result = await inv.targets(who);
        break;
      case "request":
        result = await inv.request(who, body);
        if (ws.project_task_id) await noteAccessRequest(this.db, String(ws.project_task_id), who.workstreamId, accessRequestLine(body, result));
        break;
      case "propose":
        result = await inv.propose(who, body);
        if (ws.project_task_id) await noteAccessRequest(this.db, String(ws.project_task_id), who.workstreamId, accessRequestLine({ ...body, kind: "identity" }, result));
        break;
      case "status":
        result = await inv.status(who, String(body.approvalId ?? ""));
        break;
      case "run":
        result = await inv.run(who, body);
        break;
      case "read":
        result = await inv.read(who, body);
        break;
      case "watch":
        result = await inv.watch(who, body);
        break;
      case "output":
        result = inv.output(who, body);
        break;
      case "stop":
        result = await inv.stopWatch(String(body.watchId ?? ""), "agent", who.workstreamId);
        break;
      case "note":
        return this.recordInvestigationNoteTool(ws, String(run.id), body);
      default:
        return { ok: false, error: `Unknown investigate operation: ${input.op}` };
    }
    if (!result.ok) return { ok: false, error: result.error, ...(result.needsYou ? { needsYou: result.needsYou } : {}) };
    const { ok: _ok, ...rest } = result;
    return { ok: true, result: rest };
  }

  /**
   * `autopilot desktop <op>`: the run's virtual desktop, on the computer the
   * run is on. Offered only when the project turned it on (opt-in, off by default).
   */
  async desktopTool(input: { token?: string; op: string; body: Record<string, unknown> }): Promise<AccessToolResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished; its virtual desktop was deleted with it");
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const denied = await this.verifyRunToolAccess(lease, "desktop", String(ws.project_id));
    if (denied) return denied;
    const hub = this.hub as (RuntimeSink & Partial<DesktopHub>) | null;
    return desktopTool(
      this.db,
      hub && typeof hub.desktopExec === "function" ? (hub as unknown as DesktopHub) : null,
      { projectId: String(ws.project_id), runId: String(run.id), runtimeId: lease.runtime_id ? String(lease.runtime_id) : null },
      input.op,
      input.body,
    );
  }

  /**
   * `autopilot investigate note`: a repeat report's investigation run writes
   * why the earlier fixes didn't hold on the ticket. It lands on the ticket
   * and in the run's conversation; the engineering run starts once this run
   * ends (`completeRun`).
   */
  private async recordInvestigationNoteTool(ws: Row, runId: string, body: Record<string, unknown>): Promise<AccessToolResult> {
    const recorded = await recordInvestigationNote(
      this.db,
      { projectTaskId: ws.project_task_id ?? null, workstreamId: String(ws.id), runId },
      body,
    );
    if (!recorded.ok) return { ok: false, error: recorded.error };
    await this.store.append(String(ws.id), [{ type: "run.progress", payload: { runId, message: recorded.message } }], "worker");
    this.boardChanged();
    return { ok: true, result: { status: recorded.investigation.status, message: recorded.next } };
  }

  /**
   * A repeat report's investigation run has ended with its note on the
   * ticket: close it and start the engineering run through the ordinary start
   * path, which briefs it with the note. A start that fails is said in the
   * investigation workstream, which then stays open so the user can act.
   */
  private async handOffInvestigation(run: Row, ws: Row): Promise<void> {
    const actorId = "system:investigation";
    await this.setArchived(String(ws.id), true, actorId, "closed after its investigation");
    const result = await this.startProjectTask(String(ws.project_task_id), actorId, "investigation", { replacesWorker: true });
    const fields = (result.ok ? result.result : {}) as Record<string, unknown>;
    const error = !result.ok
      ? (result.error ?? "the ticket could not be started")
      : typeof fields.workstreamId === "string" || typeof fields.approvalId === "string"
        ? null
        : String(fields.startError ?? fields.startMessage ?? "the ticket could not be started");
    if (error) await this.setArchived(String(ws.id), false, actorId);
    const message = error
      ? `The investigation is on the ticket, but the engineering run could not start: ${error}`
      : "The investigation is on the ticket. The engineering run starts from it.";
    await this.store.append(String(ws.id), [{ type: "run.progress", payload: { runId: String(run.id), message } }], "system");
    this.boardChanged();
  }

  /** The decision on a tool approval, for the harness hook that is waiting on it. */
  async toolApprovalStatus(input: { token?: string; approvalId?: string }): Promise<CommandResult> {
    const access = await this.toolApprovalRequester(input.token, "The run has already finished");
    if (!access.ok) return access;
    const approval = await this.db.one<Row>(
      `select status, note, scope->>'rule' as rule from approvals where id = $1 and run_id = $2 and action = 'tool'`,
      [String(input.approvalId ?? ""), access.requester.runId],
    );
    if (!approval) return { ok: false, error: "Unknown approval" };
    const decision: ToolApprovalDecision =
      approval.status === "approved" ? "allow" : approval.status === "denied" ? "deny" : "pending";
    const message = decision === "deny" ? toolDenialMessage(approval.rule ?? null, { note: approval.note }) : undefined;
    return { ok: true, result: { decision, note: approval.note ?? undefined, ...(message ? { message } : {}) } };
  }

  /**
   * A run-scoped tool call is allowed only while the shared library still
   * grants it. The version is the lease pin, but revocation is live: taking
   * access away stops the next call on an already-running worker.
   *
   * Leases created before the library have no pinned rows; they keep the old
   * token-only behaviour so an in-flight run is not cut off by an upgrade.
   */
  /**
   * The engineering agent's discovery record (`autopilot discovery record`).
   *
   * It lands on the ticket and in the run's conversation. A split leaves the
   * ticket waiting on the user and the agent is told to stop; the
   * pull-request tool refuses while the decision is open. A block asks the
   * user for the access it names, and options ask them to choose an
   * approach: either opens an approval on the run and answers "pending", and
   * the agent's command waits on `discoveryAccessStatus` with the run still
   * open.
   */
  async recordDiscoveryTool(input: { token?: string; input?: unknown }): Promise<CommandResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished; it cannot record discovery");
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const denied = await this.verifyRunToolAccess(lease, "discovery.record", String(ws.project_id));
    if (denied) return denied;
    // A run that can request access must have asked before it records a block.
    const canAsk = !(await this.verifyRunToolAccess(lease, "investigate", String(ws.project_id)));
    const recorded = await recordDiscovery(this.db, ws.project_task_id ?? null, String(ws.id), input.input, { canAsk });
    if (!recorded.ok) return { ok: false, error: recorded.error };
    const projectTaskId = String(ws.project_task_id);
    const events: EventInput[] = [];
    let approvalId: string | null = null;
    const asks =
      recorded.discovery.status === "blocked"
        ? { action: DISCOVERY_ACCESS_ACTION, request: discoveryAccessRequest(projectTaskId, recorded.discovery), waiting: discoveryAccessWaiting }
        : recorded.discovery.status === "options_proposed"
          ? { action: DISCOVERY_CHOICE_ACTION, request: discoveryChoiceRequest(projectTaskId, recorded.discovery), waiting: discoveryChoiceWaiting }
          : null;
    if (asks) {
      approvalId = newId("apv");
      const { request } = asks;
      await this.db.rows(
        `insert into approvals (id, workstream_id, task_id, run_id, action, scope, status)
         values ($1,$2,$3,$4,$5,$6::jsonb,'pending')`,
        [approvalId, String(ws.id), run.task_id ?? null, String(run.id), asks.action, JSON.stringify(request.scope)],
      );
      events.push({
        type: "approval.requested",
        payload: {
          approvalId,
          runId: String(run.id),
          action: asks.action,
          title: request.title,
          detail: request.detail,
          severity: "normal",
          scope: request.scope,
        },
      });
    }
    events.unshift({
      type: "discovery.recorded",
      payload: {
        projectTaskId,
        status: recorded.discovery.status,
        message: recorded.message,
        ...(approvalId ? { approvalId } : {}),
      },
    });
    await this.store.append(String(ws.id), events, "worker");
    this.boardChanged();
    if (approvalId && asks) {
      return {
        ok: true,
        result: {
          status: recorded.discovery.status,
          decision: "pending",
          approvalId,
          message: `${recorded.next} ${asks.waiting(approvalId)}`,
        },
      };
    }
    return { ok: true, result: { status: recorded.discovery.status, message: recorded.next } };
  }

  /**
   * `autopilot discovery wait`: the user's answer to the run's access
   * request or choice of approach, for the agent's command that holds the run
   * open on it. `decision` speaks the tool-approval words (pending, allow,
   * deny) and `message` is what the agent reads.
   */
  async discoveryAccessStatus(input: { token?: string; approvalId?: unknown }): Promise<CommandResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished");
    if (!access.ok) return access;
    const approval = await this.db.one<Row>(
      `select status, note, action, scope->>'projectTaskId' as project_task_id from approvals
        where id = $1 and run_id = $2 and action in ($3, $4)`,
      [String(input.approvalId ?? ""), String(access.run.id), DISCOVERY_ACCESS_ACTION, DISCOVERY_CHOICE_ACTION],
    );
    if (!approval) return { ok: false, error: "Unknown access request" };
    const approvalId = String(input.approvalId);
    const choice = approval.action === DISCOVERY_CHOICE_ACTION;
    if (approval.status === "pending") {
      const message = choice ? discoveryChoiceWaiting(approvalId) : discoveryAccessWaiting(approvalId);
      return { ok: true, result: { decision: "pending" satisfies ToolApprovalDecision, approvalId, message } };
    }
    const decided = approval.status === "approved" ? "approved" : "denied";
    const task = choice && approval.project_task_id
      ? await this.db.one<Row>(`select * from project_tasks where id = $1`, [approval.project_task_id])
      : null;
    return {
      ok: true,
      result: {
        decision: (decided === "approved" ? "allow" : "deny") satisfies ToolApprovalDecision,
        approvalId,
        note: approval.note ?? undefined,
        message: choice
          ? discoveryChoiceAnswer(task ? discoveryFromRow(task) : null, decided, approval.note)
          : discoveryAccessAnswer(decided, approval.note),
      },
    };
  }

  /**
   * The user chose among discovery's options (or wrote their own approach).
   * The choice settles discovery on the ticket; while the run waits, its
   * command prints it to the agent. When the run has ended without it, the
   * choice is sent to the workstream as the user's message, which continues
   * the work on it.
   */
  private async answerDiscoveryChoice(
    approval: Row,
    decision: "approved" | "denied",
    note: string | undefined,
    option: number | undefined,
    actorId: string,
  ): Promise<CommandResult> {
    const approvalId = String(approval.id);
    const workstreamId = String(approval.workstream_id);
    const scope = (typeof approval.scope === "string" ? JSON.parse(approval.scope) : approval.scope) ?? {};
    const projectTaskId = typeof scope.projectTaskId === "string" ? scope.projectTaskId : null;
    if (!projectTaskId) return { ok: false, error: "This choice names no ticket" };
    const text = note?.trim() || undefined;
    const events: EventInput[] = [];
    let chosen: string | null = null;
    if (decision === "approved") {
      const result = await chooseDiscoveryOption(this.db, projectTaskId, { option: option ?? null, text: text ?? null }, actorId);
      if (!result.ok) return result;
      chosen = discoveryChoiceAnswer(result.discovery, "approved", text);
      events.push({ type: "discovery.recorded", payload: { projectTaskId, status: result.discovery.status, message: result.message } });
    }
    await this.db.rows(
      `update approvals set status = $2, note = $3, resolved_at = now(), resolved_by = $4 where id = $1`,
      [approvalId, decision, text ?? null, actorId],
    );
    events.unshift({
      type: "approval.resolved",
      payload: { approvalId, decision, ...(text ? { note: text } : {}), ...(option ? { option } : {}) },
    });
    await this.store.append(workstreamId, events, actorId);
    this.boardChanged();
    const run = approval.run_id ? await this.db.one<Row>(`select status from runs where id = $1`, [approval.run_id]) : null;
    if (!runIsLive(run?.status) && chosen) {
      const sent = await this.messageToWorkstream(workstreamId, chosen, actorId);
      if (!sent.ok) return sent;
    }
    return { ok: true };
  }

  /**
   * The user chose an approach on the ticket page. Wherever discovery ran,
   * the choice lands where the workstream's card would have sent it:
   *
   * - A run that recorded the options waits on its choice approval: the choice
   *   resolves that approval, so it reaches the same run (or, once that run
   *   ended, its workstream as the user's message).
   * - The separate Discovery step has no run waiting: the choice settles
   *   discovery on the ticket and engineering starts through the board's own
   *   start path, briefed with the chosen approach.
   */
  private async chooseProjectTaskDiscoveryOption(
    payload: CommandPayload<"projectTask.chooseDiscoveryOption">,
    actorId: string,
  ): Promise<CommandResult> {
    const text = payload.text?.trim() || undefined;
    const waiting = await this.db.one<Row>(
      `select * from approvals
        where action = $1 and status = 'pending' and scope->>'projectTaskId' = $2
        order by requested_at desc limit 1`,
      [DISCOVERY_CHOICE_ACTION, payload.taskId],
    );
    if (waiting) {
      const answered = await this.answerDiscoveryChoice(waiting, "approved", text, payload.option, actorId);
      return answered.ok ? { ok: true, result: { taskId: payload.taskId, workstreamId: String(waiting.workstream_id) } } : answered;
    }
    const chosen = await chooseDiscoveryOption(this.db, payload.taskId, { option: payload.option ?? null, text: text ?? null }, actorId);
    if (!chosen.ok) return chosen;
    const workstreamId = chosen.discovery.workstreamId;
    if (workstreamId) {
      // A run recorded these options but nothing waits on them any more: the
      // choice continues the work in that workstream, as the card would.
      await this.store.append(
        workstreamId,
        [{ type: "discovery.recorded", payload: { projectTaskId: payload.taskId, status: chosen.discovery.status, message: chosen.message } }],
        actorId,
      );
      this.boardChanged();
      const sent = await this.messageToWorkstream(workstreamId, discoveryChoiceAnswer(chosen.discovery, "approved", text), actorId);
      return sent.ok ? { ok: true, result: { taskId: payload.taskId, workstreamId } } : sent;
    }
    this.boardChanged();
    this.projectsChanged();
    // The person chose on discovery's result: the start goes straight to
    // engineering rather than offering the ticket to discovery again, which
    // would replace the choice with a fresh judgement.
    const start = await this.startProjectTask(payload.taskId, actorId, "discovery", { fromWorkflow: true });
    return { ok: true, result: { taskId: payload.taskId, ...(start.ok ? start.result : { startError: start.error }) } };
  }

  /**
   * The user answered an access request. While its run waits, the answer
   * goes to the agent: discovery opens again on that run (unless declined).
   * When the run has ended without it, an answer that gives the access is
   * sent to the workstream as the user's message, which continues the work.
   */
  private async answerDiscoveryAccess(
    approval: Row,
    decision: "approved" | "denied",
    note: string | undefined,
    actorId: string,
  ): Promise<CommandResult> {
    const approvalId = String(approval.id);
    const workstreamId = String(approval.workstream_id);
    const answer = note?.trim() || undefined;
    await this.db.rows(
      `update approvals set status = $2, note = $3, resolved_at = now(), resolved_by = $4 where id = $1`,
      [approvalId, decision, answer ?? null, actorId],
    );
    const events: EventInput[] = [{ type: "approval.resolved", payload: { approvalId, decision, ...(answer ? { note: answer } : {}) } }];
    const run = approval.run_id ? await this.db.one<Row>(`select status from runs where id = $1`, [approval.run_id]) : null;
    const live = runIsLive(run?.status);
    const scope = (typeof approval.scope === "string" ? JSON.parse(approval.scope) : approval.scope) ?? {};
    const projectTaskId = typeof scope.projectTaskId === "string" ? scope.projectTaskId : null;
    if (live && decision === "approved" && projectTaskId) {
      const reopened = await reopenDiscovery(this.db, projectTaskId, workstreamId);
      if (reopened) {
        events.push({
          type: "discovery.recorded",
          payload: { projectTaskId, status: reopened.status, message: "Discovery · You answered the access request. The agent continues." },
        });
      }
    }
    await this.store.append(workstreamId, events, actorId);
    this.boardChanged();
    if (!live && decision === "approved") {
      const sent = await this.messageToWorkstream(workstreamId, answer ?? "I've given the access you asked for. Continue.", actorId);
      if (!sent.ok) return sent;
    }
    return { ok: true };
  }

  /**
   * `autopilot status`: the run's own workstream as the platform recorded it,
   * the same state its brief was built from, so an agent checks rather than
   * assumes.
   */
  async workstreamStatusTool(input: { token?: string }): Promise<CommandResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished; it cannot read its state");
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const denied = await this.verifyRunToolAccess(lease, "workstream.status", String(ws.project_id));
    if (denied) return denied;
    const state = await loadWorkstreamState(this.db, String(ws.id), String(run.id));
    if (!state) return { ok: false, error: "Unknown workstream" };
    return { ok: true, result: { state, lines: workstreamStateLines(state) } };
  }

  /**
   * `autopilot repo switch`: the agent found its checkout is the wrong
   * repository of the project. The request is recorded on the run and applied
   * when the run ends (`completeRun`), so nothing from this checkout is pushed.
   */
  async switchRepoTool(input: { token?: string; input?: unknown }): Promise<CommandResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished; it cannot switch repository");
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const denied = await this.verifyRunToolAccess(lease, "repo.switch", String(ws.project_id));
    if (denied) return denied;
    const body = input.input && typeof input.input === "object" ? (input.input as Record<string, unknown>) : {};
    const repos = await projectRepos(this.db, String(ws.project_id));
    const checked = checkRepoSwitch(body, { repos, run, ws });
    if (!checked.ok) return checked;
    await saveRepoSwitch(this.db, String(run.id), checked.request);
    const from = checked.request.fromRepoName ? ` from ${checked.request.fromRepoName}` : "";
    await this.store.append(
      String(ws.id),
      [
        {
          type: "run.progress",
          payload: {
            runId: String(run.id),
            message: `Switching repository${from} to ${checked.request.repoName} when this run ends.${
              checked.request.reason ? ` Reason: ${checked.request.reason}` : ""
            }`,
          },
        },
      ],
      "worker",
    );
    return { ok: true, result: { repoId: checked.request.repoId, message: repoSwitchAccepted(checked.request) } };
  }

  /**
   * Apply a run's repository switch once it has ended: close the workstream in
   * the wrong repository and start the same work in the chosen one through the
   * ordinary start path. A failure to start is said in the old workstream,
   * which then stays open so the user can act.
   */
  private async applyRepoSwitch(run: Row, ws: Row, request: RepoSwitchRequest): Promise<void> {
    const actorId = "system:repo-switch";
    let started: { workstreamId?: string; error?: string };
    // The old workstream must not count as the ticket's live worker.
    await this.setArchived(String(ws.id), true, actorId, `moved to ${request.repoName}`);
    if (ws.project_task_id) {
      const ticket = await this.db.one<Row>(`select objective from project_tasks where id = $1`, [ws.project_task_id]);
      const result = await this.startProjectTask(String(ws.project_task_id), actorId, "repo_switch", {
        repoId: request.repoId,
        objective: repoSwitchObjective(String(ticket?.objective ?? ""), request),
        replacesWorker: true,
      });
      const fields = (result.ok ? result.result : {}) as Record<string, unknown>;
      started = !result.ok
        ? { error: result.error ?? "the ticket could not be started" }
        : typeof fields.workstreamId === "string"
          ? { workstreamId: fields.workstreamId }
          : { error: String(fields.error ?? fields.message ?? "the ticket could not be started") };
    } else {
      const task = await this.db.one<Row>(`select objective from tasks where id = $1`, [run.task_id]);
      const result = await this.createTask(
        {
          projectId: String(ws.project_id),
          title: String(ws.title ?? ""),
          objective: repoSwitchObjective(String(task?.objective ?? ws.objective ?? ""), request),
          repoId: request.repoId,
          ...(run.adapter ? { adapter: String(run.adapter) } : {}),
          ...(run.model ? { model: String(run.model) } : {}),
          ...(run.profile_id ? { profileId: String(run.profile_id) } : {}),
        },
        actorId,
      );
      const id = result.ok ? (result.result as Record<string, unknown> | undefined)?.workstreamId : undefined;
      started = typeof id === "string" ? { workstreamId: id } : { error: result.ok ? "no workstream was created" : (result.error ?? "the work could not be started") };
    }
    if (started.error) await this.setArchived(String(ws.id), false, actorId);
    await this.store.append(
      String(ws.id),
      [{ type: "run.progress", payload: { runId: String(run.id), message: repoSwitchMessage(request, started) } }],
      "system",
    );
    this.boardChanged();
  }

  /**
   * `autopilot playbook set`: an engineering run records how to run, test or
   * screenshot its project. It writes one command entry of that project's
   * playbook and nothing else, marked with the run that recorded it.
   */
  async recordPlaybookTool(input: { token?: string; input?: unknown }): Promise<CommandResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished; it cannot record a playbook entry");
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const denied = await this.verifyRunToolAccess(lease, "playbook.record", String(ws.project_id));
    if (denied) return denied;
    const project = await this.db.one<Row>(`select id, configuration from projects where id = $1`, [ws.project_id]);
    if (!project) return { ok: false, error: "Unknown project" };
    const body = input.input && typeof input.input === "object" ? (input.input as Record<string, unknown>) : {};
    const recorded = recordPlaybookEntry(project.configuration, body, {
      runId: String(run.id),
      workstreamId: String(ws.id),
      at: new Date().toISOString(),
    });
    if (!recorded.ok) return recorded;
    await this.db.rows(`update projects set configuration = $2::jsonb, updated_at = now() where id = $1`, [
      project.id,
      JSON.stringify(recorded.configuration),
    ]);
    this.projectsChanged();
    return {
      ok: true,
      result: {
        field: recorded.field,
        message: `${recorded.replaced ? "Replaced" : "Recorded"} the playbook's ${recorded.field} entry. Every later run of this project starts with it, and the user sees that this run recorded it.`,
      },
    };
  }

  /**
   * A human decides an open split recommendation: split as suggested, adjust
   * the split, or accept the risk. Splitting creates ordinary backlog tickets
   * and starts nothing. Accepting the risk continues into implementation
   * through the board's own start path, so worker-start approval, the worker
   * cap and the design gate still apply; it never bypasses them.
   *
   * The discovery workstream is closed once the decision is recorded: it only
   * exists to inspect the ticket, and leaving it open keeps the ticket owned by
   * a finished run (which would refuse the accepted risk's new worker). A live
   * discovery run is never archived under the user; the decision waits for it.
   */
  private async decideProjectTaskDiscovery(
    payload: CommandPayload<"projectTask.decideDiscovery">,
    actorId: string,
  ): Promise<CommandResult> {
    const task = await this.db.one<Row>(`select * from project_tasks where id = $1`, [payload.taskId]);
    const current = task ? discoveryFromRow(task) : null;
    if (current?.status === "split_proposed" && current.workstreamId) {
      const live = await this.db.one<Row>(
        `select 1 as ok from runs where workstream_id = $1 and status in ('queued','leased','running','recovering') limit 1`,
        [current.workstreamId],
      );
      if (live) {
        return {
          ok: false,
          error: "The discovery run is still finishing. Decide once it stops; nothing is implemented in the meantime.",
        };
      }
    }
    // The ticket receipt names who decided in words; the event keeps the
    // acting conversation in its actor for the audit trail.
    const decidedBy = actorId.startsWith("planning:") ? "Project manager" : actorId;
    const decided = await decideDiscovery(this.db, payload, decidedBy, async (task, pkg) => {
      const created = await this.createProjectTask({
        projectId: String(task.project_id),
        title: pkg.title,
        objective: `${pkg.title}\n\nRisk this package removes: ${pkg.risk}\n\nSplit from "${String(task.title)}" (${String(task.id)}) after discovery.`,
        status: "backlog",
        kind: "feature",
        needsDesign: false,
      } as CommandPayload<"projectTask.create">);
      return created.ok && typeof created.result?.taskId === "string" ? created.result.taskId : null;
    });
    if (!decided.ok) return { ok: false, error: decided.error };
    if (decided.workstreamId) {
      await this.store.append(
        decided.workstreamId,
        [
          {
            type: "discovery.decided",
            payload: { projectTaskId: payload.taskId, decision: decided.kind, message: decided.message },
          },
        ],
        actorId,
      );
      // Close the discovery workstream. It carries no implementation work and
      // the branch is kept; this is the same reversible archive the workstream
      // header offers.
      const ws = await this.db.one<Row>(`select archived from workstreams where id = $1`, [decided.workstreamId]);
      if (ws && ws.archived !== true) {
        await this.setArchived(decided.workstreamId, true, actorId, "closed after its discovery decision");
      }
    }
    // Any other workstream on the ticket that showed the open decision (a run
    // briefed while it waited) no longer needs the user for it.
    const others = await this.db.rows<Row>(`select id from workstreams where project_task_id = $1 and id <> $2`, [
      payload.taskId,
      decided.workstreamId ?? "",
    ]);
    for (const other of others) {
      await this.store.append(
        String(other.id),
        [{ type: "attention.resolved", payload: { dedupeKey: `discovery:${payload.taskId}` } }],
        actorId,
      );
    }
    this.boardChanged();
    this.projectsChanged();
    if (decided.kind === "split") return { ok: true, result: { taskId: payload.taskId } };
    // The person decided on discovery's result: the start goes straight to
    // engineering rather than offering the ticket to discovery again, which
    // would replace the decision with a fresh judgement.
    const start = await this.startProjectTask(payload.taskId, actorId, "discovery", { fromWorkflow: true });
    return {
      ok: true,
      result: { taskId: payload.taskId, ...(start.ok ? start.result : { startError: start.error }) },
    };
  }

  private async verifyRunToolAccess(
    lease: Row,
    toolKey: string,
    projectId: string,
  ): Promise<CommandResult | null> {
    if (!(await leaseHasPinnedTools(this.db, String(lease.id)))) return null;
    const access = await checkToolAccess(this.db, {
      leaseId: String(lease.id),
      projectId,
      role: "engineering",
      toolKey,
    });
    return access.ok ? null : { ok: false, error: access.error ?? "This tool is not available." };
  }

  /**
   * Record a pull-request title and description supplied by an agent.
   *
   * This is the server side of the run-scoped tool. The request is deliberately
   * deferred: the platform has not committed the harness's work yet, and a PR
   * must point at the commit the platform is about to make. The completed run
   * consumes the latest request and opens the change request itself.
   *
   * When discovery reproduced the failure, `reproduced` is the same
   * reproduction's output now; the description gains its before and after.
   */
  async requestChange(input: {
    token?: string;
    title?: string;
    body?: string;
    description?: string;
    draft?: boolean;
    reproduced?: string;
    /** Optional recommendations beyond this change; shown on the task, never blocking. */
    followUps?: unknown;
  }): Promise<CommandResult> {
    const access = await this.activeRunForToken(
      input.token,
      "The run has already finished; it cannot accept a pull request request",
    );
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const denied = await this.verifyRunToolAccess(lease, "pr.open", String(ws.project_id));
    if (denied) return denied;
    // Nothing is delivered while discovery is waiting on the user, nor from
    // a repeat report's investigation run.
    const ticket = ws.project_task_id
      ? await this.db.one<Row>(`select * from project_tasks where id = $1`, [ws.project_task_id])
      : null;
    const investigating = investigationPullRequestBlock(ticket, String(ws.id));
    if (investigating) return { ok: false, error: investigating };
    const openDiscovery = ticket ? discoveryFromRow(ticket) : null;
    if (openDiscovery?.open) {
      return { ok: false, error: `Discovery is open on this ticket (${openDiscovery.label}). Nothing is implemented or delivered until the user decides.` };
    }
    if (ws.pr_url) {
      return {
        ok: true,
        result: {
          status: "already_open",
          url: ws.pr_url,
          message: `A change request is already open: ${ws.pr_url}`,
        },
      };
    }
    if (!ws.repo_id) return { ok: false, error: "No repository is linked to this workstream" };

    const repo = await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo?.remote_url) {
      return { ok: false, error: "This repository has no remote — there is nowhere to open a change request" };
    }

    const provider = await providerForRemote(repo.remote_url, ws.pr_provider ?? repo.provider ?? null);
    const status = await provider.detect();
    if (!status.available) return { ok: false, error: `${provider.label} is unavailable: ${status.detail}` };
    if (!status.capabilities.changeRequests) {
      return { ok: false, error: `${provider.label} does not support change requests` };
    }

    const title = String(input.title ?? "").trim();
    if (!title) return { ok: false, error: "A pull request title is required" };
    const proof = await proveReproduction(this.db, ws.project_task_id ?? null, input.reproduced);
    if (!proof.ok) return { ok: false, error: proof.error };
    const described = String(input.body ?? input.description ?? "").trim();
    const body = proof.section ? [described, proof.section].filter(Boolean).join("\n\n") : described;
    const draft = Boolean(input.draft);
    const followUps = cleanFollowUps(input.followUps);

    await this.store.append(
      ws.id,
      [
        {
          type: "tool.call",
          payload: {
            runId: run.id,
            name: "open_pull_request",
            args: { title, body, draft, ...(followUps.length ? { followUps } : {}) },
            ok: true,
            output: "queued — the platform pushes the branch and opens it when the run finishes",
          },
        },
        {
          type: "change.requested",
          payload: { runId: run.id, title, body, draft, followUps },
        },
      ],
      "worker",
    );

    return {
      ok: true,
      result: {
        status: "deferred",
        provider: provider.id,
        title,
        draft,
        followUps,
        message: "Pull request details recorded. The platform pushes the branch and opens it when the run finishes; if either fails, the next run is told why.",
      },
    };
  }

  /**
   * Publish a screenshot/image produced during a run.
   *
   * This is the server side of the `autopilot image add` tool. Images are
   * validated and stored exactly like user attachments, then referenced from an
   * `agent.image` event. Two consumers read that one record: the activity feed
   * renders it inline, and `completeRun` folds it into `run.completed.images`,
   * which is the task's visual output.
   *
   * It works for every run, including repositories with no review remote, so it
   * cannot be tied to the pull-request tool token being present for a PR.
   */
  async attachImage(input: {
    token?: string;
    name?: string;
    mimeType?: string;
    data?: string;
    caption?: string;
    source?: string;
  }): Promise<CommandResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished; it cannot publish an image");
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const denied = await this.verifyRunToolAccess(lease, "image.add", String(ws.project_id));
    if (denied) return denied;

    return this.publishRunImage(run, input);
  }

  /**
   * Run one of the project's playbook operations in a workstream's checkout on
   * behalf of a reviewer. A capture is kept as the latest run's published image,
   * so the screenshot is on the ticket without any further step.
   */
  private async verifyWorkstream(payload: CommandPayload<"workstream.verify">): Promise<CommandResult> {
    const ws = await this.db.one<Row>(
      `select w.id, w.project_id, p.configuration from workstreams w join projects p on p.id = w.project_id where w.id = $1`,
      [payload.workstreamId],
    );
    if (!ws) return { ok: false, error: "Unknown workstream" };
    const resolved = verifyCommand(projectPlaybook(await effectiveConfiguration(this.db, ws.configuration)), payload.action);
    if (!resolved.ok) return resolved;
    if (!this.hub?.execInWorkspace) return { ok: false, error: "No runtime is connected." };
    const refused = (state: VerifyState, detail: string, runtime?: { runtimeId: string; runtimeName: string }): CommandResult => ({
      ok: false,
      error: detail,
      result: { action: payload.action, state, detail, output: "", imageUrl: null, ...(runtime ?? {}) },
    });
    const live = await this.db.one<Row>(
      `select id from runs where workstream_id = $1 and status in ('leased', 'running') limit 1`,
      [payload.workstreamId],
    );
    if (live) return refused("skipped", "An agent is working on this right now. Verify runs once its run ends.");
    if (!this.verifyActivity.begin(payload.workstreamId, payload.action)) {
      return refused("skipped", "A Verify step is already running for this work. Wait for it to finish.");
    }
    let release = () => undefined as void;
    try {
      const request = await loadCheckoutRequest(this.db, this.repos, payload.workstreamId);
      if (!request) return { ok: false, error: "Unknown workstream" };
      const leases = this.hub.checkoutLeases;
      const provisioner = leases
        ? checkoutProvisioner({ leases, sealForgeAccess: sealedForgeAccess })
        : { error: "This control plane cannot lease a checkout." };
      if ("error" in provisioner) return refused("error", provisioner.error);
      const runtimes = (await this.hub.verifyRuntimes?.()) ?? [];
      const plan = await provisioner.plan(request, runtimes, WORKSPACE_EXEC_TIMEOUT_MS);
      if (!plan.ok) return refused(plan.state, plan.detail);
      release = plan.release;
      const runtime = { runtimeId: plan.runtimeId, runtimeName: plan.runtimeName };
      if (plan.checkout) {
        this.verifyActivity.update(payload.workstreamId, {
          state: "preparing",
          runtimeName: plan.runtimeName,
          detail: `Preparing a checkout on ${plan.runtimeName}`,
        });
      } else {
        this.verifyActivity.update(payload.workstreamId, { runtimeName: plan.runtimeName });
      }
      const run = await this.db.one<Row>(
        `select id, workstream_id, runtime_id from runs where workstream_id = $1 order by created_at desc limit 1`,
        [payload.workstreamId],
      );
      const result = await this.hub.execInWorkspace({
        runtimeId: plan.runtimeId,
        workstreamId: payload.workstreamId,
        action: payload.action,
        command: resolved.command,
        ...(plan.workspace ? { workspace: plan.workspace } : {}),
        ...(payload.route ? { route: payload.route } : {}),
        ...(plan.checkout ? { checkout: plan.checkout } : {}),
        onProgress: (detail) => {
          // The last line names the prepared commit; the command runs after it.
          const prepared = /^Prepared /.test(detail);
          this.verifyActivity.update(payload.workstreamId, { state: prepared ? "running" : "preparing", detail });
        },
      });
      const state = verifyStateOf(result, Boolean(plan.checkout));
      if (state !== "existing" && state !== "prepared") return refused(state, result.detail, runtime);
      return await this.keepVerifyResult(payload, run, result, state, runtime);
    } finally {
      release();
      this.verifyActivity.end(payload.workstreamId);
    }
  }

  /** A Verify step that ran: its screenshot kept on the latest run, and its result. */
  private async keepVerifyResult(
    payload: CommandPayload<"workstream.verify">,
    run: Row | null,
    result: { ok: boolean; detail: string; output?: string; screenshot?: { name: string; mimeType: string; data: string } },
    state: VerifyState,
    runtime: { runtimeId: string; runtimeName: string },
  ): Promise<CommandResult> {
    let imageUrl: string | null = null;
    let imageError: string | null = null;
    if (result.screenshot && run) {
      const info = pngInfo(Buffer.from(result.screenshot.data, "base64"));
      const published = await this.publishRunImage(run, {
        name: result.screenshot.name,
        mimeType: result.screenshot.mimeType,
        data: result.screenshot.data,
        caption: info
          ? automaticCaption({
              surface: payload.route ? payload.route : "the workstream surface",
              width: info.width,
              height: info.height,
              path: "reviewer capture",
            })
          : payload.route
            ? `Screenshot of ${payload.route}`
            : "Screenshot",
        source: "verify",
      });
      if (published.ok) imageUrl = String((published.result as Record<string, unknown> | undefined)?.url ?? "") || null;
      else imageError = published.error ?? null;
    }
    const answer = {
      action: payload.action,
      state,
      ...runtime,
      detail: result.detail,
      output: result.output ?? "",
      imageUrl,
      ...(imageError ? { imageError } : {}),
    };
    if (!result.ok) return { ok: false, error: [result.detail, result.output].filter(Boolean).join("\n"), result: answer };
    return { ok: true, result: answer };
  }

  /**
   * Store a screenshot as a run's published image: validated and stored like a
   * user attachment, referenced from one `agent.image` event. The agent's tool
   * and a reviewer's own capture (`workstream.verify`) share it.
   */
  private async publishRunImage(
    run: Row,
    input: { name?: string; mimeType?: string; data?: string; caption?: string; source?: string },
  ): Promise<CommandResult> {
    const published = await this.db.one<Row>(
      `select count(*)::int as n from events where run_id = $1 and type = 'agent.image'`,
      [run.id],
    );
    if (Number(published?.n ?? 0) >= MAX_RUN_IMAGES) {
      return { ok: false, error: `A run can publish at most ${MAX_RUN_IMAGES} images` };
    }

    let prepared: PreparedAttachment[];
    try {
      prepared = prepareAttachments([
        {
          name: input.name ?? "screenshot.png",
          mimeType: input.mimeType ?? "image/png",
          data: input.data ?? "",
        },
      ]);
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
    const attachment = prepared[0];
    if (!attachment) return { ok: false, error: "No image data was provided" };

    // A blank PNG is not evidence. A locked or asleep screen, a window that
    // never repainted and a placeholder renderer all produce one, so it is
    // refused with the reason instead of attached and shown as the result.
    const blank = blankPngReason(Buffer.from(attachment.data, "base64"));
    if (blank) return { ok: false, error: `The image was not attached: ${blank}` };

    // The same bytes published twice in one run are one screenshot: return the
    // first copy rather than attaching a duplicate to the report and task.
    const duplicate = await this.db.one<Row>(
      `select id from attachments where run_id = $1 and sha256 = $2 order by created_at asc limit 1`,
      [run.id, attachmentDigest(attachment.data)],
    );
    if (duplicate) {
      return {
        ok: true,
        result: {
          duplicate: true,
          url: `/api/attachments/${encodeURIComponent(String(duplicate.id))}`,
          message: "This image was already published in this run; it was not attached again.",
        },
      };
    }

    const caption = String(input.caption ?? "").trim().slice(0, 300);
    const image: ImageOutput = {
      id: attachment.id,
      name: attachment.name,
      mimeType: attachment.mimeType,
      size: attachment.size,
      caption,
    };

    // Deliberately not linked to the task: a retry creates a new run for the
    // same task, and the lease's input-attachment query is task-scoped. Linking
    // an output image to the task would feed the agent's own screenshot back to
    // it as if the user had attached it.
    await insertAttachments(this.db, prepared, {
      workstreamId: run.workstream_id,
      runId: run.id,
    });

    await this.store.append(
      run.workstream_id,
      [
        {
          type: "agent.image",
          payload: { runId: run.id, image, source: String(input.source ?? "agent").slice(0, 40) },
        },
      ],
      "worker",
    );

    return {
      ok: true,
      result: {
        image,
        url: `/api/attachments/${encodeURIComponent(image.id)}`,
        message: "Image published. It appears in the run activity and on the completed task.",
      },
    };
  }

  /**
   * Record that the agent could not capture a screenshot of its change.
   *
   * This is the honest-failure half of `autopilot image`: when there is no
   * runnable app, no display, or the capture failed, the agent says so and
   * completion reports the missing visual evidence with that reason instead of
   * a placeholder image or silence. It never blocks the run from completing.
   */
  async reportImageUnavailable(input: { token?: string; reason?: string }): Promise<CommandResult> {
    const access = await this.activeRunForToken(input.token, "The run has already finished; it cannot report a missing screenshot");
    if (!access.ok) return access;
    const { lease, run, ws } = access;
    const denied = await this.verifyRunToolAccess(lease, "image.add", String(ws.project_id));
    if (denied) return denied;

    const reason = String(input.reason ?? "").trim().slice(0, MAX_CAPTURE_NOTE);
    if (!reason) return { ok: false, error: "Say why the screenshot could not be captured (--reason)" };

    await this.store.append(
      run.workstream_id,
      [{ type: "agent.image.missing", payload: { runId: run.id, reason } }],
      "worker",
    );
    return {
      ok: true,
      result: { message: "Recorded. The completion report will say the visual evidence is missing and why." },
    };
  }

  /**
   * Resolve the repository a workstream will use.
   *
   * A project owns a collection, so an explicit `repoId` must belong to it.
   * Omitting the id keeps the historical "first repository" behaviour; that is
   * the only sane default for projects created from a single checkout.
   */
  private async repoFor(projectId: string, repoId?: string): Promise<{ repo: Row | null; error?: string }> {
    const repo = repoId
      ? await this.db.one<Row>(`select * from repos where id = $1 and project_id = $2`, [repoId, projectId])
      : await this.db.one<Row>(
          `select * from repos where project_id = $1 order by sort_order asc, created_at asc limit 1`,
          [projectId],
        );
    if (repoId && !repo) {
      return { repo: null, error: "The selected repository does not belong to this project" };
    }
    if (!repo) {
      return { repo: null, error: "This project has no repository yet. Add one before creating a task." };
    }
    return { repo };
  }

  /** Workstreams whose repository is being prepared, by id. */
  private preparing = new Map<string, Promise<void>>();

  /**
   * Prepare a `mirror` workstream's repository off the dispatch pass that
   * first claimed it: a clone or fetch can take minutes. Its runs are not
   * leased until this succeeds; a failure fails the queued run, which is where
   * the user sees it, and lets the next claim choose the mode again.
   */
  prepareWorkstream(workstreamId: string): Promise<void> {
    const running = this.preparing.get(workstreamId);
    if (running) return running;
    const work = this.prepareWorkstreamRepository(workstreamId)
      .then(
        async (branchBaseSha) => {
          await this.store.append(workstreamId, [{ type: "workstream.workspace.prepared", payload: { branchBaseSha } }], "system");
          this.hub?.wake();
        },
        async (err) => {
          const error = err instanceof Error ? err.message : String(err);
          const queued = await this.db.rows<Row>(
            `select id, workstream_id from runs where workstream_id = $1 and status = 'queued'`,
            [workstreamId],
          );
          for (const run of queued) await failUnleasedRun(this.db, this.store, run, error);
          await this.store.append(workstreamId, [{ type: "workstream.workspace.failed", payload: { error } }], "system");
          if (queued.length === 0) console.warn(`[api] could not prepare the repository of ${workstreamId}: ${error}`);
        },
      )
      .catch((err) => {
        console.warn(`[api] repository preparation of ${workstreamId} did not settle: ${err instanceof Error ? err.message : String(err)}`);
      })
      .finally(() => this.preparing.delete(workstreamId));
    this.preparing.set(workstreamId, work);
    return work;
  }

  /**
   * After a restart: resume preparing the `mirror` workstreams a queued run is
   * waiting on. One no runtime has claimed yet is left alone, so nothing is
   * cloned for a workstream that turns out to live on its forge.
   */
  async preparePending(): Promise<void> {
    const waiting = await this.db.rows<Row>(
      `select w.id from workstreams w
        where not w.repo_ready and w.workspace_mode = 'mirror'
          and exists (select 1 from runs r where r.workstream_id = w.id and r.status = 'queued')`,
    );
    for (const ws of waiting) void this.prepareWorkstream(String(ws.id));
  }

  /** Resolves once no repository preparation is in flight. */
  async preparationSettled(): Promise<void> {
    while (this.preparing.size > 0) await Promise.all(this.preparing.values());
  }

  /** Mirror, fresh base and branch ref; the checkout is added when a run is leased. */
  /** Prepare the mirror and the branch; returns a new branch's fork point. */
  private async prepareWorkstreamRepository(workstreamId: string): Promise<string | null> {
    const ws = await this.db.one<Row>(`select repo_id, branch, base_branch from workstreams where id = $1`, [workstreamId]);
    const repo = ws?.repo_id ? await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]) : null;
    if (!ws || !repo) return null;
    // Imported Conductor projects point at the checkout that already has the
    // objects, so the first task does not re-download the repository.
    const sourcePath = repo.source_path && existsSync(repo.source_path) ? String(repo.source_path) : null;
    let repoPath: string;
    try {
      repoPath = await this.repos.prepareMirror(String(repo.id), sourcePath, repo.remote_url ?? null);
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      const advice = await this.cloneAdvice(err, repo.remote_url);
      throw new Error(`Could not prepare repository "${repo.name}": ${detail}.${advice ? ` ${advice}` : ""}`);
    }
    // "Start from the latest main" has to be enforced here, not only promised
    // in the prompt: the mirror's own branch can be arbitrarily old.
    const baseBranch = String(ws.base_branch ?? "main");
    const remoteUrl = repo.remote_url?.trim();
    let baseRef = baseRefFor(remoteUrl, baseBranch);
    if (remoteUrl) {
      try {
        baseRef = (await this.repos.fetchBase(repoPath, remoteUrl, baseBranch)).ref;
      } catch (err) {
        const detail = err instanceof Error ? err.message.split("\n").slice(-3).join(" ") : String(err);
        throw new Error(
          `Could not fetch the latest ${baseBranch} from the remote for ${repo.name}: ${detail}. Check the remote and base branch and retry.`,
        );
      }
    }
    // A branch that already exists keeps the base it was created from; only a
    // new branch records its fork point, which the Changes panel diffs from.
    const existed = await this.repos.hasRef(repoPath, `refs/heads/${ws.branch}`);
    await this.repos.createBranch(repoPath, String(ws.branch), baseRef);
    return existed ? null : await this.repos.revParse(repoPath, baseRef).catch(() => null);
  }

  /**
   * What to change when the control plane could not clone a repository; empty
   * when the failure is local and git's own words are all there is to say.
   */
  private async cloneAdvice(err: unknown, remoteUrl: string | null): Promise<string> {
    if (!remoteUrl) return "Give the repository a remote URL the control plane can reach and retry.";
    if (err instanceof GitTimeoutError) return "Retry the run once the remote is reachable.";
    if (!forgeRefused(err instanceof Error ? err.message : String(err))) return "";
    const provider = await providerForRemote(remoteUrl);
    const status = await provider.detect().catch(() => null);
    if (!status?.account) {
      const signIn = provider.id === "local" ? "sign-in" : `${provider.label} sign-in`;
      return `The control plane has no ${signIn} that can read ${remoteUrl}. Connect an account in Settings.`;
    }
    return `The control plane cloned ${remoteUrl} as ${provider.label} account ${status.account}. Check that account can read the repository; an organisation may also need to approve Autopilot's sign-in.`;
  }

  /**
   * Routing is chosen from what the fleet actually reported, not from a
   * compile-time list. An explicitly requested adapter that no online runtime
   * can drive fails here with a clear message instead of queueing a run that
   * can only fail at the worker.
   */
  private async chooseRouting(
    requestedAdapter?: string,
    requestedModel?: string,
    policy: ProjectHarnessPolicy = {
      allowedHarnesses: null,
      defaultHarness: null,
      harnessAccounts: {},
      harnessModels: {},
      autoRouteModels: true,
    },
    context: ModelRoutingContext = {},
  ): Promise<RoutingResult> {
    const effective = context.projectId || context.prompt ? context : (routingContext.getStore() ?? context);
    return this.routeTurn({ adapter: requestedAdapter, model: requestedModel }, policy, effective);
  }

  private async routeTurn(
    request: HarnessRequest,
    policy: ProjectHarnessPolicy,
    context: ModelRoutingContext = {},
  ): Promise<RoutingResult> {
    const runtimes = await this.db.rows<Row>(
      `select name, capabilities from runtimes where status = 'online' order by last_seen desc`,
    );
    const resolved = resolveHarness(
      withFallbackOrder(HARNESS_SPECS.workstream, await loadHarnessFallbackOrder(this.db)),
      policy,
      request,
      harnessAvailability(runtimes, await configuredAccounts(this.db)),
    );
    if ("error" in resolved) return resolved;
    return this.applyModelRouting(resolved, policy, context);
  }

  /**
   * Automatic model routing happens after the harness is chosen, because the
   * candidates are that harness's live models. Explicit, saved and inherited
   * models are never replaced. When Jev cannot produce a usable model within
   * its budget the run still starts, and the decision records the fallback.
   */
  private async applyModelRouting(
    resolved: HarnessResolution,
    policy: ProjectHarnessPolicy,
    context: ModelRoutingContext,
  ): Promise<RoutingDecision> {
    const adapter = resolved.adapter;
    const via = (attribution: ModelRoutingAttribution): RoutingDecision => ({
      adapter,
      model: resolved.model ?? "",
      reason: resolved.reason,
      ...attribution,
    });

    if (adapter === "scripted") {
      return via({
        modelReason: "the scripted adapter is deterministic and does not use a model",
        mode: resolved.modelSource === "request" ? "explicit" : "off",
        routedBy: resolved.modelSource === "request" ? "explicit" : "default",
        fallback: false,
        fallbackReason: null,
        confidence: null,
        notice: resolved.notice,
      });
    }

    if (resolved.modelSource !== "default") {
      const inherited = resolved.modelSource === "inherited";
      return via({
        modelReason:
          resolved.modelSource === "request"
            ? "requested model"
            : inherited
              ? "inherited from the previous turn"
              : "model saved for this project",
        mode:
          resolved.modelSource === "request"
            ? "explicit"
            : inherited
              ? "inherited"
              : "project",
        routedBy: resolved.modelSource === "request" ? "explicit" : "project",
        fallback: false,
        fallbackReason: null,
        confidence: null,
        notice: resolved.notice,
      });
    }

    if (!policy.autoRouteModels) {
      return via({
        modelReason: "automatic model routing is off for this project; using the harness default",
        mode: "off",
        routedBy: "off",
        fallback: false,
        fallbackReason: null,
        confidence: null,
        notice: resolved.notice,
      });
    }

    const catalog = resolved.catalog ?? emptyHarnessModelCatalog(
      `No live model list has been reported for "${adapter}".`,
    );
    const credential = await loadJevCredential(
      this.db,
      context.projectId ?? "",
      this.routingDeps.env ?? process.env,
    );
    const choice = await chooseModelWithJev(
      {
        credential,
        adapter,
        harnessName: context.harnessName ?? adapter,
        title: context.title,
        objective: context.objective,
        prompt: context.prompt,
        risk: context.risk,
        models: catalog.models,
        stale: catalog.stale,
      },
      this.routingDeps,
    );

    if (choice.ok) {
      const validation = validateModelChoice(adapter, choice.model, catalog);
      if (validation.ok && validation.choice) {
        return {
          adapter,
          model: validation.choice.model,
          reason: resolved.reason,
          modelReason: choice.reason,
          mode: "auto",
          routedBy: "jev",
          fallback: false,
          fallbackReason: null,
          confidence: choice.confidence,
          notice: resolved.notice,
        };
      }
      const fallbackReason = `Jev chose a model ${adapter} does not currently support; using the harness default.`;
      return {
        ...via({
          modelReason: fallbackReason,
          mode: "fallback",
          routedBy: "fallback",
          fallback: true,
          fallbackReason,
          confidence: null,
          notice: resolved.notice,
        }),
        model: resolved.model ?? `${adapter}/${HARNESS_DEFAULT_MODEL}`,
      };
    }

    // A fallback must still be a model the harness can run. `resolved.model`
    // is the app's harness-default resolution (reported default, then first
    // live model, then the explicit harness-default sentinel).
    return {
      ...via({
        modelReason: choice.reason,
        mode: "fallback",
        routedBy: "fallback",
        fallback: true,
        fallbackReason: choice.reason,
        confidence: null,
        notice: resolved.notice,
      }),
      model: resolved.model ?? `${adapter}/${HARNESS_DEFAULT_MODEL}`,
    };
  }

  /**
   * OpenShell is a machine capability, not a harness: fail closed so a profile
   * that asks for a sandbox does not queue a run that can only die at the
   * worker with "gateway unavailable".
   */
  private async sandboxUnavailable(): Promise<string | null> {
    const runtimes = await this.db.rows<Row>(`select capabilities from runtimes where status = 'online'`);
    return openShellAvailable(runtimes) ? null : OPENSHELL_UNAVAILABLE;
  }

  private async createTask(payload: CommandPayloadInput<"task.create">, actorId: string, continuing?: Continuing): Promise<CommandResult> {
    let projectId = String(payload.projectId);
    let title = String(payload.title ?? "");
    let objective = String(payload.objective ?? "");
    let projectTaskId: string | null = payload.projectTaskId ?? null;
    let linkedTask: Row | null = null;

    // A planning task supplies the project and the initial copy. The objective
    // stays a request field because a task is often split into several
    // workstreams with narrower instructions.
    if (projectTaskId) {
      const projectTask = await this.db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]);
      if (!projectTask) return { ok: false, error: "Unknown planning task" };
      if (String(projectTask.kind ?? "feature") === "design") {
        return {
          ok: false,
          error: "Design tickets run the design loop and never start a worker. Use Start design on the ticket.",
        };
      }
      if (projectTask.status === "cancelled") return { ok: false, error: "Reopen this cancelled planning task before starting a worker" };
      if (projectTask.project_id !== projectId) {
        return { ok: false, error: "The planning task belongs to a different project" };
      }
      title = title.trim() || String(projectTask.title ?? "");
      objective = objective.trim() || String(projectTask.objective ?? "");
      linkedTask = projectTask;
    } else {
      projectTaskId = null;
    }

    const project = await this.db.one<Row>(`select * from projects where id = $1`, [projectId]);
    if (!project) return { ok: false, error: "Unknown project" };

    // The prompt follows this createTask call through its async chain so Jev
    // can decide the model without changing main's routing call signature.
    routingContext.enterWith({
      projectId,
      title,
      objective,
      prompt: objective || title,
      risk: String(payload.risk ?? "low"),
    });

    // Project-level harness assignment is enforced here, not only in the
    // composer: an API caller cannot route a task to a harness the project did
    // not assign.
    const harnessPolicy = projectHarnessPolicy(await effectiveConfiguration(this.db, project.configuration));
    const planningSettings = planningSettingsFrom(project.configuration);
    const requestedAdapter = payload.adapter?.trim() || null;
    const requestedModel = payload.model?.trim() || null;
    const requestedProfile = payload.profileId?.trim() || null;
    const storedChoice = linkedTask ? storedTaskWorker(linkedTask) : null;
    // A request (the composer, the PM or the board start) wins; otherwise the
    // ticket's saved choice, then the project worker default. A missing choice
    // is not a request, so normal routing still applies.
    const taskChoice = taskWorkerRequest(linkedTask, planningSettings);
    const projectDefaultAdapter = planningSettings.workerAdapter?.trim() || null;
    const projectDefaultModel = planningSettings.workerModel?.trim() || null;
    // A caller may send the project's own default (the PM delegation path
    // does). That is the project default, not a ticket choice, so it is used
    // for routing but never written onto the ticket.
    const requestedIsProjectDefault =
      Boolean(requestedAdapter) &&
      requestedAdapter === projectDefaultAdapter &&
      (requestedModel ?? null) === projectDefaultModel &&
      !requestedProfile;
    const pinnedChoice = requestedAdapter
      ? {
          adapter: requestedAdapter,
          model: requestedModel,
          profileId: requestedProfile,
          source: requestedIsProjectDefault ? ("project" as const) : ("request" as const),
        }
      : taskChoice;
    const risk = payload.risk ?? "low";
    // The client may ask for an approval on any risk, but cannot turn the
    // high/critical gate off: that decision belongs to the platform.
    const requiresApproval = requiresExecutionApproval(String(risk), payload.requiresApproval);

    // An explicit choice always wins over a routing policy: a ticket that
    // pins a harness must never be quietly routed elsewhere. Otherwise a
    // project-selected routing policy replaces automatic routing for this new
    // work. A running workstream keeps the model it started with.
    const requestedModelOnly = !requestedAdapter && Boolean(requestedModel || requestedProfile);
    const explicitChoice = Boolean(pinnedChoice || requestedModelOnly);
    const policyRoute = pinnedChoice || requestedModelOnly
      ? null
      : await resolvePolicyRoute(
          this.db,
          projectId,
          routingSampleFromTask(objective || title, { title, objective, risk: String(risk), projectId }),
        );
    if (policyRoute && "error" in policyRoute) return { ok: false, error: policyRoute.error };

    // Validate attachments before creating a worktree or a row: a bad image
    // must not leave a half-created task behind.
    let prepared: PreparedAttachment[];
    try {
      prepared = prepareAttachments(payload.attachments ?? []);
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
    // The ticket's own images (a bug report's screenshot) join the user's,
    // downloaded with the tracker's credential: the run cannot open the link.
    const taskTracker = trackerDriver(linkedTask?.external_source);
    if (linkedTask && taskTracker?.ticketImages) {
      const images = await taskTracker
        .ticketImages(this.db, linkedTask, [objective, String(linkedTask.objective ?? "")].join("\n\n"))
        .catch(() => []);
      if (images.length) prepared = prepareAttachments(withTicketImages(prepared, images));
    }
    const attachments = attachmentRefs(prepared);

    // Work on a ticket that belongs to an application goes to that
    // application's repository unless the start names one.
    const applicationRepoId = !payload.repoId && linkedTask ? (await ticketApplication(this.db, String(linkedTask.id)))?.repo?.id : undefined;
    const { repo, error: repoError } = await this.repoFor(projectId, payload.repoId ?? applicationRepoId);
    if (repoError || !repo) {
      return { ok: false, error: repoError ?? "Could not resolve a repository for this task" };
    }
    const workstreamId = newId("ws");
    const taskId = newId("task");
    const runId = newId("run");
    // A tracker-backed task carries its ticket into the branch and the
    // workstream row, so a change request can be paired back to the ticket.
    const link = linkedTask ? taskTracker?.workLink?.(linkedTask, title, workstreamId) : null;
    const workLink: (TrackerWorkLink & { provider: string }) | null =
      taskTracker && link ? { ...link, provider: taskTracker.provider } : null;
    const branch = continuing?.branch ?? workLink?.branch ?? `agent/${slugify(title)}-${workstreamId.slice(-5)}`;
    const baseBranch = repo?.default_branch ?? "main";
    // Apply the selected policy through the same harness resolver automatic
    // routing uses: this re-checks that the routed harness is online, still
    // assigned to the project and still reports the model.
    const routing = policyRoute
      ? await this.chooseRouting(policyRoute.adapter, policyRoute.model, harnessPolicy)
      : await this.chooseRouting(
          pinnedChoice?.adapter,
          requestedModel ?? pinnedChoice?.model ?? undefined,
          harnessPolicy,
        );
    if ("error" in routing) return { ok: false, error: routing.error };
    const { adapter, model, reason } = routing;
    const choiceReason =
      pinnedChoice?.source === "task"
        ? "the ticket's saved harness/model choice"
        : pinnedChoice?.source === "project"
          ? "the project worker default"
          : "explicit per-item harness/model choice";
    const routingRecord = policyRoute
      ? {
          policy: "project-policy",
          policyId: policyRoute.policyId,
          policyName: policyRoute.policyName,
          policyVersion: policyRoute.policyVersion,
          nodePath: policyRoute.nodePath,
          overridden: false,
          reasons: [...(requiresApproval ? ["risk gate requires approval"] : []), ...policyRoute.reasons],
        }
      : {
          policy: pinnedChoice?.source === "task"
            ? "task"
            : pinnedChoice?.source === "project"
              ? "project-worker"
              : explicitChoice
                ? "explicit"
                : "default",
          policyId: null,
          policyName: null,
          policyVersion: null,
          nodePath: [] as string[],
          overridden: explicitChoice,
          reasons: [
            ...(requiresApproval ? ["risk gate requires approval"] : []),
            explicitChoice ? choiceReason : reason,
          ],
        };

    // A profile is harness-specific: importing a Claude config and running it
    // through a different harness must fail here, not produce a confusing run.
    //
    // An explicit per-task profile wins. Otherwise the project's account (if it
    // assigned one for the routed harness) is applied, so every task for the
    // project uses the subscription the user allocated to it rather than
    // whatever happens to be signed in ambiently.
    const explicitProfile = requestedIsProjectDefault
      ? null
      : requestedProfile ??
        (storedChoice && storedChoice.adapter === adapter ? storedChoice.profileId : null) ??
        (pinnedChoice?.source === "task" ? pinnedChoice.profileId : null);
    const account = await resolveHarnessAccount(
      HARNESS_SPECS.workstream,
      {
        adapter,
        explicitProfileId: explicitProfile ?? undefined,
        projectProfileId: projectHarnessAccount(harnessPolicy, adapter),
      },
      (id) => profilePayload(this.db, id),
      await configuredAccounts(this.db),
    );
    if ("error" in account) return { ok: false, error: account.error };
    const { profileId, sandboxRequested } = account;

    const sandboxError = sandboxRequested ? await this.sandboxUnavailable() : null;
    if (sandboxError) return { ok: false, error: sandboxError };

    // Add Jev/automatic-routing attribution without replacing main's policy
    // record: a policy run and an automatic run both explain themselves.
    const routingAttribution = {
      modelReason: policyRoute
        ? (policyRoute.reasons.at(-1) ?? "the project routing policy selected this model")
        : routing.modelReason,
      mode: policyRoute ? ("policy" as const) : routing.mode,
      routedBy: policyRoute ? ("project" as const) : routing.routedBy,
      fallback: policyRoute ? false : routing.fallback,
      fallbackReason: policyRoute ? null : routing.fallbackReason,
      confidence: policyRoute ? null : routing.confidence,
    };
    Object.assign(routingRecord, routingAttribution, {
      reasons: policyRoute
        ? routingRecord.reasons
        : [...routingRecord.reasons, routing.modelReason].filter(Boolean),
    });

    await this.db.tx(async (tx) => {
      await tx.rows(
        `insert into workstreams
           (id, project_id, project_task_id, repo_id, title, objective, status, branch, base_branch,
            external_source, external_id, repo_ready)
         values ($1,$2,$3,$4,$5,$6,'queued',$7,$8,$9,$10,false)`,
        [
          workstreamId,
          projectId,
          projectTaskId,
          repo?.id ?? null,
          title,
          objective,
          branch,
          baseBranch,
          workLink?.provider ?? null,
          workLink?.externalId ?? null,
        ],
      );
      // A delegation or composer that named a harness/account/model records it
      // on the ticket too, so the ticket shows what its next run will use.
      if (linkedTask && requestedAdapter && !requestedIsProjectDefault) {
        await tx.rows(
          `update project_tasks
              set worker_adapter = $2, worker_model = $3, worker_profile_id = $4, updated_at = now()
            where id = $1`,
          [linkedTask.id, requestedAdapter, requestedModel, requestedProfile],
        );
      }
      await tx.rows(
        `insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval, routing)
         values ($1,$2,$3,$4,$5,$6,$7,$8::jsonb)`,
        [
          taskId,
          workstreamId,
          title,
          objective,
          risk,
          "queued",
          requiresApproval,
          JSON.stringify({ adapter, model, ...routingRecord }),
        ],
      );
      await tx.rows(
        `insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, profile_id)
         values ($1,$2,$3,1,$4,$5,$6,$7)`,
        [runId, taskId, workstreamId, requiresApproval ? "pending_approval" : "queued", adapter, model, profileId],
      );
      if (projectTaskId) {
        // Starting a worker is the moment a planned task becomes work in
        // progress. A task already in review/done is left alone: re-spawning a
        // follow-up must not drag a merged plan back across the board.
        await tx.rows(
          `update project_tasks
              set status = case when status in ('backlog','planned') then 'in_progress' else status end,
                  updated_at = now()
            where id = $1`,
          [projectTaskId],
        );
      }
      await insertAttachments(tx, prepared, { workstreamId, taskId, runId });
    });

    const events: EventInput[] = [
      {
        type: "workstream.created",
        payload: { projectId, title, goal: objective, branch, baseBranch, repoId: repo?.id ?? "" },
      },
      ...(continuing?.change ? [{ type: "change.opened" as const, payload: continuing.change }] : []),
      {
        type: "task.created",
        payload: {
          taskId,
          title,
          objective,
          risk,
          requiresApproval,
          attachments,
        },
      },
      {
        type: "routing.decided",
        payload: {
          taskId,
          // Jev/automatic-routing attribution, kept alongside the policy
          // fields below so one record explains a run from either path.
          modelReason: routingAttribution.modelReason,
          mode: routingAttribution.mode,
          routedBy: routingAttribution.routedBy,
          fallback: routingAttribution.fallback,
          fallbackReason: routingAttribution.fallbackReason,
          confidence: routingAttribution.confidence,
          adapter,
          model,
          policy: routingRecord.policy,
          reasons: routingRecord.reasons,
          overridden: routingRecord.overridden,
          ...(routingRecord.policyId
            ? {
                policyId: routingRecord.policyId,
                policyName: routingRecord.policyName,
                policyVersion: routingRecord.policyVersion,
                nodePath: routingRecord.nodePath,
              }
            : {}),
        },
      },
    ];

    if (requiresApproval) {
      events.push(
        await this.requestExecutionApproval({
          workstreamId,
          taskId,
          runId,
          risk: String(risk),
          title,
          objective,
        }),
      );
    } else {
      events.push({
        type: "run.queued",
        payload: { runId, taskId, attempt: 1, adapter, model: model ?? "" },
      });
    }

    await this.store.append(workstreamId, events, actorId);
    if (projectTaskId) this.boardChanged();

    return {
      ok: true,
      result: {
        workstreamId,
        taskId,
        runId,
        projectTaskId,
        repoId: repo.id,
        requiresApproval,
        branch,
        adapter,
        model,
        profileId,
      },
    };
  }

  /**
   * Record an execution approval and return the event that opens it.
   *
   * The run row is already parked in `pending_approval`. This record — not a
   * harness prompt — is the only thing that can move it to `queued`, which is
   * what makes the gate real on replay as well as in the UI.
   */
  private async requestExecutionApproval(input: {
    workstreamId: string;
    taskId: string;
    runId: string;
    risk: string;
    title: string;
    objective: string;
  }): Promise<EventInput> {
    const approvalId = newId("apv");
    await this.db.rows(
      `insert into approvals (id, workstream_id, task_id, run_id, action, scope, status)
       values ($1,$2,$3,$4,'execute',$5::jsonb,'pending')`,
      [
        approvalId,
        input.workstreamId,
        input.taskId,
        input.runId,
        JSON.stringify({ risk: input.risk, objective: input.objective }),
      ],
    );
    return {
      type: "approval.requested",
      payload: {
        approvalId,
        runId: input.runId,
        action: "execute",
        title: `Approve execution: ${input.title}`,
        detail:
          input.risk === "critical"
            ? "Production-impacting work requires a human gate."
            : "High-risk task requires a human gate.",
        severity: input.risk === "critical" ? "urgent" : "normal",
        scope: { risk: input.risk, objective: input.objective },
      },
    };
  }

  private async retryTask(runId: string, actorId: string, automatic = false): Promise<CommandResult> {
    const run = await this.db.one<Row>(`select * from runs where id = $1`, [runId]);
    if (!run) return { ok: false, error: "Unknown run" };
    const task = await this.db.one<Row>(`select * from tasks where id = $1`, [run.task_id]);
    if (!task) return { ok: false, error: "Unknown task" };

    // A run parked by bounded recovery keeps its checkpoint: resuming it
    // leases the same run again on the same branch and worktree instead of
    // starting a second attempt that would have to redo the work.
    if (run.status === "stalled") {
      const checkpoint = await readRunCheckpoint(this.db, runId);
      if (checkpoint?.parkedReason) {
        const { result: claimed } = await this.store.transact(String(run.workstream_id), actorId, async (tx, append) => {
          const reopened = await tx.one<Row>(
            `update runs set runtime_id = null, error = null, waiting = null, finished_at = null
              where id = $1 and status = 'stalled' returning id`,
            [runId],
          );
          if (!reopened) return false;
          await reopenParkedRun(tx, runId);
          append([
            { type: "attention.resolved", payload: { dedupeKey: `run-failed:${runId}`, by: actorId } },
            {
              type: "run.queued",
              payload: {
                runId,
                taskId: task.id,
                attempt: Number(run.attempt ?? 1),
                adapter: run.adapter,
                model: run.model ?? "",
              },
            },
          ]);
          return true;
        });
        if (!claimed) return { ok: false, error: "This run is no longer parked." };
        return { ok: true, result: { runId } };
      }
    }

    // A paused run is continued once: a second resume finds it already continued.
    const paused = run.status === "paused";
    if (paused) {
      const claimed = await this.db.one<Row>(
        `update runs set paused_until = null where id = $1 and status = 'paused'
            and not exists (select 1 from runs n where n.task_id = $2 and n.attempt > $3) returning id`,
        [runId, run.task_id, run.attempt],
      );
      if (!claimed) return { ok: false, error: "This run was already continued." };
    } else if (run.status === "cancelled" && (await pauseWasSuperseded(this.db, runId))) {
      return {
        ok: false,
        error: "This paused run was superseded by a later run on the same workstream, so there is nothing left to resume. Retry the latest run or send a message instead.",
      };
    }
    // Automatic continues are counted along the chain and capped; a person's resume starts the count again.
    const continues = paused && automatic ? Number(run.continues ?? 0) + 1 : 0;
    if (paused && automatic && continues > MAX_AUTO_CONTINUES) return { ok: false, error: "Automatic continues are used up." };

    // A retry keeps the harness it ran on unless the ticket's explicit choice
    // changed. In that case the new choice is resolved now, exactly as a start
    // would, and recorded on the new run; an unavailable choice fails here
    // instead of silently running on the old harness.
    const ws = await this.db.one<Row>(
      `select w.project_id, w.project_task_id, p.configuration
         from workstreams w join projects p on p.id = w.project_id
        where w.id = $1`,
      [run.workstream_id],
    );
    const projectTask = ws?.project_task_id
      ? await this.db.one<Row>(`select * from project_tasks where id = $1`, [ws.project_task_id])
      : null;
    const stored = projectTask ? storedTaskWorker(projectTask) : null;
    let retryAdapter = String(run.adapter);
    let retryModel = run.model == null ? null : String(run.model);
    let retryProfile = run.profile_id == null ? null : String(run.profile_id);
    let retryRouting: { reason: string; mode: RoutingDecision["mode"] } | null = null;
    const policy = projectHarnessPolicy(await effectiveConfiguration(this.db, ws?.configuration));
    if (stored) {
      const routing = await this.chooseRouting(stored.adapter, stored.model ?? undefined, policy);
      if ("error" in routing) return { ok: false, error: routing.error };
      const account = await checkHarnessAccess(
        HARNESS_SPECS.workstream,
        policy,
        {
          adapter: routing.adapter,
          profileId: stored.profileId ?? (stored.adapter === run.adapter ? (run.profile_id ?? null) : null),
        },
        (id) => profilePayload(this.db, id),
        await configuredAccounts(this.db),
      );
      if ("error" in account) return { ok: false, error: account.error };
      retryAdapter = routing.adapter;
      retryModel = routing.model;
      retryProfile = account.profileId;
      retryRouting = {
        reason:
          routing.adapter === run.adapter && retryModel === run.model
            ? "the ticket's saved harness/model choice"
            : "the ticket's harness/model choice changed since the previous run",
        mode: routing.mode,
      };
    } else if (!projectAllowsHarness(policy, retryAdapter)) {
      // The project disabled the harness this run used since it ran: route the
      // retry like a new task instead of queueing it on a disallowed harness.
      const routing = await this.chooseRouting(undefined, undefined, policy, { projectId: String(ws?.project_id ?? "") });
      if ("error" in routing) return { ok: false, error: routing.error };
      const account = await checkHarnessAccess(
        HARNESS_SPECS.workstream,
        policy,
        { adapter: routing.adapter, profileId: null },
        (id) => profilePayload(this.db, id),
        await configuredAccounts(this.db),
      );
      if ("error" in account) return { ok: false, error: account.error };
      retryRouting = {
        reason: `"${retryAdapter}" is no longer allowed by this project, so the retry was routed again`,
        mode: routing.mode,
      };
      retryAdapter = routing.adapter;
      retryModel = routing.model;
      retryProfile = account.profileId;
    }

    const nextRunId = newId("run");
    const attempt = Number(run.attempt ?? 1) + 1;
    // A retry is another execution of the same task, so it must pass the same
    // gate as the first attempt instead of slipping straight into the queue.
    const requiresApproval = continuationRequiresApproval(task);
    await this.db.rows(
      `insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, profile_id, continues)
       values ($1,$2,$3,$4,$5,$6,$7,$8,$9)`,
      [
        nextRunId,
        task.id,
        run.workstream_id,
        attempt,
        requiresApproval ? "pending_approval" : "queued",
        retryAdapter,
        retryModel,
        // A retry is the same task: keep the account it was routed to instead
        // of silently falling back to the ambient sign-in.
        retryProfile,
        continues,
      ],
    );

    const events: EventInput[] = [
      { type: "attention.resolved", payload: { dedupeKey: `run-failed:${runId}`, by: actorId } },
      ...(await this.supersededPauseEvents(String(run.workstream_id))),
    ];
    if (retryRouting) {
      events.push({
        type: "routing.decided",
        payload: {
          taskId: task.id,
          adapter: retryAdapter,
          model: retryModel ?? "",
          policy: "task",
          reasons: [retryRouting.reason],
          overridden: true,
          modelReason: retryRouting.reason,
          mode: retryRouting.mode,
          routedBy: "project",
          fallback: false,
          fallbackReason: null,
          confidence: null,
        },
      });
    }
    if (paused) {
      events.push({
        type: "run.continued",
        payload: {
          runId,
          nextRunId,
          automatic,
          reason: automatic
            ? `The usage limit reset, so the run continued by itself (continue ${continues} of ${MAX_AUTO_CONTINUES}).`
            : "Resumed by the user.",
        },
      });
    }
    if (requiresApproval) {
      events.push(
        await this.requestExecutionApproval({
          workstreamId: run.workstream_id,
          taskId: task.id,
          runId: nextRunId,
          risk: String(task.risk ?? "low"),
          title: String(task.title ?? ""),
          objective: String(task.objective ?? ""),
        }),
      );
    } else {
      events.push({
        type: "run.queued",
        payload: { runId: nextRunId, taskId: task.id, attempt, adapter: retryAdapter, model: retryModel ?? "" },
      });
    }
    await this.store.append(run.workstream_id, events, actorId);
    return { ok: true, result: { runId: nextRunId } };
  }

  /** Close the paused runs of a workstream that a run just started on, as the events that say so. */
  private async supersededPauseEvents(workstreamId: string): Promise<EventInput[]> {
    return (await supersedePauses(this.db, workstreamId)).map(({ runId }) => supersededPauseEvent(runId));
  }

  private windowPausesRescheduled = false;

  /**
   * Continue every run whose usage limit has reset.
   *
   * Called from the dispatcher's existing tick. A project that switched
   * automatic continue off after the pause keeps its run paused for a manual
   * resume. Each continue is claimed in the database, so two passes never
   * continue one run twice.
   */
  async continuePausedRuns(now = new Date()): Promise<number> {
    if (!this.windowPausesRescheduled) {
      this.windowPausesRescheduled = true;
      // Pauses a later run overtook before superseding existed must not be scheduled or continued now.
      for (const { runId, workstreamId } of await supersedePauses(this.db)) {
        await this.store.append(workstreamId, [supersededPauseEvent(runId)], "system");
      }
      for (const { runId, workstreamId, pause } of await rescheduleWindowPauses(this.db)) {
        await this.store.append(workstreamId, [{ type: "run.paused", payload: { runId, ...pause.payload } }], "system");
      }
    }
    const due = await this.db.rows<Row>(
      `select r.id, r.workstream_id, r.continues, w.project_id from runs r join workstreams w on w.id = r.workstream_id
        where r.status = 'paused' and r.paused_until is not null and r.paused_until <= $1 and not w.archived`,
      [now.toISOString()],
    );
    let continued = 0;
    for (const run of due) {
      if (!(await autoContinueEnabled(this.db, String(run.project_id)))) {
        await this.db.rows(`update runs set paused_until = null where id = $1`, [run.id]);
        await this.store.append(
          String(run.workstream_id),
          [
            {
              type: "run.paused",
              payload: {
                runId: run.id,
                reason: "Automatic continue was switched off for this project, so the paused run waits for you to resume it.",
                limit: "",
                resetsAt: null,
                resumeAt: null,
                autoContinue: false,
                continues: Number(run.continues ?? 0),
                maxContinues: MAX_AUTO_CONTINUES,
              },
            },
          ],
          "system",
        );
        continue;
      }
      const result = await this.retryTask(String(run.id), "system", true);
      if (result.ok) continued += 1;
    }
    return continued;
  }

  private async cancelRun(runId: string, actorId: string, reason = "cancelled by user"): Promise<CommandResult> {
    const run = await this.db.one<Row>(`select * from runs where id = $1`, [runId]);
    if (!run) return { ok: false, error: "Unknown run" };
    await this.store.transact(String(run.workstream_id), actorId, async (tx, append) => {
      const cancelling = await tx.one<Row>(
        `update runs set finished_at = now() where id = $1 and status not in ('completed','failed','cancelled') returning id`,
        [runId],
      );
      if (cancelling) append([{ type: "run.cancelled", payload: { runId, reason } }]);
    });
    this.hub?.cancelRun(runId);
    return { ok: true };
  }

  /**
   * Stop a run for a steering message, keeping the work it produced. Only the
   * stop request is recorded here: the worker's completion (or
   * `reconcileEndedRuns` after a restart) appends run.cancelled, so the
   * timeline shows one cancellation with the real reason instead of two.
   */
  private async stopForSteering(workstreamId: string, runId: string, actorId: string): Promise<void> {
    this.interrupted.add(runId);
    this.hub?.cancelRun(runId);
    await this.store.transact(workstreamId, actorId, async (tx, append) => {
      const stopping = await tx.one<Row>(
        `update runs set finished_at = now() where id = $1 and status not in ('completed','failed','cancelled') returning id`,
        [runId],
      );
      if (stopping) append([{ type: "run.stop.requested", payload: { runId } }]);
    });
  }

  /** A steering message stops the running turn; the chat engine delivers the message when it ends. */
  async interruptWorkstreamRun(workstreamId: string, runId: string, actorId: string): Promise<CommandResult> {
    await this.stopForSteering(workstreamId, runId, actorId);
    return { ok: true, result: { interrupted: true, workstreamId, runId } };
  }

  /**
   * Chat with an agent.
   *
   * Harness CLIs here are one-shot, so a message is not a keystroke: it is the
   * next turn. If a run is active the message is recorded and picked up when the
   * run finishes; otherwise it starts a follow-up run on the same workstream,
   * based on the workstream branch so previous work is in scope.
   */
  /**
   * Start a new workstream from an old one's transcript.
   *
   * A harness session can be gone — cleared, or recorded for a different
   * directory — and a cold start in the same workstream would silently drop
   * everything the agent already learned. Instead the transcript is written into
   * the new workstream's objective, and the old one is closed, so the hand-off is
   * explicit in the UI rather than invisible context loss.
   */
  private async forkTranscript(payload: CommandPayload<"workstream.forkTranscript">, actorId: string): Promise<CommandResult> {
    const workstreamId = String(payload.workstreamId);
    const archiveSource = payload.archiveSource !== false;
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };

    const events = await this.db.rows<Row>(
      `select type, payload from events where workstream_id = $1 order by seq asc`,
      [workstreamId],
    );

    const messages: string[] = [];
    const summaries: string[] = [];
    const commits: string[] = [];
    for (const row of events) {
      const payload = typeof row.payload === "string" ? JSON.parse(row.payload) : (row.payload ?? {});
      if (row.type === "user.message" && payload.text) messages.push(String(payload.text));
      if (row.type === "run.completed" && payload.summary) summaries.push(String(payload.summary));
      if (row.type === "git.commit" && payload.sha) {
        commits.push(`${String(payload.sha).slice(0, 7)} ${String(payload.subject ?? "")}`.trim());
      }
    }

    const lastRun = await this.db.one<Row>(
      `select adapter, model, profile_id from runs where workstream_id = $1 order by created_at desc limit 1`,
      [workstreamId],
    );
    const imported = parseImportedSession(ws.imported_session);
    // The images the source was given (pasted into its chat, or the ticket's)
    // come along, within the limits a start accepts; the ticket's own are
    // fetched again by createTask and are not added twice.
    const sourceImages = await attachmentPayloads(
      this.db,
      (await this.db.rows<Row>(`select id from attachments where workstream_id = $1 order by created_at asc`, [workstreamId])).map(
        (row) => String(row.id),
      ),
    );

    const transcript = [
      `# Continuing from "${ws.title}"`,
      "",
      `This continues workstream \`${workstreamId}\`${ws.pr_url ? ` (pull request ${ws.pr_url})` : ""}. It was closed`,
      "without a resumable harness session. This is what happened there, so you do not have to",
      "rediscover it.",
      "",
      "## Original objective",
      ws.objective || "(none recorded)",
      "",
      messages.length ? "## Conversation" : "",
      ...messages.slice(-20).map((text) => `- User: ${text}`),
      "",
      summaries.length ? "## What the agent reported" : "",
      ...summaries.slice(-10).map((text) => `- ${text}`),
      "",
      commits.length ? "## Commits on the branch" : "",
      ...commits.slice(-20).map((line) => `- ${line}`),
      "",
      `This workstream continues on the same branch, \`${ws.branch}\` (targeting \`${ws.base_branch}\`): your checkout starts from everything pushed there${ws.pr_url ? `, and its pull request (${ws.pr_url}) stays this workstream's` : ""}.`,
      "Continue the work from here.",
    ]
      .filter((line) => line !== "")
      .join("\n");

    // Model or harness can be the thing that failed, so both are overridable.
    // An imported Conductor workstream has no run yet; its session is the next
    // best source for what to continue with.
    const previous = lastRun ?? imported;
    const adapter = payload.adapter ?? previous?.adapter ?? undefined;
    // A model chosen in the continue dialog belongs to the harness it was
    // chosen for, and is sent as the native id (`gpt-6.1-sol`), so it always
    // wins; createTask still validates it against the live list. The previous
    // run's model only carries over when the harness does: another harness
    // cannot run it.
    const model = payload.model ?? (adapter === previous?.adapter ? previous?.model : undefined) ?? undefined;

    const title = `Continue: ${String(ws.title).slice(0, 50)}`;
    const created = await this.createTask(
      {
        projectId: ws.project_id,
        // Continue in the same repository, not whichever happens to be first
        // in a multi-repository project.
        repoId: ws.repo_id ?? undefined,
        // A continued workstream still delivers the same planning ticket. Losing
        // this link detached PR #57/#59 from their cards and left those tickets
        // stranded in In Progress even after the work merged.
        projectTaskId: ws.project_task_id ?? undefined,
        title,
        objective: transcript,
        risk: "low",
        attachments: withTicketImages([], sourceImages.map(({ name, mimeType, data }) => ({ name, mimeType, data }))),
        adapter,
        model,
        // An account belongs to one harness, so the last run's only carries
        // over when the harness does.
        profileId: payload.profileId ?? (adapter === lastRun?.adapter ? lastRun?.profile_id : undefined) ?? undefined,
      },
      actorId,
      // The work is on the branch, not in the transcript: continue there, with its pull request.
      archiveSource ? continuationOf(ws) : undefined,
    );
    if (!created.ok) return created;

    if (archiveSource) {
      await this.setArchived(workstreamId, true, actorId, "archived by user", undefined, false);
    }

    return {
      ok: true,
      result: {
        ...created.result,
        from: workstreamId,
        archivedSource: archiveSource,
      },
    };
  }

  /** Run the next design stage with this reply as its notes. */
  async sendDesignMessageNow(payload: { reviewId: string; text: string; attachments?: unknown[]; harness?: string; model?: string; profileId?: string }): Promise<CommandResult> {
    const sent = await sendDesignMessage(this.db, payload, this.designStageExecution());
    if (!sent.ok) return { ok: false, error: sent.error };
    if (sent.contactedBoard) {
      this.boardChanged();
      this.projectsChanged();
    }
    return { ok: true, result: { review: sent.review, version: sent.version } };
  }

  async messageWorkstream(
    workstreamId: string,
    textInput: string,
    attachmentsInput: unknown,
    actorId: string,
    interrupt = false,
    mode = "work",
    /** More on the stored message: an agent's question carries its author and thread (agent-threads.ts). */
    annotation: Record<string, unknown> = {},
  ): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };

    const text = String(textInput ?? "").trim();
    let prepared: PreparedAttachment[];
    try {
      prepared = prepareAttachments(attachmentsInput ?? []);
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
    if (!text && prepared.length === 0) {
      return { ok: false, error: "Message text or an image is required" };
    }
    const attachments = attachmentRefs(prepared);

    const latest = await this.db.one<Row>(
      `select * from runs where workstream_id = $1 order by created_at desc limit 1`,
      [workstreamId],
    );
    const active = latest && ["pending_approval", "queued", "leased", "running"].includes(String(latest.status));

    // Store the images before the event that references them, so a replay can
    // always resolve an attachment id.
    await insertAttachments(this.db, prepared, { workstreamId });

    await this.store.append(
      workstreamId,
      [{ type: "user.message", payload: { ...annotation, runId: latest?.id, text, attachments } }],
      actorId,
    );

    if (active && latest) {
      if (!interrupt) {
        return {
          ok: true,
          result: {
            queued: true,
            workstreamId,
            attachmentCount: attachments.length,
            note: "Recorded — applies when the current turn ends.",
          },
        };
      }
      // Steering now: stop this turn, keep the work it already produced, and let
      // the completion path start the follow-up with this message and images.
      //
      // Only the stop request is recorded here: the worker's completion (or
      // `reconcileEndedRuns` after a restart) appends run.cancelled, so the
      // timeline shows one cancellation with the real reason instead of two.
      await this.stopForSteering(workstreamId, String(latest.id), actorId);
      return {
        ok: true,
        result: { interrupted: true, workstreamId, runId: latest.id, attachmentCount: attachments.length },
      };
    }

    const started = await this.startContinuation(workstreamId, text, actorId, attachments, mode);
    return started.ok
      ? { ok: true, result: { ...started.result, attachments, queued: false } }
      : started;
  }

  /** Start a follow-up run in an existing workstream, reusing its adapter and profile. */
  private async startContinuation(
    workstreamId: string,
    text: string,
    actorId: string,
    attachments: AttachmentRef[] = [],
    mode = "work",
  ): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };

    const previous = await this.db.one<Row>(
      `select * from runs where workstream_id = $1 order by created_at desc limit 1`,
      [workstreamId],
    );
    const previousTask = previous
      ? await this.db.one<Row>(`select * from tasks where id = $1`, [previous.task_id])
      : null;
    const imported = parseImportedSession(ws.imported_session);

    const taskId = newId("task");
    const runId = newId("run");
    // An imported Conductor session has no Autopilot run yet; inherit its
    // harness and model so a follow-up picks up where Conductor left off.
    // A follow-up keeps the previous harness only while the project still
    // allows it; otherwise it is routed like a new task and says why.
    const project = await this.db.one<Row>(`select configuration from projects where id = $1`, [ws.project_id]);
    const policy = projectHarnessPolicy(await effectiveConfiguration(this.db, project?.configuration));
    // A follow-up is still work on the same ticket. If that ticket has an
    // explicit harness choice (possibly changed after the last failure), it
    // wins; otherwise the previous run's harness is inherited.
    const linkedTask = ws.project_task_id
      ? await this.db.one<Row>(`select * from project_tasks where id = $1`, [ws.project_task_id])
      : null;
    const stored = linkedTask ? storedTaskWorker(linkedTask) : null;
    // A follow-up is still work on the same risky branch: inherit the gate so a
    // steering message cannot turn a high-risk task into an ungated run.
    const risk = previousTask?.risk ?? "low";
    const requiresApproval = continuationRequiresApproval(previousTask);
    const routingRequest = stored
      ? { adapter: stored.adapter, model: stored.model ?? undefined }
      : {
          previous: {
            adapter: previous?.adapter ?? imported?.adapter ?? null,
            model: (previous ? previous.model : imported?.model) || null,
          },
        };
    const routing = await this.routeTurn(
      routingRequest,
      policy,
      {
        projectId: String(ws.project_id),
        title: text.slice(0, 200),
        objective: text,
        prompt: text,
        risk: String(risk),
      },
    );
    if ("error" in routing) return { ok: false, error: routing.error };
    const { adapter } = routing;
    const model = routing.model || null;
    // A follow-up keeps the previous turn's account; a re-routed one takes the project's account for its new harness.
    const preferredProfile = stored
      ? (stored.profileId ?? null)
      : routing.notice
        ? projectHarnessAccount(policy, adapter)
        : (previous?.profile_id ?? null);
    const account = await checkHarnessAccess(
      HARNESS_SPECS.workstream,
      policy,
      { adapter, profileId: preferredProfile },
      (id) => profilePayload(this.db, id),
      await configuredAccounts(this.db),
    );
    if ("error" in account) return { ok: false, error: account.error };
    const sandboxError = account.sandboxRequested ? await this.sandboxUnavailable() : null;
    if (sandboxError) return { ok: false, error: sandboxError };
    const { profileId } = account;
    const label = text || `${attachments.length} attached image${attachments.length === 1 ? "" : "s"}`;
    const title = label.length > 70 ? `${label.slice(0, 67)}…` : label;

    await this.db.tx(async (tx) => {
      await tx.rows(
        `insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval, routing)
         values ($1,$2,$3,$4,$5,'queued',$6,$7::jsonb)`,
        [
          taskId,
          workstreamId,
          title,
          text,
          risk,
          requiresApproval,
          JSON.stringify({
            adapter,
            model,
            policy: stored ? "task" : "continuation",
            reasons: [
              "follow-up message",
              ...(stored ? ["the ticket's saved harness/model choice"] : []),
              ...(routing.notice ? [routing.notice] : []),
              routing.modelReason,
            ].filter(Boolean),
            mode: routing.mode,
            routedBy: routing.routedBy,
            fallback: routing.fallback,
            fallbackReason: routing.fallbackReason,
            confidence: routing.confidence,
          }),
        ],
      );
      await tx.rows(
        `insert into runs (id, task_id, workstream_id, attempt, status, mode, adapter, model, profile_id)
         values ($1,$2,$3,1,$4,$5,$6,$7,$8)`,
        [
          runId,
          taskId,
          workstreamId,
          requiresApproval ? "pending_approval" : "queued",
          mode,
          adapter,
          model,
          profileId,
        ],
      );
      if (attachments.length) {
        await linkAttachments(
          tx,
          attachments.map((attachment) => attachment.id),
          { workstreamId, taskId, runId },
        );
      }
    });

    const events: EventInput[] = [
      // The user.message above already carries these images; repeating them
      // here would render the same screenshot twice in Activity. The DB link
      // is what the worker actually reads.
      {
        type: "task.created",
        payload: { taskId, title, objective: text, risk, requiresApproval, attachments: [] },
      },
      {
        type: "routing.decided",
        payload: {
          taskId,
          adapter,
          model: model ?? "",
          policy: stored ? "task" : "continuation",
          reasons: [
            "follow-up message",
            ...(stored ? ["the ticket's saved harness/model choice"] : []),
            ...(routing.notice ? [routing.notice] : []),
            routing.modelReason,
          ].filter(Boolean),
          overridden: routing.mode === "explicit",
          modelReason: routing.modelReason,
          mode: routing.mode,
          routedBy: routing.routedBy,
          fallback: routing.fallback,
          fallbackReason: routing.fallbackReason,
          confidence: routing.confidence,
        },
      },
    ];
    events.push(...(await this.supersededPauseEvents(workstreamId)));
    if (routing.notice) events.push({ type: "run.progress", payload: { runId, message: routing.notice } });
    if (requiresApproval) {
      events.push(
        await this.requestExecutionApproval({
          workstreamId,
          taskId,
          runId,
          risk: String(risk),
          title,
          objective: text,
        }),
      );
    } else {
      events.push({ type: "run.queued", payload: { runId, taskId, attempt: 1, adapter, model: model ?? "" } });
    }
    await this.store.append(workstreamId, events, actorId);

    return { ok: true, result: { workstreamId, taskId, runId, requiresApproval } };
  }

  private async messageRun(runId: string, text: string, actorId: string): Promise<CommandResult> {
    const run = await this.db.one<Row>(`select * from runs where id = $1`, [runId]);
    if (!run) return { ok: false, error: "Unknown run" };
    await this.store.append(
      run.workstream_id,
      [{ type: "user.message", payload: { runId, text, attachments: [] } }],
      actorId,
    );
    return { ok: true };
  }

  private async resolveApproval(
    approvalId: string,
    decision: "approved" | "denied",
    note: string | undefined,
    actorId: string,
    remember = false,
    autoApprove = false,
    reach?: "computer" | "project",
    option?: number,
  ): Promise<CommandResult> {
    const approval = await this.db.one<Row>(`select * from approvals where id = $1`, [approvalId]);
    if (!approval) return { ok: false, error: "Unknown approval" };
    if (approval.status !== "pending") return { ok: false, error: "Approval already resolved" };

    // A target with its reach, or a command with "don't ask again" at a
    // reach: the investigation module records it. Auto-approve never applies.
    if (approval.action === DISCOVERY_ACCESS_ACTION) {
      if (autoApprove || remember) return { ok: false, error: "An access request is answered by the user each time" };
      return this.answerDiscoveryAccess(approval, decision, note, actorId);
    }
    if (approval.action === DISCOVERY_CHOICE_ACTION) {
      if (autoApprove || remember) return { ok: false, error: "A choice of approach is the user's each time" };
      return this.answerDiscoveryChoice(approval, decision, note, option, actorId);
    }

    if (isInvestigateApprovalAction(approval.action)) {
      if (autoApprove) return { ok: false, error: "Investigation approvals always ask; auto-approve does not apply" };
      const decided = await this.investigations.resolveApproval(approval, decision, actorId, { reach, remember });
      if (!decided.ok) return { ok: false, error: decided.error };
      await this.db.rows(
        `update approvals set status = $2, note = $3, resolved_at = now(), resolved_by = $4 where id = $1`,
        [approvalId, decision, note ?? null, actorId],
      );
      await this.store.append(
        String(approval.workstream_id),
        [{ type: "approval.resolved", payload: { approvalId, decision, ...(note ? { note } : {}), ...(decided.rule ? { rule: decided.rule } : {}) } }],
        actorId,
      );
      return { ok: true };
    }

    if (autoApprove) {
      if (decision !== "approved" || approval.action !== "tool") {
        return { ok: false, error: "Only an approved tool call can switch on auto-approve" };
      }
      const projectId = await this.approvalProjectId(approval);
      if (!projectId) return { ok: false, error: "Unknown workstream" };
      const result = await this.resolveApproval(approvalId, decision, note, actorId);
      if (!result.ok) return result;
      await this.setProjectAutoApprove(projectId);
      await this.releasePendingToolApprovals(projectId, actorId);
      return result;
    }

    if (approval.action === "tool") {
      const live = approval.review_id || approvalChat(approval.scope)
        ? (await this.db.one<Row>(`select status from chat_turns where id = $1`, [approval.run_id]))?.status === "running"
        : runIsLive((await this.db.one<Row>(`select status from runs where id = $1`, [approval.run_id]))?.status);
      if (!live) return { ok: false, error: "The run that asked has already finished" };
    }
    const scope = (typeof approval.scope === "string" ? JSON.parse(approval.scope) : approval.scope) ?? {};
    const rule = remember && decision === "approved" && approval.action === "tool" && typeof scope.rule === "string"
      ? scope.rule
      : undefined;
    if (remember && decision === "approved" && !rule) {
      return { ok: false, error: "This approval cannot be remembered" };
    }
    if (rule) {
      const projectId = await this.approvalProjectId(approval);
      if (projectId) {
        await this.db.rows(
          `insert into tool_approval_rules (project_id, rule, created_by) values ($1, $2, $3)
           on conflict (project_id, rule) do nothing`,
          [projectId, rule, actorId],
        );
      }
    }

    // Identity and write approvals (and their follow-ups) belong to the access
    // module. They are never released by auto-approve or a remembered rule.
    const accessCtx = { db: this.db, store: this.store };
    const accessAction = isAccessApprovalAction(approval.action);
    if (accessAction) {
      const checked = await precheckAccessApproval(accessCtx, approval, decision);
      if (!checked.ok) return { ok: false, error: checked.error };
    }

    // Only execution approvals own a run. Other approval scopes record their
    // decision here without queueing or cancelling unrelated work.
    const gatesRun = approvalGatesRun(approval.action);
    const run = gatesRun && approval.run_id
      ? await this.db.one<Row>(`select * from runs where id = $1`, [approval.run_id])
      : null;
    if (gatesRun && !run) return { ok: false, error: "The run for this approval no longer exists" };
    if (gatesRun && run && !["pending_approval", "queued"].includes(String(run.status))) {
      return { ok: false, error: "The run is no longer waiting for approval" };
    }

    await this.db.rows(
      `update approvals set status = $2, note = $3, resolved_at = now(), resolved_by = $4 where id = $1`,
      [approvalId, decision, note ?? null, actorId],
    );

    const events: EventInput[] = [
      { type: "approval.resolved", payload: { approvalId, decision, note, ...(rule ? { rule } : {}) } },
    ];

    if (gatesRun && run) {
      if (decision === "approved") {
        events.push({
          type: "run.queued",
          payload: {
            runId: approval.run_id,
            taskId: approval.task_id,
            attempt: Number(run.attempt ?? 1),
            // The run row, not a hard-coded adapter: an approved Claude or
            // Codex run must dispatch to the harness the task actually chose.
            adapter: String(run.adapter),
            model: String(run.model ?? ""),
          },
        });
      } else {
        await this.db.rows(`update runs set finished_at = now() where id = $1`, [
          approval.run_id,
        ]);
        events.push({ type: "run.cancelled", payload: { runId: approval.run_id, reason: "approval denied" } });
      }
    }

    await this.appendApprovalEvents(
      { workstreamId: approval.workstream_id ?? null, reviewId: approval.review_id ?? null, runId: approval.run_id ?? null, chat: approvalChat(approval.scope) },
      events,
      actorId,
    );
    if (accessAction) await resolveAccessApproval(accessCtx, approval, decision, actorId);
    return { ok: true };
  }

  /** The project an approval's run belongs to, through its workstream or its design review. */
  private async approvalProjectId(approval: Row): Promise<string | null> {
    const chat = approvalChat(approval.scope);
    if (chat) return chat.projectId;
    const owner = approval.review_id
      ? await this.db.one<Row>(`select project_id from design_reviews where id = $1`, [approval.review_id])
      : await this.db.one<Row>(`select project_id from workstreams where id = $1`, [approval.workstream_id]);
    return owner?.project_id ? String(owner.project_id) : null;
  }

  /** Switch a project's tool calls to auto-approve, keeping the rest of its configuration. */
  private async setProjectAutoApprove(projectId: string): Promise<void> {
    const project = await this.db.one<Row>(`select configuration from projects where id = $1`, [projectId]);
    if (!project) return;
    const configuration = parseJson(project.configuration);
    const next = {
      ...(configuration && typeof configuration === "object" && !Array.isArray(configuration) ? configuration : {}),
      [AUTO_APPROVE_TOOLS_KEY]: true,
    };
    await this.db.rows(`update projects set configuration = $2::jsonb, updated_at = now() where id = $1`, [
      projectId,
      JSON.stringify(next),
    ]);
    this.projectsChanged();
  }

  /**
   * Approve every tool call still waiting in a project, once it auto-approves.
   *
   * Runs elsewhere in the project are blocked on the same kind of question; an
   * approval whose run already ended is left for `resolveApproval` to refuse.
   * An always-ask one (an approval-gated GitHub operation) waits for the user.
   */
  private async releasePendingToolApprovals(projectId: string, actorId: string): Promise<void> {
    const pending = await this.db.rows<Row>(
      `select a.id from approvals a
         left join workstreams w on w.id = a.workstream_id
         left join design_reviews r on r.id = a.review_id
        where coalesce(w.project_id, r.project_id, a.scope->'chat'->>'projectId') = $1 and a.action = 'tool' and a.status = 'pending'
          and coalesce(a.scope->>'alwaysAsk', 'false') <> 'true'
        order by a.requested_at`,
      [projectId],
    );
    for (const row of pending) {
      await this.resolveApproval(String(row.id), "approved", AUTO_APPROVED_NOTE, actorId);
    }
  }

  /**
   * Hide a workstream (and its branch) from the normal lists.
   *
   * This is intentionally not a delete: the event log, branch and runs stay
   * intact, so archiving is reversible and history remains readable from the
   * archive. The checkouts are only a cache of the branch, so they go: the
   * control plane's (`releaseWorkstream`) and every `git` transport worker's
   * (`workspaces.release`). A restored workstream's next run re-creates them.
   *
   * An archived workstream's open change request is superseded work, so it is
   * closed on the forge with `closeComment` saying why (#516). Restoring the
   * workstream does not reopen it: the forge's reopen is one click there, and
   * a change request the user closed by hand must stay closed.
   */
  private async setArchived(
    workstreamId: string,
    archived: boolean,
    actorId: string,
    archiveReason = "archived by user",
    closeComment?: string,
    closeChange = true,
  ): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };
    if (archived) {
      // Nothing of an archived workstream runs on: not a queued run, and not a paused one continuing by itself.
      const unfinished = await this.db.rows<Row>(
        `select id from runs where workstream_id = $1 and status not in ('completed','failed','cancelled')`,
        [workstreamId],
      );
      for (const run of unfinished) await this.cancelRun(String(run.id), actorId, `the workstream was ${archiveReason}`);
      await this.releaseCheckouts(ws);
    }

    await this.store.append(
      workstreamId,
      [
        {
          type: archived ? "workstream.archived" : "workstream.unarchived",
          payload: { reason: archived ? archiveReason : "restored by user" },
        },
      ],
      actorId,
    );
    const closedChange = archived && closeChange
      ? await this.closeArchivedChange(ws, closeComment ?? archivedChangeComment(String(ws.title ?? workstreamId)), actorId)
      : null;

    return {
      ok: true,
      result: { workstreamId, archived, branch: ws.branch, ...(closedChange ? { closedChange } : {}) },
    };
  }

  /**
   * Best-effort: the archive has already happened, so a forge that cannot be
   * reached leaves the change request open and is logged, never an error.
   */
  private async closeArchivedChange(ws: Row, comment: string, actorId: string): Promise<{ number: number; url: string } | null> {
    try {
      const closed = await closeSupersededChangeRequest(this.db, this.store, ws, comment, actorId);
      return closed ? { number: closed.number, url: closed.url } : null;
    } catch (err) {
      console.warn(
        `[api] could not close the change request of archived workstream ${ws.id}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return null;
    }
  }

  /**
   * Remove a finished (merged or archived) workstream's checkouts: the control
   * plane's (`releaseWorkstream`) and every `git` transport worker's
   * (`workspaces.release`). A run still in flight keeps its worktree (removing
   * it would pull the floor from under the harness); the checkout then goes at
   * the next sweep (`releaseFinishedCheckouts`). Best-effort: a failure is
   * logged and never blocks the merge or archive.
   */
  private async releaseCheckouts(ws: Row): Promise<void> {
    const workstreamId = String(ws.id);
    const active = await this.db.one<Row>(
      `select 1 from runs where workstream_id = $1 and status in (${IN_FLIGHT_RUN_STATUSES}) limit 1`,
      [workstreamId],
    );
    if (active) return;
    const repo = ws.repo_id ? await this.db.one<Row>(`select mirror_path from repos where id = $1`, [ws.repo_id]) : null;
    if (repo?.mirror_path && ws.workspace_mode !== "forge") {
      try {
        await this.repos.releaseWorkstream(String(repo.mirror_path), workstreamId);
      } catch (err) {
        console.warn(`[api] could not remove the checkout of finished workstream ${workstreamId}: ${err instanceof Error ? err.message : String(err)}`);
      }
    }
    this.hub?.releaseWorkspaces([workstreamId]);
  }

  /**
   * Remove the control plane's checkouts of every finished workstream that a
   * merge or archive did not release at the time: a run was still in flight,
   * or the workstream finished before merges released checkouts. Returns how
   * many were released.
   */
  async releaseFinishedCheckouts(): Promise<number> {
    const checkedOut = new Set(await this.repos.checkedOutWorkstreams());
    if (checkedOut.size === 0) return 0;
    const finished = await this.db.rows<Row>(
      `select * from workstreams w
        where (w.archived = true or w.status = 'done')
          and not exists (select 1 from runs r where r.workstream_id = w.id and r.status in (${IN_FLIGHT_RUN_STATUSES}))`,
    );
    let released = 0;
    for (const ws of finished) {
      if (!checkedOut.has(String(ws.id))) continue;
      await this.releaseCheckouts(ws);
      released += 1;
    }
    return released;
  }

  /**
   * The latest title/description an agent supplied through the run tool.
   *
   * Events are the durable record: a request survives the run that made it, and
   * a projection rebuild does not need a separate table to recover it.
   */
  private async requestedChange(runId: string): Promise<{
    title?: string;
    body?: string;
    draft?: boolean;
    followUps: string[];
  } | null> {
    const row = await this.db.one<Row>(
      `select payload from events
        where run_id = $1 and type = 'change.requested'
        order by seq desc limit 1`,
      [runId],
    );
    if (!row) return null;
    const payload = (typeof row.payload === "string" ? JSON.parse(row.payload) : row.payload) ?? {};
    return {
      title: typeof payload.title === "string" ? payload.title : undefined,
      body: typeof payload.body === "string" ? payload.body : undefined,
      draft: Boolean(payload.draft),
      followUps: cleanFollowUps(payload.followUps),
    };
  }

  /**
   * Push the workstream branch and open a reviewable change.
   *
   * The branch is pushed from the bare mirror, not from a worktree, so the
   * reviewed commit is exactly the one the platform committed — there is no
   * second working copy that could differ.
   */
  private async openChange(payload: CommandPayload<"workstream.openChange">, actorId: string): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [payload.workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };
    if (ws.pr_url) return { ok: false, error: `A change request is already open: ${ws.pr_url}` };
    if (!ws.repo_id) return { ok: false, error: "No repository linked to this workstream" };

    const repo = await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo) return { ok: false, error: "Unknown repository" };
    if (!repo.remote_url) {
      return { ok: false, error: "This repository has no remote — add one to open a change request" };
    }

    const latestRun = await this.db.one<Row>(
      `select * from runs where workstream_id = $1 order by created_at desc limit 1`,
      [ws.id],
    );
    if (!latestRun || latestRun.status !== "completed") {
      return { ok: false, error: "The latest run has not completed; there is nothing to review yet" };
    }

    // A manual open still uses what the agent asked for, unless the caller
    // explicitly overrode the title or body.
    const requested = await this.requestedChange(latestRun.id);
    return this.openChangeFor(
      ws,
      latestRun,
      {
        title: payload.title ?? requested?.title,
        body: payload.body ?? requested?.body,
        draft: payload.draft ?? requested?.draft,
        provider: payload.provider,
      },
      actorId,
    );
  }

  private async openChangeFor(
    ws: Row,
    run: Row,
    payload: { title?: string; body?: string; draft?: boolean; provider?: string },
    actorId: string,
  ): Promise<CommandResult> {
    if (!ws.repo_id) return { ok: false, error: "No repository linked to this workstream" };
    const repo = await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo) return { ok: false, error: "Unknown repository" };
    if (!repo.remote_url) {
      return { ok: false, error: "This repository has no remote — add one to open a change request" };
    }

    const provider = await providerForRemote(repo.remote_url, payload.provider ?? ws.pr_provider ?? repo.provider ?? null);
    const status = await provider.detect();
    if (!status.available) return { ok: false, error: `${provider.label} is unavailable: ${status.detail}` };
    if (!status.capabilities.changeRequests) {
      return { ok: false, error: `${provider.label} does not support change requests` };
    }

    const repoPath = this.repos.mirrorPath(repo.id);
    const baseBranch = ws.base_branch ?? "main";
    const forgeMode = ws.workspace_mode === "forge";
    try {
      // The worker already pushed a forge workspace's branch, so the forge
      // answers what the mirror would. A conflict then shows on the change
      // request itself, which is where the provider reports mergeability.
      const ahead = forgeMode
        ? (await provider.compare(repo.remote_url, baseBranch, ws.branch)).aheadBy
        : await this.commitsAheadOfFetchedBase(repoPath, repo.remote_url, baseBranch, ws.branch);
      if (ahead === 0) {
        return {
          ok: false,
          error: `${ws.branch} has no commits beyond the latest ${baseBranch}, so there is nothing to review. Archive the workstream instead.`,
        };
      }
      if (ahead === "conflict") {
        return {
          ok: false,
          error: `The branch conflicts with the latest ${baseBranch}. Resolve the conflict and rerun before opening a pull request.`,
        };
      }
    } catch (err) {
      if (forgeMode && err instanceof ForgeRefNotFoundError) {
        const held = unpushedWorkOf(ws);
        return { ok: false, error: branchNotOnForgeMessage(provider.label, held ? await this.runtimeName(held.runtimeId) : null) };
      }
      const detail = err instanceof Error ? err.message : String(err);
      return { ok: false, error: `Could not verify ${ws.branch} against the latest ${baseBranch}: ${detail}` };
    }

    if (!forgeMode) {
      try {
        await provider.push(repoPath, ws.branch, repo.remote_url);
      } catch (err) {
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      }
    }

    const stats = (typeof ws.stats === "string" ? JSON.parse(ws.stats) : ws.stats) ?? {};
    const source: ChangeRequestSource = {
      title: ws.title,
      objective: ws.objective,
      summary: run.summary,
      branch: ws.branch,
      stats,
    };
    // The design this run was supplied is stamped from its record, before the
    // ticket's closing phrase, which stays the last line.
    let draft = withDesignReference(resolveChangeRequest(source, payload), runSuppliedDesign(run));
    // Pair the PR with its planning ticket. The title/body carry the ticket
    // reference and the provider-native closing phrase, so a merge closes a
    // GitHub issue or moves a Linear ticket to its completed state. Partial
    // work (another workstream on the same card is still open) uses the
    // non-closing phrase instead.
    if (ws.project_task_id) {
      const task = await this.db.one<Row>(`select * from project_tasks where id = $1`, [
        String(ws.project_task_id),
      ]);
      const ticket = task ? ticketForProjectTask(task, parseRepoSlug(repo.remote_url)) : null;
      if (ticket) {
        const partial = await isPartialDelivery(this.db, ws.id, String(ws.project_task_id));
        draft = withDeliveryTicket(draft, ticket, partial);
      }
    }

    let change;
    try {
      change = await provider.createChangeRequest({
        repo: { slug: parseRepoSlug(repo.remote_url) ?? repo.name, remoteUrl: repo.remote_url },
        head: ws.branch,
        base: ws.base_branch,
        title: draft.title,
        body: draft.body,
        draft: draft.draft,
      });
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    await this.store.append(
      ws.id,
      [
        {
          type: "change.opened",
          payload: {
            provider: change.provider,
            number: change.number,
            url: change.url,
            head: ws.branch,
            base: ws.base_branch,
          },
        },
      ],
      actorId,
    );

    // Opening a review is delivery progress, not completion: the card moves to
    // In Review and waits for the provider-confirmed merge.
    if (await advanceProjectTaskForDelivery(this.db, ws.project_task_id, "in_review")) {
      this.boardChanged();
    }

    await this.publishChangeEvent("pr.opened", run, ws, repo, {
      number: change.number,
      url: change.url,
      title: draft.title,
      base: ws.base_branch,
    });

    return {
      ok: true,
      result: { provider: change.provider, number: change.number, url: change.url, branch: ws.branch },
    };
  }

  /**
   * A mirror branch against the freshly fetched base: how many commits it is
   * ahead (null when unreadable), or "conflict". A PR is not "ready" if it
   * conflicts, so this runs before the push.
   */
  private async commitsAheadOfFetchedBase(
    repoPath: string,
    remoteUrl: string,
    baseBranch: string,
    branch: string,
  ): Promise<number | null | "conflict"> {
    const base = await this.repos.fetchBase(repoPath, remoteUrl, baseBranch);
    const ahead = await this.repos.commitsAhead(repoPath, base.ref, branch);
    if (ahead === 0) return 0;
    return (await this.repos.hasMergeConflict(repoPath, base.ref, branch)) === true ? "conflict" : ahead;
  }

  /**
   * Tell the project's workflow a change request was opened or updated, so a
   * Review node linked to it runs. The Engineering node is the source. A
   * delivery problem is recorded on the workstream and never fails the push.
   */
  private async publishChangeEvent(
    type: "pr.opened" | "pr.updated",
    run: Row,
    ws: Row,
    repo: Row,
    change: { number: number | null; url: string; base: string | null; title?: string },
  ): Promise<void> {
    try {
      let paths: string[] = [];
      try {
        // Read from the forge, so a forge workspace needs no mirror to answer.
        const provider = await providerForRemote(repo.remote_url, ws.pr_provider ?? repo.provider ?? null);
        const compared =
          change.number != null && provider.changeRequestDiff
            ? await provider.changeRequestDiff(repo.remote_url, change.number)
            : await provider.compare(repo.remote_url, change.base ?? "main", ws.branch);
        paths = compared.files.map((file) => file.path);
      } catch {
        // Unreadable paths reach Review as an empty list, which it treats as high risk.
      }
      const sourceNodeId = await workflowNodeIdForAgent(this.db, String(ws.project_id), ENGINEERING_AGENT);
      await deliverWorkflowEvent(this.db, {
        projectId: String(ws.project_id),
        type,
        ...(sourceNodeId ? { sourceNodeId } : {}),
        payload: {
          id: String(ws.id),
          workstreamId: String(ws.id),
          ...(ws.project_task_id ? { taskId: String(ws.project_task_id) } : {}),
          title: change.title ?? String(ws.title ?? ""),
          number: change.number,
          url: change.url,
          head: ws.branch,
          base: change.base ?? "main",
          remoteUrl: repo.remote_url,
          paths,
        },
      });
    } catch (err) {
      await this.store.append(
        ws.id,
        [{ type: "change.failed", payload: { runId: run.id, error: `${type} could not be delivered to the workflow: ${err instanceof Error ? err.message : String(err)}`, automatic: true } }],
        "worker",
      );
    }
  }

  /** Record a failure without turning a completed run into a failed one. */
  private async recordChangeFailure(run: Row, ws: Row, error: string, automatic: boolean): Promise<void> {
    await this.store.append(
      ws.id,
      [{ type: "change.failed", payload: { runId: run.id, error, automatic } }],
      "worker",
    );
  }

  /**
   * Open the pull request when a run finishes.
   *
   * This is what makes PR creation automatic rather than a manual UI step. The
   * agent's tool only supplies copy; the commit and the push happen here, after
   * the runtime has committed the worktree, so the PR cannot point at a partial
   * change. A follow-up run on a workstream that already has a PR pushes the
   * updated branch to the existing review instead of opening a second one.
   */
  private async autoOpenChange(
    run: Row,
    ws: Row,
    diffstat: { files: number; additions: number; deletions: number } | undefined,
  ): Promise<void> {
    if (!ws.repo_id) return;
    const repo = await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo?.remote_url) return;

    const requested = await this.requestedChange(run.id);
    // Nothing changed, so there is nothing to review. The request (if any) is
    // left in the log rather than converted into a confusing empty PR. An
    // existing review is different: a merge commit can be net-zero against the
    // old head yet still be what clears the provider's conflict, so push it.
    if ((!diffstat || diffstat.files === 0) && !ws.pr_url) return;

    const provider = await providerForRemote(repo.remote_url, ws.pr_provider ?? repo.provider ?? null);
    // A local mirror has no review step at all; that is the normal path, not a
    // failed PR attempt.
    if (provider.id === "local") return;

    const status = await provider.detect().catch((err): { available: boolean; capabilities: { changeRequests: boolean }; detail: string } => ({
      available: false,
      capabilities: { changeRequests: false },
      detail: err instanceof Error ? err.message : String(err),
    }));
    if (!status.available || !status.capabilities.changeRequests) {
      // The platform promised an automatic review by routing a remote repo
      // through this path, so a provider that cannot honour it is visible.
      await this.recordChangeFailure(
        run,
        ws,
        `${provider.label} cannot open the pull request: ${status.detail}`,
        true,
      );
      return;
    }

    const repoPath = this.repos.mirrorPath(repo.id);
    if (ws.pr_url) {
      // The worker's own push already moved a forge workspace's review head.
      // Keep the existing review current after a follow-up turn. A push failure
      // is reported but never rewrites the run outcome.
      try {
        if (ws.workspace_mode !== "forge") await provider.push(repoPath, ws.branch, repo.remote_url, ws.branch);
      } catch (err) {
        await this.recordChangeFailure(
          run,
          ws,
          `Could not update ${ws.pr_url}: ${err instanceof Error ? err.message : String(err)}`,
          false,
        );
        return;
      }
      await this.publishChangeEvent("pr.updated", run, ws, repo, {
        number: changeRequestNumber(ws.pr_number, ws.pr_url),
        url: ws.pr_url,
        base: ws.base_branch,
      });
      return;
    }

    const result = await this.openChangeFor(
      ws,
      run,
      { title: requested?.title, body: requested?.body, draft: requested?.draft },
      "worker",
    );
    if (!result.ok) {
      await this.recordChangeFailure(run, ws, result.error ?? "Could not open the pull request", !requested);
    }
  }

  /**
   * Import an existing harness config directory as a named profile. Re-importing
   * the same name refreshes the snapshot rather than creating a duplicate.
   */
  private async importHarnessProfile(payload: CommandPayload<"harness.profile.import">): Promise<CommandResult> {
    const result = await importProfile(this.db, {
      harnessId: payload.harnessId,
      sourcePath: payload.path,
      name: payload.name,
      settings: payload.settings,
    });
    if (!result.ok) return { ok: false, error: result.error ?? "Import failed" };
    return {
      ok: true,
      result: { profile: result.profile, skipped: result.skipped ?? 0, truncated: result.truncated ?? false },
    };
  }

  /**
   * Register a project and the repositories that belong to it.
   *
   * The old command conflated the two: creating a project cloned exactly one
   * repository and every later lookup assumed that relationship. Now the
   * project row is created first and its repositories are a collection, so a
   * project can start with none, one, or several checkouts.
   */
  private async createProject(payload: CommandPayload<"project.create">): Promise<CommandResult> {
    const name = String(payload.name).trim();
    if (!name) return { ok: false, error: "A project name is required" };
    const slug = slugify(name);
    const existing = await this.db.one<Row>(`select id from projects where slug = $1`, [slug]);
    if (existing) return { ok: false, error: `A project named "${name}" already exists` };

    const inputs = projectRepositoryInputs(payload);
    const projectId = newId("proj");
    const orderRow = await this.db.one<Row>(`select coalesce(max(sort_order), -1) + 1 as next from projects`);
    const sortOrder = Number(orderRow?.next ?? 0);

    const seenRemotes = new Set<string>();
    const prepared: Row[] = [];
    for (const input of inputs) {
      const normalized = normalizeRemoteUrl(input.remoteUrl?.trim() || null);
      if (normalized && seenRemotes.has(normalized)) {
        return { ok: false, error: `The repository ${input.remoteUrl} is already part of this project` };
      }
      if (normalized) seenRemotes.add(normalized);
      const repo = await this.prepareRepository(projectId, input, prepared.length, name);
      if ("error" in repo) return { ok: false, error: repo.error };
      prepared.push(repo.repo);
    }

    const organization = organizationFromRemote(prepared[0]?.remote_url ?? null);
    const stage = projectStageFrom(payload.stage ?? "active");
    await this.db.tx(async (tx) => {
      await tx.rows(
        `insert into projects (id, name, slug, description, stage, organization, sort_order, configuration)
         values ($1,$2,$3,$4,$5,$6,$7,$8::jsonb)`,
        [
          projectId,
          name,
          slug,
          String(payload.description ?? ""),
          stage,
          organization,
          sortOrder,
          JSON.stringify(payload.configuration ?? {}),
        ],
      );
      for (const repo of prepared) await insertRepository(tx, repo);
    });

    this.projectsChanged();
    return {
      ok: true,
      result: {
        projectId,
        project: await loadProjectView(this.db, projectId),
        repoId: prepared[0]?.id ?? null,
        repositories: prepared.map((repo) => repo.id),
        organization,
      },
    };
  }

  /** Rename a project, change its description, or replace its configuration. */
  private async updateProject(payload: CommandPayload<"project.update">, actorId: string): Promise<CommandResult> {
    const project = await this.db.one<Row>(`select * from projects where id = $1`, [payload.projectId]);
    if (!project) return { ok: false, error: "Unknown project" };

    const name = payload.name === undefined ? project.name : String(payload.name).trim();
    if (!name) return { ok: false, error: "A project name is required" };
    const description = payload.description === undefined ? project.description ?? "" : String(payload.description);
    const stage = payload.stage === undefined ? projectStageFrom(project.stage) : projectStageFrom(payload.stage);
    // jsonb is returned as an object by the current drivers, but an older row
    // (or a driver configured differently) can hand back the raw JSON string.
    let configuration = payload.configuration;
    if (configuration === undefined) {
      try {
        configuration =
          typeof project.configuration === "string"
            ? JSON.parse(project.configuration)
            : project.configuration ?? {};
      } catch {
        configuration = {};
      }
    } else {
      configuration = keepProjectWorkflow(project.configuration, keepPlaybookRecords(project.configuration, configuration));
    }

    try {
      await this.db.rows(
        `update projects
            set name = $2, description = $3, stage = $4, configuration = $5::jsonb, updated_at = now()
          where id = $1`,
        [payload.projectId, name, description, stage, JSON.stringify(configuration)],
      );
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
    if (projectAutoApprovesTools(configuration) && !projectAutoApprovesTools(parseJson(project.configuration))) {
      await this.releasePendingToolApprovals(payload.projectId, actorId);
    }

    this.projectsChanged();
    return {
      ok: true,
      result: { projectId: payload.projectId, project: await loadProjectView(this.db, payload.projectId) },
    };
  }

  /** Attach another repository to an existing project. */
  private async addRepository(payload: CommandPayload<"project.addRepository">): Promise<CommandResult> {
    const project = await this.db.one<Row>(`select id, name from projects where id = $1`, [payload.projectId]);
    if (!project) return { ok: false, error: "Unknown project" };

    const input: RepositoryInput =
      payload.repository ??
      ({
        name: payload.name,
        remoteUrl: payload.remoteUrl,
        defaultBranch: payload.defaultBranch,
        sourcePath: payload.sourcePath,
      } satisfies RepositoryInput);
    if (!repositoryHasIdentity(input)) {
      return { ok: false, error: "A repository remote URL, source path, or name is required" };
    }

    const normalized = normalizeRemoteUrl(input.remoteUrl?.trim() || null);
    if (normalized) {
      const existing = await this.db.rows<Row>(
        `select id, remote_url from repos where project_id = $1`,
        [payload.projectId],
      );
      if (existing.some((repo) => normalizeRemoteUrl(repo.remote_url) === normalized)) {
        return { ok: false, error: `The repository ${input.remoteUrl} is already part of this project` };
      }
    }

    const orderRow = await this.db.one<Row>(
      `select coalesce(max(sort_order), -1) + 1 as next from repos where project_id = $1`,
      [payload.projectId],
    );
    const prepared = await this.prepareRepository(
      payload.projectId,
      input,
      Number(orderRow?.next ?? 0),
      String(project.name),
    );
    if ("error" in prepared) return { ok: false, error: prepared.error };
    const repo = prepared.repo;

    try {
      await this.db.tx((tx) => insertRepository(tx, repo));
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    this.projectsChanged();
    return {
      ok: true,
      result: { projectId: payload.projectId, repoId: repo.id, project: await loadProjectView(this.db, payload.projectId) },
    };
  }

  /**
   * Attach a repository that already exists in another project.
   *
   * Import creates one project per repository, so a product that spans several
   * checkouts can start as several tabs. Rather than cloning each checkout
   * again, assignment moves the repository row and the workstreams that use it.
   * A planning link that belonged to the old project is cleared: leaving it
   * would point a task at work now owned by a different project.
   */
  private async assignRepository(payload: CommandPayload<"project.assignRepository">): Promise<CommandResult> {
    const target = await this.db.one<Row>(`select id, name from projects where id = $1`, [payload.projectId]);
    if (!target) return { ok: false, error: "Unknown project" };
    const repo = await this.db.one<Row>(`select * from repos where id = $1`, [payload.repoId]);
    if (!repo) return { ok: false, error: "Unknown repository" };
    if (repo.project_id === payload.projectId) {
      return { ok: false, error: "That repository is already part of this project" };
    }
    const source = await this.db.one<Row>(
      `select id, name, external_source from projects where id = $1`,
      [repo.project_id],
    );

    const normalized = normalizeRemoteUrl(repo.remote_url ?? null);
    if (normalized) {
      const siblings = await this.db.rows<Row>(
        `select id, remote_url from repos where project_id = $1`,
        [payload.projectId],
      );
      if (siblings.some((row) => normalizeRemoteUrl(row.remote_url) === normalized)) {
        return { ok: false, error: `The repository ${repo.remote_url} is already part of this project` };
      }
    }

    const targetState = await this.db.one<Row>(
      `select coalesce(max(sort_order), -1) + 1 as next, count(*)::int as total
         from repos where project_id = $1`,
      [payload.projectId],
    );
    const nextOrder = Number(targetState?.next ?? 0);
    const emptyTarget = Number(targetState?.total ?? 0) === 0;
    const moved = await this.db.one<Row>(
      `select count(*)::int as n from workstreams where repo_id = $1`,
      [repo.id],
    );
    const detached = await this.db.one<Row>(
      `select count(*)::int as n
         from workstreams w
        where w.repo_id = $1 and w.project_task_id is not null
          and not exists (
            select 1 from project_tasks t
             where t.id = w.project_task_id and t.project_id = $2
          )`,
      [repo.id, payload.projectId],
    );
    const organization = organizationFromRemote(repo.remote_url ?? null);
    let sourceProjectRemoved = false;

    try {
      await this.db.tx(async (tx) => {
        await tx.rows(
          `update repos
              set project_id = $2, sort_order = $3, updated_at = now()
            where id = $1`,
          [repo.id, payload.projectId, nextOrder],
        );
        await tx.rows(
          `update workstreams w
              set project_id = $2,
                  project_task_id = case
                    when w.project_task_id is null then null
                    when exists (
                      select 1 from project_tasks t
                       where t.id = w.project_task_id and t.project_id = $2
                    ) then w.project_task_id
                    else null
                  end
            where w.repo_id = $1`,
          [repo.id, payload.projectId],
        );

        // A project created empty has no organisation of its own yet; the
        // first repository assigned to it supplies the group its tab uses.
        if (emptyTarget) {
          await tx.rows(
            `update projects set organization = coalesce($2, organization), updated_at = now() where id = $1`,
            [payload.projectId, organization],
          );
        }

        // Imported projects are placeholder containers created one-per-repo.
        // When the last repository and its work have moved away, remove the
        // dead tab. A project the user created is left alone even when empty.
        if (source?.external_source === "conductor") {
          const remaining = await tx.one<Row>(
            `select
               (select count(*)::int from repos where project_id = $1) as repos,
               (select count(*)::int from project_tasks where project_id = $1) as tasks,
               (select count(*)::int from workstreams where project_id = $1) as workstreams`,
            [source.id],
          );
          if (
            Number(remaining?.repos ?? 0) === 0 &&
            Number(remaining?.tasks ?? 0) === 0 &&
            Number(remaining?.workstreams ?? 0) === 0
          ) {
            await tx.rows(`delete from projects where id = $1`, [source.id]);
            sourceProjectRemoved = true;
          }
        }
      });
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    this.projectsChanged();
    return {
      ok: true,
      result: {
        projectId: payload.projectId,
        repoId: repo.id,
        sourceProjectId: repo.project_id,
        sourceProjectRemoved,
        movedWorkstreams: Number(moved?.n ?? 0),
        clearedPlanningLinks: Number(detached?.n ?? 0),
        project: await loadProjectView(this.db, payload.projectId),
      },
    };
  }

  /**
   * Detach a repository that has never been used for work.
   *
   * Deleting a repository with workstreams would leave branches and runs
   * pointing at a row that no longer exists, so the command fails closed and
   * tells the caller how much work is attached.
   */
  private async removeRepository(payload: CommandPayload<"project.removeRepository">): Promise<CommandResult> {
    const project = await this.db.one<Row>(`select id from projects where id = $1`, [payload.projectId]);
    if (!project) return { ok: false, error: "Unknown project" };
    const repo = await this.db.one<Row>(
      `select * from repos where id = $1 and project_id = $2`,
      [payload.repoId, payload.projectId],
    );
    if (!repo) return { ok: false, error: "The repository does not belong to this project" };
    const linked = await this.db.one<Row>(
      `select count(*)::int as n from workstreams where repo_id = $1`,
      [payload.repoId],
    );
    const workstreams = Number(linked?.n ?? 0);
    if (workstreams > 0) {
      return {
        ok: false,
        error: `This repository is used by ${workstreams} workstream${workstreams === 1 ? "" : "s"}; archive or move that work before removing it.`,
      };
    }

    try {
      await this.db.rows(`delete from repos where id = $1`, [payload.repoId]);
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    this.projectsChanged();
    return {
      ok: true,
      result: { projectId: payload.projectId, repoId: payload.repoId, project: await loadProjectView(this.db, payload.projectId) },
    };
  }

  /**
   * Resolve and (when possible) seed the mirror for one repository row.
   *
   * The row is only inserted by the caller after this succeeds, so a failed
   * clone does not leave half a project behind.
   */
  private async prepareRepository(
    projectId: string,
    input: RepositoryInput,
    sortOrder: number,
    fallbackName: string,
  ): Promise<{ repo: Row } | { error: string }> {
    const remoteUrl = input.remoteUrl?.trim() || null;
    const sourcePath = input.sourcePath?.trim() || null;
    const name = input.name?.trim() || repositoryNameFromRemote(remoteUrl) || fallbackName;
    if (!name) return { error: "A repository name or remote URL is required" };
    const defaultBranch = input.defaultBranch?.trim() || "main";
    if (input.localCheckout && !remoteUrl && !sourcePath) {
      return {
        error: `"${name}" has no remote, so no other computer could fetch it. Create a repository for it first (the app offers to), then add it.`,
      };
    }
    for (const local of [sourcePath, remoteUrl && isLocalPath(remoteUrl) ? remoteUrl : null]) {
      const refusal = local ? localPathRefusal(local) : null;
      if (refusal) return { error: refusal };
    }
    const repoId = newId("repo");
    let mirrorPath = this.repos.mirrorPath(repoId);
    // A forge repository is cloned only once a workstream needs the mirror; one worked on from the forge never does.
    const onForge = Boolean(remoteUrl) && !sourcePath && (await providerForRemote(remoteUrl)).id !== "local";

    if ((remoteUrl || sourcePath) && !onForge) {
      try {
        mirrorPath = await this.repos.prepareMirror(repoId, sourcePath, remoteUrl);
      } catch (err) {
        const detail = err instanceof Error ? err.message.split("\n").slice(-3).join(" ") : String(err);
        const source = sourcePath ?? remoteUrl;
        return { error: `Could not prepare repository "${name}" from ${source}: ${detail}` };
      }
    }

    return {
      repo: {
        id: repoId,
        project_id: projectId,
        name,
        mirror_path: mirrorPath,
        remote_url: remoteUrl,
        source_path: sourcePath,
        default_branch: defaultBranch,
        sort_order: sortOrder,
        local_checkout: input.localCheckout ?? null,
      },
    };
  }

  /** Record where a repository is checked out on the computer that asked. */
  private async linkCheckout(payload: CommandPayload<"project.repository.linkCheckout">): Promise<CommandResult> {
    const repo = await this.db.one<Row>(`select id from repos where id = $1 and project_id = $2`, [
      payload.repoId,
      payload.projectId,
    ]);
    if (!repo) return { ok: false, error: "The repository does not belong to this project" };
    await saveLocalSource(this.db, payload.repoId, payload.localCheckout);
    this.projectsChanged();
    return {
      ok: true,
      result: { projectId: payload.projectId, repoId: payload.repoId, project: await loadProjectView(this.db, payload.projectId) },
    };
  }

  /**
   * Create an empty private repository on a forge and hand the calling device
   * what it needs to push a checkout there. Nothing is linked to a project:
   * the app adds the repository once its push has landed.
   */
  private async createForgeRepository(payload: CommandPayload<"forge.repository.create">): Promise<CommandResult> {
    const provider = getProvider(payload.forge);
    const catalog = provider?.repositories;
    if (!provider || !catalog) {
      return { ok: false, error: `The forge "${payload.forge}" cannot create repositories here.` };
    }
    let repository: RepositoryChoice;
    try {
      repository = await catalog.create({
        ...(payload.owner ? { owner: payload.owner } : {}),
        name: payload.name,
        visibility: "private",
      });
    } catch (err) {
      return {
        ok: false,
        error: `The repository was not created: ${err instanceof Error ? err.message : String(err)}`,
      };
    }
    const device = payload.deviceId
      ? await this.db.one<Row>(
          `select public_key from client_devices where id = $1 and approval_state = 'approved' and public_key is not null`,
          [payload.deviceId],
        )
      : null;
    const access = await sealedForgeAccess(repository.remoteUrl, device?.public_key ? String(device.public_key) : null);
    return { ok: true, result: { repository, access } };
  }

  /**
   * Re-read the Conductor catalog and reconcile every imported project.
   *
   * This is the explicit form of the boot sync: refresh counts, repair the
   * placeholder state/history of workspaces imported by an older build, and
   * pick up Conductor workspaces opened since. No restart required.
   */
  private async resyncConductorWorkspaces(payload: { projectIds?: string[] }): Promise<CommandResult> {
    const result = await syncConductorWorkspaces(
      this.db,
      async (workstreamId, events) => {
        await this.store.append(workstreamId, events, "system:conductor");
      },
      { projectIds: payload.projectIds },
    );
    return { ok: true, result: { ...result } };
  }

  /**
   * Persist the complete tab order. A filtered UI never gives us a partial
   * list: it computes one in terms of the full project set, so hidden tabs keep
   * their relative position instead of jumping around when the filter clears.
   */
  private async reorderProjects(projectIds: string[]): Promise<CommandResult> {
    const rows = await this.db.rows<Row>(
      `select id from projects order by sort_order asc, created_at asc`,
    );
    const existing = rows.map((row) => row.id);
    const known = new Set(existing);
    const ordered: string[] = [];
    for (const id of projectIds) {
      if (known.has(id) && !ordered.includes(id)) ordered.push(id);
    }
    for (const id of existing) {
      if (!ordered.includes(id)) ordered.push(id);
    }
    if (ordered.length === 0) return { ok: false, error: "There are no projects to reorder" };

    await this.db.tx(async (tx) => {
      for (const [index, id] of ordered.entries()) {
        await tx.rows(`update projects set sort_order = $2 where id = $1`, [id, index]);
      }
    });

    this.projectsChanged();
    return { ok: true, result: { projects: await listProjectViews(this.db) } };
  }

  /**
   * Tell every open board that planning state changed.
   *
   * Board rows are control-plane state (like projects), not event-sourced
   * workstreams, so there is no projection to broadcast. The hint makes the
   * board refresh without polling and without re-reading on every unrelated
   * event.
   */
  private boardChanged() {
    this.store.bus.emit("message", { kind: "board" });
  }

  /**
   * Project rows are control-plane state too. Their repository collection is
   * not derivable from any workstream event, so project mutations announce
   * themselves and every open client re-reads the snapshot.
   */
  /** Tell every open client to re-read the workspace configuration. */
  private workspaceChanged(result: WorkspaceResult): CommandResult {
    if (!result.ok) return result;
    this.store.bus.emit("message", { kind: "workspace" });
    return { ok: true, result: { workspace: result.workspace } };
  }

  private projectsChanged() {
    this.store.bus.emit("message", { kind: "projects" });
  }

  /** Note rows are control-plane state; other windows re-read the collection. */
  private notesChanged(projectId: string) {
    this.store.bus.emit("message", { kind: "notes", projectId });
  }

  private async nextProjectTaskOrder(status: string): Promise<number> {
    // Priority is a property of the whole board column, not of one project:
    // several projects share a column and a drag must keep its position when a
    // project filter is cleared.
    const row = await this.db.one<Row>(
      `select coalesce(max(sort_order), -1) + 1 as next from project_tasks where status = $1`,
      [status],
    );
    return Number(row?.next ?? 0);
  }

  private async projectTaskResult(taskId: string, projectId: string): Promise<Record<string, unknown>> {
    const tasks = await listProjectTaskViews(this.db, [projectId]);
    return { task: tasks.find((task) => task.id === taskId) ?? null };
  }

  private noteRevisionConflict(): CommandResult {
    return {
      ok: false,
      error: "This note changed in another window. Reload it to see the latest version.",
    };
  }

  private noteLifecycleError(status: string): CommandResult {
    if (status === "promoted") {
      return { ok: false, error: "This note was promoted and is read-only. Open its ticket instead." };
    }
    if (status === "archived") {
      return { ok: false, error: "This note is archived. Restore it before editing." };
    }
    if (status === "dismissed") {
      return {
        ok: false,
        error: "This note was dismissed from a refinement session. Restore it before editing.",
      };
    }
    return { ok: false, error: "This note cannot be changed in its current state." };
  }

  private async createProjectNote(payload: CommandPayload<"projectNote.create">): Promise<CommandResult> {
    const projectId = String(payload.projectId);
    const project = await this.db.one<Row>(`select id from projects where id = $1`, [projectId]);
    if (!project) return { ok: false, error: "Unknown project" };
    const title = String(payload.title ?? "");
    const body = String(payload.body ?? "");
    if (!title.trim() && !body.trim()) {
      return { ok: false, error: "Add a title or some text before saving a note." };
    }
    if (title.length > MAX_PROJECT_NOTE_TITLE) {
      return { ok: false, error: `A note title can be at most ${MAX_PROJECT_NOTE_TITLE} characters.` };
    }
    if (body.length > MAX_PROJECT_NOTE_BODY) {
      return { ok: false, error: `A note body can be at most ${MAX_PROJECT_NOTE_BODY} characters.` };
    }
    const noteId = newId("pnote");
    await this.db.rows(
      `insert into project_notes (id, project_id, title, body, status)
       values ($1,$2,$3,$4,'raw')`,
      [noteId, projectId, projectNoteTitle(title, body), body],
    );
    return {
      ok: true,
      result: { noteId, projectId, note: await getProjectNoteView(this.db, projectId, noteId) },
    };
  }

  /**
   * All non-promotion lifecycle writes share one locked read-modify-write.
   *
   * The row lock plus the revision/status guard is what stops two windows from
   * silently overwriting each other or racing a transition.
   */
  private async updateProjectNote(
    payload: CommandPayload<"projectNote.update">,
    action: "update" | "shape" | "archive" | "restore",
  ): Promise<CommandResult> {
    const projectId = String(payload.projectId);
    const noteId = String(payload.noteId);
    const expectedRevision =
      payload.expectedRevision == null ? null : Number(payload.expectedRevision);

    return await this.db.tx(async (tx) => {
      const note = await tx.one<Row>(
        `select * from project_notes where id = $1 and project_id = $2 for update`,
        [noteId, projectId],
      );
      if (!note) return { ok: false, error: "Unknown note" };
      const status = String(note.status);
      const revision = Number(note.revision ?? 1);
      if (expectedRevision != null && expectedRevision !== revision) {
        return this.noteRevisionConflict();
      }

      if (action === "update") {
        if (status !== "raw" && status !== "shaping") return this.noteLifecycleError(status);
        const title = payload.title === undefined ? String(note.title ?? "") : String(payload.title);
        const body = payload.body === undefined ? String(note.body ?? "") : String(payload.body);
        if (!title.trim() && !body.trim()) {
          return { ok: false, error: "Keep a title or some text in the note." };
        }
        if (title.length > MAX_PROJECT_NOTE_TITLE) {
          return { ok: false, error: `A note title can be at most ${MAX_PROJECT_NOTE_TITLE} characters.` };
        }
        if (body.length > MAX_PROJECT_NOTE_BODY) {
          return { ok: false, error: `A note body can be at most ${MAX_PROJECT_NOTE_BODY} characters.` };
        }
        const updated = await tx.rows<Row>(
          `update project_notes
              set title = $3, body = $4, revision = revision + 1, updated_at = now()
            where id = $1 and project_id = $2 and status in ('raw','shaping') and revision = $5
            returning id`,
          [noteId, projectId, projectNoteTitle(title, body), body, revision],
        );
        if (updated.length === 0) return this.noteRevisionConflict();
      } else if (action === "shape") {
        if (status === "shaping") return { ok: false, error: "This note is already being shaped." };
        if (status !== "raw") return this.noteLifecycleError(status);
        if (!String(note.title ?? "").trim()) {
          return { ok: false, error: "Give the note a title before shaping it." };
        }
        const updated = await tx.rows<Row>(
          `update project_notes
              set status = 'shaping', revision = revision + 1, updated_at = now()
            where id = $1 and project_id = $2 and status = 'raw' and revision = $3
            returning id`,
          [noteId, projectId, revision],
        );
        if (updated.length === 0) return this.noteRevisionConflict();
      } else if (action === "archive") {
        if (status !== "raw" && status !== "shaping") return this.noteLifecycleError(status);
        const updated = await tx.rows<Row>(
          `update project_notes
              set status = 'archived', archived_from = $3, archived_at = now(),
                  dismissed_at = null, dismissed_reason = null, dismissed_from = null,
                  revision = revision + 1, updated_at = now()
            where id = $1 and project_id = $2 and status in ('raw','shaping') and revision = $4
            returning id`,
          [noteId, projectId, status, revision],
        );
        if (updated.length === 0) return this.noteRevisionConflict();
      } else {
        if (status !== "archived" && status !== "dismissed") {
          return {
            ok: false,
            error: "Only an archived or dismissed note can be restored.",
          };
        }
        if (status === "archived" && note.archived_from == null) {
          return {
            ok: false,
            error:
              "This note was promoted and keeps its ticket links. Refine it to update the linked ticket.",
          };
        }
        const from =
          status === "dismissed"
            ? note.dismissed_from === "shaping"
              ? "shaping"
              : "raw"
            : note.archived_from === "shaping"
              ? "shaping"
              : "raw";
        const updated = await tx.rows<Row>(
          `update project_notes
              set status = $3, archived_from = null, archived_at = null,
                  dismissed_at = null, dismissed_reason = null, dismissed_from = null,
                  revision = revision + 1, updated_at = now()
            where id = $1 and project_id = $2 and status = $4 and revision = $5
            returning id`,
          [noteId, projectId, from, status, revision],
        );
        if (updated.length === 0) return this.noteRevisionConflict();
        if (status === "dismissed") {
          await tx.rows(
            `update note_refinement_items
                set state = 'proposed', reason = '', updated_at = now()
              where note_id = $1 and state = 'dismissed'`,
            [noteId],
          );
        }
      }

      return {
        ok: true,
        result: {
          noteId,
          projectId,
          note: await getProjectNoteView(tx, projectId, noteId),
        },
      };
    });
  }

  /**
   * Promote one shaping note into one new planning task from the notes UI.
   *
   * This is the direct, single-ticket path. It creates the ticket link and
   * archives the note in the same transaction; later refinement proposals may
   * add more tickets to the same archived note. The note row lock plus the
   * link check is what stops a concurrent second direct promotion. No worker,
   * design ticket, run or PM message is created.
   */
  private async promoteProjectNote(payload: CommandPayload<"projectNote.promote">): Promise<CommandResult> {
    const projectId = String(payload.projectId);
    const noteId = String(payload.noteId);
    const title = String(payload.title ?? "").trim();
    const expectedRevision =
      payload.expectedRevision == null ? null : Number(payload.expectedRevision);
    const status = payload.status === "planned" ? "planned" : "backlog";
    if (!title) return { ok: false, error: "A ticket title is required." };
    if (title.length > MAX_PROJECT_NOTE_TITLE) {
      return { ok: false, error: `A ticket title can be at most ${MAX_PROJECT_NOTE_TITLE} characters.` };
    }
    if (payload.objective !== undefined && String(payload.objective).length > MAX_PROJECT_NOTE_BODY) {
      return { ok: false, error: `A ticket objective can be at most ${MAX_PROJECT_NOTE_BODY} characters.` };
    }

    try {
      const promoted = await this.db.tx(async (tx) => {
        const note = await tx.one<Row>(
          `select * from project_notes where id = $1 and project_id = $2 for update`,
          [noteId, projectId],
        );
        if (!note) return { ok: false, error: "Unknown note" } as CommandResult;
        if (expectedRevision != null && expectedRevision !== Number(note.revision ?? 1)) {
          return this.noteRevisionConflict();
        }
        if (
          String(note.status) === "promoted" ||
          (String(note.status) === "archived" && note.promoted_at != null) ||
          (await tx.one(`select id from project_note_tickets where note_id = $1 limit 1`, [noteId]))
        ) {
          return { ok: false, error: "This note has already been promoted." } as CommandResult;
        }
        if (String(note.status) !== "shaping") {
          return {
            ok: false,
            error:
              String(note.status) === "dismissed"
                ? "This note was dismissed from a refinement session. Restore it before promoting it."
                : "Only a shaping note can be promoted to a ticket.",
          } as CommandResult;
        }
        if (!String(note.title ?? "").trim()) {
          return { ok: false, error: "Give the note a title before promoting it." } as CommandResult;
        }
        const objective = payload.objective === undefined ? String(note.body ?? "") : String(payload.objective);
        if (objective.length > MAX_PROJECT_NOTE_BODY) {
          return {
            ok: false,
            error: `A ticket objective can be at most ${MAX_PROJECT_NOTE_BODY} characters.`,
          } as CommandResult;
        }
        const order = await tx.one<Row>(
          `select coalesce(max(sort_order), -1) + 1 as next from project_tasks where status = $1`,
          [status],
        );
        const taskId = newId("ptask");
        await tx.rows(
          `insert into project_tasks
             (id, project_id, title, objective, status, sort_order, kind, needs_design)
           values ($1,$2,$3,$4,$5,$6,'feature',false)`,
          [taskId, projectId, title, objective, status, Number(order?.next ?? 0)],
        );
        await tx.rows(
          `insert into project_note_tickets(id, project_id, note_id, task_id)
           values ($1,$2,$3,$4)`,
          [newId("pnt"), projectId, noteId, taskId],
        );
        const updated = await tx.rows<Row>(
          `update project_notes
              set status = 'archived', promoted_task_id = $3, promoted_at = now(),
                  archived_at = now(), archived_from = null,
                  dismissed_at = null, dismissed_reason = null, dismissed_from = null,
                  revision = revision + 1, updated_at = now()
            where id = $1 and project_id = $2 and status = 'shaping'
            returning id`,
          [noteId, projectId, taskId],
        );
        if (updated.length === 0) {
          throw new Error("The note changed while it was being promoted.");
        }
        return { ok: true, result: { taskId } } as CommandResult;
      });
      if (!promoted.ok) return promoted;
      const taskId = String(promoted.result?.taskId);
      const [note, task] = await Promise.all([
        getProjectNoteView(this.db, projectId, noteId),
        getProjectTaskView(this.db, taskId),
      ]);
      return {
        ok: true,
        result: { projectId, noteId, taskId, note, task },
      };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  /**
   * Create one ticket from an approved refinement proposal.
   *
   * The proposal check is the caller's responsibility, but `proposalId` is
   * unique in the link table, so a raced double approval cannot create two
   * tickets. A note that already produced tickets stays archived and gains one
   * more backlink; a raw/shaping note is archived by this transaction.
   */
  private async createTicketFromRefinement(payload: CommandPayload<"projectNote.refineCreate">): Promise<CommandResult> {
    const projectId = String(payload.projectId);
    const noteId = String(payload.noteId);
    const proposalId = String(payload.proposalId ?? "");
    const title = String(payload.title ?? "").trim();
    const outcome = String(payload.outcome ?? "").trim();
    const boundaries = String(payload.boundaries ?? "").trim();
    const acceptanceCriteria = String(payload.acceptanceCriteria ?? "").trim();
    const status = payload.status === "planned" ? "planned" : "backlog";
    const designDecision = payload.designDecision === "required" ? "required" : "not_required";
    const designReason = String(payload.designReason ?? "").trim();
    if (!proposalId) return { ok: false, error: "An approved proposal is required." };
    if (!title) return { ok: false, error: "A ticket title is required." };
    if (title.length > MAX_PROJECT_NOTE_TITLE) {
      return { ok: false, error: `A ticket title can be at most ${MAX_PROJECT_NOTE_TITLE} characters.` };
    }
    if (!outcome || !boundaries || !acceptanceCriteria) {
      return {
        ok: false,
        error: "A ticket needs an outcome, boundaries and acceptance criteria.",
      };
    }
    if (!designReason) {
      return { ok: false, error: "Explain why design is or is not required." };
    }
    const objective = refinementTicketObjective({
      outcome,
      boundaries,
      acceptanceCriteria,
      designDecision,
      designReason,
    });
    if (objective.length > MAX_PROJECT_NOTE_BODY) {
      return {
        ok: false,
        error: `A ticket objective can be at most ${MAX_PROJECT_NOTE_BODY} characters.`,
      };
    }
    try {
      const created = await this.db.tx(async (tx) => {
        const note = await tx.one<Row>(
          `select * from project_notes where id = $1 and project_id = $2 for update`,
          [noteId, projectId],
        );
        if (!note) return { ok: false, error: "Unknown note" } as CommandResult;
        const noteState = String(note.status);
        if (noteState === "dismissed") {
          return {
            ok: false,
            error: "This note was dismissed from the refinement session, so it cannot create a ticket.",
          } as CommandResult;
        }
        if (noteState === "archived" && note.archived_from != null) {
          return {
            ok: false,
            error: "This note is archived. Restore it before creating a ticket from it.",
          } as CommandResult;
        }
        const existingLinks = await tx.rows<Row>(
          `select id from project_note_tickets where note_id = $1`,
          [noteId],
        );
        if (
          noteState === "archived" &&
          !note.promoted_at &&
          existingLinks.length === 0
        ) {
          return {
            ok: false,
            error: "This note is archived. Restore it before creating a ticket from it.",
          } as CommandResult;
        }
        if (await tx.one(`select id from project_note_tickets where proposal_id = $1`, [proposalId])) {
          return {
            ok: false,
            error: "This proposal already created a ticket.",
          } as CommandResult;
        }
        const order = await tx.one<Row>(
          `select coalesce(max(sort_order), -1) + 1 as next from project_tasks where status = $1`,
          [status],
        );
        const taskId = newId("ptask");
        await tx.rows(
          `insert into project_tasks
             (id, project_id, title, objective, status, sort_order, kind, needs_design)
           values ($1,$2,$3,$4,$5,$6,'feature',false)`,
          [taskId, projectId, title, objective, status, Number(order?.next ?? 0)],
        );
        await tx.rows(
          `insert into project_note_tickets(id, project_id, note_id, task_id, proposal_id)
           values ($1,$2,$3,$4,$5)`,
          [newId("pnt"), projectId, noteId, taskId, proposalId],
        );
        // Reuse the shipped Needs design path: it creates or links exactly one
        // design ticket for this feature. Keeping it in this transaction means a
        // failed design creation rolls the feature and note back too, so a
        // retry is clean and can never leave a feature without its design.
        if (designDecision === "required") {
          const ensured = await requestDesignTicket(
            tx,
            projectId,
            {
              featureTaskId: taskId,
              title: `Design: ${title}`,
              context: null,
            },
            { inTransaction: true },
          );
          if (!ensured.ok) {
            // Throw so the whole approval rolls back: a committed feature with
            // its proposal already spent could never retry the design.
            throw new Error(ensured.error ?? "The design ticket could not be created.");
          }
        }
        await tx.rows(
          `update project_notes
              set status = 'archived',
                  promoted_task_id = coalesce(promoted_task_id, $3),
                  promoted_at = coalesce(promoted_at, now()),
                  archived_at = coalesce(archived_at, now()),
                  archived_from = null,
                  dismissed_at = null, dismissed_reason = null, dismissed_from = null,
                  revision = revision + 1, updated_at = now()
            where id = $1 and project_id = $2`,
          [noteId, projectId, taskId],
        );
        return { ok: true, result: { taskId } } as CommandResult;
      });
      if (!created.ok) return created;
      const taskId = String(created.result?.taskId);
      const [note, task] = await Promise.all([
        getProjectNoteView(this.db, projectId, noteId),
        getProjectTaskView(this.db, taskId),
      ]);
      return { ok: true, result: { projectId, noteId, taskId, note, task } };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  /**
   * Update the ticket already linked to a re-refined note.
   *
   * No link row and no ticket are created: the proposal offered an update, so
   * the existing origin ticket changes in place.
   */
  private async updateTicketFromRefinement(payload: CommandPayload<"projectNote.refineUpdate">): Promise<CommandResult> {
    const projectId = String(payload.projectId);
    const noteId = String(payload.noteId);
    const taskId = String(payload.taskId ?? "");
    const title = String(payload.title ?? "").trim();
    const outcome = String(payload.outcome ?? "").trim();
    const boundaries = String(payload.boundaries ?? "").trim();
    const acceptanceCriteria = String(payload.acceptanceCriteria ?? "").trim();
    const designDecision = payload.designDecision === "required" ? "required" : "not_required";
    const designReason = String(payload.designReason ?? "").trim();
    if (!taskId) return { ok: false, error: "An update proposal needs a linked ticket." };
    if (!title) return { ok: false, error: "A ticket title is required." };
    if (title.length > MAX_PROJECT_NOTE_TITLE) {
      return { ok: false, error: `A ticket title can be at most ${MAX_PROJECT_NOTE_TITLE} characters.` };
    }
    if (!outcome || !boundaries || !acceptanceCriteria) {
      return {
        ok: false,
        error: "A ticket needs an outcome, boundaries and acceptance criteria.",
      };
    }
    if (!designReason) {
      return { ok: false, error: "Explain why design is or is not required." };
    }
    const objective = refinementTicketObjective({
      outcome,
      boundaries,
      acceptanceCriteria,
      designDecision,
      designReason,
    });
    if (objective.length > MAX_PROJECT_NOTE_BODY) {
      return {
        ok: false,
        error: `A ticket objective can be at most ${MAX_PROJECT_NOTE_BODY} characters.`,
      };
    }
    try {
      const updated = await this.db.tx(async (tx) => {
        const note = await tx.one<Row>(
          `select * from project_notes where id = $1 and project_id = $2 for update`,
          [noteId, projectId],
        );
        if (!note) return { ok: false, error: "Unknown note" } as CommandResult;
        if (String(note.status) === "dismissed") {
          return {
            ok: false,
            error: "This note was dismissed from the refinement session, so it cannot update a ticket.",
          } as CommandResult;
        }
        const link = await tx.one<Row>(
          `select id from project_note_tickets
            where note_id = $1 and task_id = $2 and project_id = $3`,
          [noteId, taskId, projectId],
        );
        if (!link) {
          return {
            ok: false,
            error: "This ticket is not linked to the note, so the proposal cannot update it.",
          } as CommandResult;
        }
        const task = await tx.one<Row>(
          `select id from project_tasks where id = $1 and project_id = $2`,
          [taskId, projectId],
        );
        if (!task) return { ok: false, error: "Unknown ticket" } as CommandResult;
        await tx.rows(
          `update project_tasks set title = $3, objective = $4, updated_at = now()
            where id = $1 and project_id = $2`,
          [taskId, projectId, title, objective],
        );
        if (designDecision === "required") {
          // Re-refining an existing feature that lacks a design pass adds the
          // one linked ticket here; an existing design ticket is reused.
          const ensured = await requestDesignTicket(
            tx,
            projectId,
            {
              featureTaskId: taskId,
              title: `Design: ${title}`,
              context: null,
            },
            { inTransaction: true },
          );
          if (!ensured.ok) {
            throw new Error(ensured.error ?? "The design ticket could not be created.");
          }
        }
        return { ok: true, result: { taskId } } as CommandResult;
      });
      if (!updated.ok) return updated;
      const [note, task] = await Promise.all([
        getProjectNoteView(this.db, projectId, noteId),
        getProjectTaskView(this.db, taskId),
      ]);
      return { ok: true, result: { projectId, noteId, taskId, note, task } };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  private async createProjectTask(payload: CommandPayload<"projectTask.create">): Promise<CommandResult> {
    const project = await this.db.one<Row>(`select id from projects where id = $1`, [payload.projectId]);
    if (!project) return { ok: false, error: "Unknown project" };

    const taskId = newId("ptask");
    const status = String(payload.status ?? "backlog");
    const sortOrder = await this.nextProjectTaskOrder(status);
    if (String(payload.kind ?? "feature") === "design") {
      return {
        ok: false,
        error:
          "Design tickets are created from a feature ticket's Needs design flag so they always record the feature they serve.",
      };
    }
    const externalSource = payload.externalSource?.trim() || null;
    const externalId = payload.externalId?.trim() || null;
    const externalIdentifier = payload.externalIdentifier?.trim() || null;
    const externalNumber = Number.isInteger(payload.externalNumber) ? Number(payload.externalNumber) : null;
    const externalUrl = payload.externalUrl?.trim() || null;
    const assigneeId = payload.assigneeId?.trim() || null;
    const assigneeName = payload.assigneeName?.trim() || null;
    const assigneeEmail = payload.assigneeEmail?.trim() || null;
    const applicationRefused = await this.applicationRefusal(payload.projectId, payload.applicationId);
    if (applicationRefused) return { ok: false, error: applicationRefused };

    try {
      await this.db.rows(
        `insert into project_tasks
           (id, project_id, title, objective, status, sort_order, kind, external_source, external_id,
            external_identifier, external_number, external_url,
            assignee_id, assignee_name, assignee_email, application_id)
         values ($1,$2,$3,$4,$5,$6,'feature',$7,$8,$9,$10,$11,$12,$13,$14,$15)`,
        [
          taskId,
          payload.projectId,
          String(payload.title).trim(),
          payload.objective ?? "",
          status,
          sortOrder,
          externalSource,
          externalId,
          externalIdentifier,
          externalNumber,
          externalUrl,
          assigneeId,
          assigneeName,
          assigneeEmail,
          payload.applicationId ?? null,
        ],
      );
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    if (payload.needsDesign === true) {
      const ensured = await requestDesignTicket(this.db, payload.projectId, {
        featureTaskId: taskId,
        title: `Design: ${String(payload.title).trim()}`,
        intent: payload.designIntent,
        mode: payload.designMode,
        packId: payload.designPackId,
        count: payload.designCount,
        context: payload.designContext ?? null,
      });
      if (!ensured.ok) {
        // The feature ticket and its design ticket are one planning gesture:
        // a rejected design configuration must not leave a half-created card.
        await this.db.rows(`delete from project_tasks where id = $1`, [taskId]);
        return { ok: false, error: ensured.error ?? "The design ticket could not be created." };
      }
    }

    return {
      ok: true,
      result: { taskId, projectId: payload.projectId, ...(await this.projectTaskResult(taskId, payload.projectId)) },
    };
  }

  private async updateProjectTask(
    payload: CommandPayload<"projectTask.update">,
    options: { allowAutoStart: boolean; actorId: string; trigger: string },
  ): Promise<CommandResult> {
    const task = await this.db.one<Row>(`select * from project_tasks where id = $1`, [payload.taskId]);
    if (!task) return { ok: false, error: "Unknown planning task" };

    const projectId = payload.projectId ?? task.project_id;
    if (projectId !== task.project_id) {
      const project = await this.db.one<Row>(`select id from projects where id = $1`, [projectId]);
      if (!project) return { ok: false, error: "Unknown project" };
      // A ticket promoted from a note is the note's origin record; moving it
      // would break the one-project boundary the note and ticket share.
      const origin = await this.db.one<Row>(
        `select 1 as present from project_note_tickets where task_id = $1
         union all
         select 1 as present from project_notes where promoted_task_id = $1
         limit 1`,
        [task.id],
      );
      if (origin) {
        return {
          ok: false,
          error: "A ticket promoted from a note must stay in the note's project.",
        };
      }
    }

    const previousStatus = String(task.status);
    const status = String(payload.status ?? task.status);
    // Moving through the editor behaves like moving on the board: the task is
    // appended to the target column instead of colliding with its first card.
    const sortOrder =
      status !== task.status ? await this.nextProjectTaskOrder(status) : Number(task.sort_order ?? 0);
    const externalSource =
      payload.externalSource === undefined ? task.external_source : payload.externalSource?.trim() || null;
    const externalId =
      payload.externalId === undefined ? task.external_id : payload.externalId?.trim() || null;
    const externalIdentifier =
      payload.externalIdentifier === undefined
        ? task.external_identifier
        : payload.externalIdentifier?.trim() || null;
    const externalNumber =
      payload.externalNumber === undefined
        ? task.external_number
        : Number.isInteger(payload.externalNumber)
          ? Number(payload.externalNumber)
          : null;
    const externalUrl =
      payload.externalUrl === undefined ? task.external_url : payload.externalUrl?.trim() || null;
    const assigneeId =
      payload.assigneeId === undefined ? task.assignee_id : payload.assigneeId?.trim() || null;
    const assigneeName =
      payload.assigneeName === undefined ? task.assignee_name : payload.assigneeName?.trim() || null;
    const assigneeEmail =
      payload.assigneeEmail === undefined ? task.assignee_email : payload.assigneeEmail?.trim() || null;

    // An application is the project's own, so a ticket moved to another project loses it.
    const applicationId = payload.applicationId === undefined
      ? projectId === task.project_id ? task.application_id ?? null : null
      : payload.applicationId;
    if (payload.applicationId) {
      const refused = await this.applicationRefusal(String(projectId), payload.applicationId);
      if (refused) return { ok: false, error: refused };
    }

    const kind = String(task.kind ?? "feature");
    const nextNeedsDesign =
      payload.needsDesign === undefined ? task.needs_design === true : payload.needsDesign === true;
    if (kind === "design") {
      if (projectId !== task.project_id) return { ok: false, error: "A design stays in the project of its linked feature ticket." };
      if (await designWorkStarted(this.db, String(task.id))) {
        const changesBrief = payload.objective !== undefined && payload.objective !== task.objective;
        const changesWorkflow = ([["designIntent", "design_intent"], ["designMode", "design_mode"], ["designPackId", "design_pack_id"]] as const)
          .some(([input, column]) => payload[input] !== undefined && payload[input] !== task[column]);
        if (changesBrief || changesWorkflow) return { ok: false, error: "Design work has started. Give feedback in Design to create an iteration; the original brief and workflow are preserved." };
      }
      if (payload.needsDesign === true) {
        return { ok: false, error: "A design ticket cannot itself need design." };
      }
      if (
        payload.designIntent !== undefined ||
        payload.designMode !== undefined ||
        payload.designPackId !== undefined || payload.objective !== undefined || payload.title !== undefined
      ) {
        const featureTaskId = task.design_for_task_id == null ? null : String(task.design_for_task_id);
        if (!featureTaskId) return { ok: false, error: "This design ticket is not linked to a feature." };
        const ensured = await ensureDesignTicket(this.db, {
          featureTaskId,
          ...(payload.title === undefined ? {} : { title: String(payload.title) }),
          ...(payload.objective === undefined ? {} : { brief: String(payload.objective) }),
          intent: payload.designIntent,
          mode: payload.designMode,
          packId: payload.designPackId,
        });
        if (!ensured.ok) return { ok: false, error: ensured.error };
      }
    } else if (
      nextNeedsDesign ||
      payload.designIntent !== undefined ||
      payload.designMode !== undefined ||
      payload.designPackId !== undefined ||
      payload.designContext !== undefined
    ) {
      const ensured = await requestDesignTicket(this.db, String(task.project_id), {
        featureTaskId: payload.taskId,
        title: payload.title === undefined ? String(task.title) : `Design: ${String(payload.title).trim()}`,
        ...(payload.objective === undefined ? {} : { brief: String(payload.objective) }),
        intent: payload.designIntent,
        mode: payload.designMode,
        packId: payload.designPackId,
        context: payload.designContext,
      });
      if (!ensured.ok) return { ok: false, error: ensured.error };
    } else if (task.needs_design === true && payload.needsDesign === false) {
      const cleared = await clearDesignTicket(this.db, payload.taskId);
      if (!cleared.ok) return { ok: false, error: cleared.error };
    }

    try {
      await this.db.rows(
        `update project_tasks
            set project_id = $2, title = $3, objective = $4, status = $5, sort_order = $6,
                external_source = $7, external_id = $8, external_url = $9,
                external_identifier = $10, external_number = $11,
                assignee_id = $12, assignee_name = $13, assignee_email = $14,
                needs_design = $15, application_id = $16, updated_at = now()
          where id = $1`,
        [
          payload.taskId,
          projectId,
          payload.title === undefined ? task.title : String(payload.title).trim(),
          payload.objective === undefined ? task.objective : payload.objective,
          status,
          sortOrder,
          externalSource,
          externalId,
          externalUrl,
          externalIdentifier,
          externalNumber,
          assigneeId,
          assigneeName,
          assigneeEmail,
          nextNeedsDesign,
          applicationId,
        ],
      );
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    // The editor is a human board write, but an engineering worker starts only
    // from the drag/reorder path or the explicit Spawn composer. A design
    // ticket keeps its existing editor start because that is its documented
    // "move to In Progress" action. Sync writes the row directly, and planning
    // automation passes allowAutoStart:false, so neither can start a worker.
    const start =
      options.allowAutoStart &&
      options.trigger === "status_edit" &&
      status === "in_progress" &&
      previousStatus !== "in_progress" &&
      String(task.kind ?? "feature") === "design"
        ? await this.autoStartProjectTask(payload.taskId, options.actorId, options.trigger, previousStatus)
        : null;

    return {
      ok: true,
      result: {
        taskId: payload.taskId,
        ...(start ? this.startResultFields(start) : {}),
        ...(await this.projectTaskResult(payload.taskId, projectId)),
      },
    };
  }

  /**
   * Persist a full destination column.
   *
   * The client sends what the user saw, so a stale board (another window moved
   * a card) is rejected instead of silently dropping or duplicating a task.
   */
  private async reorderProjectTask(
    taskId: string,
    status: ProjectTaskStatus,
    taskIds: string[],
    actorId: string,
    trigger: string,
  ): Promise<CommandResult> {
    const task = await this.db.one<Row>(`select * from project_tasks where id = $1`, [taskId]);
    if (!task) return { ok: false, error: "Unknown planning task" };
    const previousStatus = String(task.status);

    if (!taskIds.includes(taskId)) return { ok: false, error: "The moved task must be part of the new order" };
    if (new Set(taskIds).size !== taskIds.length) return { ok: false, error: "The new order contains duplicate tasks" };

    // The client's order is the user's intent for the cards it knew about. A
    // card that entered or left the column since its last read (another
    // window, a worker start, a tracker import) is merged in, not a reason to
    // refuse the move: refusing snapped the card back and started nothing.
    // Only the moved card changes column; the others only get a position.
    // A new position is not activity on a ticket, so only the moved card's
    // updated_at changes: the board's "recently touched" filter reads it.
    const ordered = await this.db.tx(async (tx) => {
      const current = await tx.rows<Row>(
        `select id from project_tasks where status = $1 order by sort_order asc, created_at asc`,
        [status],
      );
      const merged = mergeColumnOrder(current.map((row) => String(row.id)), taskIds, taskId);
      for (const [index, id] of merged.entries()) {
        await tx.rows(
          `update project_tasks
              set status = $2, sort_order = $3,
                  updated_at = case when id = $4 then now() else updated_at end
            where id = $1 and (id = $4 or status = $2)`,
          [id, status, index, taskId],
        );
      }
      return merged;
    });

    // A user gesture into In Progress is the start trigger. A same-column drop
    // is a start retry: it lets a refused/blocked card try again, while the
    // active-work guard still makes a second drop return a readable state
    // instead of spawning a duplicate. A reorder within the column is only a
    // priority change and never starts anything.
    const shouldStart =
      status === "in_progress" &&
      (previousStatus !== "in_progress" || trigger === "drag");
    const start = shouldStart
      ? await this.autoStartProjectTask(taskId, actorId, trigger, previousStatus)
      : null;

    return {
      ok: true,
      result: {
        taskId,
        status,
        taskIds: ordered,
        ...(start ? this.startResultFields(start) : {}),
      },
    };
  }

  private startResultFields(start: ProjectTaskStartOutcome): Record<string, unknown> {
    return {
      started: start.started,
      startState: start.state,
      ...(start.kind ? { startKind: start.kind } : {}),
      ...(start.message ? { startMessage: start.message } : {}),
      ...(start.error ? { startError: start.error } : {}),
      ...(start.workstreamId ? { workstreamId: start.workstreamId } : {}),
      ...(start.approvalId ? { approvalId: start.approvalId } : {}),
      ...(start.requiresApproval === undefined ? {} : { requiresApproval: start.requiresApproval }),
    };
  }

  /**
   * Start work for a card that a user moved into In Progress on our board.
   *
   * This is the one start path for engineering and design tickets. It is
   * deliberately separate from the sync engine: a tracker writes the card row
   * directly, planning automation calls the update command as a `planning:`
   * actor, and only a user board write reaches this method.
   */
  private async autoStartProjectTask(
    taskId: string,
    actorId: string,
    trigger: string,
    previousStatus?: string,
    overrides: ProjectTaskStartOverrides = {},
  ): Promise<ProjectTaskStartOutcome> {
    return this.serializeBoardStart(() =>
      this.autoStartProjectTaskNow(taskId, actorId, trigger, previousStatus, overrides),
    );
  }

  /**
   * Start a ticket for a user who asked for it without dragging the card: it
   * moves to In Progress and starts through the board's own path, so autonomy,
   * the worker cap, the design gate and the tracker claim all apply.
   */
  async startProjectTask(
    taskId: string,
    actorId: string,
    trigger: string,
    overrides: ProjectTaskStartOverrides = {},
  ): Promise<CommandResult> {
    const task = await this.db.one<Row>(`select status from project_tasks where id = $1`, [taskId]);
    if (!task) return { ok: false, error: "Unknown planning task" };
    const previousStatus = String(task.status);
    if (previousStatus !== "in_progress" && previousStatus !== "cancelled") {
      await this.db.rows(`update project_tasks set status = 'in_progress', updated_at = now() where id = $1`, [taskId]);
    }
    const start = await this.autoStartProjectTask(taskId, actorId, trigger, previousStatus, overrides);
    this.boardChanged();
    return { ok: true, result: { taskId, ...this.startResultFields(start) } };
  }

  private async autoStartProjectTaskNow(
    taskId: string,
    actorId: string,
    trigger: string,
    previousStatus?: string,
    overrides: ProjectTaskStartOverrides = {},
  ): Promise<ProjectTaskStartOutcome> {
    const task = await this.db.one<Row>(`select * from project_tasks where id = $1`, [taskId]);
    if (!task) return { started: false, state: "refused", error: "Unknown planning task" };
    const kind = String(task.kind ?? "feature") === "design" ? "design" : "feature";
    const projectId = String(task.project_id);

    if (String(task.status) === "cancelled" || previousStatus === "cancelled") {
      return this.refuseProjectTaskStart(task, {
        actorId,
        trigger,
        kind,
        error: "Reopen this cancelled planning task before starting a worker.",
      });
    }

    // A ticket already owned by a live workstream (or one parked on an
    // approval) can never start a second worker. This is checked before any
    // expensive claim/worktree work so a duplicate drop is cheap and readable.
    const active = await activeProjectTaskWork(this.db, taskId);
    if (active) {
      const message = active.awaitingApproval
        ? "This ticket is already waiting for approval. Resolve the existing approval card instead of dropping it again."
        : "This ticket already has an active worker. Open it in Engineering instead of starting a second one.";
      await this.recordProjectTaskStart(task, {
        actorId,
        trigger,
        kind,
        state: "already_running",
        message,
        workstreamId: active.workstreamId,
      });
      return {
        started: false,
        state: "already_running",
        kind,
        message,
        workstreamId: active.workstreamId,
      };
    }

    const settings = await this.projectStartSettings(projectId);

    // A saved workflow offers the ticket at its entry before a worker exists.
    // A node with capability `discovery` judges it; the worker starts only
    // when that judgement is ready and a link carries `ticket.ready` on to
    // engineering. Unset projects, and workflows that do not route the event
    // to discovery, keep today's start.
    if (kind === "feature" && !overrides.fromWorkflow) {
      const sourceNodeId = await workflowEntryNodeId(this.db, projectId);
      const offered = await deliverWorkflowEvent(this.db, {
        projectId,
        type: "ticket.ready",
        sourceNodeId,
        payload: {
          taskId,
          actorId,
          trigger,
          ...(overrides.repoId ? { repoId: overrides.repoId } : {}),
          ...(overrides.objective ? { objective: overrides.objective } : {}),
        },
      });
      const gate = discoveryGate(offered);
      if (gate.action === "stop") return this.refuseProjectTaskStart(task, { actorId, trigger, kind, error: gate.error });
      if (gate.action === "start") overrides = { ...overrides, fromWorkflow: true, ...(gate.repoId ? { repoId: gate.repoId } : {}) };
    }

    // Design owns its runtime jobs and artifacts; it never enters Engineering.
    if (kind === "design") {
      const running = await this.db.one<Row>(
        `select e.id
           from chat_turns e join design_reviews r on r.id = e.review_id
          where r.project_task_id = $1 and e.status in ('queued','running')
          limit 1`,
        [taskId],
      );
      if (running) {
        const message = "A design stage is already running for this ticket. Open Design to follow it instead of starting another.";
        await this.recordProjectTaskStart(task, {
          actorId,
          trigger,
          kind,
          state: "already_running",
          message,
        });
        return { started: false, state: "already_running", kind, message };
      }

      const full = await this.capacityRefusal();
      if (full) return this.refuseProjectTaskStart(task, { actorId, trigger, kind, error: full });

      const result = await startDesignTicket(this.db, { taskId }, this.designStageExecution());
      if (!result.ok) {
        return this.refuseProjectTaskStart(task, {
          actorId,
          trigger,
          kind,
          error: result.error ?? "The design ticket could not be started.",
        });
      }
      const message = "Design started. Open Design to review the output.";
      await this.recordProjectTaskStart(task, {
        actorId,
        trigger,
        kind,
        state: "started",
        message,
      });
      return { started: true, state: "started", kind, message };
    }

    const block = await projectTaskDesignBlock(this.db, task);
    if (block) {
      return this.refuseProjectTaskStart(task, {
        actorId,
        trigger,
        kind,
        error: projectTaskDesignBlockMessage(block),
      });
    }

    // Nothing is implemented while a split decision is open, and a split
    // ticket's work is its packages.
    const discoveryBlock = discoveryStartBlock(task);
    if (discoveryBlock) {
      return this.refuseProjectTaskStart(task, { actorId, trigger, kind, error: discoveryBlock });
    }

    const full = overrides.replacesWorker ? null : await this.capacityRefusal();
    if (full) return this.refuseProjectTaskStart(task, { actorId, trigger, kind, error: full });

    // The tracker the card came from, or the one that governs cards from no
    // tracker. With neither in effect the card is the board's own.
    const tracker = trackerForTask(task);
    const integration = tracker
      ? await this.db.one<Row>(
          `select * from project_integrations
            where project_id = $1 and provider = $2 and enabled = true
            order by created_at asc limit 1`,
          [projectId, tracker.provider],
        )
      : null;
    if (tracker && integration && !tracker.autoStart(tracker.parseConfig(integration.config))) {
      return this.refuseProjectTaskStart(task, {
        actorId,
        trigger,
        kind,
        error: `Automatic start is disabled for this project's ${tracker.label} integration.`,
      });
    }

    // Claim before starting. For a tracker-backed ticket this is the strict
    // assignment rule: an unclaimed ticket must not silently run as if it were
    // ours. A purely local card has nothing to claim.
    const claim = tracker ? await tracker.claim(this.db, taskId, { notify: () => this.boardChanged() }) : null;
    if (tracker && claim && !claim.ok && claim.required) {
      return this.refuseProjectTaskStart(task, {
        actorId,
        trigger,
        kind,
        error: claim.error ?? `${tracker.ticketNoun} could not be claimed.`,
      });
    }

    // Review and Board already ask before starting a worker, so a board start
    // becomes exactly one pending execution approval through the existing
    // createTask gate. Delegate may queue the run directly. This reads the
    // project's autonomy; it does not change it.
    const requiresApproval = boardStartRequiresApproval(settings.autonomy);
    const created = await this.createTask(
      {
        projectId,
        title: String(task.title ?? ""),
        objective: overrides.objective?.trim() || String(task.objective ?? ""),
        ...(overrides.repoId ? { repoId: overrides.repoId } : {}),
        projectTaskId: taskId,
        requiresApproval,
      },
      actorId,
    );
    if (!created.ok) {
      return this.refuseProjectTaskStart(task, {
        actorId,
        trigger,
        kind,
        error: created.error ?? "The worker could not be started.",
      });
    }

    const workstreamId = typeof created.result?.workstreamId === "string"
      ? created.result.workstreamId
      : undefined;
    const approvalId =
      requiresApproval && workstreamId
        ? (
            await this.db.one<Row>(
              `select a.id
                 from approvals a join runs r on r.id = a.run_id
                where r.workstream_id = $1 and a.action = 'execute' and a.status = 'pending'
                order by a.requested_at desc limit 1`,
              [workstreamId],
            )
          )?.id as string | undefined
        : undefined;
    const investigates = await investigationDue(this.db, task);
    const message = `${
      requiresApproval
        ? "Approval requested. The worker starts once the approval card is approved."
        : "Ticket claimed and an agent was started for this card."
    }${investigates ? ` ${INVESTIGATION_START_NOTE}` : ""}`;
    if (workstreamId) {
      await this.store.append(
        workstreamId,
        [
          {
            type: "project_task.started",
            payload: {
              projectTaskId: taskId,
              projectId,
              trigger,
              mode: requiresApproval ? "approval" : "workstream",
              ...(approvalId ? { approvalId } : {}),
              message,
            },
          },
        ],
        actorId,
      );
    }
    await this.recordProjectTaskStart(task, {
      actorId,
      trigger,
      kind,
      state: requiresApproval ? "approval" : "started",
      message,
      ...(workstreamId ? { workstreamId } : {}),
      ...(approvalId ? { approvalId } : {}),
    });
    return {
      started: true,
      state: requiresApproval ? "approval" : "started",
      kind,
      message,
      ...(workstreamId ? { workstreamId } : {}),
      ...(approvalId ? { approvalId } : {}),
      requiresApproval,
    };
  }

  private async projectStartSettings(projectId: string): Promise<{ autonomy: string }> {
    const project = await this.db.one<Row>(`select configuration from projects where id = $1`, [projectId]);
    const parsed = PlanningSettingsSchema.safeParse(parseJson(project?.configuration).planning ?? {});
    return { autonomy: parsed.success ? parsed.data.autonomy : "review" };
  }

  /**
   * Why another worker cannot start now, or null. The limit is the connected
   * computers' agent slots, not a number per project.
   */
  async capacityRefusal(): Promise<string | null> {
    const slots = this.hub?.agentSlots?.();
    if (!slots) return null;
    return agentCapacityRefusal(await agentCapacity(this.db, slots));
  }

  private async refuseProjectTaskStart(
    task: Row,
    input: { actorId: string; trigger: string; kind: "feature" | "design"; error: string },
  ): Promise<ProjectTaskStartOutcome> {
    await this.recordProjectTaskStart(task, {
      actorId: input.actorId,
      trigger: input.trigger,
      kind: input.kind,
      state: "refused",
      error: input.error,
    });
    return { started: false, state: "refused", kind: input.kind, error: input.error };
  }

  /**
   * Keep the last start attempt readable on the card and auditable later.
   *
   * The actor and trigger are stored with the state, not inferred from the
   * current session. A refused attempt records the human-readable reason in
   * the same place the board already surfaces `lastStartError`.
   */
  private async recordProjectTaskStart(
    task: Row,
    input: {
      actorId: string;
      trigger: string;
      kind: "feature" | "design";
      state: "started" | "approval" | "already_running" | "refused";
      message?: string;
      error?: string;
      workstreamId?: string;
      approvalId?: string;
    },
  ): Promise<void> {
    const latest = await this.db.one<Row>(`select sync_state from project_tasks where id = $1`, [String(task.id)]);
    const snapshot = parseJson(latest?.sync_state ?? task.sync_state);
    const lastStart = {
      at: new Date().toISOString(),
      actor: input.actorId,
      trigger: input.trigger,
      kind: input.kind,
      state: input.state,
      ...(input.workstreamId ? { workstreamId: input.workstreamId } : {}),
      ...(input.approvalId ? { approvalId: input.approvalId } : {}),
      ...(input.error ? { error: input.error } : {}),
      ...(input.message ? { message: input.message } : {}),
    };
    await this.db.rows(
      `update project_tasks set sync_state = $2::jsonb, updated_at = now() where id = $1`,
      [
        String(task.id),
        JSON.stringify({
          ...snapshot,
          lastStart,
          lastStartError: input.error ?? null,
        }),
      ],
    );
  }

  /**
   * Record or clear a ticket's worker choice. This is only a choice: it never
   * starts, approves, retries or merges anything.
   */
  private async setProjectTaskWorker(payload: CommandPayload<"projectTask.worker">): Promise<CommandResult> {
    const task = await this.db.one<Row>(`select * from project_tasks where id = $1`, [payload.taskId]);
    if (!task) return { ok: false, error: "Unknown planning task" };
    if (String(task.kind ?? "feature") === "design") {
      return { ok: false, error: "Design tickets run the design loop; a worker harness does not apply to them." };
    }
    const adapter = payload.adapter?.trim() || null;
    const model = adapter ? payload.model?.trim() || null : null;
    const profileId = adapter ? payload.profileId?.trim() || null : null;
    await this.db.rows(
      `update project_tasks
          set worker_adapter = $2, worker_model = $3, worker_profile_id = $4, updated_at = now()
        where id = $1`,
      [payload.taskId, adapter, model, profileId],
    );
    this.boardChanged();
    return {
      ok: true,
      result: {
        taskId: payload.taskId,
        ...(await this.projectTaskResult(payload.taskId, String(task.project_id))),
      },
    };
  }

  private async assignProjectTask(payload: CommandPayload<"projectTask.assign">): Promise<CommandResult> {
    const task = await this.db.one<Row>(`select * from project_tasks where id = $1`, [payload.taskId]);
    if (!task) return { ok: false, error: "Unknown planning task" };
    const assigneeId =
      payload.assigneeId === undefined ? task.assignee_id : payload.assigneeId?.trim() || null;
    const assigneeName =
      payload.assigneeName === undefined ? task.assignee_name : payload.assigneeName?.trim() || null;
    const assigneeEmail =
      payload.assigneeEmail === undefined ? task.assignee_email : payload.assigneeEmail?.trim() || null;
    await this.db.rows(
      `update project_tasks
          set assignee_id = $2, assignee_name = $3, assignee_email = $4, updated_at = now()
        where id = $1`,
      [payload.taskId, assigneeId, assigneeName, assigneeEmail],
    );
    this.boardChanged();
    return {
      ok: true,
      result: { taskId: payload.taskId, ...(await this.projectTaskResult(payload.taskId, String(task.project_id))) },
    };
  }

  /**
   * Toggle display-only ignore on an externally sourced ticket.
   *
   * Nothing about the ticket's status, sync snapshot, external identity or
   * workstreams changes: the board filter decides visibility. A local ticket is
   * rejected so ignore can never become a way to hide Autopilot-created work.
   */
  private async setProjectTaskIgnored(payload: CommandPayload<"projectTask.ignore">): Promise<CommandResult> {
    const task = await this.db.one<Row>(`select * from project_tasks where id = $1`, [payload.taskId]);
    if (!task) return { ok: false, error: "Unknown planning task" };
    const ignored = payload.ignored !== false;
    if (ignored && !task.external_source) {
      return {
        ok: false,
        error: "Only tickets imported from an external tracker can be ignored.",
      };
    }
    // Only the display flag changes: status, external identity, sync snapshot
    // and updated_at stay exactly as they were, so sync and history are intact.
    await this.db.rows(
      `update project_tasks
          set ignored_at = case when $2::boolean then now() else null end
        where id = $1`,
      [payload.taskId, ignored],
    );
    this.boardChanged();
    return {
      ok: true,
      result: { taskId: payload.taskId, ...(await this.projectTaskResult(payload.taskId, String(task.project_id))) },
    };
  }

  private async saveProjectIntegration(payload: CommandPayload<"project.integration.save">): Promise<CommandResult> {
    const provider = String(payload.provider ?? "linear");
    const driver = trackerDriver(provider);
    if (!driver) return { ok: false, error: `Unsupported integration provider: ${provider}` };
    try {
      // Validate now, even if the connection is incomplete: a malformed
      // repository or state map should be a visible save error rather than a
      // failed sync later.
      driver.parseConfig(payload.config ?? {});
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    const saved = await persistProjectIntegration(this.db, {
      projectId: String(payload.projectId),
      ...(payload.integrationId ? { integrationId: String(payload.integrationId) } : {}),
      provider: provider as ProjectIntegrationProvider,
      ...(payload.name ? { name: String(payload.name) } : {}),
      enabled: payload.enabled !== false,
      config: payload.config ?? {},
    });
    if (!saved.ok) return { ok: false, error: saved.error };
    return {
      ok: true,
      result: {
        integration: await loadProjectIntegrationView(this.db, saved.integration, driver),
        project: await loadProjectView(this.db, String(payload.projectId)),
      },
    };
  }

  private async removeProjectIntegration(payload: CommandPayload<"project.integration.delete">): Promise<CommandResult> {
    const removed = await deleteProjectIntegration(
      this.db,
      String(payload.projectId),
      String(payload.integrationId),
    );
    if (!removed) return { ok: false, error: "Unknown integration for this project" };
    return {
      ok: true,
      result: { project: await loadProjectView(this.db, String(payload.projectId)) },
    };
  }

  /**
   * Update the project's automatic model-routing switch and/or its Jev key.
   *
   * The key is write-only: it goes to the project credential store and this
   * response only says whether a credential is now available. A `null` or
   * empty key revokes it without touching saved model choices.
   */
  /**
   * Add, rename, relink or remove a project application; the list lives in the
   * project configuration. `repoId` must name one of the project's
   * repositories (null unlinks). Removing one clears it from the tickets that
   * named it, so they fall back to the project's only application.
   */
  private async saveProjectApplication(payload: CommandPayload<"project.application.save">): Promise<CommandResult> {
    const projectId = String(payload.projectId);
    const project = await this.db.one<Row>(`select configuration from projects where id = $1`, [projectId]);
    if (!project) return { ok: false, error: "Unknown project" };
    const raw = parseJson(project.configuration);
    const configuration: Record<string, unknown> = raw && typeof raw === "object" && !Array.isArray(raw) ? raw as Record<string, unknown> : {};
    if (payload.repoId && !(await this.db.one(`select id from repos where id = $1 and project_id = $2`, [payload.repoId, projectId]))) {
      return { ok: false, error: "That repository is not linked to this project. Link it to the project first." };
    }
    const withRepo = (app: ProjectApplication): ProjectApplication => {
      if (payload.repoId === undefined) return app;
      const { repoId: _previous, ...rest } = app;
      return payload.repoId ? { ...rest, repoId: payload.repoId } : rest;
    };
    let applications = projectApplications(configuration);
    let removed: string | null = null;
    if (payload.applicationId) {
      const index = applications.findIndex((app) => app.id === payload.applicationId);
      if (index < 0) return { ok: false, error: "Unknown application" };
      if (payload.remove) {
        removed = applications[index]!.id;
        applications = applications.filter((_, i) => i !== index);
      } else {
        if (payload.name && applications.some((app, i) => i !== index && app.name.toLowerCase() === payload.name!.toLowerCase())) {
          return { ok: false, error: "The project already has an application with that name." };
        }
        applications = applications.map((app, i) => i === index ? withRepo(payload.name ? { ...app, name: payload.name } : app) : app);
      }
    } else {
      if (!payload.name) return { ok: false, error: "Name the application." };
      if (applications.length >= APPLICATIONS_MAX) return { ok: false, error: `A project holds at most ${APPLICATIONS_MAX} applications.` };
      if (applications.some((app) => app.name.toLowerCase() === payload.name!.toLowerCase())) return { ok: false, error: "The project already has an application with that name." };
      applications = [...applications, withRepo({ id: newApplicationId(payload.name, applications), name: payload.name })];
    }
    await this.db.rows(
      `update projects set configuration = $2::jsonb, updated_at = now() where id = $1`,
      [projectId, JSON.stringify({ ...configuration, applications })],
    );
    if (removed) await this.db.rows(`update project_tasks set application_id = null where project_id = $1 and application_id = $2`, [projectId, removed]);
    this.projectsChanged();
    return { ok: true, result: { applications } };
  }

  /** Null when `applicationId` is absent or one of the project's applications; otherwise the refusal. */
  private async applicationRefusal(projectId: string, applicationId: string | null | undefined): Promise<string | null> {
    if (!applicationId) return null;
    const project = await this.db.one<Row>(`select configuration from projects where id = $1`, [projectId]);
    if (projectApplication(parseJson(project?.configuration), applicationId)) return null;
    return `"${applicationId}" is not one of this project's applications.`;
  }

  private async saveProjectRouting(payload: CommandPayload<"project.routing.save">): Promise<CommandResult> {
    const projectId = String(payload.projectId);
    const project = await this.db.one<Row>(`select configuration from projects where id = $1`, [projectId]);
    if (!project) return { ok: false, error: "Unknown project" };

    let configuration = parseJson(project.configuration) as Record<string, unknown>;
    if (typeof configuration !== "object" || Array.isArray(configuration)) configuration = {};
    if (payload.autoRouteModels !== undefined) {
      configuration = { ...configuration, autoRouteModels: payload.autoRouteModels };
      await this.db.rows(
        `update projects set configuration = $2::jsonb, updated_at = now() where id = $1`,
        [projectId, JSON.stringify(configuration)],
      );
    }

    if (payload.jevApiKey !== undefined) {
      const saved = await saveJevApiKey(this.db, projectId, payload.jevApiKey);
      if (!saved.ok) return saved;
    }

    this.projectsChanged();
    return {
      ok: true,
      result: {
        routing: await projectRoutingView(this.db, projectId, await effectiveConfiguration(this.db, configuration), this.routingDeps),
      },
    };
  }

  /**
   * Store a value from the protected reply and publish only its presence.
   *
   * The command layer never logs the payload; the store returns a request view
   * with no value and the chat event carries the same masked metadata.
   */
  private async storeConfigurationValue(
    requestId: string,
    value: string,
    scope: "project" | "account",
    actorId: string,
  ): Promise<CommandResult> {
    const input: SaveConfigurationValueInput = { requestId, value, scope, actorId };
    const saved = await saveConfigurationValue(this.db, input);
    if (!saved.ok) return saved;
    await this.publishConfigurationUpdate(saved.request);
    // A ticket discovery blocked on this value starts now.
    await ticketAccessChanged(saved.request.projectId).catch(() => {});
    return { ok: true, result: { request: saved.request } };
  }

  private async revokeConfigurationValue(requestId: string): Promise<CommandResult> {
    const revoked = await revokeConfigurationValue(this.db, requestId);
    if (!revoked.ok) return revoked;
    await this.publishConfigurationUpdate(revoked.request);
    return { ok: true, result: { request: revoked.request } };
  }

  /**
   * Add or change one of the project's MCP servers, exactly as an applied PM
   * `save_mcp` does. A new server's missing credentials are not asked for
   * here: the tab asks for each through the protected reply itself.
   */
  private async saveProjectMcp(payload: CommandPayload<"project.mcp.save">): Promise<CommandResult> {
    const { projectId, mcpId, ...fields } = payload;
    const saved = await saveProjectMcp(this.db, String(projectId), mcpId ? String(mcpId) : undefined, fields);
    if (!saved.ok) return saved;
    this.projectsChanged();
    return { ok: true, result: { mcp: saved.mcp, created: saved.created } };
  }

  private async removeProjectMcp(payload: CommandPayload<"project.mcp.remove">): Promise<CommandResult> {
    const removed = await removeProjectMcp(this.db, String(payload.projectId), String(payload.mcpId));
    if (!removed.ok) return removed;
    this.projectsChanged();
    return { ok: true, result: { mcpId: payload.mcpId, name: removed.name } };
  }

  /** The configuration request the protected reply fills; never a value. */
  private async requestProjectMcpCredential(payload: CommandPayload<"project.mcp.credential">): Promise<CommandResult> {
    const requested = await requestProjectMcpCredential(this.db, String(payload.projectId), String(payload.mcpId), payload.envVar);
    if (!requested.ok) return requested;
    return { ok: true, result: { request: requested.request } };
  }

  /**
   * Begin an OAuth server's browser sign-in. The answer is the URL to open;
   * the tokens arrive at the callback, never through a command.
   */
  private async startProjectMcpOAuth(payload: CommandPayload<"project.mcp.oauth.start">): Promise<CommandResult> {
    const started = await startMcpOAuth(this.db, {
      projectId: String(payload.projectId),
      mcpId: String(payload.mcpId),
      apiUrl: payload.apiUrl,
      redirectUri: payload.redirectUri ?? null,
    });
    if (!started.ok) {
      this.projectsChanged();
      return started;
    }
    return { ok: true, result: { authorizationUrl: started.authorizationUrl } };
  }

  private async disconnectProjectMcpOAuth(payload: CommandPayload<"project.mcp.oauth.disconnect">): Promise<CommandResult> {
    const disconnected = await disconnectProjectMcpOAuth(this.db, String(payload.projectId), String(payload.mcpId));
    if (!disconnected.ok) return disconnected;
    this.projectsChanged();
    return { ok: true, result: { mcp: disconnected.mcp } };
  }

  /** One event per write, so an open card and its transcript fold the latest state. */
  private async publishConfigurationUpdate(request: {
    id: string;
    conversationId: string;
    status: string;
    valueScope: "project" | "account" | null;
    setBy: string | null;
    setAt: string | null;
  }): Promise<void> {
    const ref: ChatRef = { surface: "planning", id: request.conversationId };
    await this.store.appendChat(ref, null, "config.updated", {
      requestId: request.id,
      status: request.status,
      scope: request.valueScope,
      setBy: request.setBy,
      setAt: request.setAt,
    });
  }

  private async syncProjectIntegrations(payload: CommandPayload<"project.integration.sync">): Promise<CommandResult> {
    const result = await syncIntegrationsForProject(this.db, String(payload.projectId), {
      ...(payload.integrationId ? { integrationId: String(payload.integrationId) } : {}),
      notify: () => this.boardChanged(),
    });
    if (result.integrations.length === 0 && result.errors.length === 0) {
      return { ok: false, error: "No enabled integration is configured for this project." };
    }
    this.projectsChanged();
    this.boardChanged();
    return {
      ok: true,
      result: {
        projectId: result.projectId,
        integrations: result.integrations,
        errors: result.errors,
        project: await loadProjectView(this.db, String(payload.projectId)),
      },
    };
  }

  private async deleteProjectTask(taskId: string): Promise<CommandResult> {
    const task = await this.db.one<Row>(`select id from project_tasks where id = $1`, [taskId]);
    if (!task) return { ok: false, error: "Unknown planning task" };
    const linked = await this.db.one<Row>(
      `select count(*)::int as n from workstreams where project_task_id = $1`,
      [taskId],
    );
    const links = await this.db.rows<Row>(
      `select note_id, project_id from project_note_tickets where task_id = $1`,
      [taskId],
    );
    const legacyOrigins = await this.db.rows<Row>(
      `select id as note_id, project_id from project_notes where promoted_task_id = $1`,
      [taskId],
    );
    const originByNote = new Map<string, Row>();
    for (const row of [...links, ...legacyOrigins]) {
      originByNote.set(String(row.note_id), row);
    }
    let reverted: Row | null = null;
    await this.db.tx(async (tx) => {
      // Deleting the plan must not delete the work already done for it. The
      // workstreams stay readable; they simply lose the board link.
      await tx.rows(`update workstreams set project_task_id = null where project_task_id = $1`, [taskId]);
      // The link row is the backlink. Removing it can leave the note with other
      // tickets; only the last link returns the note to editing.
      await tx.rows(`delete from project_note_tickets where task_id = $1`, [taskId]);
      for (const [noteId] of originByNote) {
        const remaining = await tx.rows<Row>(
          `select task_id from project_note_tickets
            where note_id = $1 order by created_at asc limit 1`,
          [noteId],
        );
        if (remaining.length > 0) {
          await tx.rows(
            `update project_notes
                set status = 'archived', promoted_task_id = $2,
                    promoted_at = coalesce(promoted_at, now()),
                    archived_at = coalesce(archived_at, now()), archived_from = null,
                    revision = revision + 1, updated_at = now()
              where id = $1 and status in ('archived','promoted')`,
            [noteId, String(remaining[0]!.task_id)],
          );
          continue;
        }
        const changed = await tx.rows<Row>(
          `update project_notes
              set status = 'shaping', promoted_task_id = null, promoted_at = null,
                  archived_at = null, archived_from = null,
                  revision = revision + 1, updated_at = now()
            where id = $1 and status in ('archived','promoted') and archived_from is null
            returning id, project_id`,
          [noteId],
        );
        if (changed.length > 0) {
          reverted = changed[0]!;
          await tx.rows(
            `update note_refinement_items set state = 'proposed', reason = '', updated_at = now()
              where note_id = $1 and state = 'promoted'`,
            [noteId],
          );
        }
      }
      await tx.rows(`delete from project_tasks where id = $1`, [taskId]);
    });
    return {
      ok: true,
      result: {
        taskId,
        detachedWorkstreams: Number(linked?.n ?? 0),
        ...(reverted
          ? {
              revertedNoteId: String((reverted as Row).id),
              noteProjectId: String((reverted as Row).project_id),
            }
          : {}),
      },
    };
  }

  /**
   * Import repositories from the local Conductor catalog.
   *
   * The import is registration, not a clone: Conductor has already checked out
   * these repositories, so `source_path` lets the first task seed its mirror
   * locally. That keeps a 30-project import fast and offline. Projects with no
   * usable local checkout fall back to their remote URL.
   */
  private async importConductorProjects(payload: CommandPayload<"project.importConductor">): Promise<CommandResult> {
    const status = await loadConductorImportStatus(this.db);
    if (!status.available) return { ok: false, error: status.detail };

    const requested = Array.isArray(payload.externalIds) ? new Set<string>(payload.externalIds.map(String)) : null;
    const includeHidden = payload.includeHidden === true;
    const eligible = status.candidates.filter((candidate) => {
      if (requested) return requested.has(candidate.externalId) && !candidate.alreadyImported;
      if (candidate.alreadyImported) return false;
      if (candidate.hidden && !includeHidden) return false;
      return candidate.available;
    });

    if (eligible.length === 0) {
      const reason = requested
        ? "The selected repositories are already imported or unavailable."
        : "No new Conductor repositories are available to import.";
      return { ok: false, error: reason };
    }

    const [slugRows, orderRow] = await Promise.all([
      this.db.rows<Row>(`select slug from projects`),
      this.db.one<Row>(`select coalesce(max(sort_order), -1) + 1 as next from projects`),
    ]);
    const usedSlugs = new Set(slugRows.map((row) => String(row.slug)));
    let sortOrder = Number(orderRow?.next ?? 0);
    const skipped: Array<{ externalId: string; name: string; reason: string }> = [];
    const planned: Array<{
      projectId: string;
      repoId: string;
      candidate: (typeof status.candidates)[number];
      slug: string;
    }> = [];

    for (const candidate of status.candidates) {
      if (requested && requested.has(candidate.externalId)) {
        if (candidate.alreadyImported) {
          skipped.push({ externalId: candidate.externalId, name: candidate.name, reason: "Already imported" });
          continue;
        }
        if (!candidate.available) {
          skipped.push({
            externalId: candidate.externalId,
            name: candidate.name,
            reason: candidate.reason ?? "Repository is unavailable",
          });
          continue;
        }
      }
      if (!eligible.includes(candidate)) continue;

      let slug = slugify(candidate.name);
      if (usedSlugs.has(slug)) slug = projectSlug(candidate.name, candidate.organization);
      if (usedSlugs.has(slug)) {
        let suffix = 2;
        while (usedSlugs.has(`${slug}-${suffix}`)) suffix += 1;
        slug = `${slug}-${suffix}`;
      }
      usedSlugs.add(slug);
      planned.push({ projectId: newId("proj"), repoId: newId("repo"), candidate, slug });
    }

    if (planned.length === 0) {
      return { ok: false, error: "Nothing was imported. The selected repositories are already present." };
    }

    if (requested) {
      const known = new Set(status.candidates.map((candidate) => candidate.externalId));
      for (const id of requested) {
        if (!known.has(id)) {
          skipped.push({ externalId: id, name: id, reason: "Not found in the Conductor catalog" });
        }
      }
    }

    await this.db.tx(async (tx) => {
      for (const item of planned) {
        const { candidate } = item;
        await tx.rows(
          `insert into projects
             (id, name, slug, organization, sort_order, external_source, external_id,
              workspace_count, open_workspace_count, last_active_at)
           values ($1,$2,$3,$4,$5,'conductor',$6,$7,$8,$9)`,
          [
            item.projectId,
            candidate.name,
            item.slug,
            candidate.organization,
            sortOrder,
            candidate.externalId,
            candidate.workspaceCount,
            candidate.openWorkspaceCount,
            candidate.lastActiveAt,
          ],
        );
        await tx.rows(
          `insert into repos (id, project_id, name, mirror_path, remote_url, source_path, default_branch)
           values ($1,$2,$3,$4,$5,$6,$7)`,
          [
            item.repoId,
            item.projectId,
            candidate.name,
            this.repos.mirrorPath(item.repoId),
            candidate.remoteUrl,
            candidate.rootPath,
            candidate.defaultBranch,
          ],
        );
        sortOrder += 1;
      }
    });

    // Projects and their repository rows are committed; workspace rows are a
    // separate, idempotent projection of the Conductor catalog. A failure here
    // must not turn a successful registration into an error, because the next
    // boot sync can finish the job.
    let importedWorkspaces = 0;
    let importedHistory = 0;
    let importedMessages = 0;
    try {
      const synced = await syncConductorWorkspaces(
        this.db,
        async (workstreamId, events) => {
          await this.store.append(workstreamId, events, "system:conductor");
        },
        {
          candidates: status.candidates,
          projectIds: planned.map((item) => item.projectId),
        },
      );
      importedWorkspaces = synced.workstreams;
      importedHistory = synced.history;
      importedMessages = synced.messages;
    } catch (err) {
      console.warn(
        `[api] imported Conductor projects but could not import their workspaces: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }

    this.projectsChanged();
    return {
      ok: true,
      result: {
        imported: planned.map((item) => ({
          projectId: item.projectId,
          externalId: item.candidate.externalId,
          name: item.candidate.name,
          organization: item.candidate.organization,
        })),
        workstreams: importedWorkspaces,
        history: importedHistory,
        messages: importedMessages,
        skipped,
        projects: await listProjectViews(this.db),
      },
    };
  }

  /**
   * Read a change request's mergeability once the provider has settled.
   *
   * Forges report `mergeable: null` while they recompute the merge after a push.
   * Treating that as "unknown, refuse" is safe but useless; waiting a few seconds
   * turns it into the real answer (conflicting, mergeable, unstable…).
   */
  private async readSettledChange(
    provider: { getChangeRequest: (repo: any, number: number) => Promise<any> },
    repoRef: { slug: string; remoteUrl: string | null },
    number: number,
    attempts = 6,
    delayMs = 1000,
  ): Promise<any> {
    let change: any = await provider.getChangeRequest(repoRef, number);
    for (let attempt = 1; attempt < attempts; attempt += 1) {
      if (change?.mergeableState && change.mergeableState !== "unknown") return change;
      await new Promise((resolve) => setTimeout(resolve, delayMs));
      change = await provider.getChangeRequest(repoRef, number);
    }
    return change;
  }

  /**
   * Advance the local base when the forge reports the change request merged.
   *
   * Merging is the provider's decision; syncing the mirror is ours. This is
   * also what makes the merge button useful when a PR was merged in the browser:
   * the workstream finishes instead of sitting on "Ready to merge" forever.
   * The fast-forward is compare-and-swap, so local commits that never reached
   * origin are reported rather than discarded.
   */
  async reconcileMergedChange(
    workstreamId: string,
    actorId = "provider-sync",
    change?: ChangeRequestStatus | null,
  ): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };
    if (ws.status === "done") {
      return { ok: true, result: { branch: ws.base_branch, action: "already-done" } };
    }
    const active = await this.db.one<Row>(
      `select count(*)::int as n from runs where workstream_id = $1 and status in ('queued','leased','running','recovering')`,
      [workstreamId],
    );
    if (Number(active?.n ?? 0) > 0) {
      return {
        ok: false,
        error: "A run is still active; wait for it to finish before syncing the merged change request.",
      };
    }
    if (!ws.repo_id) return { ok: false, error: "No repository linked to this workstream" };

    const repo = await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo) return { ok: false, error: "Unknown repository" };
    if (!repo.remote_url) return { ok: false, error: "This repository has no remote to sync from" };

    // A forge workspace has no mirror to advance: the provider's word that it merged is the whole sync.
    if (ws.workspace_mode === "forge") {
      const sha = change?.mergeCommitSha ?? "";
      await this.recordMergedChange(ws, change, sha, actorId);
      return { ok: true, result: { branch: ws.base_branch, sha, action: "sync-merged-pr" } };
    }

    const repoPath = this.repos.mirrorPath(repo.id);
    try {
      // Fetch before touching the mirror: the merge commit exists only on the
      // provider, so the local base must be read from origin rather than guessed.
      const fetched = await this.repos.fetchBase(repoPath, repo.remote_url, ws.base_branch);
      // A forge can report `merged` a moment before the base ref it returns has
      // advanced. `baseSha` is the pre-merge base, so equality means there is
      // nothing to fast-forward yet; do not mark the workstream done early.
      if (change?.baseSha && fetched.sha === change.baseSha) {
        return {
          ok: false,
          error: `${change.provider} reports the change request merged, but origin/${ws.base_branch} has not advanced yet; retrying shortly.`,
        };
      }
      // Belt and braces for providers that do not expose a useful base sha:
      // the fetched base must contain the provider's merge commit.
      if (
        change?.mergeCommitSha &&
        !(await this.repos.isAncestor(repoPath, change.mergeCommitSha, fetched.sha))
      ) {
        return {
          ok: false,
          error: `${change.provider} reports the change request merged, but origin/${ws.base_branch} does not contain the merge commit yet; retrying shortly.`,
        };
      }
      await this.repos.fastForward(repoPath, fetched.sha, ws.base_branch);
      const localAfter = await this.repos.revParse(repoPath, `refs/heads/${ws.base_branch}`);
      if (!localAfter || localAfter !== fetched.sha) {
        return {
          ok: false,
          error: `The provider merged, but the local ${ws.base_branch} mirror did not advance to ${fetched.sha}.`,
        };
      }

      await this.recordMergedChange(ws, change, fetched.sha, actorId);
      return {
        ok: true,
        result: { branch: ws.base_branch, sha: fetched.sha, action: "sync-merged-pr" },
      };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  /**
   * Record a provider-confirmed merge: the workstream is integrated and its
   * ticket becomes Done.
   *
   * The provider's own verdict is cached before the projection broadcasts the
   * workstream as done, so every view keeps showing "merged" rather than the
   * pre-merge "clean" it was reading a moment ago.
   */
  private async recordMergedChange(
    ws: Row,
    change: ChangeRequestStatus | null | undefined,
    sha: string,
    actorId: string,
    mergeCommitSha?: string | null,
  ): Promise<void> {
    if (change) {
      const mergedStatus: ChangeRequestStatus = {
        ...change,
        state: getProvider(change.provider)?.mergedState ?? "closed",
        merged: true,
        draft: false,
        mergeable: true,
        mergeableState: "merged",
        ...(mergeCommitSha === undefined ? {} : { mergeCommitSha }),
      };
      await this.store.append(ws.id, [{ type: "change.observed", payload: { status: { ...mergedStatus } } }], actorId);
    }
    await this.recordIntegrated(ws, sha, actorId);
  }

  /**
   * The workstream's branch is on its base: it is done, its ticket becomes
   * Done, and its checkouts go (the branch keeps the work).
   */
  private async recordIntegrated(ws: Row, sha: string, actorId: string): Promise<void> {
    await this.store.append(ws.id, [{ type: "workstream.integrated", payload: { branch: ws.base_branch, sha } }], actorId);
    if (await advanceProjectTaskForDelivery(this.db, ws.project_task_id, "done")) {
      this.boardChanged();
    }
    await this.publishMergedEvent(ws, sha);
    await this.releaseCheckouts(ws);
  }

  /**
   * Tell the project's workflow the workstream's change request merged, so a
   * node linked to `pr.merged` (such as technical debt) can follow it. The
   * merge is already recorded: a delivery problem is written to the
   * workstream and never fails or undoes the merge.
   */
  private async publishMergedEvent(ws: Row, sha: string): Promise<void> {
    try {
      const repo = ws.repo_id ? await this.db.one<Row>(`select remote_url from repos where id = $1`, [ws.repo_id]) : null;
      const sourceNodeId = await workflowNodeIdForAgent(this.db, String(ws.project_id), ENGINEERING_AGENT);
      await deliverWorkflowEvent(this.db, {
        projectId: String(ws.project_id),
        type: "pr.merged",
        ...(sourceNodeId ? { sourceNodeId } : {}),
        payload: {
          id: String(ws.id),
          workstreamId: String(ws.id),
          ...(ws.project_task_id ? { taskId: String(ws.project_task_id) } : {}),
          title: String(ws.title ?? ""),
          number: changeRequestNumber(ws.pr_number, ws.pr_url),
          url: ws.pr_url ?? null,
          head: ws.branch,
          base: ws.base_branch ?? "main",
          remoteUrl: repo?.remote_url ?? null,
          sha,
        },
      });
    } catch (err) {
      const last = await this.db.one<Row>(`select id from runs where workstream_id = $1 order by created_at desc limit 1`, [ws.id]);
      if (last) {
        await this.recordChangeFailure(last, ws, `pr.merged could not be delivered to the workflow: ${err instanceof Error ? err.message : String(err)}`, true);
      }
    }
  }

  /**
   * Take a linked draft change request out of draft state.
   *
   * Draft is provider state, not a local flag: the forge must be changed before
   * a merge is even meaningful. The refreshed provider reading is cached on the
   * workstream so the action button immediately becomes "Merge…" instead of
   * waiting for the next poll.
   */
  private async markChangeRequestReady(workstreamId: string, actorId: string): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };
    if (!ws.repo_id) return { ok: false, error: "No repository linked to this workstream" };
    const repo = await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo?.remote_url) return { ok: false, error: "This repository has no remote with a draft change request" };
    const number = changeRequestNumber(ws.pr_number, ws.pr_url);
    if (number === null) {
      return { ok: false, error: "This workstream has a change-request link but no PR/MR number." };
    }

    const provider = await providerForRemote(repo.remote_url, ws.pr_provider ?? repo.provider ?? null);
    const providerStatus = await provider.detect();
    if (!providerStatus.available) {
      return { ok: false, error: `${provider.label} is unavailable: ${providerStatus.detail}` };
    }
    if (!providerStatus.capabilities.changeRequests) {
      return { ok: false, error: `${provider.label} does not support change requests` };
    }

    let change: ChangeRequestStatus;
    try {
      change = await provider.markChangeRequestReady({
        repo: { slug: parseRepoSlug(repo.remote_url) ?? repo.name, remoteUrl: repo.remote_url },
        number,
      });
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    await this.store.append(ws.id, [{ type: "change.observed", payload: { status: { ...change } } }], actorId);
    await this.store.append(
      ws.id,
      [
        {
          type: "change.ready",
          payload: { provider: change.provider, number: change.number, url: change.url },
        },
      ],
      actorId,
    );

    return { ok: true, result: { change, message: `Marked ${change.provider} #${change.number} ready for review.` } };
  }

  /**
   * Start a follow-up run whose job is to make the branch mergeable again.
   *
   * The provider is the authority on whether there is still a conflict: a stale
   * UI must not send an agent to fix something the forge already resolved. The
   * agent works on the workstream branch, and the normal completion path pushes
   * it back to the existing review.
   */
  private async fixConflicts(workstreamId: string, actorId: string): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };
    if (!ws.repo_id) return { ok: false, error: "No repository linked to this workstream" };
    const repo = await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo?.remote_url) return { ok: false, error: "This repository has no remote change request to fix" };
    const number = changeRequestNumber(ws.pr_number, ws.pr_url);
    if (number === null) {
      return { ok: false, error: "This workstream has no change request; open one before resolving conflicts." };
    }

    const provider = await providerForRemote(repo.remote_url, ws.pr_provider ?? repo.provider ?? null);
    const providerStatus = await provider.detect();
    if (!providerStatus.available) {
      return { ok: false, error: `${provider.label} is unavailable: ${providerStatus.detail}` };
    }

    let live: ChangeRequestStatus;
    try {
      live = await provider.getChangeRequest(
        { slug: parseRepoSlug(repo.remote_url) ?? repo.name, remoteUrl: repo.remote_url },
        number,
      );
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
    const noun = provider.changeNoun ?? "pull request";
    if (live.merged) {
      return {
        ok: false,
        error: `This ${noun} is already merged; sync the merged change instead.`,
      };
    }
    if (changeRequestReadiness(live) !== "conflict") {
      return {
        ok: false,
        error: `The provider no longer reports a conflict (state: ${live.mergeableState || "unknown"}).`,
      };
    }

    // A conflict fix needs the worktree to itself: it must start the merge from
    // the branch tip and leave MERGE_HEAD in place for the platform to commit.
    const active = await this.db.one<Row>(
      `select id, status from runs where workstream_id = $1 order by created_at desc limit 1`,
      [ws.id],
    );
    if (active && ["pending_approval", "queued", "leased", "running"].includes(String(active.status))) {
      return {
        ok: false,
        error: "This workstream already has a run in progress. Wait for it to finish before resolving conflicts.",
      };
    }

    const base = String(ws.base_branch ?? "main");
    const prompt = [
      `The ${noun} #${number} for this workstream conflicts with the latest ${base}.`,
      `This is an Autopilot merge-conflict run. Resolve the conflict on this branch:`,
      `1. Fetch the latest base with \`git fetch origin +refs/heads/${base}:refs/remotes/origin/${base}\`.`,
      // On a forge workspace `origin` is the forge, and the harness may hold no credential for it.
      ...(ws.workspace_mode === "forge"
        ? [`   If the forge refuses that fetch, carry on: \`origin/${base}\` was fetched when this run started.`]
        : []),
      `2. Start the merge without committing it: \`git merge --no-ff --no-commit origin/${base}\`.`,
      `3. Resolve every conflicted file, then stage the resolved files with \`git add\`. Do not leave conflict markers.`,
      `4. Run the checks that cover the resolved files.`,
      `Do not commit, push, rebase or reset, and do not merge the ${noun}. The platform creates the merge commit (so it has both parents) and pushes the branch when this run finishes.`,
      `If a conflict cannot be resolved, run \`git merge --abort\`, leave the tree clean, and report the conflicting paths and both sides of each conflict.`,
    ].join("\n");

    const started = await this.messageWorkstream(ws.id, prompt, [], actorId, false, "conflict_fix");
    if (!started.ok) return started;
    return {
      ok: true,
      result: { ...started.result, conflictFix: true, provider: provider.id, number },
    };
  }

  /**
   * Integration is where the platform either changes the real target branch or
   * says why it could not.
   *
   * A bare mirror clone has no `origin/*` refs, so the base branch is fetched
   * with an explicit refspec before any comparison. With a change request, the
   * workstream branch is pushed first (extra turns must not leave the PR stale),
   * live mergeability is read from the provider, and only a provider-confirmed
   * merge advances the mirror. The local provider keeps the fast-forward path.
   */
  private async integrate(workstreamId: string, actorId: string): Promise<CommandResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, error: "Unknown workstream" };
    if (!ws.repo_id) return { ok: false, error: "No repository linked to this workstream" };
    const repo = await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo) return { ok: false, error: "Unknown repository" };

    const provider = await providerForRemote(repo.remote_url ?? null, ws.pr_provider ?? repo.provider ?? null);
    const providerStatus = await provider.detect();
    if (!providerStatus.available) {
      return { ok: false, error: `${provider.label} is unavailable: ${providerStatus.detail}` };
    }

    const capabilities = providerStatus.capabilities;
    const hasChangeRequest = Boolean(ws.pr_url || ws.pr_number);
    const prNumber = changeRequestNumber(ws.pr_number, ws.pr_url);
    const repoRef = { slug: parseRepoSlug(repo.remote_url ?? null) ?? repo.name, remoteUrl: repo.remote_url ?? null };
    const repoPath = this.repos.mirrorPath(repo.id);
    // A forge workspace has no mirror: nothing is fetched, pushed or fast-forwarded here.
    const forgeMode = ws.workspace_mode === "forge";

    let remoteBaseSha: string | null = null;
    let localBaseSha: string | null = null;

    // Fetch before comparing anything. A stale mirror is not evidence that the
    // real base branch is where the review is.
    if (capabilities.changeRequests && !forgeMode) {
      if (!repo.remote_url) return { ok: false, error: "This repository has a review provider but no remote URL to fetch" };
      try {
        remoteBaseSha = (await this.repos.fetchBase(repoPath, repo.remote_url, ws.base_branch)).sha;
      } catch (err) {
        return {
          ok: false,
          error: `Could not fetch origin/${ws.base_branch}: ${err instanceof Error ? err.message : String(err)}`,
        };
      }
    }

    try {
      localBaseSha =
        !forgeMode && (await this.repos.hasRef(repoPath, `refs/heads/${ws.base_branch}`))
          ? await this.repos.revParse(repoPath, `refs/heads/${ws.base_branch}`)
          : null;
    } catch (err) {
      return { ok: false, error: `Could not read local ${ws.base_branch}: ${err instanceof Error ? err.message : String(err)}` };
    }

    type ChangeState = Awaited<ReturnType<typeof provider.getChangeRequest>>;
    let change: ChangeState | null = null;
    if (hasChangeRequest && capabilities.changeRequests) {
      if (prNumber === null) {
        return {
          ok: false,
          error: "This workstream has a change request link but no PR/MR number. Re-open the change request so it can be read from the provider.",
        };
      }
      if (!repo.remote_url) return { ok: false, error: "This repository has no remote to push the workstream branch to" };

      // The PR must point at current work: a later turn must not be reviewed
      // through a stale head. Read once before pushing so a change the provider
      // already merged is synced instead of pushed to a dead head branch.
      try {
        let settled = (
          forgeMode ? await this.readSettledChange(provider, repoRef, prNumber) : await provider.getChangeRequest(repoRef, prNumber)
        ) as ChangeState;
        if (!settled.merged && !forgeMode) {
          await provider.push(repoPath, ws.branch, repo.remote_url, ws.branch);
          // GitHub (and GitLab) recompute mergeability asynchronously after a
          // ref update and answer null in the meantime. Reading once right after
          // our own push would report "unknown" for a PR that is plainly
          // conflicting, so wait for the provider to settle before deciding.
          settled = (await this.readSettledChange(provider, repoRef, prNumber)) as ChangeState;
          // A change request opened from another head branch is still ours to
          // update; push there and re-read instead of merging stale code.
          if (settled.headBranch && settled.headBranch !== ws.branch) {
            await provider.push(repoPath, ws.branch, repo.remote_url, settled.headBranch);
            settled = (await this.readSettledChange(provider, repoRef, prNumber)) as ChangeState;
          }
        }
        change = settled;
      } catch (err) {
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      }
    }

    const decision = decideIntegration({
      capabilities,
      hasChangeRequest,
      mergeableState: change?.mergeableState ?? null,
      draft: change?.draft === true,
      localBaseSha,
      remoteBaseSha,
      mirror: !forgeMode,
    });
    if (decision.action === "refuse") return { ok: false, error: decision.reason };

    if (decision.action === "sync-merged-pr") {
      return this.reconcileMergedChange(workstreamId, actorId, change);
    }

    if (decision.action === "local-fast-forward") {
      const before = localBaseSha;
      try {
        await this.repos.fastForward(repoPath, ws.branch, ws.base_branch);
        const after = await this.repos.revParse(repoPath, `refs/heads/${ws.base_branch}`);
        if (!after || after === before) {
          return { ok: false, error: `${ws.base_branch} did not advance; nothing was integrated.` };
        }
        // The local mirror is the delivery target when no forge is configured;
        // this explicit integrate is the equivalent of a provider-confirmed merge.
        await this.recordIntegrated(ws, after, actorId);
        return { ok: true, result: { branch: ws.base_branch, sha: after, action: decision.action } };
      } catch (err) {
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      }
    }

    // Provider merge path. The provider is the only authority on whether the
    // real pull request merged; the mirror is updated only after that answer.
    if (!change || prNumber === null) {
      return { ok: false, error: "The change request could not be read from the provider; refusing to merge." };
    }

    try {
      if (decision.action === "sync-then-merge-pr" && remoteBaseSha && localBaseSha !== remoteBaseSha) {
        if (localBaseSha) {
          const canSync = await this.repos.isAncestor(repoPath, localBaseSha, remoteBaseSha);
          if (!canSync) {
            return {
              ok: false,
              error: `Local ${ws.base_branch} has commits that are not on origin/${ws.base_branch}; reconcile them before merging (refusing to discard local work).`,
            };
          }
        }
        await this.repos.fastForward(repoPath, remoteBaseSha, ws.base_branch);
        localBaseSha = remoteBaseSha;
      }

      const merged = await provider.mergeChangeRequest({
        repo: repoRef,
        number: prNumber,
        sha: change.headSha,
      });
      if (!merged.merged) {
        return { ok: false, error: `${provider.label} did not merge the change request: ${merged.message}` };
      }
      if (forgeMode) {
        const sha = merged.sha ?? "";
        await this.recordMergedChange(ws, change, sha, actorId, merged.sha ?? change.mergeCommitSha ?? null);
        return { ok: true, result: { branch: ws.base_branch, sha, mergedSha: sha, action: decision.action } };
      }

      // The merge commit exists only on the provider; fetch it before touching
      // the mirror, then require the target branch to have actually moved.
      if (!repo.remote_url) return { ok: false, error: "The repository remote disappeared during integration" };
      const afterFetch = await this.repos.fetchBase(repoPath, repo.remote_url, ws.base_branch);
      const targetAfter = afterFetch.sha;
      if (!targetAfter || targetAfter === remoteBaseSha) {
        return {
          ok: false,
          error: `${provider.label} reported a merge, but origin/${ws.base_branch} did not advance. The local mirror was not changed.`,
        };
      }

      await this.repos.fastForward(repoPath, targetAfter, ws.base_branch);
      const localAfter = await this.repos.revParse(repoPath, `refs/heads/${ws.base_branch}`);
      if (!localAfter || localAfter !== targetAfter) {
        return {
          ok: false,
          error: `The provider merged, but the local ${ws.base_branch} mirror did not advance to the merged sha.`,
        };
      }

      await this.recordMergedChange(ws, change, targetAfter, actorId, merged.sha ?? targetAfter);
      return {
        ok: true,
        result: { branch: ws.base_branch, sha: targetAfter, mergedSha: merged.sha ?? targetAfter, action: decision.action },
      };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  /** Persist install-wide preferences (not a harness profile). */
  private async saveSettings(payload: CommandPayload<"app.settings.update">): Promise<CommandResult> {
    const saved = await saveAppSettings(this.db, payload);
    if (!saved.ok) return { ok: false, error: saved.error ?? "Could not save settings" };
    return { ok: true, result: { settings: saved.settings } };
  }

  /** Update the running checkout, but never underneath active work. */
  private async applyAppUpdate(): Promise<CommandResult> {
    const refusal = activeRunRefusal(await countActiveRuns(this.db));
    if (refusal) return { ok: false, error: refusal };

    const applied = await this.updates.apply();
    if (!applied.ok) return { ok: false, error: applied.error ?? "The update could not be applied" };
    return {
      ok: true,
      result: {
        shaBefore: applied.shaBefore,
        shaAfter: applied.shaAfter,
        restarted: applied.restarted,
      },
    };
  }

  /** A steering interrupt cancelled this run; its partial work is kept. */
  isInterrupted(runId: string): boolean {
    return this.interrupted.has(runId);
  }

  /** Called by the worker hub when a lease finishes. */
  async completeRun(
    runId: string,
    status: "completed" | "failed" | "cancelled",
    summary: string,
    error: string | undefined,
    reportedUsage?: ReportedRunUsage | null,
    reported?: WorkspaceReport,
  ): Promise<void> {
    const run = await this.db.one<Row>(`select * from runs where id = $1`, [runId]);
    if (!run) return;
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [run.workstream_id]);
    // A refused forge credential is not a retryable git error: put the project
    // in its existing reconnect state and fail the run with the account and
    // scope to fix. Nothing below reaches a pull request for this run.
    if (status === "failed" && error && ws?.repo_id) {
      const repo = await this.db.one<Row>(`select remote_url from repos where id = $1`, [ws.repo_id]);
      const reconnect = await noteForgeAuthFailure({
        db: this.db,
        projectId: String(ws.project_id ?? ""),
        remoteUrl: typeof repo?.remote_url === "string" ? repo.remote_url : null,
        error,
      });
      if (reconnect) error = reconnect;
    }
    // The worker pushed a forge workspace's branch itself and measured it; nothing below reads a repository for one.
    const forge = ws?.workspace_mode === "forge" ? forgeReport(reported) : null;
    if (forge?.headSha) {
      const pushed = { type: "git.pushed" as const, payload: { runId, sha: forge.headSha } };
      await this.store.append(ws!.id, [pushed], "worker");
      await observeCheckpointEvent(this.db, runId, pushed);
    }
    if (ws) {
      const next = unpushedAfterRun(unpushedWorkOf(ws), {
        runtimeId: run.runtime_id ? String(run.runtime_id) : null,
        status,
        headSha: reported?.headSha?.trim() || null,
        unpushedHead: reported?.unpushedHead?.trim() || null,
        pushRefused: reported?.pushRefused ?? null,
      });
      await this.recordUnpushedWork(ws, next);
    }

    // Consumption is recorded with the terminal state. Every field is
    // independent: a harness can report tokens but no price, and a harness that
    // reports nothing at all gets nulls plus a reason — never zeroes.
    const amount = (value: unknown): number | null => {
      const parsed = Number(value);
      return value === null || value === undefined || !Number.isFinite(parsed) || parsed < 0 ? null : parsed;
    };
    const inputTokens = amount(reportedUsage?.inputTokens);
    const outputTokens = amount(reportedUsage?.outputTokens);
    const costUsd = amount(reportedUsage?.costUsd);
    let durationMs = amount(reportedUsage?.durationMs);
    if (durationMs === null && run.started_at) {
      const started = new Date(run.started_at).getTime();
      if (Number.isFinite(started)) durationMs = Math.max(0, Date.now() - started);
    }
    const hasTokens = inputTokens !== null || outputTokens !== null;
    const hasCost = costUsd !== null;
    const usageSource = hasTokens || hasCost ? "harness" : durationMs !== null ? "platform" : "unavailable";
    const reportedDetail = reportedUsage?.detail?.trim();
    const usageDetail =
      reportedDetail ||
      (!hasTokens && !hasCost
        ? "This harness did not report token usage or cost for this run."
        : !hasCost
          ? "Cost is not reported by this harness and the model catalog has no price for this run."
          : !hasTokens
            ? "The harness reported a cost but no token counts."
            : null);

    // A steering interrupt kills the harness mid-turn. The worktree's uncommitted
    // work is still worth keeping: commit it and fast-forward it into the
    // workstream branch before the follow-up turn starts from that branch.
    const wasInterrupted = this.interrupted.delete(runId);
    // `base_sha` is the run's fetched base now, not the branch tip it expected;
    // compare a forge push with the workstream head recorded before this run.
    let preservedPartial = Boolean(wasInterrupted && forge?.headSha && forge.headSha !== ws?.head_sha);
    if (wasInterrupted && !forge && ws?.repo_id && run.worktree_path && run.branch) {
      try {
        const committed = await this.repos.commitAll(run.worktree_path, `Interrupted: ${ws.title}`.slice(0, 120));
        if (committed) {
          await this.repos.mergeFastForward(this.repos.homePath(ws.id), run.branch);
          preservedPartial = true;
        }
      } catch {
        /* preserving partial work is best-effort; the interrupt itself is not */
      }
    }

    let integrated = false;
    let integrationError: string | null = null;
    let diffstat: { files: number; additions: number; deletions: number } | undefined;
    let branchDiffstat: typeof diffstat;
    // The run's changed paths; null when there is no repository diff to judge.
    let changedPaths: string[] | null = null;
    let finalStatus: "completed" | "failed" | "cancelled" = status;

    // A conflict-fix run is only successful if the branch is actually mergeable
    // afterwards. An agent that aborted (or quietly did nothing) must not leave
    // a green run pointing at a branch the provider still reports as conflicting.
    if (run.mode === "conflict_fix" && status === "completed" && ws?.repo_id && run.branch) {
      const unresolved = (conflict: boolean | null, detail?: string) => {
        if (conflict === false) return;
        finalStatus = "failed";
        integrationError =
          conflict === true
            ? `The conflict-fix run finished without making ${run.branch} mergeable: it still conflicts with origin/${ws.base_branch}. The branch was not pushed; the worktree was left unchanged.`
            : `Could not verify whether ${run.branch} still conflicts with origin/${ws.base_branch}; the branch was not pushed.${detail ? ` git said: ${detail}` : ""}`;
      };
      const repo = forge ? null : await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
      if (forge) {
        unresolved(forge.mergesCleanly === null ? null : !forge.mergesCleanly);
      } else if (repo?.remote_url) {
        try {
          const repoPath = this.repos.mirrorPath(repo.id);
          const base = await this.repos.fetchBase(repoPath, repo.remote_url, String(ws.base_branch ?? "main"));
          const { conflict, detail } = await this.repos.checkMerge(repoPath, base.ref, run.branch);
          unresolved(conflict, detail);
        } catch (err) {
          finalStatus = "failed";
          integrationError = `Could not verify the resolved branch against origin/${ws.base_branch}: ${
            err instanceof Error ? err.message : String(err)
          }`;
        }
      }
    }

    if (forge && finalStatus === "completed") {
      diffstat = forge.diffStat;
      branchDiffstat = forge.diffStat;
      changedPaths = forge.changedPaths;
      // Without a head the branch is not on the forge, so there is nothing a pull request could show.
      integrated = Boolean(forge.headSha);
    } else if (ws?.repo_id && run.branch && finalStatus === "completed") {
      const repo = await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
      if (repo) {
        const repoPath = this.repos.mirrorPath(repo.id);
        try {
          diffstat = await this.repos.diffStat(repoPath, run.base_sha ?? ws.base_branch, run.branch);
          changedPaths = await this.repos.diffNames(repoPath, run.base_sha ?? ws.base_branch, run.branch);
          branchDiffstat = await this.repos.branchDiffStat(repoPath, String(ws.base_branch), run.branch);
        } catch {
          /* diff is advisory */
        }
        try {
          await this.repos.mergeFastForward(this.repos.homePath(ws.id), run.branch);
          integrated = true;
        } catch (err) {
          integrationError = err instanceof Error ? err.message : String(err);
        }
      }
    }

    // A usage limit is the one failure that waits instead of failing: the run
    // pauses and is continued after the reset, or by the user.
    const pause = finalStatus === "failed" && !wasInterrupted ? await decideRunPause(this.db, run, ws ?? null, error) : null;
    await noteCredentialOutcome(this.db, run.profile_id, finalStatus, error);

    await this.db.rows(
      `update runs set summary = $2, error = $3, finished_at = now(),
              input_tokens = $4, output_tokens = $5, cost_usd = $6, duration_ms = $7,
              usage_source = $8, usage_detail = $9, usage_recorded_at = now(),
              paused_until = $10
        where id = $1`,
      [
        runId,
        summary ?? "",
        error ?? integrationError ?? null,
        inputTokens,
        outputTokens,
        costUsd,
        durationMs,
        usageSource,
        usageDetail,
        pause?.pausedUntil ?? null,
      ],
    );

    // The agent found this checkout is the wrong repository and asked to move
    // (`autopilot repo switch`). Nothing from this checkout is captured or
    // opened as a pull request; the work restarts in the chosen repository
    // once the completion is written. A user's cancel or a usage-limit pause
    // keeps the work where it is.
    const repoSwitch = ws && finalStatus !== "cancelled" && !pause ? repoSwitchOf(run) : null;

    // Capture is a step of the run, not a hope in the prompt: when the change
    // is visual and the agent did not publish a screenshot, the platform tries
    // the project's documented capture (and its fixture/render fallback) now,
    // before the completion event is written. It never blocks the completion
    // itself: a failed capture is recorded as missing evidence.
    if (finalStatus === "completed" && !repoSwitch) {
      try {
        await this.captureRunScreenshot(run, changedPaths);
      } catch (err) {
        const reason = `The capture step failed: ${err instanceof Error ? err.message : String(err)}`.slice(0, MAX_CAPTURE_NOTE);
        try {
          await this.store.append(
            String(run.workstream_id),
            [
              { type: "agent.image.missing", payload: { runId: String(run.id), reason } },
              { type: "run.progress", payload: { runId: String(run.id), message: `No screenshot attached: ${reason}` } },
            ],
            "system",
          );
        } catch {
          /* the completion event still has to be written */
        }
      }
    }

    // Screenshots published during the turn are the visual output of the task,
    // so the completion event carries them. The bytes already live in the
    // attachments table; this is only the ordered list of references.
    const imageRows = await this.db.rows<Row>(
      `select type, payload from events
        where run_id = $1 and type = 'agent.image'
        order by seq asc`,
      [runId],
    );
    const published = imagesFromEvents(
      imageRows.map((row) => ({ type: String(row.type ?? ""), payload: row.payload })),
    );
    const { images, visualEvidence } = await this.completionVisuals(runId, published, changedPaths);
    const followUps = (await this.requestedChange(runId))?.followUps ?? [];

    const events: EventInput[] = [];
    if (finalStatus === "completed") {
      events.push({
        type: "run.completed",
        payload: { runId, summary: summary ?? "", diffstat, branchDiffstat, images, ...(visualEvidence ? { visualEvidence } : {}), ...(followUps.length ? { followUps } : {}) },
      });
    } else if (pause) {
      events.push({ type: "run.paused", payload: { runId, ...pause.payload } });
    } else if (finalStatus === "failed") {
      events.push({ type: "run.failed", payload: { runId, error: error ?? integrationError ?? "Unknown failure" } });
    } else {
      events.push({
        type: "run.cancelled",
        payload: {
          runId,
          reason: wasInterrupted
            ? preservedPartial
              ? "interrupted for steering — partial work committed"
              : "interrupted for steering"
            : (error ?? "cancelled"),
        },
      });
    }

    await this.store.append(run.workstream_id, events, "worker");

    if (repoSwitch) {
      await this.applyRepoSwitch(run, ws!, repoSwitch);
      return;
    }

    // A repeat report's investigation run opens no pull request: once its
    // note is on the ticket, the engineering run takes over.
    if (finalStatus === "completed" && ws && (await investigationHandsOff(this.db, ws.project_task_id, String(ws.id)))) {
      await this.handOffInvestigation(run, ws);
      return;
    }

    // Automatic review, after the run state is durable. The agent may have
    // supplied a title and description through its tool; if not, the platform
    // still opens the PR from the workstream's own copy.
    if (finalStatus === "completed" && integrated && ws?.repo_id) {
      const finishedRun: Row = {
        ...run,
        status: finalStatus,
        summary: summary ?? "",
        error: error ?? integrationError ?? null,
      };
      // The run.completed event just refreshed stats and possibly an existing
      // PR link, so re-read the workstream rather than building the PR body
      // from the row loaded before the run finished.
      const currentWs = (await this.db.one<Row>(`select * from workstreams where id = $1`, [ws.id])) ?? ws;
      try {
        await this.autoOpenChange(finishedRun, currentWs, diffstat);
      } catch (err) {
        // Opening a review is downstream of the run. A provider outage must not
        // rewrite a completed run as a failure.
        await this.recordChangeFailure(
          finishedRun,
          currentWs,
          err instanceof Error ? err.message : String(err),
          true,
        ).catch(() => undefined);
      }
    }

    // Messages sent while the agent was working become the next turn, so a
    // steering comment is never silently dropped.
    await this.applyQueuedMessages(run);
    // Messages the chat holds above the composer go next, or wait for the user after a failure.
    await this.chat?.turnEnded({ surface: "workstream", id: String(run.workstream_id) }, finalStatus).catch(() => undefined);
  }

  /**
   * Capture the result of a visual run before its completion event is written.
   *
   * The agent may have published its own screenshot. When it did not, the
   * project's own capture command runs in the run's checkout, then its named
   * fixture/render fallback if the real window could not repaint. Only an
   * image with real pixels is attached; every failure names the attempted
   * path and the real error, and records the missing evidence instead of a
   * placeholder.
   */
  private async captureRunScreenshot(run: Row, changedPaths: string[] | null): Promise<void> {
    if (!changedPaths || changedPaths.length === 0) return;
    const visualPaths = changedPaths.filter(isVisualPath);
    if (visualPaths.length === 0) return;

    const published = await this.db.one<Row>(
      `select count(*)::int as n from events where run_id = $1 and type = 'agent.image'`,
      [run.id],
    );
    if (Number(published?.n ?? 0) > 0) return;

    const project = await this.db.one<Row>(
      `select p.configuration from workstreams w join projects p on p.id = w.project_id where w.id = $1`,
      [run.workstream_id],
    );
    const playbook = projectPlaybook(await effectiveConfiguration(this.db, project?.configuration));
    const plan = capturePlan(playbook, visualPaths);
    const failures: string[] = [];
    const workspace = String(run.worktree_path ?? "") || this.repos.homePath(String(run.workstream_id));
    const progress = (message: string) =>
      this.store.append(String(run.workstream_id), [{ type: "run.progress", payload: { runId: String(run.id), message } }], "system");

    if (plan.attempts.length > 0) await progress("Capturing the visual result");

    for (const attempt of plan.attempts) {
      if (!this.hub?.execInWorkspace) {
        failures.push(`${attempt.label}: no runtime is connected to run it`);
        continue;
      }
      let result: Awaited<ReturnType<NonNullable<RuntimeSink["execInWorkspace"]>>>;
      try {
        result = await this.hub.execInWorkspace({
          runtimeId: run.runtime_id == null ? null : String(run.runtime_id),
          workstreamId: String(run.workstream_id),
          action: "capture",
          command: attempt.command,
          workspace,
          ...(plan.route ? { route: plan.route } : {}),
          timeoutMs: AUTO_CAPTURE_TIMEOUT_MS,
        });
      } catch (err) {
        failures.push(`${attempt.label}: ${err instanceof Error ? err.message : String(err)}`);
        continue;
      }
      if (!result.ok) {
        const output = String(result.output ?? "").trim().split("\n").filter(Boolean).slice(-3).join(" ");
        failures.push(`${attempt.label}: ${[result.detail, output].filter(Boolean).join(" ")}`);
        continue;
      }
      const shot = result.screenshot;
      if (!shot?.data) {
        failures.push(`${attempt.label}: finished without writing a PNG`);
        continue;
      }
      const bytes = Buffer.from(shot.data, "base64");
      const problem = pngProblem(bytes);
      if (problem) {
        failures.push(`${attempt.label}: ${problem}`);
        continue;
      }
      const blank = blankPngReason(bytes);
      if (blank) {
        failures.push(`${attempt.label}: ${blank}`);
        continue;
      }
      const info = pngInfo(bytes)!;
      const attached = await this.publishRunImage(run, {
        name: shot.name || "screenshot.png",
        mimeType: shot.mimeType || "image/png",
        data: shot.data,
        caption: automaticCaption({
          surface: plan.surface,
          width: info.width,
          height: info.height,
          path: attempt.label,
        }),
        source: "run",
      });
      if (!attached.ok) {
        failures.push(`${attempt.label}: could not publish (${attached.error ?? "unknown error"})`);
        continue;
      }
      await progress(`Captured ${plan.surface} at ${info.width}×${info.height} (${attempt.label})`);
      return;
    }

    // The agent's own explanation is more specific than the platform's when it
    // already said why it could not capture. Keep it; never overwrite it with
    // a generic note.
    const reported = await this.db.one<Row>(
      `select payload from events where run_id = $1 and type = 'agent.image.missing' order by seq desc limit 1`,
      [run.id],
    );
    if (reported) return;

    const note = captureFailureNote(
      failures.map((failure) => failure.replace(/\s+/g, " ").trim().slice(0, 150)),
      Boolean(playbook.captureFallback),
    );
    await this.store.append(
      String(run.workstream_id),
      [
        { type: "agent.image.missing", payload: { runId: String(run.id), reason: note } },
        { type: "run.progress", payload: { runId: String(run.id), message: `No screenshot attached: ${note}` } },
      ],
      "system",
    );
  }

  /**
   * The screenshots a completed run attaches, and its visual-evidence record.
   *
   * A run without a repository diff (scratch, research, or a diff that could
   * not be read) keeps whatever it published and records no decision: there is
   * nothing to judge. A run that changed nothing attaches nothing.
   */
  private async completionVisuals(
    runId: string,
    published: ImageOutput[],
    changedPaths: string[] | null,
  ): Promise<{ images: ImageOutput[]; visualEvidence: VisualEvidence | null }> {
    if (changedPaths === null) return { images: published, visualEvidence: null };
    const images = changedPaths.length === 0 ? [] : published;
    const missing = await this.db.one<Row>(
      `select payload from events where run_id = $1 and type = 'agent.image.missing'
        order by seq desc limit 1`,
      [runId],
    );
    const payload = typeof missing?.payload === "string" ? JSON.parse(missing.payload) : missing?.payload;
    const visualEvidence = visualEvidenceFor({
      changedPaths,
      images: images.length,
      captureNote: typeof payload?.reason === "string" ? payload.reason : "",
    });
    return { images, visualEvidence };
  }

  /** Start a follow-up turn for messages recorded after the run began. */
  private async applyQueuedMessages(run: Row): Promise<void> {
    const boundary = await this.db.one<Row>(
      `select min(seq)::int as seq from events where run_id = $1`,
      [run.id],
    );
    const since = Number(boundary?.seq ?? 0);
    if (!since) return;

    // `>=` matters for a run that waited for approval: a message recorded
    // during that wait can be the earliest event carrying this run id, and it
    // must still become the next turn.
    const pending = await this.db.rows<Row>(
      `select payload from events
        where workstream_id = $1 and type = 'user.message' and seq >= $2
        order by seq asc`,
      [run.workstream_id, since],
    );
    if (pending.length === 0) return;

    const texts: string[] = [];
    const attachments = new Map<string, AttachmentRef>();
    for (const row of pending) {
      const payload = typeof row.payload === "string" ? JSON.parse(row.payload) : row.payload;
      const text = String(payload?.text ?? "").trim();
      if (text) texts.push(text);
      for (const attachment of Array.isArray(payload?.attachments) ? payload.attachments : []) {
        if (!attachment?.id) continue;
        attachments.set(String(attachment.id), {
          id: String(attachment.id),
          name: String(attachment.name ?? "image"),
          mimeType: String(attachment.mimeType ?? "image/png"),
          size: Number(attachment.size ?? 0),
        });
      }
    }
    const text = texts.join("\n\n");
    if (!text && attachments.size === 0) return;

    await this.startContinuation(run.workstream_id, text, "user", [...attachments.values()]);
  }

  async runView(runId: string): Promise<Row | null> {
    return this.db.one<Row>(`select * from runs where id = $1`, [runId]);
  }

  async touch(iso: unknown): Promise<string | null> {
    return toIso(iso);
  }
}

/** A new workstream that carries on another's branch and pull request. */
interface Continuing {
  branch: string;
  change: { provider: string; number: number; url: string; head: string; base: string } | null;
}

function continuationOf(ws: Row): Continuing {
  const change =
    ws.pr_number != null && ws.pr_url
      ? { provider: String(ws.pr_provider ?? "github"), number: Number(ws.pr_number), url: String(ws.pr_url), head: String(ws.branch), base: String(ws.base_branch) }
      : null;
  return { branch: String(ws.branch), change };
}
