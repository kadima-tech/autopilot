/**
 * What to do when a repository's default branch goes red.
 *
 * Detection, deduplication and dispatch only. A workflow node, its trigger
 * and the link that carries the fix to review belong to the workflow
 * foundation: this module does not register a plugin, a chat surface or a
 * route, and it does not read a project's workflow. A caller hands it the
 * repositories it watches and the commands that already start an engineer.
 *
 * One broken default branch has one fix in flight. A second failing run is
 * not a second engineer. When the branch is green again the fix is closed.
 * A fix that finishes while the branch is still red is handed to a person
 * instead of started again (issue #354).
 *
 * Any red head of the default branch is enough. The failure does not have to
 * be the result of a merge. The project's autonomy approval is not waited
 * on: a start that comes back parked is released immediately.
 */

import { createHmac, timingSafeEqual } from "node:crypto";
import { builtinNodeContainers, parseCommand, projectWorkflow, type CommandInput } from "@autopilot/contracts";
import type { Db } from "../db";
import type { CommandResult } from "./commands";
import { parseRepoSlug, providerForRemote, type CiCheck, type CiRunDetail, type CiScope } from "./providers";
import { deliverWorkflowEvent } from "./workflow-dispatch";
import { registerWorkflowHandler } from "./workflow-hooks";

export interface FailingRun {
  id: string;
  name: string;
  conclusion: string | null;
  url: string | null;
  log: string | null;
}

export type SignalStatus = "failed" | "passed" | "running" | "pending";

export interface CiSignal {
  status: SignalStatus;
  sha: string;
  runs: FailingRun[];
}

export interface Flight {
  taskId: string;
  workstreamId: string | null;
  sha: string;
  /** `ended` once the workstream finished while the branch was still red. */
  phase: "open" | "ended";
}

export interface WatchState {
  attempts: number;
  flight: Flight | null;
  escalationTaskId: string | null;
}

export const EMPTY_WATCH: WatchState = { attempts: 0, flight: null, escalationTaskId: null };

export interface WorkstreamSnap {
  status: string;
  archived: boolean;
}

export type CiAction = "dispatch" | "dedupe" | "close" | "escalate" | "ignore" | "report";

export interface Decision {
  action: CiAction;
}

/** A repository the caller is watching. The workflow decides which ones those are. */
export interface CiTarget {
  /** One fix in flight per project repository. */
  key: string;
  projectId: string;
  repositoryId: string;
  repositoryName: string;
  slug: string | null;
  branch: string;
  /** The workflow node that subscribed, so the fix leaves that node. */
  nodeId?: string;
}

/** What a forge hook says. A success asks for a fresh read; it is not proof the branch is green. */
export type HookNotice =
  | { kind: "ignore" }
  | { kind: "failure"; slug: string; branch: string; sha: string; run: FailingRun }
  | { kind: "recheck"; slug: string; branch: string; sha: string };

