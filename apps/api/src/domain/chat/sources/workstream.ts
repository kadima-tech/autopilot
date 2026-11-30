import { randomUUID } from "node:crypto";
import type { AgentToolAccess, ChatRef, EventInput, LeaseGit, LeaseGitForge, LeaseGitForgeWorkspace, LeaseGitMirror, WorkspaceMode } from "@autopilot/contracts";
import {
  leaseChat,
  parseEvent,
  profileBillingMode,
  projectBillingMode,
  projectHarnessPolicy,
  projectVirtualDesktop,
} from "@autopilot/contracts";
import type { Db } from "../../../db";
import { attachmentMetadata, attachmentPayloads, runInputAttachmentIds } from "../../attachments";
import type { CommandService } from "../../commands";
import { buildWorkerKickoffTask, DesignMissingError } from "../../design-handoff";
import { profilePayload } from "../../harness-profiles";
import { leaseCredentialFor, runtimeVaultAccess } from "../../harness-credentials";
import { leaseProjectFiles, localSeedFor } from "../../project-vault";
import { issueBrokerCapability, resolveBilling } from "../../credential-broker";
import { newId } from "../../ids";
import { StaleLeaseError } from "../../lease-fence";
import {
  decideUnpushedClaim,
  decideWorkspaceClaim,
  fixedWorkspaceMode,
  FORGE_ACCESS_PATH,
  unpushedRefusedWaitReason,
  unpushedWaitReason,
  workspaceWaitReason,
} from "../../forge-workspace";
import { providerForRemote, remoteHost, sealedForgeAccess } from "../../providers";
import { runKickoffBrief } from "../../workstream-brief";
import { TOOL_APPROVAL_PATH, pinLeaseTools, resolveLeaseToolGrants } from "../../tools";
import { sameToken, type GitGrant } from "../../git-http";
import { baseRefFor, type RepoManager } from "../../repo-manager";
import type { MemoryService } from "../../memory";
import type { EventStore } from "../../store";
import { configuredAccounts } from "../../accounts";
import { checkHarnessAccess, queuedWithoutAccount, OPENSHELL_UNAVAILABLE, openShellAvailable } from "../harness-resolver";
import { resumeSessionId as resumeHarnessSession } from "../harness-session";
import { HARNESS_SPECS } from "../specs";
import { captureRunTaskSnapshot, ticketBriefPrompt } from "../../run-task-snapshot";
import { captureRunContextSnapshot } from "../../run-context-snapshot";
import type { ClaimOptions, EndedTurn, LeaseCompleteMessage, LeaseEventMessage, LeaseFence, LeaseGrant, TurnSource } from "../turn-source";
import { effectiveConfiguration } from "../../app-settings";
import { playbookPrompt, playbookRecordPrompt, playbookRecords, projectPlaybook } from "../../project-playbook";
import { prepareDiscoveryRun } from "../../discovery";
import { prepareInvestigationRun } from "../../repeat-report";
import { projectRepos, repoSwitchOffered, repoSwitchPrompt } from "../../repo-switch";
import { investigatePrompt } from "../../investigate";
import { leaseProjectMcp, mcpReportsFrom, recordProjectMcpReport } from "../../project-mcps";
import { projectMcpAgent } from "@autopilot/contracts";
import { desktopPrompt } from "../../virtual-desktop";
import {
  MAX_RUN_RECOVERIES,
  markRunResumed,
  observeCheckpointEvent,
  parkRunCheckpoint,
  parkedReason,
  readRunCheckpoint,
  recordRunInterruption,
  recordRunRecovery,
  safePointOf,
  saveRunCheckpoint,
  type RunCheckpoint,
} from "../../run-checkpoint";

type Row = Record<string, any>;

interface Lease {
  leaseId: string;
  runId: string;
  runtimeId: string;
  workstreamId: string;
  epoch: number;
  expiresAt: number;
  /** Set for a `git` transport lease on a mirror workstream: what its token may read and write. */
  git?: LeaseGitMirror;
  /** The worker process that holds it; a restarted process must not adopt it. */
  incarnation?: string;
}

export const WORKSTREAM_LEASE_TTL_MS = 60000;

/** Why a queued run waits when its repository's vault files cannot be opened by the connected computers. */
export const PROJECT_VAULT_WAIT =
  "This repository has project vault files, and no connected computer can open the vault yet. Approve the computer in Settings and rewrap the vault, and the run starts.";

/** Fail a run that never reached a worker, and say why on its workstream. */
export async function failUnleasedRun(
  db: Db,
  store: EventStore,
  run: Row,
  error: string,
  shown = error,
  code: string | null = null,
): Promise<void> {
  await store.transact(String(run.workstream_id), "system", async (tx, append) => {
    const failed = await tx.one<Row>(
      `update runs set error = $2, error_code = $3, finished_at = now()
        where id = $1 and status not in ('completed','failed','cancelled') returning id`,
      [run.id, error, code],
    );
    if (failed) append([{ type: "run.failed", payload: { runId: run.id, error: shown } }]);
  });
}

/**
 * Workstream turns are runs. Their lease lives in memory (mirrored in the
 * leases table) and is renewed by any traffic; the git, worktree and session
 * lifecycle stays here and in CommandService.
 */
export class WorkstreamTurnSource implements TurnSource {
  readonly surface = "workstream" as const;
  readonly handles = ["workstream"] as const;
  private leases = new Map<string, Lease>();
  private inFlight = new Set<string>();

  constructor(
    private db: Db,
    private store: EventStore,
    private commands: CommandService,
    private repos: RepoManager,
    private apiBaseUrl: string,
    private memory?: MemoryService,
  ) {}

  get activeCount() { return this.leases.size; }
  activeForRuntime(runtimeId: string) { return [...this.leases.values()].filter((lease) => lease.runtimeId === runtimeId).length; }

  /** The runtime holding a run's lease, if this process granted or adopted it. */
  holder(runId: string): string | null {
    return this.leases.get(runId)?.runtimeId ?? null;
  }

  private interruptedEvent(checkpoint: RunCheckpoint, reason: string, recoverable: boolean, leaseKept: boolean): EventInput {
    return {
      type: "run.interrupted",
      payload: {
        runId: checkpoint.runId,
        reason,
        recoverable,
        leaseKept,
        recoveries: checkpoint.recoveries,
        maxRecoveries: MAX_RUN_RECOVERIES,
        branch: checkpoint.branch ?? "",
        worktree: checkpoint.worktreePath ?? "",
        safePoint: safePointOf(checkpoint),
        stepsDone: checkpoint.stepsDone,
        stepsTotal: checkpoint.stepsTotal,
      },
    };
  }

  private resumedEvent(checkpoint: RunCheckpoint, lease: Lease, reason: string): EventInput {
    return {
      type: "run.resumed",
      payload: {
        runId: checkpoint.runId,
        reason,
        runtimeId: lease.runtimeId,
        epoch: lease.epoch,
        recovery: checkpoint.recoveries,
        maxRecoveries: MAX_RUN_RECOVERIES,
        branch: checkpoint.branch ?? "",
        worktree: checkpoint.worktreePath ?? "",
        safePoint: safePointOf(checkpoint),
      },
    };
  }

