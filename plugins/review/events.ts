import type { PluginStorage } from "@autopilot/plugin-api";
import type { NodeTurnResult } from "@autopilot/contracts";
import { ReviewDecisionRecordSchema, ReviewVerdictSchema, type ReviewDecisionRecord, type ReviewPackageCi, type ReviewSignal } from "./model";
import { personHasIt, prepareReviewTurn, settleReview, verdictFromOutput, type ChangeForge, type PreparedReviewTurn } from "./act";
import { REVIEW_AGENT, REVIEW_CAPABILITY, REVIEW_EMITS, REVIEW_SUBSCRIBES } from "./ids";
import { parseReviewPolicy, type ReviewPolicy } from "./policy";
import { routeReview } from "./route";

export { REVIEW_AGENT, REVIEW_CAPABILITY, REVIEW_EMITS, REVIEW_SUBSCRIBES };

const POLICY = "policies";
const LOG = "log";
const PENDING = "pending";
const LOG_LIMIT = 100;
const CI = new Set(["red", "green", "pending", "none"]);

export interface ReviewEmission {
  type: typeof REVIEW_EMITS[number];
  sourceNodeId?: string;
  payload: Record<string, unknown>;
}

/**
 * Turn a workflow payload into the decision signal.
 *
 * `pr.opened` and `pr.updated` start from the files. A `verdict` on the
 * payload is the review agent's decision about those files. `ci.status_changed`
 * carries red or green; the previous verdict, if any, is what the router keeps.
 */
export function signalFromWorkflowEvent(event: string, payload: Record<string, unknown>): ReviewSignal | { error: string } {
  const id = text(payload.id) ?? text(payload.packageId);
  if (!id) return { error: "A review event needs a package id." };
  const title = text(payload.title);
  const paths = pathsOf(payload);
  const ci = ciOf(payload);
  const pkg = { id, paths, ...(title ? { title } : {}), ...(ci ? { ci } : {}) };
  if (event === "ci.status_changed") {
    if (ci !== "red" && ci !== "green") return { error: "ci.status_changed needs a red or green status." };
    return { kind: "ci", status: ci, scope: text(payload.scope) === "main" ? "main" : "pull_request", package: pkg };
  }
  const verdict = ReviewVerdictSchema.safeParse(payload.verdict);
  if (verdict.success) return { kind: "verdict", package: pkg, verdict: verdict.data };
  return { kind: "package_ready", package: pkg };
}

export async function reviewWorkflowEvent(input: {
  event: string;
  projectId: string;
  payload: Record<string, unknown>;
  storage: PluginStorage;
  sourceNodeId?: string;
  now?: string;
  log?: (message: string) => void;
  emit: (event: ReviewEmission) => Promise<unknown>;
  /** When set, an agent_review is queued and a merge decision is performed. */
  forge?: ChangeForge;
  /** Queues the worker turn. It resolves when the turn is queued, not when it finishes. */
  enqueue?: (turn: PreparedReviewTurn & { packageId: string }) => Promise<void>;
}): Promise<ReviewDecisionRecord | { ok: false; error: string }> {
  const signal = signalFromWorkflowEvent(input.event, input.payload);
  if ("error" in signal) return { ok: false, error: signal.error };
  const policy = await readPolicy(input.storage, input.projectId);
  const key = `${input.projectId}:${signal.package.id}`;
  const log = await readLog(input.storage, key);
  const now = input.now ?? new Date().toISOString();
  let record = routeReview({
    projectId: input.projectId,
    policy,
    signal,
    prior: log.at(-1) ?? null,
    now,
    id: `${signal.package.id}:${log.length + 1}`,
  });
  const extra: ReviewEmission[] = [];
  if (input.forge && record.state === "agent_review" && input.enqueue) {
    try {
      const turn = await prepareReviewTurn({
        record,
        projectId: input.projectId,
        payload: input.payload,
        forge: input.forge,
      });
      await input.enqueue({ ...turn, packageId: record.packageId });
    } catch (error) {
      record = personHasIt(record, error);
    }
  } else if (input.forge && record.merge) {
    const settled = await settleReview({
      record,
      projectId: input.projectId,
      payload: input.payload,
      policy,
      now,
      forge: input.forge,
    });
    record = settled.record;
    extra.push(...settled.extra);
  }
  const stored = ReviewDecisionRecordSchema.parse({ ...record, event: input.event });
  await input.storage.put(LOG, key, [...log, stored].slice(-LOG_LIMIT));
  const source = input.sourceNodeId ? { sourceNodeId: input.sourceNodeId } : {};
  await input.emit({ type: "work.state_changed", ...source, payload: { ...stored } });
  for (const published of extra) await input.emit({ ...published, ...source });
  input.log?.(`${stored.packageId} ${stored.risk} -> ${stored.state}${stored.merge ? " (merged)" : ""}`);
  return stored;
}

