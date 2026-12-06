import type { Db } from "../db";

type Row = Record<string, any>;

/**
 * The durable state a run keeps across a control-plane restart or a lost
 * worker. It is deliberately about one run, not one attempt: recovery leases
 * the same run again, so the branch, worktree, completed steps and the harness
 * session all stay the same and no duplicate is opened for the ticket.
 */
export const MAX_RUN_RECOVERIES = 3;

/** One run's recovery point, as stored in `run_checkpoints`. */
export interface RunCheckpoint {
  runId: string;
  workstreamId: string;
  branch: string | null;
  worktreePath: string | null;
  baseSha: string | null;
  /** The newest commit known to be on the forge or mirror: the lease's starting head, or what the run pushed. */
  headSha: string | null;
  /** A commit the run made that may exist only on the computer that ran it. */
  localHeadSha: string | null;
  stepsDone: number;
  stepsTotal: number;
  safeEventSeq: number | null;
  /** A short description of where the run can continue from. */
  safePoint: string;
  resumeSessionId: string | null;
  interruptions: number;
  recoveries: number;
  lastInterruptedAt: string | null;
  lastResumedAt: string | null;
  parkedReason: string | null;
}

function toCheckpoint(row: Row | null | undefined): RunCheckpoint | null {
  if (!row) return null;
  return {
    runId: String(row.run_id),
    workstreamId: String(row.workstream_id),
    branch: row.branch == null ? null : String(row.branch),
    worktreePath: row.worktree_path == null ? null : String(row.worktree_path),
    baseSha: row.base_sha == null ? null : String(row.base_sha),
    headSha: row.head_sha == null ? null : String(row.head_sha),
    localHeadSha: row.local_head_sha == null ? null : String(row.local_head_sha),
    stepsDone: Number(row.steps_done ?? 0),
    stepsTotal: Number(row.steps_total ?? 0),
    safeEventSeq: row.safe_event_seq == null ? null : Number(row.safe_event_seq),
    safePoint: String(row.safe_point ?? ""),
    resumeSessionId: row.resume_session_id == null ? null : String(row.resume_session_id),
    interruptions: Number(row.interruptions ?? 0),
    recoveries: Number(row.recoveries ?? 0),
    lastInterruptedAt: row.last_interrupted_at == null ? null : new Date(row.last_interrupted_at).toISOString(),
    lastResumedAt: row.last_resumed_at == null ? null : new Date(row.last_resumed_at).toISOString(),
    parkedReason: row.parked_reason == null ? null : String(row.parked_reason),
  };
}

export async function readRunCheckpoint(db: Db, runId: string): Promise<RunCheckpoint | null> {
  return toCheckpoint(await db.one<Row>(`select * from run_checkpoints where run_id = $1`, [runId]));
}

/**
 * A short human-readable description of the furthest durable point of a run.
 * A commit the run made counts only where it was made: elsewhere the point is
 * the newest commit known to have left that computer.
 */
export function safePointOf(checkpoint: RunCheckpoint | null, onSameComputer = false): string {
  if (!checkpoint) return "the run's start";
  const local = checkpoint.localHeadSha && checkpoint.localHeadSha !== checkpoint.headSha ? checkpoint.localHeadSha : null;
  if (local && onSameComputer) return `commit ${local.slice(0, 12)}`;
  if (local) {
    const from = checkpoint.headSha ? `commit ${checkpoint.headSha.slice(0, 12)}` : "the run's start";
    return `${from}; its commits up to ${local.slice(0, 12)} may exist only on the computer that ran it`;
  }
  if (checkpoint.headSha) return `commit ${checkpoint.headSha.slice(0, 12)}`;
  if (checkpoint.stepsDone > 0) {
    return checkpoint.stepsTotal > 0
      ? `step ${checkpoint.stepsDone} of ${checkpoint.stepsTotal}`
      : `step ${checkpoint.stepsDone}`;
  }
  if (checkpoint.safeEventSeq !== null) return `event #${checkpoint.safeEventSeq}`;
  return "the run's start";
}

/** What waits for a person once automatic recovery is bounded out. */
export function parkedReason(checkpoint: RunCheckpoint, lastReason: string): string {
  const attempts = Math.max(1, checkpoint.recoveries);
  return `Parked after ${attempts} automatic recovery attempt${attempts === 1 ? "" : "s"} (last interruption: ${lastReason}). Resume this run to continue from ${safePointOf(checkpoint)}; no new branch, worktree or pull request will be opened.`;
}

export interface CheckpointIdentity {
  runId: string;
  workstreamId: string;
  branch?: string | null;
  worktreePath?: string | null;
  baseSha?: string | null;
  headSha?: string | null;
  resumeSessionId?: string | null;
}

/**
 * Create or refresh the identity part of a checkpoint. Values that are absent
 * are left as they were, so a later grant never erases the last safe point.
 */
export async function saveRunCheckpoint(db: Db, identity: CheckpointIdentity): Promise<RunCheckpoint> {
  const row = await db.one<Row>(
    `insert into run_checkpoints (run_id, workstream_id, branch, worktree_path, base_sha, head_sha, resume_session_id)
     values ($1,$2,$3,$4,$5,$6,$7)
     on conflict (run_id) do update set
       workstream_id = excluded.workstream_id,
       branch = coalesce(excluded.branch, run_checkpoints.branch),
       worktree_path = coalesce(excluded.worktree_path, run_checkpoints.worktree_path),
       base_sha = coalesce(excluded.base_sha, run_checkpoints.base_sha),
       head_sha = coalesce(excluded.head_sha, run_checkpoints.head_sha),
       resume_session_id = coalesce(excluded.resume_session_id, run_checkpoints.resume_session_id),
       updated_at = now()
     returning *`,
    [
      identity.runId,
      identity.workstreamId,
      identity.branch ?? null,
      identity.worktreePath ?? null,
      identity.baseSha ?? null,
      identity.headSha ?? null,
      identity.resumeSessionId ?? null,
    ],
  );
  return toCheckpoint(row)!;
}