  /**
   * Record one interruption for this run and show it in the run's own log.
   * Returns the checkpoint plus whether automatic recovery is still allowed.
   */
  private async noteInterruption(run: Row, reason: string, leaseKept = false): Promise<{ checkpoint: RunCheckpoint; recoverable: boolean }> {
    const checkpoint = await recordRunInterruption(this.db, run, reason);
    const recoverable = checkpoint.recoveries < MAX_RUN_RECOVERIES;
    await this.store.append(String(run.workstream_id), [this.interruptedEvent(checkpoint, reason, recoverable, leaseKept)], "system");
    return { checkpoint, recoverable };
  }

  /** The same run waits for another worker: no new task, branch or worktree. */
  private async requeueRun(run: Row): Promise<void> {
    await this.db.rows(
      `update runs set runtime_id = null, error = null, waiting = null, finished_at = null
        where id = $1 and status not in ('completed','failed','cancelled')`,
      [run.id],
    );
  }

  /** Recovery is bounded out: park with the named reason and one explicit resume. */
  private async parkRun(run: Row, checkpoint: RunCheckpoint, reason: string): Promise<void> {
    const parked = parkedReason(checkpoint, reason);
    await this.store.transact(String(run.workstream_id), "system", async (tx, append) => {
      const parking = await tx.one<Row>(
        `update runs set runtime_id = null, error = $2, waiting = null, finished_at = now()
          where id = $1 and status not in ('completed','failed','cancelled') returning id`,
        [run.id, parked],
      );
      if (!parking) return;
      await parkRunCheckpoint(tx, String(run.id), parked);
      append([{ type: "run.stalled", payload: { runId: String(run.id), reason: parked } }]);
    });
  }

  /** Make one run's lease unusable, then resume it or park it. */
  private async interruptLease(run: Row, reason: string): Promise<boolean> {
    await this.db.rows(`update leases set status = 'expired' where run_id = $1 and status = 'active'`, [run.id]);
    this.leases.delete(String(run.id));
    const { checkpoint, recoverable } = await this.noteInterruption(run, reason);
    if (recoverable) await this.requeueRun(run);
    else await this.parkRun(run, checkpoint, reason);
    return recoverable;
  }

  /**
   * The same worker process proved it still owns this lease after the control
   * plane restarted. Record the resume once, on the run that was interrupted.
   */
  private async noteResumed(lease: Lease): Promise<void> {
    const checkpoint = await markRunResumed(this.db, lease.runId);
    if (!checkpoint) return;
    await this.store.append(
      String(lease.workstreamId),
      [this.resumedEvent(checkpoint, lease, `Resumed on the same worker after an interruption; continuing from ${safePointOf(checkpoint, true)}.`)],
      "system",
    );
  }

  private fence(runtimeId: string, msg: LeaseFence): Lease {
    const lease = this.leases.get(msg.runId);
    if (!lease || lease.leaseId !== msg.leaseId || lease.epoch !== msg.epoch || lease.runtimeId !== runtimeId) {
      throw new StaleLeaseError(`stale lease epoch for run ${msg.runId}`);
    }
    // A streaming run is alive even if its heartbeat timer is late; renew on
    // any traffic so a busy worker is not declared dead mid-run.
    lease.expiresAt = Date.now() + WORKSTREAM_LEASE_TTL_MS;
    return lease;
  }

  async onHeartbeat(runtimeId: string, msg: LeaseFence) {
    const lease = this.fence(runtimeId, msg);
    await this.noteResumed(lease);
    await this.db.rows(`update leases set expires_at = now() + interval '60 seconds' where id = $1`, [lease.leaseId]);
    await this.db.rows(`update runtimes set last_seen = now() where id = $1`, [runtimeId]);
  }

  async onEvent(runtimeId: string, msg: LeaseEventMessage) {
    const lease = this.fence(runtimeId, msg);
    await this.noteResumed(lease);
    const reported = msg.event;
    const payload = { runId: msg.runId, ...(reported.payload as Record<string, unknown>) };
    const event = parseEvent({ type: reported.type, payload });
    if (reported.type === "run.started") {
      // The exact base the worker fetched, not the head it expected to start
      // from. A failed fetch sends no started event, so the run keeps null.
      const raw = reported.payload as Record<string, unknown>;
      const baseSha = typeof raw.baseSha === "string" ? raw.baseSha.trim() : "";
      if (/^[0-9a-f]{40,64}$/i.test(baseSha)) {
        await this.db.rows(`update runs set base_sha = $2 where id = $1 and status in ('leased','running')`, [msg.runId, baseSha]);
      }
    }
    const mcpReports = reported.type === "run.progress" ? mcpReportsFrom(reported.payload) : null;
    if (mcpReports) {
      const ws = await this.db.one<Row>(`select project_id from workstreams where id = $1`, [lease.workstreamId]);
      if (ws?.project_id && (await recordProjectMcpReport(this.db, String(ws.project_id), mcpReports))) {
        this.store.bus.emit("message", { kind: "projects" });
      }
    }
    const [stored] = await this.store.append(lease.workstreamId, [event as EventInput], "worker");
    await observeCheckpointEvent(this.db, msg.runId, event as { type: string; payload: Record<string, unknown> }, stored?.seq);
    if (reported.type === "session.started") {
      const session = reported.payload as { sessionId?: string; resumable?: boolean };
      // Persisted here, not derived: it is harness state, and the next run
      // on this workstream needs it before it starts.
      await this.db.rows(
        `insert into sessions (id, run_id, workstream_id, harness_session_id, resumable) values ($1,$2,$3,$4,$5)`,
        [newId("sess"), msg.runId, lease.workstreamId, String(session.sessionId ?? ""), session.resumable !== false],
      );
    }
  }

  /**
   * What a git endpoint token may do, or null. Only a held, unexpired lease's
   * token works, so a lease that completed, expired or was re-granted (a new
   * epoch gets a new token) can no longer fetch or push.
   */
  authorizeGit(token: string, repoId: string): GitGrant | null {
    const now = Date.now();
    for (const lease of this.leases.values()) {
      if (!lease.git || !sameToken(lease.git.token, token)) continue;
      if (lease.git.repoId !== repoId || lease.expiresAt <= now) return null;
      const branchRef = `refs/heads/${lease.git.branch}`;
      return {
        repoId,
        runId: lease.runId,
        branchRef,
        readRefs: [branchRef, ...(lease.git.baseRef ? [lease.git.baseRef] : []), lease.git.pushRef],
        pushRef: lease.git.pushRef,
      };
    }
    return null;
  }

  /**
   * Move the workstream branch to what a git transport worker pushed, before
   * the completion lifecycle reads it. Returns why the work was not taken.
   *
   * The push lands on the lease's own ref, not the branch: the branch is
   * checked out in the control plane's worktree, which git refuses to update
   * by push, and a fast-forward in that worktree keeps its index coherent.
   */
  private async integratePushed(lease: Lease, msg: LeaseCompleteMessage): Promise<string | null> {
    const git = lease.git!;
    const mirror = this.repos.mirrorPath(git.repoId);
    try {
      const reported = msg.headSha?.trim();
      if (!reported || reported === git.headSha) return null;
      const pushed = await this.repos.revParse(mirror, git.pushRef).catch(() => null);
      if (pushed !== reported) {
        return `The worker reported commit ${reported.slice(0, 12)}, but ${git.pushRef} is at ${pushed ? pushed.slice(0, 12) : "nothing"}; the run's work was not integrated.`;
      }
      await this.repos.mergeFastForward(this.repos.homePath(lease.workstreamId), reported);
      return null;
    } catch (err) {
      return `Could not integrate the pushed commit into ${git.branch}: ${err instanceof Error ? err.message : String(err)}`;
    } finally {
      await this.repos.deleteRef(mirror, git.pushRef);
    }
  }