/** Remember the package a queued turn is reviewing, so its result can be routed. */
export async function rememberReviewTurn(
  storage: PluginStorage,
  projectId: string,
  turnId: string,
  pending: { packageId: string; payload: Record<string, unknown>; sourceNodeId?: string },
): Promise<void> {
  await storage.put(PENDING, `${projectId}:${turnId}`, pending);
}

/**
 * The worker finished. A missing or failed output goes to a person. A verdict
 * goes through `routeReview`, with `verified` taken from `appRunPassed`.
 */
export async function completeReviewTurn(input: {
  result: NodeTurnResult;
  storage: PluginStorage;
  forge: ChangeForge;
  now?: string;
  emit: (event: ReviewEmission) => Promise<unknown>;
}): Promise<ReviewDecisionRecord | { ok: false; error: string }> {
  const key = `${input.result.projectId}:${input.result.turnId}`;
  const pending = await input.storage.get(PENDING, key);
  if (!pending || typeof pending !== "object") return { ok: false, error: "This review turn has no package." };
  const stored = pending as { packageId?: unknown; payload?: unknown; sourceNodeId?: unknown };
  const packageId = typeof stored.packageId === "string" ? stored.packageId : "";
  const payload = stored.payload && typeof stored.payload === "object" ? (stored.payload as Record<string, unknown>) : {};
  if (!packageId) return { ok: false, error: "This review turn has no package." };
  const sourceNodeId = typeof stored.sourceNodeId === "string" ? stored.sourceNodeId : undefined;
  const policy = await readPolicy(input.storage, input.result.projectId);
  const logKey = `${input.result.projectId}:${packageId}`;
  const log = await readLog(input.storage, logKey);
  const prior = log.at(-1);
  if (!prior) return { ok: false, error: "This review turn has no decision to continue." };
  const now = input.now ?? new Date().toISOString();
  let record = prior;
  const extra: ReviewEmission[] = [];
  const verdict = input.result.status === "completed" ? verdictFromOutput(input.result.output) : { error: input.result.error ?? "The review did not finish." };
  if ("error" in verdict) {
    record = personHasIt(prior, new Error(verdict.error));
  } else {
    const settled = await settleReview({
      record: prior,
      projectId: input.result.projectId,
      payload,
      policy,
      now,
      forge: input.forge,
      verdict,
    });
    record = settled.record;
    extra.push(...settled.extra);
  }
  const saved = ReviewDecisionRecordSchema.parse({ ...record, event: "review.completed" });
  await input.storage.put(LOG, logKey, [...log, saved].slice(-LOG_LIMIT));
  await input.storage.delete(PENDING, key);
  const source = sourceNodeId ? { sourceNodeId } : {};
  await input.emit({ type: "work.state_changed", ...source, payload: { ...saved } });
  for (const published of extra) await input.emit({ ...published, ...source });
  return saved;
}

export async function saveReviewPolicy(storage: PluginStorage, projectId: string, policy: unknown): Promise<ReviewPolicy> {
  const parsed = parseReviewPolicy(policy);
  await storage.put(POLICY, projectId, parsed);
  return parsed;
}

async function readPolicy(storage: PluginStorage, projectId: string): Promise<ReviewPolicy> {
  const stored = await storage.get(POLICY, projectId);
  if (stored == null) return parseReviewPolicy({});
  return parseReviewPolicy(stored);
}

async function readLog(storage: PluginStorage, key: string): Promise<ReviewDecisionRecord[]> {
  const stored = await storage.get(LOG, key);
  if (stored == null) return [];
  if (!Array.isArray(stored)) throw new Error("The review audit log cannot be read.");
  return stored.map((entry) => ReviewDecisionRecordSchema.parse(entry));
}

function text(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

function pathsOf(payload: Record<string, unknown>): string[] {
  if (!Array.isArray(payload.paths)) return [];
  return payload.paths.filter((path): path is string => typeof path === "string" && path.trim().length > 0).map((path) => path.trim());
}

function ciOf(payload: Record<string, unknown>): ReviewPackageCi | undefined {
  const value = text(payload.ci) ?? text(payload.status);
  return value && CI.has(value) ? (value as ReviewPackageCi) : undefined;
}
