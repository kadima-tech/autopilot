import { createHash } from "node:crypto";
import type { AttentionItem, CiObservation, StoredEvent } from "@autopilot/contracts";
import { autoArchiveReason, changeMerged, linkedChangeFlags, PushRefusalKind, unpushedAttentionDetail, unpushedRefusedAttention, WorkspaceMode, WorkstreamStatus } from "@autopilot/contracts";
import { discoveryAttention } from "@autopilot/contracts/discovery";
import type { Db } from "../db";
import { loadWorkstreamView } from "./views";


/** What a pause that waits for a person asks of them; the pause itself says the rest. */
export const PAUSE_ATTENTION_DETAIL = "Nothing continues this run by itself. Resume it when you are ready.";

export interface DerivedAttention {
  dedupeKey: string;
  kind: AttentionItem["kind"];
  severity: AttentionItem["severity"];
  title: string;
  detail: string;
  action: AttentionItem["action"];
  approvalId?: string;
  runId?: string;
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

export interface Projection {
  status: WorkstreamStatus;
  /** Whether the workstream is hidden from the normal lists. */
  archived: boolean;
  /**
   * Whether the log actually contains an archive decision. When it does not,
   * the stored flag is preserved: databases from before this event existed
   * must not be silently unarchived by a rebuild.
   */
  archivedChanged: boolean;
  /** The work finished (merged or integrated) after the last archive decision, so a restore made before the merge no longer holds it. */
  finishedSinceDecision: boolean;
  attentions: DerivedAttention[];
  stats: WorkstreamStats;
  /** Opened review request, if any. Derived so a rebuild cannot lose the link. */
  changeRequest: { provider: string; number: number; url: string } | null;
  workspace: WorkspaceState;
  /** Each run's status as the `runs` table stores it. */
  runStatuses: Map<string, string>;
}

/** Where the workstream's branch is and what the forge last said about it. */
export interface WorkspaceState {
  headSha: string | null;
  prStatus: Record<string, unknown> | null;
  unpushed: { runtimeId: string; runtimeName: string; sha: string; refused: PushRefusalKind | null } | null;
  branchBaseSha: string | null;
  repoReady: boolean;
  workspaceMode: WorkspaceMode | null;
  ci: CiObservation | null;
}

type ChangeTotals = { files: number; additions: number; deletions: number };

const emptyStats = (): WorkstreamStats => ({
  filesChanged: 0,
  additions: 0,
  deletions: 0,
  commits: 0,
  testsPassed: 0,
  testsFailed: 0,
  stepsDone: 0,
  stepsTotal: 0,
});

/**
 * Events the projection can ignore.
 *
 * `project()` only reads lifecycle events. Agent output — messages, reasoning,
 * tool calls and images — is stream-only and can dwarf everything else in a
 * workstream's log. `refreshWorkstream` used to select the whole log and hand it
 * to `project()`, so one projected event re-read (and re-allocated) every token
 * and tool result the run had ever emitted. Filtering in SQL keeps a refresh
 * proportional to the number of state changes, not the size of the transcript.
 *
 * Progress events are projected only for their step counters, matching
 * `affectsProjection` in the store.
 */
export const PROJECTION_EVENT_FILTER = `type not in (
          'agent.message', 'agent.thinking', 'agent.image', 'tool.call', 'user.message'
        )
        and (
          type <> 'run.progress'
          or payload->>'step' is not null
          or payload->>'total' is not null
        )`;

/**
 * The projector is a pure fold over the event log. Both the live path and a
 * full rebuild call this same function, which is what makes "the sidebar is
 * derived state" true rather than aspirational.
 */
export function project(events: StoredEvent[]): Projection {
  const runs = new Map<string, { taskId: string | null; status: string; error?: string }>();
  const taskRuns = new Map<string, string[]>();
  const approvals = new Map<string, DerivedAttention>();
  const resolved = new Set<string>();
  const stalledReason = new Map<string, string>();
  const interruptedReason = new Map<string, string>();
  // A usage-limit pause that nothing will continue by itself needs the user.
  const pauses = new Map<string, { limit: string; autoContinue: boolean }>();
  const files = new Map<string, { additions: number; deletions: number }>();
  const commits = new Set<string>();
  // The branch measured against its base when a run finished. Per-file events
  // are per commit, so they cannot say what the whole branch changed.
  let branchChange: ChangeTotals | null = null;
  // Logs from before `branchDiffstat`: a forge run's `diffstat` already was the
  // whole branch, and such a run was leased without a platform worktree.
  const forgeRuns = new Set<string>();
  const stats = emptyStats();
  let integrated = false;
  let archived = false;
  let archivedChanged = false;
  let finishedSinceDecision = false;
  // Adoption from an external tool is a fallback state only: as soon as a run
  // exists, the run lifecycle below decides the workstream's state. The source
  // status travels on the import event, so a rebuilt projection recovers it
  // instead of collapsing every adopted branch into one placeholder state.
  let imported = false;
  let importedStatus: WorkstreamStatus | null = null;
  let importedStats: Partial<WorkstreamStats> | null = null;
  // Review state is derived, not stored: a rebuilt projection must recover the
  // pull request it knows about, exactly like status and stats.
  let changeRequest: { provider: string; number: number; url: string } | null = null;
  // Ready unless Autopilot created the branch: adopted and older workstreams already have their checkout.
  const workspace: WorkspaceState = { headSha: null, prStatus: null, unpushed: null, branchBaseSha: null, repoReady: true, workspaceMode: null, ci: null };

  const touchRun = (runId: string, taskId: string | null, status: string) => {
    const existing = runs.get(runId);
    if (existing) existing.status = status;
    else {
      runs.set(runId, { taskId, status });
      if (taskId) {
        const arr = taskRuns.get(taskId) ?? [];
        arr.push(runId);
        taskRuns.set(taskId, arr);
      }
    }
  };

  // Discovery that stopped the run (blocked, or a split waiting on the user) is
  // the user's to act on until a decision, or a later discovery, clears it.
  const discoveries = new Map<string, DerivedAttention>();
  // A tool approval only means something while its harness is waiting on it.
  const toolApprovals = new Set<string>();
  const endRun = (runId: string, status: string) => {
    touchRun(runId, null, status);
    for (const [id, approval] of approvals) {
      if (toolApprovals.has(id) && approval.runId === runId) approvals.delete(id);
    }
  };

  for (const event of events) {
    const p = event.payload as Record<string, any>;
    switch (event.type) {
      case "run.queued":
        touchRun(p.runId, p.taskId ?? null, "queued");
        break;
      case "run.leased":
        touchRun(p.runId, null, "leased");
        if (p.worktree === "") forgeRuns.add(p.runId);
        break;
      case "run.started":
        touchRun(p.runId, null, "running");
        break;
      case "run.completed":
        endRun(p.runId, "completed");
        {
          const measured = p.branchDiffstat ?? (forgeRuns.has(p.runId) ? p.diffstat : undefined);
          if (typeof measured?.files === "number") {
            branchChange = {
              files: measured.files,
              additions: Number(measured.additions ?? 0),
              deletions: Number(measured.deletions ?? 0),
            };
          }
        }
        break;
      case "run.failed":
        endRun(p.runId, "failed");
        break;
      case "run.cancelled":
      case "run.stop.requested":
        endRun(p.runId, "cancelled");
        break;
      case "run.status.baselined":
        touchRun(p.runId, null, String(p.status));
        break;
      case "run.stalled":
        endRun(p.runId, "stalled");
        stalledReason.set(p.runId, String(p.reason ?? "lease expired"));
        break;
      case "run.interrupted":
        // The same run waits for another worker: no new attempt, no attention.
        // With the lease kept, the worker that holds it may carry on, so the run stays leased.
        if (p.leaseKept !== true) touchRun(p.runId, null, "recovering");
        interruptedReason.set(p.runId, String(p.reason ?? "the run was interrupted"));
        break;
      case "run.resumed":
        touchRun(p.runId, null, "leased");
        interruptedReason.delete(p.runId);
        break;
      case "run.paused":
        endRun(p.runId, "paused");
        pauses.set(p.runId, { limit: String(p.limit ?? "").trim(), autoContinue: p.autoContinue === true });
        break;
      case "run.continued":
        // The paused run is done; its continuation is a new run with its own events.
        touchRun(p.runId, null, "continued");
        break;
      case "approval.requested":
        if (p.action === "tool") toolApprovals.add(p.approvalId);
        approvals.set(p.approvalId, {
          dedupeKey: `approval:${p.approvalId}`,
          kind: "approval",
          severity: p.severity ?? "normal",
          title: p.title,
          detail: p.detail ?? "",
          action: "approve",
          approvalId: p.approvalId,
          runId: p.runId,
        });
        break;
      case "approval.resolved":
        approvals.delete(p.approvalId);
        resolved.add(`approval:${p.approvalId}`);
        break;
      case "attention.resolved":
        resolved.add(p.dedupeKey);
        break;
      case "discovery.recorded": {
        const dedupeKey = `discovery:${p.projectTaskId}`;
        // A block that asked for its access, or options waiting for a choice,
        // hold the run on that approval: it is what the user answers, so it is
        // the only attention.
        const open = discoveryAttention(p.status);
        if ((p.status === "blocked" || p.status === "options_proposed") && p.approvalId) discoveries.delete(dedupeKey);
        else if (open) {
          // A newer record reopens it, even after an earlier one was resolved.
          resolved.delete(dedupeKey);
          discoveries.set(dedupeKey, { dedupeKey, kind: "clarification", severity: "normal", ...open, action: "answer" });
        } else discoveries.delete(dedupeKey);
        break;
      }
      case "discovery.decided":
        discoveries.delete(`discovery:${p.projectTaskId}`);
        break;
      case "workstream.integrated":
        integrated = true;
        finishedSinceDecision = true;
        break;
      case "workstream.imported":
        imported = true;
        if (typeof p.status === "string") {
          const parsed = WorkstreamStatus.safeParse(p.status);
          // "in_progress" is a retired value from older import events. It stays
          // parseable so a rebuild never drops the status, but the live status is
          // "running" because that is the one active state Autopilot exposes.
          importedStatus = parsed.success
            ? parsed.data === "in_progress"
              ? "running"
              : parsed.data
            : null;
        }
        if (p.stats && typeof p.stats === "object") {
          importedStats = p.stats as Partial<WorkstreamStats>;
        }
        break;
      case "workstream.created":
        workspace.repoReady = false;
        break;
      case "workstream.unpushed.held":
        workspace.unpushed = {
          runtimeId: String(p.runtimeId ?? ""),
          runtimeName: String(p.runtimeName ?? "another computer"),
          sha: String(p.sha ?? ""),
          refused: PushRefusalKind.safeParse((p.refused as { kind?: unknown } | undefined)?.kind).data ?? null,
        };
        break;
      case "workstream.unpushed.cleared":
        workspace.unpushed = null;
        break;
      case "workstream.workspace.chosen":
        workspace.workspaceMode ??= WorkspaceMode.safeParse(p.mode).data ?? null;
        break;
      case "workstream.workspace.prepared":
        workspace.repoReady = true;
        workspace.branchBaseSha ??= typeof p.branchBaseSha === "string" && p.branchBaseSha ? p.branchBaseSha : null;
        break;
      case "workstream.workspace.failed":
        if (!workspace.repoReady) workspace.workspaceMode = null;
        break;
      case "git.pushed":
        if (typeof p.sha === "string" && p.sha) workspace.headSha = p.sha;
        break;
      case "change.observed": {
        const wasMerged = readingMerged(workspace.prStatus);
        workspace.prStatus = p.status && typeof p.status === "object" ? (p.status as Record<string, unknown>) : null;
        // Only the reading that first says merged finishes the work again.
        if (!wasMerged && readingMerged(workspace.prStatus)) finishedSinceDecision = true;
        break;
      }
      case "ci.observed":
        workspace.ci = {
          state: String(p.state ?? ""),
          status: typeof p.status === "string" ? p.status : null,
          conclusion: typeof p.conclusion === "string" ? p.conclusion : null,
          verifiedAt: typeof p.verifiedAt === "string" ? p.verifiedAt : null,
        };
        break;
      case "workstream.state.baselined": {
        const held = p.unpushed as Record<string, unknown> | null | undefined;
        workspace.headSha = typeof p.headSha === "string" ? p.headSha : null;
        workspace.prStatus = p.prStatus && typeof p.prStatus === "object" ? (p.prStatus as Record<string, unknown>) : null;
        workspace.unpushed = held
          ? {
              runtimeId: String(held.runtimeId ?? ""),
              runtimeName: String(held.runtimeName ?? "another computer"),
              sha: String(held.sha ?? ""),
              refused: PushRefusalKind.safeParse(held.refused).data ?? null,
            }
          : null;
        workspace.branchBaseSha = typeof p.branchBaseSha === "string" ? p.branchBaseSha : null;
        workspace.repoReady = p.repoReady === true;
        workspace.workspaceMode = WorkspaceMode.safeParse(p.workspaceMode).data ?? null;
        break;
      }
      case "workstream.archived":
        archived = true;
        archivedChanged = true;
        finishedSinceDecision = false;
        break;
      case "workstream.unarchived":
        archived = false;
        archivedChanged = true;
        finishedSinceDecision = false;
        break;
      case "change.opened":
        changeRequest = { provider: String(p.provider), number: Number(p.number), url: String(p.url) };
        break;
      case "file.changed":
        files.set(p.path, { additions: p.additions ?? 0, deletions: p.deletions ?? 0 });
        break;
      case "git.commit":
        commits.add(p.sha);
        break;
      case "test.result":
        if (p.status === "passed") stats.testsPassed += 1;
        if (p.status === "failed") stats.testsFailed += 1;
        break;
      case "run.progress":
        if (typeof p.step === "number") stats.stepsDone = Math.max(stats.stepsDone, p.step);
        if (typeof p.total === "number") stats.stepsTotal = Math.max(stats.stepsTotal, p.total);
        break;
      default:
        break;
    }
  }

  // A failure only counts while its run is the workstream's latest one. Taking
  // action — retrying, or sending a follow-up that starts a new task — creates a
  // newer run, and the old failure is no longer what the workstream needs. The
  // per-task check alone left the status stuck on needs_action after a
  // continuation started a different task.
  const latestRunId = [...runs.keys()].at(-1) ?? null;

  const failures: DerivedAttention[] = [];
  for (const [taskId, runIds] of taskRuns) {
    const lastId = runIds[runIds.length - 1];
    if (lastId !== latestRunId) continue;
    const last = runs.get(lastId);
    if (!last || (last.status !== "failed" && last.status !== "stalled" && last.status !== "paused")) continue;
    const dedupeKey = `run-failed:${lastId}`;
    if (resolved.has(dedupeKey)) continue;
    if (last.status === "paused") {
      const pause = pauses.get(lastId);
      // Waiting for the limit to reset is not something the user has to do.
      if (pause?.autoContinue) continue;
      // The paused line in the transcript already says what ran out, when it
      // resets and why it waits; the attention is only the decision it leaves.
      failures.push({
        dedupeKey,
        kind: "failure",
        severity: "normal",
        title: `Run paused on the ${pause?.limit || "usage limit"}`,
        detail: PAUSE_ATTENTION_DETAIL,
        action: "retry",
        runId: lastId,
      });
      continue;
    }
    const stalled = last.status === "stalled";
    failures.push({
      dedupeKey,
      kind: "failure",
      severity: stalled ? "urgent" : "normal",
      title: stalled ? "Run stalled" : "Run failed",
      detail: stalled
        ? (() => {
            const reason = stalledReason.get(lastId) ?? interruptedReason.get(lastId) ?? "The worker stopped responding";
            return /Resume this run/i.test(reason) ? reason : `${reason}. Resume this run to continue from its last checkpoint.`;
          })()
        : (last.error ?? `Task ${taskId} did not complete`),
      action: "retry",
      runId: lastId,
    });
  }

  const list = [...runs.values()];
  const some = (s: string) => list.some((r) => r.status === s);

  // While a run works, that computer is already bringing the commits along.
  const unpushed = workspace.unpushed;
  const heldElsewhere: DerivedAttention[] =
    unpushed && !some("running") && !some("leased")
      ? [
          unpushed.refused
            ? {
                dedupeKey: `unpushed-refused:${unpushed.sha}`,
                kind: "failure",
                severity: "urgent",
                ...unpushedRefusedAttention(unpushed.runtimeName, unpushed.sha, unpushed.refused),
                action: "push",
              }
            : {
                dedupeKey: `unpushed:${unpushed.sha}`,
                kind: "failure",
                severity: "normal",
                title: `Unpushed commits on ${unpushed.runtimeName}`,
                detail: unpushedAttentionDetail(unpushed.runtimeName, unpushed.sha),
                action: "discard",
              },
        ]
      : [];

  const attentions: DerivedAttention[] = [
    ...[...approvals.values()].filter((a) => !resolved.has(a.dedupeKey)),
    ...failures,
    ...heldElsewhere,
    ...[...discoveries.values()].filter((a) => !resolved.has(a.dedupeKey)),
  ];

  // A pause only holds the workstream while nothing ran after it: a later run
  // took the work over, whether or not the log says the pause was superseded.
  const waitingOnPause = list.at(-1)?.status === "paused";

  // Running wins over everything except a still-open attention. A queued
  // follow-up also wins over an earlier completed turn: the branch may already
  // be mergeable, but the workstream's actual state is the run waiting to start.
  //
  // With no run at all, an imported workstream keeps the source tool's status
  // (backlog, running, in review, done, canceled). The retired "in_progress"
  // value is normalized to "running" above; running is also the honest fallback
  // because the branch already exists and may already contain work.
  let status: WorkstreamStatus = imported ? (importedStatus ?? "running") : "queued";
  if (integrated) status = "done";
  else if (attentions.length > 0) status = "needs_action";
  else if (some("running") || some("leased") || some("recovering")) status = "running";
  else if (some("queued")) status = "queued";
  else if (waitingOnPause) status = "queued";
  else if (some("completed")) status = "ready_to_merge";
  else if (some("cancelled") && !some("completed")) status = "cancelled";

  const summed = [...files.values()].reduce<ChangeTotals>(
    (acc, f) => ({ ...acc, additions: acc.additions + f.additions, deletions: acc.deletions + f.deletions }),
    { files: files.size, additions: 0, deletions: 0 },
  );

  // Imported branches have no file events until Autopilot runs on them. The
  // change summary read from the source checkout is the baseline; live events
  // replace it the moment they exist.
  const change = branchChange ??
    (summed.files > 0
      ? summed
      : {
          files: Number(importedStats?.filesChanged ?? 0),
          additions: Number(importedStats?.additions ?? 0),
          deletions: Number(importedStats?.deletions ?? 0),
        });

  return {
    status,
    archived,
    archivedChanged,
    finishedSinceDecision,
    attentions,
    changeRequest,
    workspace,
    // A continued pause is still a paused run; its continuation is the next attempt.
    runStatuses: new Map([...runs].map(([id, run]) => [id, run.status === "continued" ? "paused" : run.status])),
    stats: {
      ...stats,
      filesChanged: change.files,
      additions: change.additions,
      deletions: change.deletions,
      commits: commits.size,
    },
  };
}

export function attentionId(dedupeKey: string): string {
  return `att_${createHash("sha1").update(dedupeKey).digest("hex").slice(0, 12)}`;
}

/**
 * Hold one workstream's projection until the transaction ends. Appends take it
 * before inserting, so every projection write folds a log at least as new as
 * the one the previous write folded. A no-op on PGlite, which runs one
 * transaction at a time.
 */
export async function lockWorkstream(tx: Db, workstreamId: string): Promise<void> {
  await tx.rows(`select pg_advisory_xact_lock(hashtextextended($1, 0))`, [workstreamId]);
}

/**
 * Rebuild one workstream's projected state from its event log, in one
 * transaction under the workstream's lock; `version` is the seq of the last
 * event folded in. Inside a caller's transaction it joins that transaction.
 */
export async function refreshWorkstream(db: Db, workstreamId: string) {
  return db.tx(async (tx) => {
    await lockWorkstream(tx, workstreamId);
    await writeProjection(tx, workstreamId);
    return loadWorkstreamView(tx, workstreamId);
  });
}

const LIVE_RUN_STATUSES = new Set(["queued", "leased", "running", "recovering", "pending_approval", "paused", "stalled"]);

function finishArchiveReason(projection: Projection, kind: string | null, storedArchived: boolean): string | null {
  const status = kind === "investigation" && projection.status === "ready_to_merge" ? "done" : projection.status;
  const archived = projection.archivedChanged ? projection.archived : storedArchived;
  const link = projection.changeRequest ?? observedChangeLink(projection.workspace.prStatus);
  const linked = Boolean(link?.url || link?.number);
  const pr = projection.workspace.prStatus;
  const change = pr ? { state: typeof pr.state === "string" ? pr.state : null, merged: pr.merged === true } : null;
  const { openChange, changeClosed } = linkedChangeFlags(linked, change);
  return autoArchiveReason({
    status,
    archived,
    archiveDecided: projection.archivedChanged && !projection.finishedSinceDecision,
    changeMerged: readingMerged(pr),
    liveRun: [...projection.runStatuses.values()].some((run) => LIVE_RUN_STATUSES.has(run)),
    unpushed: projection.workspace.unpushed != null,
    openChange,
    changeClosed,
    attentionCount: projection.attentions.length,
  });
}

/** Whether a stored forge reading (`prStatus`) says the change request merged. */
function readingMerged(status: Record<string, unknown> | null): boolean {
  if (!status) return false;
  return changeMerged({ state: typeof status.state === "string" ? status.state : null, merged: status.merged === true });
}

function observedChangeLink(status: Record<string, unknown> | null): { provider: string; number: number; url: string } | null {
  if (!status) return null;
  const url = typeof status.url === "string" ? status.url : "";
  const number = Number(status.number);
  const valid = Number.isFinite(number) && number > 0;
  if (!url && !valid) return null;
  return { url, number: valid ? number : 0, provider: typeof status.provider === "string" ? status.provider : "" };
}

async function writeProjection(tx: Db, workstreamId: string): Promise<void> {
  const events = await tx.rows<StoredEvent>(
    `select seq, workstream_id as "workstreamId", run_id as "runId", type, payload,
            actor_id as "actorId", created_at as "createdAt"
       from events
      where workstream_id = $1
        and ${PROJECTION_EVENT_FILTER}
      order by seq asc`,
    [workstreamId],
  );

  const projection = project(events);
  let version = Number(events.at(-1)?.seq ?? 0);
  const ws = projection.workspace;
  // A link the forge reported without a change.opened event (adopted, or opened outside Autopilot).
  const link = projection.changeRequest ?? observedChangeLink(ws.prStatus);
  const stored = await tx.rows<{ kind: string | null; archived: boolean }>(
    `select kind, archived from workstreams where id = $1`,
    [workstreamId],
  );
  let archivedChanged = projection.archivedChanged;
  let archived = projection.archived;
  const row = stored[0];
  if (row) {
    const reason = finishArchiveReason(projection, row.kind, row.archived);
    if (reason) {
      const inserted = await tx.one<{ seq: string | number }>(
        `insert into events (workstream_id, run_id, type, payload, actor_id, created_at, chat_surface, chat_id, turn_id)
         values ($1, null, 'workstream.archived', $2::jsonb, 'system', now(), 'workstream', $1, null)
         returning seq`,
        [workstreamId, JSON.stringify({ reason })],
      );
      if (inserted) {
        archivedChanged = true;
        archived = true;
        version = Number(inserted.seq);
      }
    }
  }

  await tx.rows(
    `update workstreams
        set status = case when kind = 'investigation' and $2::text = 'ready_to_merge' then 'done' else $2::text end, stats = $3::jsonb, updated_at = now(),
            pr_url = coalesce($4, pr_url),
            pr_number = coalesce($5, pr_number),
            pr_provider = coalesce($6, pr_provider),
            archived = case when $7 then $8 else archived end,
            version = $9,
            head_sha = $10, pr_status = $11::jsonb,
            unpushed_runtime_id = $12, unpushed_sha = $13, unpushed_refused = $14,
            branch_base_sha = $15, repo_ready = $16, workspace_mode = $17, ci_status = $18::jsonb
      where id = $1`,
    [
      workstreamId,
      projection.status,
      JSON.stringify(projection.stats),
      link?.url || null,
      link?.number || null,
      link?.provider || null,
      archivedChanged,
      archived,
      version,
      ws.headSha,
      ws.prStatus ? JSON.stringify(ws.prStatus) : null,
      ws.unpushed?.runtimeId ?? null,
      ws.unpushed?.sha ?? null,
      ws.unpushed?.refused ?? null,
      ws.branchBaseSha,
      ws.repoReady,
      ws.workspaceMode,
      ws.ci ? JSON.stringify(ws.ci) : null,
    ],
  );
  if (projection.runStatuses.size > 0) {
    await tx.rows(
      `update runs r set status = v.status
         from (select unnest($2::text[]) as id, unnest($3::text[]) as status) v
        where r.id = v.id and r.workstream_id = $1 and r.status is distinct from v.status`,
      [workstreamId, [...projection.runStatuses.keys()], [...projection.runStatuses.values()]],
    );
  }
  await tx.rows(`delete from attention_items where workstream_id = $1`, [workstreamId]);
  for (const item of projection.attentions) {
    await tx.rows(
      `insert into attention_items
         (id, workstream_id, run_id, dedupe_key, kind, severity, title, detail, action, approval_id)
       values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
       on conflict (dedupe_key) do update set
         severity = excluded.severity, title = excluded.title, detail = excluded.detail`,
      [
        attentionId(item.dedupeKey),
        workstreamId,
        item.runId ?? null,
        item.dedupeKey,
        item.kind,
        item.severity,
        item.title,
        item.detail,
        item.action,
        item.approvalId ?? null,
      ],
    );
  }
}

/**
 * Rebuild every projection from the event log. Used at boot so a restart
 * reconciles derived state instead of trusting whatever was last written.
 */
export async function rebuildAllWorkstreams(db: Db): Promise<number> {
  const rows = await db.rows<{ workstream_id: string }>(
    `select distinct workstream_id from events where workstream_id is not null`,
  );
  for (const row of rows) await refreshWorkstream(db, row.workstream_id);
  return rows.length;
}