  async onComplete(runtimeId: string, msg: LeaseCompleteMessage): Promise<ChatRef> {
    const lease = this.fence(runtimeId, msg);
    await this.noteResumed(lease);
    // Dropped first: the token stops working before the pushed ref is read.
    this.leases.delete(msg.runId);
    let { status, error } = msg;
    // A forge workspace has no `lease.git`: its commits are already on the forge.
    if (lease.git) {
      const refused = await this.integratePushed(lease, msg);
      if (refused) {
        status = "failed";
        error = error ? `${error}\n${refused}` : refused;
      }
    }
    await this.db.rows(`update leases set status = 'completed' where id = $1`, [lease.leaseId]);
    await this.commands.completeRun(msg.runId, status, msg.summary ?? "", error, msg.usage ?? null, {
      headSha: msg.headSha,
      diffStat: msg.diffStat,
      changedPaths: msg.changedPaths,
      mergesCleanly: msg.mergesCleanly,
      unpushedHead: msg.unpushedHead,
      pushRefused: msg.pushRefused,
    });
    this.store.bus.emit("message", { kind: "runtime" });
    return { surface: "workstream", id: lease.workstreamId };
  }

  private leaseGit(value: unknown): LeaseGitMirror | undefined {
    try {
      const parsed = typeof value === "string" ? JSON.parse(value) : value;
      return parsed && typeof parsed === "object" ? (parsed as LeaseGitMirror) : undefined;
    } catch {
      return undefined;
    }
  }

  async adopt(runtimeId: string, incarnation?: string | null, activeRuns?: string[] | null): Promise<number> {
    // A reconnect can arrive after the socket blipped while the adapters kept
    // working; without this, their next event would be rejected as a stale
    // lease and the work would be thrown away. A process is allowed to adopt
    // only work its own incarnation was granted: a restarted worker has no
    // running children, so adopting for it would strand the run until expiry.
    const inFlight = await this.db.rows<Row>(
      `select l.id as lease_id, l.run_id, l.epoch, l.expires_at, l.git as lease_git,
              l.runtime_incarnation as lease_incarnation, r.*
         from leases l
         join runs r on r.id = l.run_id
        where l.runtime_id = $1 and l.status = 'active'
          and r.status in ('leased','running')`,
      [runtimeId],
    );
    let adopted = 0;
    for (const row of inFlight) {
      const leaseIncarnation = row.lease_incarnation ? String(row.lease_incarnation) : null;
      if (leaseIncarnation && incarnation && leaseIncarnation !== incarnation) {
        await this.interruptLease(row, "the worker restarted while this run was in flight");
        continue;
      }
      // A worker that reports what it is running is the authority: a run it
      // finished while disconnected must be resumed instead of adopted.
      if (activeRuns && !activeRuns.includes(String(row.run_id))) {
        await this.interruptLease(row, "the worker no longer has this run in flight");
        continue;
      }
      if (this.leases.has(String(row.run_id))) continue;
      if (row.expires_at && new Date(row.expires_at).getTime() <= Date.now()) {
        await this.interruptLease(row, "the lease expired while the worker was away");
        continue;
      }
      this.leases.set(String(row.run_id), {
        leaseId: String(row.lease_id),
        runId: String(row.run_id),
        runtimeId,
        workstreamId: String(row.workstream_id),
        epoch: Number(row.epoch),
        expiresAt: Date.now() + WORKSTREAM_LEASE_TTL_MS,
        ...(row.lease_git ? { git: this.leaseGit(row.lease_git) } : {}),
        ...(leaseIncarnation ? { incarnation: leaseIncarnation } : {}),
      });
      adopted += 1;
    }
    return adopted;
  }

  async cancel(turnId: string) {
    const row = await this.db.one<Row>(`select workstream_id from runs where id = $1`, [turnId]);
    if (!row) return null;
    const { result: run } = await this.store.transact(String(row.workstream_id), "user", async (tx, append) => {
      const stopping = await tx.one<Row>(
        `update runs set finished_at = now() where id = $1 and status not in ('completed','failed','cancelled') returning id`,
        [turnId],
      );
      if (stopping) append([{ type: "run.stop.requested", payload: { runId: turnId } }]);
      return stopping;
    });
    if (!run) return null;
    return { runtimeId: this.holder(turnId), released: false };
  }

  /**
   * A platform restart forgets the in-memory leases while the database still
   * says "leased"/"running". Rebuild the leases so the same worker process can
   * adopt them, and record the interruption in each run's log. A lease that
   * has no live row cannot be adopted and is requeued (or parked) now.
   */
  async recover(reason = "the platform restarted while this run was in flight"): Promise<number> {
    const active = await this.db.rows<Row>(
      `select r.*, l.id as lease_id, l.epoch as lease_epoch, l.expires_at as lease_expires_at, l.git as lease_git,
              l.runtime_incarnation as lease_incarnation
         from runs r
         left join leases l on l.id = (
           select id from leases where run_id = r.id and status = 'active' order by created_at desc limit 1
         )
        where r.status in ('leased','running')`,
    );
    let marked = 0;
    for (const run of active) {
      // Idempotent within one process: an already rehydrated lease is this run.
      if (this.leases.has(String(run.id))) continue;
      if (!run.lease_id) {
        await this.interruptLease(run, reason);
        marked += 1;
        continue;
      }
      await this.noteInterruption(run, reason, true);
      await this.db.rows(`update leases set expires_at = now() + interval '60 seconds' where id = $1`, [run.lease_id]);
      const git = run.lease_git ? this.leaseGit(run.lease_git) : undefined;
      this.leases.set(String(run.id), {
        leaseId: String(run.lease_id),
        runId: String(run.id),
        runtimeId: String(run.runtime_id),
        workstreamId: String(run.workstream_id),
        epoch: Number(run.lease_epoch ?? 0),
        expiresAt: Date.now() + WORKSTREAM_LEASE_TTL_MS,
        ...(git ? { git } : {}),
        ...(run.lease_incarnation ? { incarnation: String(run.lease_incarnation) } : {}),
      });
      marked += 1;
    }
    if (marked > 0) this.store.bus.emit("message", { kind: "runtime" });
    return marked;
  }

  async expire(): Promise<EndedTurn[]> {
    const ended: EndedTurn[] = [];
    // A run paused on a usage limit continues here once the limit has reset, on the dispatcher's own tick.
    if (await this.commands.continuePausedRuns?.()) this.store.bus.emit("message", { kind: "runtime" });
    if (this.leases.size === 0) return ended;
    const now = Date.now();
    for (const [runId, lease] of [...this.leases.entries()]) {
      if (lease.expiresAt > now) continue;
      this.leases.delete(runId);
      const run = await this.db.one<Row>(`select * from runs where id = $1`, [runId]);
      if (!run || run.status === "completed" || run.status === "failed" || run.status === "cancelled") continue;
      await this.db.rows(`update leases set status = 'expired' where id = $1`, [lease.leaseId]);
      await this.interruptLease(run, "lease expired — worker stopped heartbeating");
      ended.push({ runtimeId: lease.runtimeId, ref: { surface: "workstream", id: String(run.workstream_id) } });
      this.store.bus.emit("message", { kind: "runtime" });
    }
    return ended;
  }

