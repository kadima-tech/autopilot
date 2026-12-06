/**
 * What to do when CI goes red: on a repository's default branch, or on a
 * ticket's branch.
 *
 * Detection, deduplication and dispatch only. The workflow decides whether
 * anything happens. Both go through Engineering, the same flow as a ticket;
 * only what starts it differs. A red default branch is an external event:
 * the Main branch CI trigger publishes `ci.status_changed`, only for a
 * project whose workflow lists it, and a link carries it to Engineering,
 * which opens one fix workstream. A red ticket branch is an output of
 * the Engineering node that owns the ticket (`ci.failed`), published only
 * when a link carries it out of that node: looped back to Engineering, the
 * engineer works on it again. With no link nothing starts.
 *
 * One broken default branch has one fix in flight. A second failing run is
 * not a second engineer. When the branch is green again the fix is closed.
 * A fix that finishes while the branch is still red is handed to a person
 * instead of started again (issue #354).
 *
 * The red commit is tied to the merged pull request that produced it. A red
 * default branch no merge explains is reported to a person rather than
 * guessed at, unless the Main branch CI trigger is set to any red head. The
 * project's autonomy approval is not waited on: a start that comes back
 * parked is released immediately.
 *
 * A red ticket branch is sent on once per failing commit and at most the
 * Engineering node's `ci-attempts` times, then to a person.
 */

import { createHmac, timingSafeEqual } from "node:crypto";
import {
  builtinNodeContainers,
  linkTrigger,
  nodeAgentRef,
  nodeConfig,
  parseCommand,
  projectWorkflow,
  type CommandInput,
  type ProjectWorkflow,
  type ProjectWorkflowNode,
} from "@autopilot/contracts";
import type { Db } from "../db";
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

/** What the CI fix node starts a fix for: a red head a merge explains, or any red head. */
export type CiAttribution = "merge" | "any";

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
  /** The Main branch CI trigger the status is published from. Absent on a workflow saved before triggers. */
  sourceNodeId?: string;
  /** The CI fix node's `attribution` option. Absent is `merge`. */
  attribution?: CiAttribution;
}