const FAILURES = new Set(["failure", "failed", "timed_out", "startup_failure", "action_required"]);
const SUCCESSES = new Set(["success", "passed"]);
const ENDED = new Set(["done", "failed", "cancelled"]);
const SECRET_PATTERNS: RegExp[] = [
  /gh[pousr]_[A-Za-z0-9_]{20,}/g,
  /github_pat_[A-Za-z0-9_]{20,}/g,
  /glpat-[A-Za-z0-9\-_]{8,}/g,
  /xox[baprs]-[A-Za-z0-9-]{10,}/g,
  /sk-[A-Za-z0-9]{20,}/g,
  /AKIA[0-9A-Z]{16}/g,
  /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----/g,
  /(authorization:\s*bearer\s+)\S+/gi,
  /((?:token|password|secret|api[_-]?key)\s*[=:]\s*)(["']?)[^\s"',]+/gi,
];
const LOG_CHARS = 4_000;
const OBJECTIVE_CHARS = 16_000;
const COLLECTION = "watches";

/** The actor recorded on the ticket, the run and the archive. */
export const CI_RESPONDER_ACTOR = "ci-responder";
/** The container a project opts into. Installing the plugin does not add the node. */
export const CI_PLUGIN_ID = "autopilot.ci-responder";
export const CI_AGENT = `${CI_PLUGIN_ID}/fix`;
/** `ci-responder` is not a capability name: the contract allows a word, or words joined by dots. */
export const CI_CAPABILITY = "ci";
export const ENGINEERING_AGENT =
  builtinNodeContainers().find((container) => container.capability === "engineering")?.id ?? "autopilot.engineering/agent";
/**
 * Backup read of watched default branches. The signed webhook is the trigger;
 * this only catches a delivery that never arrived. `CI_RESPONDER_POLL_MS`
 * overrides it; `0` turns the backup off.
 */
export const CI_POLL_MS = 15 * 60 * 1000;

export function ciPollIntervalMs(env: NodeJS.ProcessEnv = process.env): number {
  const raw = env.CI_RESPONDER_POLL_MS?.trim();
  if (!raw) return CI_POLL_MS;
  const parsed = Number(raw);
  if (!Number.isFinite(parsed) || parsed < 0) return CI_POLL_MS;
  return Math.floor(parsed);
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
}

function text(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function clip(text: string, max: number): string {
  if (text.length <= max) return text;
  return `${text.slice(0, max)}\n…[truncated]`;
}

/** Replace credentials in text a person or an engineer will read. A second pass changes nothing. */
export function redactSecrets(value: string): string {
  let out = value;
  for (const pattern of SECRET_PATTERNS) {
    out = out.replace(pattern, (...args: unknown[]) => (typeof args[1] === "string" ? `${args[1]}[redacted]` : "[redacted]"));
  }
  return out;
}

export function fixBrief(input: { repository: string; branch: string; sha: string; runs: FailingRun[]; escalated?: boolean }): {
  title: string;
  objective: string;
} {
  const short = input.sha.slice(0, 7) || "unknown";
  const title = input.escalated ? `Needs you: ${input.branch} CI is still red (${short})` : `Fix ${input.branch} CI (${short})`;
  const runs = input.runs
    .map((run) => `- ${run.name}${run.conclusion ? ` (${run.conclusion})` : ""}${run.url ? ` ${run.url}` : ""}`)
    .join("\n");
  const logs = input.runs
    .filter((run) => run.log)
    .slice(0, 3)
    .map((run) => `### ${run.name}\n${clip(redactSecrets(run.log ?? ""), LOG_CHARS)}`)
    .join("\n\n");
  const lead = input.escalated
    ? `A fix was already attempted for ${input.repository} \`${input.branch}\` and it is still red at \`${input.sha || "unknown"}\`. This needs a person. No further engineer was started.`
    : `The default branch of ${input.repository} (\`${input.branch}\`) is failing at \`${input.sha || "unknown"}\`.`;
  const ask = input.escalated
    ? "Look at the failing run and decide how to recover. Do not start another automatic fix for this breakage."
    : "Fix the failure and open a pull request against the default branch. Do not force-push and do not bypass checks. The project's workflow carries the pull request on from there.";
  const objective = redactSecrets(
    [lead, "", ask, "", runs ? `Failing runs:\n${runs}` : "No individual failing run was named.", logs ? `\nLogs:\n${logs}` : ""]
      .filter((part) => part !== "")
      .join("\n"),
  );
  return { title: title.slice(0, 180), objective: clip(objective, OBJECTIVE_CHARS) };
}

function signalStatus(status: CiScope["status"]): SignalStatus | null {
  if (status === "failed" || status === "passed" || status === "running" || status === "pending") return status;
  return null;
}

/** The default branch's head, as this module decides on it. A skipped or cancelled rollup is not a failure and not a recovery. */
export function signalFromScope(scope: CiScope): CiSignal | null {
  const status = signalStatus(scope.status);
  if (!status) return null;
  const runs = scope.checks
    .filter((check: CiCheck) => check.status === "failed" && check.runId)
    .map((check) => ({ id: String(check.runId), name: check.name, conclusion: null, url: check.url, log: null }));
  return { status, sha: scope.sha ?? "", runs };
}

/** Failed jobs' logs, redacted and shortened. A missing log stays missing. */
export function logsFromDetail(detail: CiRunDetail): string | null {
  const jobs = detail.jobs.filter((job) => job.status === "failed" && job.log).slice(0, 3);
  if (!jobs.length) return null;
  return jobs.map((job) => `${job.name}\n${clip(redactSecrets(job.log ?? ""), LOG_CHARS)}`).join("\n\n");
}

function sameBranch(branch: string, defaultBranch: string): boolean {
  return Boolean(branch) && Boolean(defaultBranch) && branch === defaultBranch;
}

function failingRun(id: unknown, name: string, conclusion: string, url: string, sha: string, slug: string): FailingRun {
  const runId = id == null ? "" : String(id);
  return {
    id: runId || sha,
    name: name || "CI",
    conclusion,
    url: url || (slug && sha ? `https://github.com/${slug}/commit/${sha}/checks` : null),
    log: null,
  };
}

function noticeFor(slug: string, branch: string, defaultBranch: string, sha: string, conclusion: string, run: FailingRun): HookNotice {
  if (!slug || !sha || !sameBranch(branch, defaultBranch)) return { kind: "ignore" };
  if (FAILURES.has(conclusion)) return { kind: "failure", slug, branch, sha, run };
  if (SUCCESSES.has(conclusion)) return { kind: "recheck", slug, branch, sha };
  return { kind: "ignore" };
}

/** GitHub `workflow_run` and `check_suite`, and a GitLab pipeline hook, reduced to a default-branch notice. */
export function parseHook(event: string, payload: unknown): HookNotice {
  const body = asRecord(payload);
  if (!body) return { kind: "ignore" };
  const name = event.trim().toLowerCase();

  if (name === "workflow_run") {
    if (text(body.action) !== "completed") return { kind: "ignore" };
    const workflow = asRecord(body.workflow_run);
    const repository = asRecord(body.repository);
    if (!workflow || !repository) return { kind: "ignore" };
    const slug = text(repository.full_name);
    const branch = text(workflow.head_branch);
    const sha = text(workflow.head_sha);
    const conclusion = text(workflow.conclusion).toLowerCase();
    return noticeFor(slug, branch, text(repository.default_branch), sha, conclusion, failingRun(workflow.id, text(workflow.name), conclusion, text(workflow.html_url), sha, slug));
  }

  if (name === "check_suite") {
    if (text(body.action) !== "completed") return { kind: "ignore" };
    const suite = asRecord(body.check_suite);
    const repository = asRecord(body.repository);
    if (!suite || !repository) return { kind: "ignore" };
    const slug = text(repository.full_name);
    const branch = text(suite.head_branch);
    const sha = text(suite.head_sha);
    const conclusion = text(suite.conclusion).toLowerCase();
    return noticeFor(slug, branch, text(repository.default_branch), sha, conclusion, failingRun(suite.id, "check suite", conclusion, "", sha, slug));
  }

  if (name === "pipeline hook" || name === "pipeline") {
    const attributes = asRecord(body.object_attributes);
    const project = asRecord(body.project);
    if (!attributes || !project) return { kind: "ignore" };
    const slug = text(project.path_with_namespace);
    const branch = text(attributes.ref);
    const sha = text(attributes.sha);
    const conclusion = text(attributes.status).toLowerCase();
    return noticeFor(slug, branch, text(project.default_branch), sha, conclusion, failingRun(attributes.id, "pipeline", conclusion, text(attributes.url), sha, slug));
  }

  return { kind: "ignore" };
}

function header(headers: Record<string, string | undefined>, name: string): string {
  return headers[name] ?? headers[name.toLowerCase()] ?? "";
}

function macEqual(presented: string, expected: string): boolean {
  const left = Buffer.from(presented);
  const right = Buffer.from(expected);
  return left.length === right.length && timingSafeEqual(left, right);
}

/**
 * GitHub signs the raw body (`sha256=` HMAC). GitLab sends the secret in
 * `X-Gitlab-Token`. Either match is enough. The secret is not returned.
 */
export function verifyHookSignature(body: Buffer, headers: Record<string, string | undefined>, secret: string): boolean {
  const github = header(headers, "x-hub-signature-256");
  if (github.startsWith("sha256=")) {
    const expected = `sha256=${createHmac("sha256", secret).update(body).digest("hex")}`;
    return macEqual(github, expected);
  }
  const gitlab = header(headers, "x-gitlab-token");
  if (gitlab) return macEqual(gitlab, secret);
  return false;
}

export function hookEventName(headers: Record<string, string | undefined>): string {
  return header(headers, "x-github-event") || header(headers, "x-gitlab-event");
}

export interface HookResult {
  status: number;
  error?: string;
}

/** Check a delivery and parse it. Registering the HTTP route is the caller's job. */
export async function acceptHook(input: {
  secret: string | null;
  headers: Record<string, unknown>;
  body: Buffer;
  onNotice: (notice: HookNotice) => Promise<void>;
}): Promise<HookResult> {
  if (!input.secret) return { status: 503, error: "The CI hook is not configured." };
  const headers: Record<string, string | undefined> = {};
  for (const [key, value] of Object.entries(input.headers)) {
    headers[key.toLowerCase()] = Array.isArray(value) ? String(value[0] ?? "") : value == null ? undefined : String(value);
  }
  if (!verifyHookSignature(input.body, headers, input.secret)) return { status: 401, error: "The hook signature does not match." };
  let payload: unknown;
  try {
    payload = JSON.parse(input.body.toString("utf8")) as unknown;
  } catch {
    return { status: 400, error: "The hook body is not JSON." };
  }
  const notice = parseHook(hookEventName(headers), payload);
  if (notice.kind !== "ignore") await input.onNotice(notice);
  return { status: 204 };
}

export function isEnded(workstream: WorkstreamSnap | null): boolean {
  if (!workstream) return false;
  return workstream.archived || ENDED.has(workstream.status);
}

/** A flight whose workstream has finished is no longer the in-flight fix. */
export function withEndedFlight(watch: WatchState, workstream: WorkstreamSnap | null): WatchState {
  if (!watch.flight || watch.flight.phase === "ended" || !isEnded(workstream)) return watch;
  return { ...watch, flight: { ...watch.flight, phase: "ended" } };
}

export function parseWatch(value: unknown): WatchState {
  if (!value || typeof value !== "object") return { ...EMPTY_WATCH };
  const record = value as Partial<WatchState>;
  const flight = record.flight;
  const parsed =
    flight && typeof flight === "object" && typeof flight.taskId === "string"
      ? {
          taskId: flight.taskId,
          workstreamId: typeof flight.workstreamId === "string" ? flight.workstreamId : null,
          sha: typeof flight.sha === "string" ? flight.sha : "",
          phase: flight.phase === "ended" ? ("ended" as const) : ("open" as const),
        }
      : null;
  return {
    attempts: typeof record.attempts === "number" && record.attempts > 0 ? record.attempts : 0,
    flight: parsed,
    escalationTaskId: typeof record.escalationTaskId === "string" ? record.escalationTaskId : null,
  };
}

/**
 * A webhook failure and a fresh read of the head, as one signal.
 *
 * A green or failed head wins: green over an older commit, failed because it
 * lists every check. A webhook failure is kept while the head is still
 * running, so the fix starts without waiting for the next poll.
 */
export function combineSignals(webhook: CiSignal | null, read: CiSignal | null): CiSignal | null {
  if (read?.status === "passed" || read?.status === "failed") return read;
  if (webhook?.status === "failed") {
    if (read?.sha && webhook.sha && read.sha !== webhook.sha) return read;
    return webhook;
  }
  return read;
}

export function decide(signal: CiSignal | null, watch: WatchState): Decision {
  const open = watch.flight?.phase === "open";
  if (!signal || signal.status === "running" || signal.status === "pending") return { action: "ignore" };
  if (signal.status === "passed") return { action: watch.flight || watch.escalationTaskId ? "close" : "ignore" };
  if (!signal.sha.trim()) return { action: "report" };
  if (open || watch.escalationTaskId) return { action: "dedupe" };
  if (watch.attempts >= 1) return { action: "escalate" };
  return { action: "dispatch" };
}

export interface OpenedWork {
  taskId: string | null;
  workstreamId: string | null;
  state: "started" | "approval" | "already_running" | "refused";
  message: string;
}

export interface WatchStore {
  get(collection: string, key: string): Promise<unknown | null>;
  put(collection: string, key: string, value: unknown): Promise<void>;
}

export interface CiPorts {
  targets(): Promise<CiTarget[]>;
  read(target: CiTarget): Promise<CiSignal | null>;
  logs(target: CiTarget, runs: FailingRun[]): Promise<FailingRun[]>;
  workstream(workstreamId: string): Promise<WorkstreamSnap | null>;
  open(work: { projectId: string; repoId: string; title: string; objective: string; nodeId?: string }): Promise<OpenedWork>;
  /** A ticket for a person. It does not start an engineer. */
  record(work: { projectId: string; title: string; objective: string }): Promise<{ taskId: string | null }>;
  close(work: { taskId: string; workstreamId: string | null; taskStatus: "done" | "cancelled"; reason: string }): Promise<void>;
  storage: WatchStore;
  log(message: string): void;
}

const tails = new Map<string, Promise<void>>();

function serial(key: string, fn: () => Promise<void>): Promise<void> {
  const previous = tails.get(key) ?? Promise.resolve();
  const run = previous.then(fn, fn);
  tails.set(key, run.then(() => undefined, () => undefined));
  return run;
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/**
 * Apply readings to the watches the caller stores. `targets` is whoever the
 * workflow says to watch; this class does not look a workflow up.
 */
export class CiResponder {
  constructor(private readonly ports: CiPorts) {}

  async tick(): Promise<void> {
    for (const target of await this.ports.targets()) {
      try {
        await this.handle(target, null);
      } catch (err) {
        this.ports.log(`${target.repositoryName}: ${errorMessage(err)}`);
      }
    }
  }

  /** One repository's reading. A webhook or a workflow delivery calls this for the node that subscribed. */
  receive(target: CiTarget, webhook: CiSignal | null): Promise<void> {
    return this.handle(target, webhook);
  }

  async onHook(notice: HookNotice): Promise<void> {
    if (notice.kind === "ignore") return;
    const targets = (await this.ports.targets()).filter(
      (target) => target.slug?.toLowerCase() === notice.slug.toLowerCase() && target.branch === notice.branch,
    );
    if (!targets.length) {
      this.ports.log(`no watcher for ${notice.slug} ${notice.branch}`);
      return;
    }
    const webhook: CiSignal | null = notice.kind === "failure" ? { status: "failed", sha: notice.sha, runs: [notice.run] } : null;
    for (const target of targets) {
      try {
        await this.handle(target, webhook);
      } catch (err) {
        this.ports.log(`${target.repositoryName}: ${errorMessage(err)}`);
      }
    }
  }

  private handle(target: CiTarget, webhook: CiSignal | null): Promise<void> {
    return serial(target.key, async () => {
      const stored = parseWatch(await this.ports.storage.get(COLLECTION, target.key));
      const workstream = stored.flight?.workstreamId ? await this.ports.workstream(stored.flight.workstreamId) : null;
      const watch = withEndedFlight(stored, workstream);
      const read = await this.ports.read(target).catch(() => null);
      const signal = combineSignals(webhook, read);
      const next = await this.apply(target, signal, watch, decide(signal, watch));
      await this.ports.storage.put(COLLECTION, target.key, next);
    });
  }

  private async apply(target: CiTarget, signal: CiSignal | null, watch: WatchState, decision: Decision): Promise<WatchState> {
    if (decision.action === "close") {
      const reason = `The default branch ${target.branch} is green again.`;
      if (watch.flight) await this.ports.close({ taskId: watch.flight.taskId, workstreamId: watch.flight.workstreamId, taskStatus: "done", reason });
      if (watch.escalationTaskId) await this.ports.close({ taskId: watch.escalationTaskId, workstreamId: null, taskStatus: "done", reason });
      this.ports.log(`${target.repositoryName}: ${target.branch} is green; the fix was closed`);
      return { attempts: 0, flight: null, escalationTaskId: null };
    }

    if ((decision.action === "dispatch" || decision.action === "escalate") && signal?.status === "failed") {
      const runs = await this.ports.logs(target, signal.runs).catch(() => signal.runs);
      const brief = fixBrief({
        repository: target.repositoryName,
        branch: target.branch,
        sha: signal.sha,
        runs,
        escalated: decision.action === "escalate",
      });
      if (decision.action === "escalate") {
        const recorded = await this.ports.record({ projectId: target.projectId, title: brief.title, objective: brief.objective });
        this.ports.log(`${target.repositoryName}: ${target.branch} is still red; a person needs to take it`);
        return { attempts: watch.attempts, flight: watch.flight, escalationTaskId: recorded.taskId ?? watch.escalationTaskId };
      }
      const opened = await this.ports.open({
        projectId: target.projectId,
        repoId: target.repositoryId,
        title: brief.title,
        objective: brief.objective,
        nodeId: target.nodeId,
      });
      if (opened.state === "refused" || !opened.taskId) {
        if (opened.taskId) {
          await this.ports.close({
            taskId: opened.taskId,
            workstreamId: opened.workstreamId,
            taskStatus: "cancelled",
            reason: opened.message || "The engineer could not be started.",
          });
        }
        this.ports.log(`${target.repositoryName}: the fix was not started`);
        return watch;
      }
      this.ports.log(`${target.repositoryName}: ${target.branch} is red at ${signal.sha.slice(0, 12)}; a fix ${opened.state}`);
      return {
        attempts: watch.attempts + 1,
        escalationTaskId: null,
        flight: { taskId: opened.taskId, workstreamId: opened.workstreamId, sha: signal.sha, phase: "open" },
      };
    }

    if (decision.action === "report") this.ports.log(`${target.repositoryName}: the default branch is red with no commit; no engineer was started`);
    return watch;
  }
}

interface DispatchCommands {
  execute(input: CommandInput, actorId?: string): Promise<CommandResult>;
  startProjectTask(
    taskId: string,
    actorId: string,
    trigger: string,
    overrides?: { repoId?: string; objective?: string },
  ): Promise<CommandResult>;
}

interface DispatchDb {
  rows(sql: string, params?: unknown[]): Promise<ReadonlyArray<Record<string, unknown>>>;
  one(sql: string, params?: unknown[]): Promise<Record<string, unknown> | null>;
}

function command(commands: DispatchCommands, type: string, payload: Record<string, unknown>): Promise<CommandResult> {
  return commands.execute(parseCommand({ type, payload }), CI_RESPONDER_ACTOR);
}

const ACTIVE_RUN = "('pending_approval','queued','leased','running','recovering','paused','stalled')";

function taskIdOf(result: CommandResult): string | null {
  const id = result.result?.taskId;
  return typeof id === "string" && id ? id : null;
}

function openedFrom(taskId: string, result: Record<string, unknown> | undefined): OpenedWork {
  const state = result?.startState;
  const workstreamId = typeof result?.workstreamId === "string" ? result.workstreamId : null;
  const message = String(result?.startMessage ?? result?.startError ?? "");
  if (state === "started" || state === "approval" || state === "already_running") return { taskId, workstreamId, state, message };
  return { taskId, workstreamId, state: "refused", message: message || "The engineer could not be started." };
}

/**
 * A red default branch does not wait on the project's autonomy setting.
 * `startProjectTask` still applies the design gate and one worker per ticket;
 * when that parks the run on an approval, the approval is released here.
 */
async function startImmediately(commands: DispatchCommands, taskId: string, started: CommandResult): Promise<OpenedWork> {
  const opened = openedFrom(taskId, started.result);
  if (opened.state !== "approval") return opened;
  const approvalId = typeof started.result?.approvalId === "string" ? started.result.approvalId : "";
  if (!approvalId) {
    return { ...opened, state: "refused", message: "The start was waiting for approval and had no approval to release." };
  }
  const released = await command(commands, "approval.resolve", {
    approvalId,
    decision: "approved",
    note: "A red default branch starts an engineer without waiting for approval.",
  });
  if (!released.ok) return { ...opened, state: "refused", message: released.error ?? "The approval could not be released." };
  return { ...opened, state: "started", message: "An engineer was started." };
}

/**
 * Create the ticket and start it through `startProjectTask`, the same path a
 * board drop uses, so the design gate and one worker per ticket still apply.
 * Autonomy does not: a parked start is approved in the same step. `record`
 * only creates the ticket.
 */
export function engineeringDispatch(db: DispatchDb, commands: DispatchCommands): Pick<CiPorts, "open" | "record" | "close" | "workstream"> {
  return {
    async open(work) {
      const created = await command(commands, "projectTask.create", {
        projectId: work.projectId,
        title: work.title,
        objective: work.objective,
        status: "backlog",
      });
      if (!created.ok) return { taskId: null, workstreamId: null, state: "refused", message: created.error ?? "The ticket could not be created." };
      const taskId = taskIdOf(created);
      if (!taskId) return { taskId: null, workstreamId: null, state: "refused", message: "The ticket could not be created." };
      try {
        const started = await commands.startProjectTask(taskId, CI_RESPONDER_ACTOR, "ci", { repoId: work.repoId, objective: work.objective });
        return await startImmediately(commands, taskId, started);
      } catch (err) {
        return { taskId, workstreamId: null, state: "refused", message: errorMessage(err) };
      }
    },

    async record(work) {
      const created = await command(commands, "projectTask.create", {
        projectId: work.projectId,
        title: work.title,
        objective: work.objective,
        status: "planned",
      });
      return { taskId: created.ok ? taskIdOf(created) : null };
    },

    async close(work) {
      const reason = work.reason.slice(0, 500);
      if (work.workstreamId) {
        await db.rows(
          `update approvals set status = 'denied', note = $2, resolved_at = now(), resolved_by = $3 where workstream_id = $1 and status = 'pending'`,
          [work.workstreamId, reason, CI_RESPONDER_ACTOR],
        );
        const runs = await db.rows(`select id from runs where workstream_id = $1 and status in ${ACTIVE_RUN}`, [work.workstreamId]);
        for (const run of runs) {
          if (typeof run.id === "string") await command(commands, "run.cancel", { runId: run.id });
        }
        const row = await db.one(`select status, archived from workstreams where id = $1`, [work.workstreamId]);
        if (row && row.archived !== true && String(row.status ?? "") !== "done") {
          await command(commands, "workstream.archive", { workstreamId: work.workstreamId });
        }
      }
      await command(commands, "projectTask.update", { taskId: work.taskId, status: work.taskStatus });
    },

    async workstream(workstreamId) {
      const row = await db.one(`select status, archived from workstreams where id = $1`, [workstreamId]);
      if (!row) return null;
      return { status: String(row.status ?? ""), archived: row.archived === true };
    },
  };
}

let attached: DispatchCommands | null = null;

/** The control plane hands over the command service before plugins start. */
export function setCiResponderCommands(commands: DispatchCommands | null): void {
  attached = commands;
}

/** Close, record and read a workstream. Null until {@link setCiResponderCommands}. */
export function ciDispatch(db: Db): ReturnType<typeof engineeringDispatch> | null {
  return attached ? engineeringDispatch(db as DispatchDb, attached) : null;
}

/** What `ticket.ready` carries when a red default branch asks an engineer to start now. */
export function ticketReadyPayload(work: { projectId: string; repoId: string; title: string; objective: string }): Record<string, unknown> {
  return { start: "immediate", projectId: work.projectId, repositoryId: work.repoId, title: work.title, objective: work.objective };
}

function isOpened(result: unknown): result is OpenedWork {
  return !!result && typeof result === "object" && "state" in result && "taskId" in result;
}

/**
 * Ask the project's workflow to start an engineer. The engineering container
 * receives `ticket.ready` only when a link from this node carries it. The
 * handler starts the run; this function does not call the command itself.
 */
export async function engineerThroughWorkflow(
  db: Db,
  projectId: string,
  sourceNodeId: string | null,
  work: { projectId: string; repoId: string; title: string; objective: string },
): Promise<OpenedWork> {
  const delivered = await deliverWorkflowEvent(db, {
    projectId,
    type: "ticket.ready",
    ...(sourceNodeId ? { sourceNodeId } : {}),
    payload: ticketReadyPayload(work),
  });
  const opened = delivered.results.find(isOpened);
  if (opened) return opened;
  const message =
    delivered.deliveries.length === 0
      ? "No link carries ticket.ready from the CI fix node to an engineer."
      : "No engineer accepted the ticket.";
  return { taskId: null, workstreamId: null, state: "refused", message };
}

/** A discovery verdict that is ready for an engineer. Set by the command service; absent in tests that only exercise CI. */
let discoveryStart: ((ctx: { db: DispatchDb; payload: Record<string, unknown> }) => Promise<unknown>) | null = null;

export function setDiscoveryEngineeringStart(
  start: ((ctx: { db: DispatchDb; payload: Record<string, unknown> }) => Promise<unknown>) | null,
): void {
  discoveryStart = start;
}

/**
 * The engineering container's handler for `ticket.ready`.
 *
 * An immediate start (a red default branch) skips autonomy. A discovery
 * verdict (`fromDiscovery`) starts the package the node already judged,
 * through the normal board path. Any other payload is left alone so a later
 * planning hand-off can use the same event.
 */
export async function handleTicketReady(ctx: { db: DispatchDb; payload: Record<string, unknown> }): Promise<OpenedWork | null> {
  if (ctx.payload.fromDiscovery === true && discoveryStart) {
    await discoveryStart(ctx);
    return null;
  }
  if (ctx.payload.start !== "immediate") return null;
  if (!attached) return { taskId: null, workstreamId: null, state: "refused", message: "Engineering dispatch is not available." };
  const projectId = typeof ctx.payload.projectId === "string" ? ctx.payload.projectId : "";
  const repoId = typeof ctx.payload.repositoryId === "string" ? ctx.payload.repositoryId : "";
  const title = typeof ctx.payload.title === "string" ? ctx.payload.title : "";
  const objective = typeof ctx.payload.objective === "string" ? ctx.payload.objective : "";
  if (!projectId || !repoId || !title) {
    return { taskId: null, workstreamId: null, state: "refused", message: "The ticket is missing its repository or title." };
  }
  return engineeringDispatch(ctx.db, attached).open({ projectId, repoId, title, objective });
}

let engineeringHandlerReady = false;

/** Register the engineering container's immediate-start handler once. */
export function ensureEngineeringHandler(): void {
  if (engineeringHandlerReady) return;
  engineeringHandlerReady = true;
  registerWorkflowHandler({
    agent: ENGINEERING_AGENT,
    capability: "engineering",
    event: "ticket.ready",
    handle: (ctx) => handleTicketReady(ctx),
  });
}

type RepoRow = Record<string, unknown>;

/** Repositories whose saved workflow lists this container. An unset project is not watched. */
export async function watchedRepositories(db: Db): Promise<CiTarget[]> {
  const projects = await db.rows<RepoRow>(`select id, name, configuration from projects`);
  const targets: CiTarget[] = [];
  for (const project of projects) {
    const view = projectWorkflow(project.configuration);
    if (view.source !== "saved") continue;
    const node = view.workflow.nodes.find((entry) => entry.agent === CI_AGENT || entry.plugin === CI_PLUGIN_ID);
    if (!node) continue;
    const repos = await db.rows<RepoRow>(
      `select id, name, remote_url, default_branch from repos where project_id = $1 order by sort_order asc, created_at asc`,
      [project.id],
    );
    for (const repo of repos) {
      const repositoryId = String(repo.id);
      const remote = typeof repo.remote_url === "string" ? repo.remote_url : null;
      targets.push({
        key: `${String(project.id)}:${repositoryId}`,
        projectId: String(project.id),
        repositoryId,
        repositoryName: String(repo.name || project.name || repositoryId),
        slug: parseRepoSlug(remote),
        branch: String(repo.default_branch || "main"),
        nodeId: node.id,
      });
    }
  }
  return targets;
}

async function ciSource(db: Db, repositoryId: string) {
  const repo = await db.one<RepoRow>(`select remote_url, default_branch, ci_provider, ci_target from repos where id = $1`, [repositoryId]);
  if (!repo) return null;
  const remote = typeof repo.remote_url === "string" ? repo.remote_url : null;
  const provider = await providerForRemote(remote, typeof repo.ci_provider === "string" ? repo.ci_provider : null);
  const ci = provider.ci;
  if (!ci) return null;
  const slug = parseRepoSlug(remote);
  const assigned = typeof repo.ci_target === "string" ? repo.ci_target.trim() : "";
  const target = assigned || ci.defaultTarget?.(slug ?? "") || slug;
  if (!target) return null;
  return { ci, target, branch: String(repo.default_branch || "main") };
}

/** The default branch head, or null when CI cannot be read. Provider errors are not returned. */
export async function readDefaultBranch(db: Db, repositoryId: string): Promise<CiSignal | null> {
  const source = await ciSource(db, repositoryId);
  if (!source) return null;
  try {
    return signalFromScope(await source.ci.head(source.target, source.branch));
  } catch {
    return null;
  }
}

export async function attachFailingLogs(db: Db, repositoryId: string, runs: FailingRun[]): Promise<FailingRun[]> {
  const source = await ciSource(db, repositoryId);
  if (!source) return runs;
  const enriched: FailingRun[] = [];
  for (const run of runs.slice(0, 3)) {
    if (run.log) {
      enriched.push({ ...run, log: redactSecrets(run.log) });
      continue;
    }
    try {
      enriched.push({ ...run, log: logsFromDetail(await source.ci.run(source.target, run.id)) });
    } catch {
      enriched.push(run);
    }
  }
  return [...enriched, ...runs.slice(3)];
}

export function ciStatusPayload(target: CiTarget, signal: CiSignal): Record<string, unknown> {
  return {
    repositoryId: target.repositoryId,
    repositoryName: target.repositoryName,
    slug: target.slug,
    branch: target.branch,
    sha: signal.sha,
    status: signal.status,
    runs: signal.runs,
  };
}

export function signalFromStatusPayload(payload: Record<string, unknown>): CiSignal | null {
  const status = payload.status;
  if (status !== "failed" && status !== "passed" && status !== "running" && status !== "pending") return null;
  const runs = Array.isArray(payload.runs) ? (payload.runs as FailingRun[]) : [];
  return { status, sha: typeof payload.sha === "string" ? payload.sha : "", runs };
}

/** Publish `ci.status_changed` for one watched repository. Delivery follows the project's links. */
export function publishCiStatus(db: Db, target: CiTarget, signal: CiSignal): Promise<unknown> {
  return deliverWorkflowEvent(db, { projectId: target.projectId, type: "ci.status_changed", payload: ciStatusPayload(target, signal) });
}

const READINGS = "readings";

/**
 * Backup read of each linked repository's default branch. The signed webhook
 * is the trigger; this only publishes a rollup that was not published last
 * time. `publish` is the same `ci.status_changed` path the webhook uses, so
 * the watch dedupes a red the webhook already handled. `enabled` is false
 * when the plugin is off: an opted-out project is simply absent from `targets`.
 */
export async function pollLinkedDefaultBranches(input: {
  enabled: boolean;
  targets: CiTarget[];
  read(target: CiTarget): Promise<CiSignal | null>;
  publish(target: CiTarget, signal: CiSignal): Promise<void>;
  readings: WatchStore;
}): Promise<number> {
  if (!input.enabled) return 0;
  let published = 0;
  for (const target of input.targets) {
    const signal = await input.read(target);
    if (!signal) continue;
    const previous = (await input.readings.get(READINGS, target.key)) as { status?: string; sha?: string } | null;
    if (previous && previous.status === signal.status && previous.sha === signal.sha) continue;
    await input.readings.put(READINGS, target.key, { status: signal.status, sha: signal.sha });
    await input.publish(target, signal);
    published += 1;
  }
  return published;
}