  /** Let a run's in-memory lease lapse on the next pass; for tests that cannot wait a minute. */
  expireNow(runId: string) {
    const lease = this.leases.get(runId);
    if (lease) lease.expiresAt = 0;
  }

  /** Forget the in-memory leases, the way a fresh API process starts (tests). */
  forgetLeases() {
    this.leases.clear();
  }

  async claimNext(runtimeId: string, adapters: string[], options: ClaimOptions = { transport: "shared" }): Promise<LeaseGrant | null> {
    // One run per workstream: two runs on the same branch would race the
    // fast-forward back into the workstream home, and the later one would review
    // a tree the other is still writing.
    const candidates = await this.db.rows<Row>(
      `select r.*, w.branch as ws_branch, w.base_branch as ws_base, w.id as ws_id,
              w.repo_id as ws_repo_id, w.repo_ready, w.workspace_mode, w.unpushed_runtime_id, w.unpushed_refused,
              w.project_task_id as ws_project_task_id, t.title as task_title,
              t.objective as task_objective, t.risk as task_risk, t.routing as task_routing
         from runs r
         join workstreams w on w.id = r.workstream_id
         join tasks t on t.id = r.task_id
        where r.status in ('queued','recovering')
        order by r.created_at asc
        limit 50`,
    );
    if (candidates.length === 0) return null;
    const busy = new Set(
      (await this.db.rows<Row>(`select distinct workstream_id from runs where status in ('leased','running')`)).map(
        (row) => String(row.workstream_id),
      ),
    );
    const forgeAccess = new Map<string, Promise<{ provider: boolean; credential: boolean }>>();
    for (const run of candidates) {
      if (this.inFlight.has(run.id) || this.leases.has(run.id)) continue;
      if (busy.has(String(run.workstream_id))) continue;
      if (adapters.length > 0 && !adapters.includes(run.adapter)) continue;
      if (run.status === "recovering") {
        const checkpoint = await readRunCheckpoint(this.db, String(run.id));
        if (checkpoint && checkpoint.recoveries >= MAX_RUN_RECOVERIES) {
          if (checkpoint.parkedReason === null) await this.parkRun(run, checkpoint, "automatic recovery is exhausted");
          continue;
        }
      }
      // Reserve the run before the first await: two dispatch passes must never
      // both validate and grant the same candidate.
      this.inFlight.add(run.id);
      try {
        // A profile credential only travels to an approved runtime whose vault
        // wrap matches its key. When this runtime cannot open it, leave the run
        // queued for another runtime instead of failing it here.
        const holder = run.unpushed_runtime_id ? String(run.unpushed_runtime_id) : null;
        if (decideUnpushedClaim(holder, runtimeId) === "wait") {
          const computer = await this.db.one<Row>(`select name, status from runtimes where id = $1`, [holder]);
          await this.noteWaiting(run, unpushedWaitReason(String(computer?.name ?? holder), computer?.status === "online"));
          continue;
        }
        if (holder && run.unpushed_refused) {
          const computer = await this.db.one<Row>(`select name from runtimes where id = $1`, [holder]);
          await this.noteWaiting(run, unpushedRefusedWaitReason(String(computer?.name ?? holder), run.unpushed_refused));
          continue;
        }
        const profileId = run.profile_id ? String(run.profile_id) : null;
        const resolved = await leaseCredentialFor(this.db, runtimeId, profileId);
        if (!resolved.ok) continue;
        const repoId = run.ws_repo_id ? String(run.ws_repo_id) : "";
        if (repoId && options.transport === "git" && !(await this.canOpenProjectFiles(runtimeId, repoId))) {
          await this.noteWaiting(run, PROJECT_VAULT_WAIT);
          continue;
        }
        if (repoId && !forgeAccess.has(repoId)) forgeAccess.set(repoId, this.forgeAccess(runtimeId, repoId, options));
        const forge = (await forgeAccess.get(repoId)) ?? { provider: false, credential: false };
        const claim = decideWorkspaceClaim({
          fixed: fixedWorkspaceMode(run),
          transport: options.transport,
          forgeWorkspace: options.forgeWorkspace === true,
          forgeProvider: forge.provider,
          forgeCredential: forge.credential,
        });
        if ("skip" in claim) {
          await this.noteWaiting(run, options.fleet?.[claim.skip] ? null : workspaceWaitReason(claim.skip));
          continue;
        }
        const workstreamId = String(run.workstream_id);
        await this.store.appendIf(workstreamId, [{ type: "workstream.workspace.chosen", payload: { mode: claim.mode } }], "system", async (tx) => {
          const current = await tx.one<Row>(`select workspace_mode from workstreams where id = $1`, [workstreamId]);
          return current?.workspace_mode == null;
        });
        if (claim.mode === "mirror" && run.repo_ready !== true) {
          // Cloning can take minutes: the run stays queued and the hub is woken when the mirror is ready.
          void this.commands.prepareWorkstream?.(String(run.workstream_id));
          continue;
        }
        busy.add(String(run.workstream_id));
        return await this.grant(runtimeId, run, options, resolved.credential, claim.mode);
      } catch (err) {
        this.leases.delete(run.id);
        const error = err instanceof Error ? err.message : String(err);
        // A design-gated run without its design is a named state, not a lease fault.
        if (err instanceof DesignMissingError) await failUnleasedRun(this.db, this.store, run, error, error, err.code);
        else await failUnleasedRun(this.db, this.store, run, error, `lease failed: ${error}`);
      } finally {
        this.inFlight.delete(run.id);
      }
    }
    return null;
  }

  /** Record why a queued run cannot be leased (null: it can again), and tell its chat when that is news. */
  private async noteWaiting(run: Row, reason: string | null): Promise<void> {
    const changed = await this.db.one<Row>(
      `update runs set waiting = $2 where id = $1 and status = 'queued' and waiting is distinct from $2 returning id`,
      [run.id, reason],
    );
    if (changed) this.store.bus.emit("message", { kind: "chat", surface: "workstream", id: String(run.workstream_id) });
  }

  /** False when the repository has vault files this runtime could not decrypt. */
  private async canOpenProjectFiles(runtimeId: string, repoId: string): Promise<boolean> {
    const stored = await this.db.one<Row>(`select 1 as present from project_vault_files where repo_id = $1 limit 1`, [repoId]);
    return !stored || (await runtimeVaultAccess(this.db, runtimeId)).ok;
  }

  /** Whether a runtime that pushes to forges could work on this repository from its forge. */
  private async forgeAccess(runtimeId: string, repoId: string, options: ClaimOptions): Promise<{ provider: boolean; credential: boolean }> {
    if (options.transport !== "git" || !options.forgeWorkspace) return { provider: false, credential: false };
    const repo = await this.db.one<Row>(`select remote_url, provider from repos where id = $1`, [repoId]);
    const forge = await this.forgeRemote(runtimeId, repo?.remote_url);
    if (!forge) return { provider: false, credential: false };
    const provider = await providerForRemote(forge.url, repo?.provider ?? null);
    return { provider: provider.id !== "local", credential: forge.access !== null };
  }