/** Ensure a checkpoint exists for a run row, without changing an existing one. */
export async function ensureRunCheckpoint(db: Db, run: Row): Promise<RunCheckpoint> {
  const existing = await readRunCheckpoint(db, String(run.id));
  if (existing) return existing;
  return saveRunCheckpoint(db, {
    runId: String(run.id),
    workstreamId: String(run.workstream_id),
    branch: run.branch ?? null,
    worktreePath: run.worktree_path ?? null,
    baseSha: run.base_sha ?? null,
  });
}

/**
 * Fold one durable worker event into the checkpoint. Progress keeps the
 * greatest step reached, a commit becomes the new safe point, and a harness
 * session is remembered so a resumed turn can continue its conversation.
 */
export async function observeCheckpointEvent(
  db: Db,
  runId: string,
  event: { type: string; payload: Record<string, unknown> },
  seq?: number,
): Promise<void> {
  const cp = await readRunCheckpoint(db, runId);
  if (!cp) return;
  const payload = event.payload ?? {};
  const step = Number(payload.step);
  const total = Number(payload.total);
  const hasStep = event.type === "run.progress" && Number.isFinite(step) && step > 0;
  const commit = event.type === "git.commit" && typeof payload.sha === "string" ? payload.sha : null;
  const pushed = event.type === "git.pushed" && typeof payload.sha === "string" ? payload.sha : null;
  const session = event.type === "session.started" && typeof payload.sessionId === "string" ? payload.sessionId : null;
  await db.rows(
    `update run_checkpoints set
       steps_done = greatest(steps_done, $2),
       steps_total = greatest(steps_total, $3),
       local_head_sha = coalesce($4, local_head_sha),
       head_sha = coalesce($7, head_sha),
       resume_session_id = coalesce($5, resume_session_id),
       safe_event_seq = greatest(coalesce(safe_event_seq, 0), $6),
       updated_at = now()
     where run_id = $1`,
    [
      runId,
      hasStep ? Math.trunc(step) : 0,
      Number.isFinite(total) && total > 0 ? Math.trunc(total) : 0,
      commit,
      session,
      Number.isFinite(seq) ? Math.trunc(seq!) : 0,
      pushed,
    ],
  );
}

/**
 * Record that a run was interrupted and return its checkpoint. The recovery
 * budget is spent only when a later worker actually leases the run again, not
 * when the same process reconnects, so a control-plane restart does not cost
 * the run an attempt.
 */
export async function recordRunInterruption(db: Db, run: Row, reason: string): Promise<RunCheckpoint> {
  await ensureRunCheckpoint(db, run);
  await db.rows(
    `update run_checkpoints set interruptions = interruptions + 1, last_interrupted_at = now(), updated_at = now()
     where run_id = $1`,
    [run.id],
  );
  const cp = (await readRunCheckpoint(db, String(run.id)))!;
  // Keep a more specific point a previous interruption recorded if this one
  // has no commit or step to describe yet.
  const safe = cp.headSha || cp.stepsDone > 0 || cp.safeEventSeq !== null ? safePointOf(cp) : cp.safePoint || safePointOf(cp);
  await db.rows(`update run_checkpoints set safe_point = $2, updated_at = now() where run_id = $1`, [run.id, safe]);
  return { ...cp, safePoint: safe };
}

/**
 * Count one automatic recovery and stamp the resume. Called when a recovered
 * run is leased again, which is the point at which the budget is really spent.
 */
export async function recordRunRecovery(db: Db, runId: string): Promise<RunCheckpoint | null> {
  const row = await db.one<Row>(
    `update run_checkpoints set recoveries = recoveries + 1, last_resumed_at = now(), parked_reason = null, updated_at = now()
     where run_id = $1 returning *`,
    [runId],
  );
  return toCheckpoint(row);
}

/**
 * Stamp a reconnect to the same lease as a resume. Returns the checkpoint only
 * once per interruption, so a heartbeat loop cannot spam the run log.
 */
export async function markRunResumed(db: Db, runId: string): Promise<RunCheckpoint | null> {
  const row = await db.one<Row>(
    `update run_checkpoints set last_resumed_at = now(), updated_at = now()
     where run_id = $1 and last_interrupted_at is not null
       and (last_resumed_at is null or last_resumed_at < last_interrupted_at)
     returning *`,
    [runId],
  );
  return toCheckpoint(row);
}

/** Park the run: automatic recovery is exhausted, and one explicit resume is left. */
export async function parkRunCheckpoint(db: Db, runId: string, reason: string): Promise<RunCheckpoint | null> {
  const row = await db.one<Row>(
    `update run_checkpoints set parked_reason = $2, updated_at = now() where run_id = $1 returning *`,
    [runId, reason],
  );
  return toCheckpoint(row);
}

/** The user resumed a parked run: give it a fresh recovery budget. */
export async function reopenParkedRun(db: Db, runId: string): Promise<void> {
  await db.rows(
    `update run_checkpoints set parked_reason = null, recoveries = 0, updated_at = now() where run_id = $1`,
    [runId],
  );
}