/** The merged pull request whose merge commit is the red head. */
export interface MergeCulprit {
  workstreamId: string;
  taskId: string | null;
  title: string;
  prUrl: string | null;
  prNumber: number | null;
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
/**
 * The CI fix node of workflows saved before Engineering took
 * `ci.status_changed` itself. No longer offered; a saved one still routes.
 */
export const CI_AGENT = `${CI_PLUGIN_ID}/fix`;
/** The trigger a project lists to have its default branch's CI published (`ci.status_changed`). */
export const CI_MAIN_TRIGGER = `${CI_PLUGIN_ID}/main`;
/** Engineering's output when a ticket's branch goes red. Engineering also accepts it, so a link can loop it back. */
export const CI_FAILED_EVENT = "ci.failed";
/** The Engineering option that bounds how often `ci.failed` is sent for one ticket. */
export const CI_ATTEMPTS_OPTION = "ci-attempts";
/** How often a ticket's failing CI is sent on when the node does not say. */
export const BRANCH_ATTEMPTS = 2;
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

/** The failing runs as a list, and the first three runs' logs, redacted and shortened. */
function failureSections(failing: FailingRun[]): { runs: string; logs: string } {
  const runs = failing
    .map((run) => `- ${run.name}${run.conclusion ? ` (${run.conclusion})` : ""}${run.url ? ` ${run.url}` : ""}`)
    .join("\n");
  const logs = failing
    .filter((run) => run.log)
    .slice(0, 3)
    .map((run) => `### ${run.name}\n${clip(redactSecrets(run.log ?? ""), LOG_CHARS)}`)
    .join("\n\n");
  return { runs, logs };
}

function culpritLine(culprit: MergeCulprit | null | undefined, sha: string): string {
  if (!culprit) return "";
  const pr = culprit.prNumber != null ? `#${culprit.prNumber}` : "a pull request";
  return `Culprit: the merge of ${pr} "${culprit.title}"${culprit.prUrl ? ` (${culprit.prUrl})` : ""} at \`${sha || "unknown"}\`, from workstream ${culprit.workstreamId}${culprit.taskId ? ` (ticket ${culprit.taskId})` : ""}.`;
}

export function fixBrief(input: {
  repository: string;
  branch: string;
  sha: string;
  runs: FailingRun[];
  escalated?: boolean;
  /** The merge that turned it red. */
  culprit?: MergeCulprit | null;
  /** No merge explains the red head, so no fix is started. */
  unattributed?: boolean;
}): {
  title: string;
  objective: string;
} {
  const short = input.sha.slice(0, 7) || "unknown";
  const title = input.unattributed
    ? `Needs you: ${input.branch} CI is red with no merge to blame (${short})`
    : input.escalated
      ? `Needs you: ${input.branch} CI is still red (${short})`
      : `Fix ${input.branch} CI (${short})`;
  const { runs, logs } = failureSections(input.runs);
  const lead = input.unattributed
    ? `The default branch of ${input.repository} (\`${input.branch}\`) is failing at \`${input.sha || "unknown"}\`, and no merged pull request has that commit as its merge. No engineer was started.`
    : input.escalated
      ? `A fix was already attempted for ${input.repository} \`${input.branch}\` and it is still red at \`${input.sha || "unknown"}\`. This needs a person. No further engineer was started.`
      : `The default branch of ${input.repository} (\`${input.branch}\`) is failing at \`${input.sha || "unknown"}\`.`;
  const ask = input.unattributed
    ? "Find what turned it red (a direct push, a merge made outside Autopilot, or a flaky check) and decide how to recover."
    : input.escalated
      ? "Look at the failing run and decide how to recover. Do not start another automatic fix for this breakage."
      : "Fix the failure and open a pull request against the default branch. Do not force-push and do not bypass checks. The project's workflow carries the pull request on from there.";
  const culprit = culpritLine(input.culprit, input.sha);
  const objective = redactSecrets(
    [lead, culprit, "", ask, "", runs ? `Failing runs:\n${runs}` : "No individual failing run was named.", logs ? `\nLogs:\n${logs}` : ""]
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
  /** The merged pull request whose merge commit is `sha`, or null when none is known. */
  culprit?(target: CiTarget, sha: string): Promise<MergeCulprit | null>;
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
      const culprit = this.ports.culprit ? await this.ports.culprit(target, signal.sha).catch(() => null) : null;
      const unattributed = decision.action === "dispatch" && !culprit && (target.attribution ?? "merge") === "merge";
      const runs = await this.ports.logs(target, signal.runs).catch(() => signal.runs);
      const brief = fixBrief({
        repository: target.repositoryName,
        branch: target.branch,
        sha: signal.sha,
        runs,
        escalated: decision.action === "escalate",
        culprit,
        unattributed,
      });
      if (unattributed) {
        // Reported, not guessed at: a person owns it until the branch is green.
        const recorded = await this.ports.record({ projectId: target.projectId, title: brief.title, objective: brief.objective });
        this.ports.log(`${target.repositoryName}: ${target.branch} is red at ${signal.sha.slice(0, 12)} and no merge explains it; reported`);
        return { attempts: watch.attempts, flight: watch.flight, escalationTaskId: recorded.taskId ?? watch.escalationTaskId };
      }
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
        this.ports.log(`${target.repositoryName}: the fix was not started: ${opened.message || "no reason given"}`);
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

/** What a command the Rust server ran answered (`POST /api/commands`). */
export interface CommandResult {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: string;
}

export interface DispatchCommands {
  execute(input: CommandInput, actorId?: string): Promise<CommandResult>;
  startProjectTask(
    taskId: string,
    actorId: string,
    trigger: string,
    overrides?: { repoId?: string; objective?: string; fromWorkflow?: boolean },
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
        // The workflow already carried this to Engineering; offering it at the entry again would hand a red main branch to Discovery.
        const started = await commands.startProjectTask(taskId, CI_RESPONDER_ACTOR, "ci", {
          repoId: work.repoId,
          objective: work.objective,
          fromWorkflow: true,
        });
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

/** Register the engineering container's handlers once: an immediate start, and a ticket's red branch. */
export function ensureEngineeringHandler(): void {
  if (engineeringHandlerReady) return;
  engineeringHandlerReady = true;
  registerWorkflowHandler({
    agent: ENGINEERING_AGENT,
    capability: "engineering",
    event: "ticket.ready",
    handle: (ctx) => handleTicketReady(ctx),
  });
  registerWorkflowHandler({
    agent: ENGINEERING_AGENT,
    capability: "engineering",
    event: CI_FAILED_EVENT,
    handle: (ctx) => handleBranchFailed(ctx),
  });
}

type RepoRow = Record<string, unknown>;

/**
 * The node a project's default-branch CI is published from: its Main branch
 * CI trigger. A workflow saved before triggers that lists only CI fix keeps
 * being watched, with no source. Null when the project has not opted in.
 */
export function mainCiNode(configuration: unknown): { nodeId: string; trigger: boolean } | null {
  const view = projectWorkflow(configuration);
  if (view.source !== "saved") return null;
  const trigger = view.workflow.nodes.find((entry) => entry.agent === CI_MAIN_TRIGGER);
  if (trigger) return { nodeId: trigger.id, trigger: true };
  const fix = view.workflow.nodes.find((entry) => entry.agent === CI_AGENT);
  return fix ? { nodeId: fix.id, trigger: false } : null;
}

/** Repositories whose saved workflow lists Main branch CI (or, saved before it, CI fix). An unset project is not watched. */
export async function watchedRepositories(db: Db): Promise<CiTarget[]> {
  const projects = await db.rows<RepoRow>(`select id, name, configuration from projects`);
  const targets: CiTarget[] = [];
  for (const project of projects) {
    const node = mainCiNode(project.configuration);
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
        nodeId: node.nodeId,
        ...(node.trigger ? { sourceNodeId: node.nodeId } : {}),
      });
    }
  }
  return targets;
}

/**
 * The merged pull request whose merge commit is `sha`, read from the change
 * request each workstream last observed. Null when no merge Autopilot knows
 * of produced it: a direct push or a merge made elsewhere is not guessed at.
 */
export async function findMergeCulprit(
  db: Pick<Db, "one">,
  repositoryId: string,
  sha: string,
): Promise<MergeCulprit | null> {
  const wanted = sha.trim().toLowerCase();
  if (!wanted) return null;
  const row = await db.one<RepoRow>(
    `select id, project_task_id, title, pr_url, pr_number from workstreams
      where repo_id = $1 and lower(coalesce(pr_status->>'mergeCommitSha', '')) = $2
      order by updated_at desc limit 1`,
    [repositoryId, wanted],
  );
  if (!row) return null;
  return {
    workstreamId: String(row.id),
    taskId: typeof row.project_task_id === "string" && row.project_task_id ? row.project_task_id : null,
    title: String(row.title ?? ""),
    prUrl: typeof row.pr_url === "string" && row.pr_url ? row.pr_url : null,
    prNumber: typeof row.pr_number === "number" ? row.pr_number : row.pr_number == null ? null : Number(row.pr_number) || null,
  };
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
export function readDefaultBranch(db: Db, repositoryId: string): Promise<CiSignal | null> {
  return readBranch(db, repositoryId, null);
}

/** A branch's head (the default branch when `branch` is null), or null when CI cannot be read. */
export async function readBranch(db: Db, repositoryId: string, branch: string | null): Promise<CiSignal | null> {
  const source = await ciSource(db, repositoryId);
  if (!source) return null;
  try {
    return signalFromScope(await source.ci.head(source.target, branch || source.branch));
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

/** Publish `ci.status_changed` for one watched repository, from its Main branch CI trigger. Delivery follows the project's links. */
export function publishCiStatus(db: Db, target: CiTarget, signal: CiSignal): Promise<unknown> {
  return deliverWorkflowEvent(db, {
    projectId: target.projectId,
    type: "ci.status_changed",
    ...(target.sourceNodeId ? { sourceNodeId: target.sourceNodeId } : {}),
    payload: ciStatusPayload(target, signal),
  });
}

/**
 * The `attribution` option of the node a status came from (Main branch CI),
 * or of a CI fix node saved before it moved there. Anything else is `merge`.
 */
export function attributionFrom(...configs: Array<Record<string, unknown> | undefined>): CiAttribution {
  return configs.some((config) => config?.attribution === "any") ? "any" : "merge";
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

/* ── A ticket's branch ─────────────────────────────────────────────────── */

/** A workstream whose branch CI went red, in a project whose workflow links `ci.failed` out of its Engineering node. */
export interface BranchFailure {
  projectId: string;
  workstreamId: string;
  repositoryId: string;
  branch: string;
  title: string;
  /** The Engineering node it is published from. */
  nodeId: string;
  /** How many times it is sent on (the node's `ci-attempts`). */
  attempts: number;
}

export interface BranchWatch {
  /** The failing commit last sent back or escalated. */
  sha: string | null;
  attempts: number;
  escalationTaskId: string | null;
}

export type BranchAction = "send" | "dedupe" | "escalate" | "ignore";

const BRANCH_COLLECTION = "branches";
/** Workstreams whose engineer has handed the branch on: a red branch there is sent back. */
const HANDED_ON = new Set(["ready_for_review", "ready_to_merge"]);

export function parseBranchWatch(value: unknown): BranchWatch {
  const record = asRecord(value) ?? {};
  return {
    sha: typeof record.sha === "string" && record.sha ? record.sha : null,
    attempts: typeof record.attempts === "number" && record.attempts > 0 ? record.attempts : 0,
    escalationTaskId: typeof record.escalationTaskId === "string" ? record.escalationTaskId : null,
  };
}

/**
 * One failing commit goes back to the engineer once. After `max` sends the
 * next new failure is escalated to a person, once; nothing loops.
 */
export function decideBranch(signal: CiSignal | null, watch: BranchWatch, max: number): BranchAction {
  if (!signal || signal.status !== "failed") return "ignore";
  if (!signal.sha.trim() || watch.sha === signal.sha) return "dedupe";
  if (watch.attempts >= Math.max(1, max)) return watch.escalationTaskId ? "dedupe" : "escalate";
  return "send";
}

/** What the engineer reads in their chat when their branch's CI fails. */
export function branchFixMessage(input: { branch: string; sha: string; runs: FailingRun[]; attempt: number; attempts: number }): string {
  const { runs, logs } = failureSections(input.runs);
  const text = [
    `CI failed on this ticket's branch \`${input.branch}\` at \`${input.sha || "unknown"}\` (automatic retry ${input.attempt} of ${input.attempts}).`,
    "",
    "Fix the failure and push to the same branch so the pull request's checks run again. Do not force-push, do not skip or disable checks, and do not merge.",
    "",
    runs ? `Failing runs:\n${runs}` : "No individual failing run was named.",
    logs ? `\nLogs:\n${logs}` : "",
  ]
    .filter((part) => part !== "")
    .join("\n");
  return clip(redactSecrets(text), OBJECTIVE_CHARS);
}

export function branchEscalationBrief(input: { title: string; branch: string; sha: string; workstreamId: string; attempts: number; runs: FailingRun[] }): {
  title: string;
  objective: string;
} {
  const short = input.sha.slice(0, 7) || "unknown";
  const { runs } = failureSections(input.runs);
  const objective = redactSecrets(
    [
      `CI on \`${input.branch}\` (workstream ${input.workstreamId}, "${input.title}") is still red at \`${input.sha || "unknown"}\` after ${input.attempts} automatic ${input.attempts === 1 ? "retry" : "retries"} by its engineer. No further retry was started.`,
      "",
      "Look at the failing run and decide how to recover.",
      "",
      runs ? `Failing runs:\n${runs}` : "No individual failing run was named.",
    ].join("\n"),
  );
  return { title: `Needs you: ${input.title} CI is still red (${short})`.slice(0, 180), objective: clip(objective, OBJECTIVE_CHARS) };
}

export interface BranchPorts {
  read(failure: BranchFailure): Promise<CiSignal | null>;
  logs(failure: BranchFailure, runs: FailingRun[]): Promise<FailingRun[]>;
  /** Publish `ci.failed` from the Engineering node. True when an engineer took it. */
  send(failure: BranchFailure, payload: Record<string, unknown>): Promise<boolean>;
  record(work: { projectId: string; title: string; objective: string }): Promise<{ taskId: string | null }>;
  storage: WatchStore;
  log(message: string): void;
}

/** A red reading of one ticket's branch: send it back to its engineer, dedupe it, or hand it to a person. */
export function respondToBranchFailure(ports: BranchPorts, failure: BranchFailure): Promise<BranchAction> {
  let action: BranchAction = "ignore";
  return serial(`branch:${failure.workstreamId}`, async () => {
    const watch = parseBranchWatch(await ports.storage.get(BRANCH_COLLECTION, failure.workstreamId));
    const signal = await ports.read(failure).catch(() => null);
    action = decideBranch(signal, watch, failure.attempts);
    if (!signal || (action !== "send" && action !== "escalate")) return;
    const runs = await ports.logs(failure, signal.runs).catch(() => signal.runs);
    if (action === "escalate") {
      const brief = branchEscalationBrief({ ...failure, sha: signal.sha, attempts: watch.attempts, runs });
      const recorded = await ports.record({ projectId: failure.projectId, title: brief.title, objective: brief.objective });
      ports.log(`${failure.branch}: still red after ${watch.attempts} retries; a person needs to take it`);
      await ports.storage.put(BRANCH_COLLECTION, failure.workstreamId, { ...watch, sha: signal.sha, escalationTaskId: recorded.taskId });
      return;
    }
    const attempt = watch.attempts + 1;
    const sent = await ports.send(failure, {
      projectId: failure.projectId,
      workstreamId: failure.workstreamId,
      repositoryId: failure.repositoryId,
      branch: failure.branch,
      sha: signal.sha,
      runs,
      attempt,
      attempts: failure.attempts,
    });
    if (!sent) {
      action = "ignore";
      ports.log(`${failure.branch}: CI is red and nothing along ci.failed took it`);
      return;
    }
    ports.log(`${failure.branch}: CI is red at ${signal.sha.slice(0, 12)}; sent back to its engineer (${attempt}/${failure.attempts})`);
    await ports.storage.put(BRANCH_COLLECTION, failure.workstreamId, { ...watch, sha: signal.sha, attempts: attempt });
  }).then(() => action);
}

/**
 * The failure to act on for a workstream whose CI read red, or null when
 * no link in its project's workflow carries `ci.failed` out of an
 * Engineering node, or its engineer has not handed the branch on.
 */
export async function branchFailureFor(db: Db, workstreamId: string): Promise<BranchFailure | null> {
  const ws = await db.one<RepoRow>(
    `select w.id, w.project_id, w.repo_id, w.branch, w.title, w.status, w.archived, p.configuration
       from workstreams w join projects p on p.id = w.project_id where w.id = $1`,
    [workstreamId],
  );
  if (!ws || ws.archived === true || !ws.repo_id || !ws.branch || !HANDED_ON.has(String(ws.status ?? ""))) return null;
  const view = projectWorkflow(ws.configuration);
  if (view.source !== "saved") return null;
  const node = ciFailedSource(view.workflow);
  if (!node) return null;
  const container = builtinNodeContainers().find((entry) => entry.id === ENGINEERING_AGENT);
  const attempts = nodeConfig(node, container)[CI_ATTEMPTS_OPTION];
  return {
    projectId: String(ws.project_id),
    workstreamId: String(ws.id),
    repositoryId: String(ws.repo_id),
    branch: String(ws.branch),
    title: String(ws.title ?? ws.branch),
    nodeId: node.id,
    attempts: typeof attempts === "number" && attempts > 0 ? Math.floor(attempts) : BRANCH_ATTEMPTS,
  };
}

/**
 * The Engineering node `ci.failed` leaves from: one a link carries it out of.
 * Null when no link does, so a workflow that never drew one sends nothing
 * (and nothing falls through to the Project Lead).
 */
export function ciFailedSource(workflow: ProjectWorkflow): ProjectWorkflowNode | null {
  const engineering = workflow.nodes.filter((node) => nodeAgentRef(node) === ENGINEERING_AGENT);
  return engineering.find((node) => workflow.links.some((link) => link.from === node.id && linkTrigger(link) === CI_FAILED_EVENT)) ?? null;
}

/** The production ports: read the branch through its CI provider and publish through the workflow. */
export function branchPorts(db: Db, storage: WatchStore, log: (message: string) => void): BranchPorts {
  return {
    read: (failure) => readBranch(db, failure.repositoryId, failure.branch),
    logs: (failure, runs) => attachFailingLogs(db, failure.repositoryId, runs),
    async send(failure, payload) {
      const delivered = await deliverWorkflowEvent(db, {
        projectId: failure.projectId,
        type: CI_FAILED_EVENT,
        sourceNodeId: failure.nodeId,
        payload,
      });
      return delivered.results.some((result) => asRecord(result)?.sent === true);
    },
    record: (work) => ciDispatch(db)?.record(work) ?? Promise.resolve({ taskId: null }),
    storage,
    log,
  };
}

/**
 * The engineering container's handler for `ci.failed`: tell the
 * engineer that owns the ticket, in its own workstream, so it runs again on
 * the same branch. Returns `{ sent }`.
 */
export async function handleBranchFailed(ctx: { payload: Record<string, unknown> }): Promise<{ sent: boolean; error?: string }> {
  if (!attached) return { sent: false, error: "Engineering dispatch is not available." };
  const workstreamId = typeof ctx.payload.workstreamId === "string" ? ctx.payload.workstreamId : "";
  if (!workstreamId) return { sent: false, error: "The failure names no workstream." };
  const text = branchFixMessage({
    branch: typeof ctx.payload.branch === "string" ? ctx.payload.branch : "",
    sha: typeof ctx.payload.sha === "string" ? ctx.payload.sha : "",
    runs: Array.isArray(ctx.payload.runs) ? (ctx.payload.runs as FailingRun[]) : [],
    attempt: typeof ctx.payload.attempt === "number" ? ctx.payload.attempt : 1,
    attempts: typeof ctx.payload.attempts === "number" ? ctx.payload.attempts : BRANCH_ATTEMPTS,
  });
  const result = await command(attached, "workstream.message", { workstreamId, text });
  return result.ok ? { sent: true } : { sent: false, error: result.error ?? "The engineer could not be told." };
}