  /**
   * The title of the workstream's previous attempt when it ended without
   * finishing on its own terms — stalled (restart, expired lease), failed or
   * stopped by the user — so its leftovers are worth keeping; null otherwise.
   * Stopping an agent never throws its uncommitted or untracked work away. A conflict fix is
   * excluded: its leftovers may be a half-resolved merge.
   */
  private async interruptedAttempt(workstreamId: string, runId: string): Promise<string | null> {
    const previous = await this.db.one<Row>(
      `select r.status, r.mode, t.title
         from runs r
         join tasks t on t.id = r.task_id
        where r.workstream_id = $1 and r.id <> $2 and r.status not in ('queued','leased','running')
          -- A run that ended before any worker leased it (cancelled in the
          -- queue) touched no checkout, so it must not hide the leftovers of
          -- the attempt that did.
          and (r.started_at is not null or r.runtime_id is not null or r.status = 'stalled')
        order by r.created_at desc
        limit 1`,
      [workstreamId, runId],
    );
    if (!previous || previous.mode === "conflict_fix") return null;
    if (previous.status !== "stalled" && previous.status !== "failed" && previous.status !== "cancelled") return null;
    return String(previous.title ?? "previous attempt");
  }

  /**
   * A queued run waited for a worker: its harness may have been unassigned or
   * its account deleted since it was sent. Refuse it before touching the worktree.
   */
  private async assertStillRunnable(run: Row) {
    const project = await this.db.one<Row>(
      `select p.configuration from workstreams w join projects p on p.id = w.project_id where w.id = $1`,
      [run.workstream_id],
    );
    const configuration = await effectiveConfiguration(this.db, project?.configuration);
    const access = await checkHarnessAccess(
      HARNESS_SPECS.workstream,
      projectHarnessPolicy(configuration),
      { adapter: String(run.adapter), profileId: run.profile_id ? String(run.profile_id) : null },
      (id) => profilePayload(this.db, id),
      await configuredAccounts(this.db),
    );
    if ("error" in access) throw new Error(access.error);
    // The lease delivers the run's own account, so a run queued without one cannot take another's here.
    if (!run.profile_id && access.profileId) throw new Error(queuedWithoutAccount(String(run.adapter)));
    if (access.sandboxRequested && !openShellAvailable(await this.db.rows<Row>(`select capabilities from runtimes where status = 'online'`))) {
      throw new Error(OPENSHELL_UNAVAILABLE);
    }
  }

  /**
   * The `git` block for a worker that cannot see the mirror: the branch tip it
   * starts from, the base it may merge, and a ref of its own to push to.
   */
  private async gitLease(runtimeId: string, run: Row, repo: Row, branch: string, keep: string | undefined): Promise<LeaseGitMirror> {
    const mirror = this.repos.mirrorPath(String(repo.id));
    const baseBranch = String(run.ws_base ?? "main");
    // A conflict fix merges the latest base. A git worker fetches it from the
    // forge itself; the mirror is refreshed too, for the worker that falls back
    // to it and for the merge check that reads the mirror afterwards.
    if (run.mode === "conflict_fix" && repo.remote_url) {
      await this.repos.fetchBase(mirror, String(repo.remote_url), baseBranch).catch(() => undefined);
    }
    const candidates = [baseRefFor(repo.remote_url, baseBranch), `refs/heads/${baseBranch}`];
    let baseRef: string | null = null;
    for (const ref of candidates) {
      if (await this.repos.hasRef(mirror, ref)) {
        baseRef = ref;
        break;
      }
    }
    const pushRef = `refs/autopilot/runs/${run.id}`;
    await this.repos.deleteRef(mirror, pushRef);
    const forge = await this.forgeRemote(runtimeId, repo.remote_url);
    const localSeed = await localSeedFor(this.db, runtimeId, String(repo.id));
    return {
      url: `/api/git/${repo.id}.git`,
      repoId: String(repo.id),
      branch,
      headSha: await this.repos.revParse(mirror, `refs/heads/${branch}`),
      baseRef,
      pushRef,
      token: randomUUID(),
      ...(forge ? { forge } : {}),
      ...(localSeed ? { localSeed } : {}),
      ...(keep ? { keep } : {}),
    };
  }

  /** The `git` block of a forge workspace. A missing credential fails the lease: no mirror holds the branch to fall back to. */
  private async forgeLease(
    runtimeId: string,
    run: Row,
    repo: Row,
    branch: string,
    expectedHead: string | null,
    keep: string | undefined,
  ): Promise<LeaseGitForgeWorkspace> {
    const forge = await this.forgeRemote(runtimeId, repo.remote_url);
    if (!forge?.access) {
      const provider = await providerForRemote(repo.remote_url ?? null, repo.provider ?? null);
      throw new Error(
        `${branch} lives on ${provider.label}, and the control plane has no ${provider.label} credential it can hand this computer for ${repo.remote_url}. ` +
          `Connect ${provider.label} with an account that can push to the repository, check the computer is approved, then retry.`,
      );
    }
    const localSeed = await localSeedFor(this.db, runtimeId, String(repo.id));
    return {
      mode: "forge",
      repoId: String(repo.id),
      branch,
      baseBranch: String(run.ws_base ?? "main"),
      expectedHead,
      forge,
      ...(localSeed ? { localSeed } : {}),
      ...(keep ? { keep } : {}),
    };
  }

  /**
   * The repository's forge remote, or null when it has no network remote.
   *
   * The forge's git credential (for GitHub, the token the app's GitHub
   * connection or the environment provides) is sealed to the runtime's
   * approved public key: only that machine can open it, and it never crosses
   * the connection in the clear. `access` is null without a key or a
   * credential; a mirror lease then still tries the forge, which works for a
   * public repository, and falls back to the control plane.
   */
  private async forgeRemote(runtimeId: string, remoteUrl: unknown): Promise<LeaseGitForge | null> {
    const url = typeof remoteUrl === "string" ? remoteUrl.trim() : "";
    if (!url || !remoteHost(url)) return null;
    const runtime = await this.db.one<Row>(`select public_key from runtimes where id = $1`, [runtimeId]);
    return { url, access: await sealedForgeAccess(url, runtime?.public_key ? String(runtime.public_key) : null), refreshUrl: FORGE_ACCESS_PATH };
  }

  private async grant(
    runtimeId: string,
    run: Row,
    options: ClaimOptions,
    credential: LeaseGrant["credential"] = null,
    mode: WorkspaceMode = "mirror",
  ): Promise<LeaseGrant> {
    await this.assertStillRunnable(run);
    const wsId = run.workstream_id;
    // Every run in a workstream works in that workstream's own worktree, on its
    // branch. Harnesses key their sessions by working directory — DSH refuses to
    // resume "a session recorded in <other path>" — so a per-run worktree makes
    // continuation impossible. Runs on one workstream are already serialised, so
    // there is nothing to isolate by directory; the branch remains the unit.
    const branch = run.ws_branch;
    const checkpoint = await readRunCheckpoint(this.db, String(run.id));
    // A recovered run is the same run leased again: keep its branch and
    // worktree, keep what it already wrote, and say so in its own log.
    const recovered = Boolean(
      checkpoint &&
        checkpoint.lastInterruptedAt &&
        (!checkpoint.lastResumedAt || Date.parse(checkpoint.lastResumedAt) < Date.parse(checkpoint.lastInterruptedAt)),
    );

    let worktreePath: string | null = null;
    let baseSha: string | null = null;
    let runBaseSha: string | null = null;
    let headSha: string | null = null;
    let repoRow: Row | null = null;
    let keep: string | undefined;
    const project = await this.db.one<Row>(`select * from workstreams where id = $1`, [wsId]);
    if (project?.repo_id) {
      const repo = await this.db.one<Row>(`select * from repos where id = $1`, [project.repo_id]);
      if (repo) {
        repoRow = repo;
        // Start each turn from the branch tip. An attempt that was interrupted
        // (platform restart, lost worker, harness failure) keeps what it wrote:
        // its uncommitted work is committed onto the branch first, so a retry
        // or a resumed session continues from it rather than finding it gone.
        // A stopped attempt keeps its work the same way.
        const interrupted = await this.interruptedAttempt(wsId, String(run.id));
        keep = recovered
          ? `Interrupted: ${String(run.task_title ?? "previous attempt")}`.slice(0, 120)
          : interrupted
            ? `Interrupted: ${interrupted}`.slice(0, 120)
            : undefined;
        if (mode === "forge") {
          // The head the workstream last recorded is what the forge branch
          // must contain; the actual base commit arrives with the worker's
          // `run.started`, after it has fetched it.
          baseSha = project.head_sha ? String(project.head_sha) : null;
          runBaseSha = recovered && run.base_sha ? String(run.base_sha) : null;
          headSha = baseSha;
        } else {
          const repoPath = repo.mirror_path;
          const baseBranch = String(run.ws_base ?? "main");
          // A shared run must start on a fresh origin/<base>, never on
          // whatever the mirror's tracking ref held when the workstream was
          // created. A git worker also fetches it itself and reports the sha.
          if (repo.remote_url) {
            try {
              baseSha = (await this.repos.fetchBase(repoPath, String(repo.remote_url), baseBranch)).sha;
            } catch (err) {
              const detail = err instanceof Error ? err.message.split("\n").slice(-3).join(" ") : String(err);
              if (options.transport !== "git") {
                throw new Error(
                  `Could not fetch the latest ${baseBranch} for ${repo.name}: ${detail}. The run did not start from a stale base.`,
                );
              }
              const tracking = baseRefFor(String(repo.remote_url), baseBranch);
              baseSha = await this.repos.revParse(repoPath, (await this.repos.hasRef(repoPath, tracking)) ? tracking : run.ws_branch);
            }
          } else {
            baseSha = await this.repos.revParse(repoPath, baseRefFor(null, baseBranch));
          }
          runBaseSha = recovered && run.base_sha ? String(run.base_sha) : baseSha;
          worktreePath = this.repos.homePath(wsId);
          await this.repos.resetTo(repoPath, worktreePath, run.ws_branch, keep);
          headSha = await this.repos.revParse(repoPath, run.ws_branch).catch(() => baseSha);
          // One worktree per run: a resumed lease updates the row it already
          // has instead of placing a second checkout on the same branch.
          const existing = await this.db.one<Row>(`select id from worktrees where run_id = $1 order by created_at asc limit 1`, [run.id]);
          if (existing) {
            await this.db.rows(`update worktrees set path = $2, branch = $3, base_ref = $4, status = 'active' where id = $1`, [
              existing.id,
              worktreePath,
              branch,
              runBaseSha ?? baseSha,
            ]);
          } else {
            await this.db.rows(`insert into worktrees (id, workstream_id, run_id, path, branch, base_ref) values ($1,$2,$3,$4,$5,$6)`, [
              newId("wt"),
              wsId,
              run.id,
              worktreePath,
              branch,
              runBaseSha ?? baseSha,
            ]);
          }
        }
      }
    }

    let gitLease: LeaseGit | undefined;
    if (mode === "forge" && repoRow) gitLease = await this.forgeLease(runtimeId, run, repoRow, branch, baseSha, keep);
    else if (options.transport === "git" && repoRow && worktreePath) gitLease = await this.gitLease(runtimeId, run, repoRow, branch, keep);
    // A shared checkout still needs the forge credential for the run's own
    // `git fetch`/`git ls-remote`; a git lease already carries it in `git`.
    const sharedForge =
      !gitLease && mode !== "forge" && repoRow?.remote_url
        ? await this.forgeRemote(runtimeId, repoRow.remote_url)
        : null;
    // Only a worker with its own checkout restores them and guards its push; `claimNext` checked it can open the vault.
    const projectFiles = gitLease && repoRow ? await leaseProjectFiles(this.db, String(repoRow.id)) : [];
    const mcpRuntime = await this.db.one<Row>(`select public_key from runtimes where id = $1`, [runtimeId]);
    const mcp = await leaseProjectMcp(
      this.db,
      project?.project_id ? String(project.project_id) : null,
      projectMcpAgent("workstream", String(run.adapter)),
      mcpRuntime?.public_key ? String(mcpRuntime.public_key) : null,
    );

    // A run-scoped tool token authorises exactly this lease. The image tool is
    // always available — a local repository can still produce a screenshot —
    // while the PR tool is advertised only when there is a real review remote,
    // so the prompt never promises an action the repository cannot support.
    const toolToken = randomUUID();
    let openChangeUrl: string | null = null;
    if (repoRow?.remote_url) {
      const provider = await providerForRemote(repoRow.remote_url, repoRow.provider ?? null);
      if (provider.id !== "local") openChangeUrl = `${this.apiBaseUrl}/api/agent/tools/open-change`;
    }
    const tools: AgentToolAccess = {
      openChangeUrl,
      imageUrl: `${this.apiBaseUrl}/api/agent/tools/attach-image`,
      memoryUrl: `${this.apiBaseUrl}/api/agent/tools/memory-candidate`,
      approvalUrl: `${this.apiBaseUrl}${TOOL_APPROVAL_PATH}`,
      token: toolToken,
    };
    // The project's settings decide which tools apply (the virtual desktop) and how the run is billed.
    const projectConfigRow = await this.db.one<Row>(
      `select p.configuration from workstreams w join projects p on p.id = w.project_id where w.id = $1`,
      [wsId],
    );
    const projectConfiguration = await effectiveConfiguration(this.db, projectConfigRow?.configuration);
    const virtualDesktop = projectVirtualDesktop(projectConfiguration);
    // A project with another repository lets the agent move there when this
    // checkout turns out to be the wrong one; a conflict-fix run repairs this
    // branch and never moves.
    const projectRepoList = project?.project_id ? await projectRepos(this.db, String(project.project_id)) : [];
    const switchable = run.mode !== "conflict_fix" && !project?.pr_url && repoSwitchOffered(projectRepoList, project?.repo_id);
    // The shared library is the authority on which of these endpoints a run may
    // use. A revoked grant is absent; a granted tool whose endpoint does not
    // apply to this repository (no review remote) stays out of the lease.
    const resolvedTools = await resolveLeaseToolGrants(this.db, {
      projectId: String(project?.project_id ?? ""),
      role: "engineering",
      apiBaseUrl: this.apiBaseUrl,
      endpoints: {
        "pr.open": tools.openChangeUrl,
        "image.add": tools.imageUrl,
        "memory.propose": tools.memoryUrl,
        "discovery.record": `${this.apiBaseUrl}/api/agent/tools/discovery`,
        "playbook.record": `${this.apiBaseUrl}/api/agent/tools/playbook`,
        "repo.switch": switchable ? `${this.apiBaseUrl}/api/agent/tools/repo-switch` : null,
        investigate: `${this.apiBaseUrl}/api/agent/tools/investigate`,
        "workstream.status": `${this.apiBaseUrl}/api/agent/tools/status`,
        // Opt-in per project: without it the run has no desktop tool and tests as before.
        desktop: virtualDesktop.enabled ? `${this.apiBaseUrl}/api/agent/tools/desktop` : null,
      },
    });
    // The prompt is built from the advertised URLs, so a revoked tool must not
    // leave a stale endpoint behind. The harness then sees only granted verbs.
    const granted = new Set(resolvedTools.grants.map((grant) => grant.id));
    const agentTools: AgentToolAccess = {
      ...tools,
      openChangeUrl: granted.has("pr.open") ? tools.openChangeUrl : null,
      imageUrl: granted.has("image.add") ? tools.imageUrl : "",
      memoryUrl: granted.has("memory.propose") ? tools.memoryUrl : undefined,
    };

    // Resume only a session this workstream produced with the same adapter: a
    // session from another harness or another branch would be worse than a cold
    // start, because the agent would reason about a conversation that is not
    // this work. A harness keeps its sessions on the computer that ran them,
    // so only one this runtime recorded can be resumed here.
    const resumeSessionId = await resumeHarnessSession(this.db, String(wsId), String(run.adapter), runtimeId);

    const profile = run.profile_id ? await profilePayload(this.db, run.profile_id) : null;

    // Billing is decided before the lease exists, so nothing spends before the
    // run states whether it draws on the subscription or API credits. A
    // subscription choice with no healthy broker account fails here; it never
    // falls back to credits.
    const resolvedBilling = await resolveBilling(this.db, {
      adapter: run.adapter,
      profileId: run.profile_id ? String(run.profile_id) : null,
      profileSettings: profile?.settings,
      projectConfiguration,
    });
    if (!resolvedBilling.ok) {
      // Record the requested mode even though the run fails before a lease:
      // the error and the label must agree about why nothing was spent.
      const source = profileBillingMode(profile?.settings)
        ? "profile"
        : projectBillingMode(projectConfiguration)
          ? "project"
          : "default";
      await this.db.rows(
        `update runs set billing_mode = 'subscription', billing_label = 'Subscription usage', billing_source = $2 where id = $1`,
        [run.id, source],
      );
      throw new Error(resolvedBilling.error);
    }
    const { billing, account: brokerAccount } = resolvedBilling;

    // Attachments are part of the work, not UI decoration: the worker needs the
    // bytes to materialise them for the harness.
    // A follow-up keeps the images the work started from, not only its own.
    const attachmentIds = await runInputAttachmentIds(this.db, String(run.task_id));
    const attachmentPayloadList = await attachmentPayloads(this.db, attachmentIds);
    const attachments = attachmentPayloadList.map((attachment) => ({
      id: attachment.id,
      name: attachment.name,
      mimeType: attachment.mimeType,
      size: Number(attachment.size),
      data: attachment.data,
    }));
    // A reference whose bytes cannot be read is still part of what the run was
    // withheld: record it explicitly instead of dropping it from the snapshot.
    const attachmentMeta = await attachmentMetadata(this.db, attachmentIds);
    const metaById = new Map(attachmentMeta.map((attachment) => [attachment.id, attachment]));
    const payloadIds = new Set(attachmentPayloadList.map((attachment) => attachment.id));
    const attachmentSnapshot = attachmentIds.map((id) => {
      const meta = metaById.get(id);
      const readable = payloadIds.has(id);
      return {
        id,
        name: meta?.name ?? `attachment ${id}`,
        mimeType: meta?.mimeType ?? "application/octet-stream",
        size: meta?.size ?? 0,
        readable,
        reason: readable ? null : "The stored bytes could not be read when this run started.",
      };
    });

    // Captured before the design handoff, so a run stopped for a missing
    // design still records the ticket it was given.
    const ticket = await captureRunTaskSnapshot(this.db, {
      runId: String(run.id),
      projectTaskId: run.ws_project_task_id ?? null,
      attachments: attachmentSnapshot,
    });
    // A ticket with an approved design carries a reference to the one pinned
    // artifact, materialised in the worktree the harness already reads. A
    // broken reference throws here, before a lease exists, so the run fails
    // with that message instead of the worker guessing at a draft.
    const task = await buildWorkerKickoffTask(
      this.db,
      run.ws_project_task_id ?? null,
      worktreePath,
      {
        title: run.task_title,
        objective: run.task_objective,
        risk: run.task_risk,
        attachments,
      },
      { includeBody: Boolean(gitLease) },
    );
    // The ticket itself, as captured for this run: the objective may only say
    // to deliver it, or be a continued workstream's transcript.
    task.objective += ticketBriefPrompt(ticket, task.objective);
    // The project's own instructions (toolchains, how to run, test and
    // screenshot it, and its rules) reach every engineering run.
    const playbook = projectPlaybook(projectConfiguration);
    const setupCommand = playbook.setup ?? null;
    task.objective += playbookPrompt(playbook, playbookRecords(projectConfiguration));
    task.objective += await runKickoffBrief(this.db, String(wsId), String(run.id), { statusTool: granted.has("workstream.status") });
    // Recording is offered only to a run that can do it.
    if (granted.has("playbook.record")) task.objective += playbookRecordPrompt(playbook);
    if (granted.has("repo.switch")) task.objective += repoSwitchPrompt(projectRepoList, project?.repo_id);
    if (granted.has("investigate")) task.objective += investigatePrompt();
    if (granted.has("desktop")) task.objective += desktopPrompt(virtualDesktop.kind);
    // A second report of the same failure starts with an investigation run,
    // which needs the investigate tool; the run after it is briefed with the
    // note. Without the tool the ticket runs as any other.
    const investigation = granted.has("investigate")
      ? await prepareInvestigationRun(this.db, run.ws_project_task_id ?? null, String(wsId))
      : { kind: "none" as const, prompt: "" };
    task.objective += investigation.prompt;
    // An engineering ticket starts with discovery: the agent inspects before it
    // implements and records the result on the ticket. A tool the library
    // revoked is not offered, and the ticket then gets no discovery step.
    // The investigation run has none: it changes nothing.
    if (granted.has("discovery.record") && investigation.kind !== "investigate") {
      // The brief carries the user's constraints, which discovery's options are marked against.
      const discovery = await prepareDiscoveryRun(this.db, run.ws_project_task_id ?? null, String(wsId), String(task.objective ?? ""));
      task.objective += discovery.prompt;
      // A run told that a decision waits shows it on its workstream too.
      if (discovery.attention) {
        await this.store.append(String(wsId), [{ type: "discovery.recorded", payload: { ...discovery.attention } }], "system");
      }
      if (discovery.supersededWorkstreamId) {
        await this.store.append(
          discovery.supersededWorkstreamId,
          [{ type: "attention.resolved", payload: { dedupeKey: `discovery:${run.ws_project_task_id}` } }],
          "system",
        );
      }
    }
    // The memory snapshot is taken once, before the harness starts. A retry
    // reusing this run gets the same starting note, not a later correction.
    if (this.memory && project?.project_id) {
      const query = `${run.task_title}\n${run.task_objective ?? ""}`.slice(0, 400);
      const selected = await this.memory.selectForTask(String(project.project_id), query, "worker");
      const snapshot = await this.memory.getOrCreateInjection({
        projectId: String(project.project_id),
        subjectKind: "worker_run",
        subjectId: String(run.id),
        surface: "workstream",
        query,
        selection: selected.selection,
      });
      task.objective = [task.objective, "", snapshot.note].filter(Boolean).join("\n");
    }

    const chat = leaseChat("workstream", {
      conflictFix: run.mode === "conflict_fix",
      tools: agentTools,
      toolGrants: resolvedTools.grants,
      instructions: resolvedTools.instructions,
    });

    const epochRow = await this.db.one<Row>(`select coalesce(max(epoch),0)::int as e from leases where run_id = $1`, [run.id]);
    const epoch = Number(epochRow?.e ?? 0) + 1;
    const leaseId = newId("lease");

    const leaseState: Lease = {
      leaseId,
      runId: run.id,
      runtimeId,
      workstreamId: wsId,
      epoch,
      expiresAt: Date.now() + WORKSTREAM_LEASE_TTL_MS,
      ...(gitLease && gitLease.mode !== "forge" ? { git: gitLease } : {}),
      ...(options.incarnation ? { incarnation: options.incarnation } : {}),
    };
    this.leases.set(run.id, leaseState);

    await this.db.rows(
      `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token, runtime_incarnation, git)
       values ($1,$2,$3,$4, now() + interval '30 seconds', $5, $6, $7::jsonb)`,
      [
        leaseId,
        run.id,
        runtimeId,
        epoch,
        toolToken,
        options.incarnation ?? null,
        gitLease && gitLease.mode !== "forge" ? JSON.stringify(gitLease) : null,
      ],
    );
    // The mint capability is bound to this lease. A credits run gets none.
    const brokerCapability = await issueBrokerCapability(this.db, {
      leaseId,
      billing,
      account: brokerAccount,
    });
    // Pin the definition versions this lease was issued with. A later library
    // edit changes the library, not this run.
    await pinLeaseTools(this.db, leaseId, resolvedTools);
    // Record what this run was given, once, before the worker can start. The
    // same resolved material the lease carries is stored here; losing the
    // record fails the lease rather than running unaccounted for.
    const repoProvider = repoRow
      ? await providerForRemote(repoRow.remote_url ?? null, repoRow.provider ?? null)
      : null;
    await captureRunContextSnapshot(this.db, {
      runId: String(run.id),
      projectId: String(project?.project_id ?? ""),
      configuration: projectConfiguration,
      task,
      promptParts: chat.promptParts,
      tools: resolvedTools,
      attachments: attachmentSnapshot,
      design: task.design ?? null,
      adapter: String(run.adapter),
      model: run.model == null ? null : String(run.model),
      profileId: run.profile_id == null ? null : String(run.profile_id),
      runtimeId,
      resumeSession: Boolean(resumeSessionId),
      conflictFix: run.mode === "conflict_fix",
      billing,
      credential,
      broker: brokerCapability,
      repository: {
        repo: repoRow,
        providerId: repoProvider?.id ?? null,
        providerLabel: repoProvider?.label ?? null,
        branch,
        baseBranch: String(run.ws_base ?? "main"),
        baseSha: runBaseSha ?? (mode === "forge" ? null : baseSha),
        mode: mode === "forge" ? "forge" : options.transport === "git" ? "git" : "shared",
        // A push grant exists only when the worker holds a git lease (mirror or
        // forge). A shared checkout is committed and pushed by the platform.
        push: Boolean(repoRow) && Boolean(gitLease),
        openChangeRequest: granted.has("pr.open"),
        forgeCredential: Boolean(gitLease?.forge?.access ?? sharedForge?.access ?? null),
      },
    });
    await this.db.rows(
      `update runs set runtime_id = $2, branch = $3, worktree_path = $4, base_sha = $5,
              billing_mode = $6, billing_label = $7, billing_source = $8, broker_account_id = $9,
              started_at = coalesce(started_at, now()), finished_at = null, waiting = null, error = null
        where id = $1`,
      [
        run.id,
        runtimeId,
        branch,
        worktreePath,
        runBaseSha ?? (mode === "forge" ? null : baseSha),
        billing.mode,
        billing.label,
        billing.source,
        billing.accountId,
      ],
    );

    const saved = await saveRunCheckpoint(this.db, {
      runId: String(run.id),
      workstreamId: String(wsId),
      branch,
      worktreePath,
      baseSha: runBaseSha ?? baseSha,
      headSha,
      resumeSessionId,
    });
    const leaseEvents: EventInput[] = [
      {
        type: "run.leased",
        payload: {
          runId: run.id,
          runtimeId,
          epoch,
          branch,
          worktree: worktreePath ?? "",
        },
      },
    ];
    const recoveredCheckpoint = recovered ? await recordRunRecovery(this.db, String(run.id)) : null;
    if (recovered && recoveredCheckpoint) {
      leaseEvents.push(
        this.resumedEvent(
          recoveredCheckpoint,
          leaseState,
          `Resumed after an interruption; continuing from ${safePointOf(saved)}.`,
        ),
      );
    }
    await this.store.append(wsId, leaseEvents, "system");

    return {
      type: "lease",
      leaseId,
      epoch,
      runId: run.id,
      workstreamId: wsId,
      adapter: run.adapter,
      model: run.model ?? "",
      task,
      ...(setupCommand ? { setup: setupCommand } : {}),
      tools: agentTools,
      resumeSessionId,
      chat,
      // Conflict-resolution runs get one narrow Git exception in their prompt.
      conflictFix: run.mode === "conflict_fix",
      // Config travels with the lease, not the run row: the worker materialises
      // it fresh for every attempt.
      profile: profile
        ? {
            configDirEnv: profile.configDirEnv,
            subdir: profile.subdir,
            files: profile.files,
            settings: profile.settings ?? {},
            // The worker reads the account's sign-in from here; without it a
            // profile run falls back to the machine's default login.
            sourcePath: profile.sourcePath,
          }
        : null,
      // Ciphertext only: the worker unwraps the vault key it received at hello
      // and decrypts this for the harness child process alone. A subscription
      // run deliberately carries no API-key credential: the broker token is the
      // only authority, so an ambient key cannot switch the run to credits.
      credential: billing.mode === "subscription" ? null : (credential ?? null),
      billing,
      ...(brokerCapability ? { broker: brokerCapability } : {}),
      ...(gitLease ? { git: gitLease } : {}),
      ...(projectFiles.length ? { projectFiles } : {}),
      ...(mcp ? { mcp } : {}),
      workspace: {
        path: worktreePath ?? "",
        ...(options.transport === "git" ? { transport: "git" as const } : {}),
        ...(sharedForge ? { forge: sharedForge } : {}),
        branch,
        baseRef: run.ws_branch,
        baseBranch: run.ws_base ?? "main",
        repoPath: worktreePath ? this.repos.mirrorPath(project!.repo_id) : "",
      },
    };
  }
}
