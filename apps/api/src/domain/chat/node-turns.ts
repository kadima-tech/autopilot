import path from "node:path";
import {
  NodeTurnResultSchema,
  leaseChat,
  projectHarnessAccount,
  projectHarnessPolicy,
  type NodeTurnResult,
} from "@autopilot/contracts";
import type { NodeTurnRequest } from "@autopilot/plugin-api";
import type { Db } from "../../db";
import { effectiveConfiguration } from "../app-settings";
import { configuredAccounts } from "../accounts";
import { billChatTurn } from "../credential-broker";
import { credentialUnavailableReason, leaseCredentialFor } from "../harness-credentials";
import { projectMcpAgent } from "@autopilot/contracts";
import { leaseProjectMcp } from "../project-mcps";
import { profilePayload } from "../harness-profiles";
import { newId } from "../ids";
import { StaleLeaseError } from "../lease-fence";
import { checkHarnessAccess } from "./harness-resolver";
import { resumeSessionId } from "./harness-session";
import { HARNESS_SPECS } from "./specs";
import type { EndedTurn, LeaseCompleteMessage, LeaseEventMessage, LeaseFence, LeaseGrant, TurnSource } from "./turn-source";

type Row = Record<string, any>;

export interface NodeTurnHandler {
  agent: string;
  onResult(result: NodeTurnResult): Promise<unknown> | unknown;
}

export type { NodeTurnRequest };

const handlers: NodeTurnHandler[] = [];

/** Replaced on every plugin reload. */
export function setNodeTurnHandlers(next: readonly NodeTurnHandler[]): void {
  handlers.splice(0, handlers.length, ...next);
}

function handlerFor(agent: string): NodeTurnHandler | undefined {
  return handlers.find((handler) => handler.agent === agent);
}

const AGENT = /^[a-z0-9.-]+\/[a-z0-9.-]+$/;

/**
 * Queue one turn for a plugin node. The caller has already checked that the
 * agent belongs to the plugin asking.
 */
export async function enqueueNodeTurn(db: Db, input: NodeTurnRequest): Promise<{ id: string }> {
  const agent = input.agent.trim();
  const projectId = input.projectId.trim();
  const title = input.title.trim();
  const objective = input.objective.trim();
  const adapter = input.adapter.trim();
  if (!AGENT.test(agent)) throw new Error("A node turn names its container as <plugin>/<contribution>.");
  if (!projectId || !title || !adapter) throw new Error("A node turn needs a project, a title and a harness.");
  if (title.length > 200) throw new Error("A node turn's title is at most 200 characters.");
  if (objective.length > 16_000) throw new Error("A node turn's objective is at most 16000 characters.");
  const project = await db.one<{ id: string }>(`select id from projects where id = $1`, [projectId]);
  if (!project) throw new Error("That project does not exist.");
  const workstreamId = input.workstreamId?.trim() || null;
  if (workstreamId) {
    const workstream = await db.one<{ id: string }>(`select id from workstreams where id = $1 and project_id = $2`, [workstreamId, projectId]);
    if (!workstream) throw new Error("That workstream is not in this project.");
  }
  const projectTaskId = input.projectTaskId?.trim() || null;
  if (projectTaskId) {
    const task = await db.one<{ id: string }>(`select id from project_tasks where id = $1 and project_id = $2`, [projectTaskId, projectId]);
    if (!task) throw new Error("That ticket is not in this project.");
  }
  const id = newId("nturn");
  const instructions = (input.instructions ?? []).map((line) => line.trim()).filter(Boolean).slice(0, 20);
  await db.rows(
    `insert into node_turns (id, project_id, agent, workstream_id, project_task_id, adapter, model, profile_id, title, objective, instructions)
     values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11::jsonb)`,
    [
      id,
      projectId,
      agent,
      workstreamId,
      projectTaskId,
      adapter,
      (input.model ?? "").slice(0, 120),
      input.profileId?.trim() || null,
      title,
      objective,
      JSON.stringify(instructions),
    ],
  );
  return { id };
}

/**
 * One turn source for every plugin node. The hub routes a lease message here
 * when its surface is a registered container id. The core never names a plugin:
 * the container and the handler both come from what the plugin registered.
 */
export class NodeTurnSource implements TurnSource {
  readonly surface = "node" as const;
  readonly handles = [] as const;
  private dataDir = path.resolve(".data");
  private readonly active = new Map<string, string>();

  constructor(private db: Db) {}

  /** Plugin container ids currently registered, so the hub can route their messages. */
  get agents(): readonly string[] {
    return handlers.map((handler) => handler.agent);
  }

  setDataDir(dataDir: string) {
    this.dataDir = path.resolve(dataDir);
  }

  activeTotal() {
    return this.serverOwnsTurns ? 0 : this.active.size;
  }

  activeForRuntime(runtimeId: string) {
    if (this.serverOwnsTurns) return 0;
    return [...this.active.values()].filter((owner) => owner === runtimeId).length;
  }

  /**
   * The Rust server selects, counts, fences and finishes node turns (the
   * plugin host and the worker hub both Rust); this source only builds the
   * grant for the turn it chose (`claimTurn`).
   */
  serverOwnsTurns = false;

  async claimNext(runtimeId: string, adapters: string[]): Promise<LeaseGrant | null> {
    if (this.serverOwnsTurns) return null;
    const queued = await this.db.rows<Row>(
      `select * from node_turns where status = 'queued' order by created_at asc limit 20`,
    );
    if (queued.length === 0) return null;
    const busy = new Set(
      (
        await this.db.rows<{ workstream_id: string }>(
          `select workstream_id from node_turns where status in ('leased','running') and workstream_id is not null`,
        )
      ).map((row) => row.workstream_id),
    );
    for (const turn of queued) {
      if (this.active.has(turn.id)) continue;
      if (!adapters.includes(String(turn.adapter))) continue;
      if (!handlerFor(String(turn.agent))) continue;
      if (turn.workstream_id && busy.has(String(turn.workstream_id))) continue;
      const lease = await this.claim(turn, runtimeId, () => {
        if (turn.workstream_id) busy.add(String(turn.workstream_id));
      });
      if (lease) return lease;
    }
    return null;
  }

  /** Lease the queued turn the Rust dispatcher chose for this runtime, or null. */
  async claimTurn(runtimeId: string, turnId: string): Promise<LeaseGrant | null> {
    const turn = await this.db.one<Row>(`select * from node_turns where id = $1 and status = 'queued'`, [turnId]);
    return turn ? this.claim(turn, runtimeId) : null;
  }

  private async claim(turn: Row, runtimeId: string, onClaimed?: () => void): Promise<LeaseGrant | null> {
    const project = await this.db.one<Row>(`select configuration from projects where id = $1`, [turn.project_id]);
    const configuration = await effectiveConfiguration(this.db, project?.configuration);
    const policy = projectHarnessPolicy(configuration);
    const account = await checkHarnessAccess(
      HARNESS_SPECS.workstream,
      policy,
      {
        adapter: String(turn.adapter),
        profileId: turn.profile_id ? String(turn.profile_id) : projectHarnessAccount(policy, String(turn.adapter)),
      },
      (id) => profilePayload(this.db, id),
      await configuredAccounts(this.db),
    );
    if ("error" in account) {
      await this.finish(turn, "failed", account.error, null, null);
      return null;
    }
    const delivered = await leaseCredentialFor(this.db, runtimeId, account.profileId);
    if (!delivered.ok) {
      await this.db.rows(`update node_turns set waiting = $2 where id = $1 and status = 'queued'`, [
        turn.id,
        credentialUnavailableReason(delivered.error),
      ]);
      return null;
    }
    const leaseId = newId("nlease");
    const claimed = await this.db.one<Row>(
      `update node_turns
          set status = 'running', runtime_id = $2, lease_id = $3, epoch = epoch + 1,
              lease_expires_at = now() + interval '60 seconds', started_at = coalesce(started_at, now()), waiting = null
        where id = $1 and status = 'queued'
        returning epoch`,
      [turn.id, runtimeId, leaseId],
    );
    if (!claimed) return null;
    if (!this.serverOwnsTurns) this.active.set(String(turn.id), runtimeId);
    onClaimed?.();
    try {
      const billed = await billChatTurn(this.db, {
        turnId: String(turn.id),
        turnTable: "node_turns",
        leaseId,
        adapter: String(turn.adapter),
        profileId: account.profileId,
        profileSettings: account.profile?.settings,
        projectConfiguration: configuration,
      });
      if (!billed.ok) {
        await this.finish(turn, "failed", billed.error, null, null);
        return null;
      }
      const chat = leaseChat(String(turn.agent), { instructions: instructionsOf(turn.instructions) });
      const resume = turn.workstream_id
        ? await resumeSessionId(this.db, String(turn.workstream_id), String(turn.adapter), runtimeId)
        : null;
      const workspace = turn.workstream_id && chat.session === "harness-resume"
        ? path.join(this.dataDir, "node-turns", String(turn.workstream_id), "session")
        : path.join(this.dataDir, "node-turns", String(turn.id));
      const runtimeKey = await this.db.one<Row>(`select public_key from runtimes where id = $1`, [runtimeId]);
      const mcp = await leaseProjectMcp(
        this.db,
        turn.project_id ? String(turn.project_id) : null,
        projectMcpAgent("workstream", String(turn.adapter)),
        runtimeKey?.public_key ? String(runtimeKey.public_key) : null,
      );
      return {
        type: "lease",
        ...(mcp ? { mcp } : {}),
        chat,
        leaseId,
        epoch: Number(claimed.epoch),
        runId: String(turn.id),
        workstreamId: turn.workstream_id ? String(turn.workstream_id) : String(turn.id),
        adapter: String(turn.adapter),
        model: String(turn.model ?? ""),
        profile: account.profile,
        credential: billed.billing.mode === "subscription" ? null : delivered.credential,
        billing: billed.billing,
        ...(billed.broker ? { broker: billed.broker } : {}),
        resumeSessionId: resume,
        task: { title: String(turn.title), objective: String(turn.objective), risk: "low" },
        workspace: { path: workspace, branch: "", baseBranch: "", baseRef: "", repoPath: "" },
      };
    } catch (error) {
      await this.finish(turn, "failed", error instanceof Error ? error.message : String(error), null, null);
      return null;
    }
  }

  async onHeartbeat(runtimeId: string, msg: LeaseFence) {
    await this.fence(runtimeId, msg);
    await this.db.rows(`update node_turns set lease_expires_at = now() + interval '60 seconds' where id = $1`, [msg.runId]);
  }

  async onEvent(runtimeId: string, msg: LeaseEventMessage) {
    const turn = await this.fence(runtimeId, msg);
    if (msg.event.type !== "session.started" || !turn.workstream_id) return;
    const payload = (msg.event.payload ?? {}) as { sessionId?: string; resumable?: boolean };
    const sessionId = String(payload.sessionId ?? "").trim();
    if (!sessionId) return;
    await this.db.rows(
      `insert into sessions (id, node_turn_id, workstream_id, harness_session_id, resumable) values ($1,$2,$3,$4,$5)`,
      [newId("sess"), turn.id, turn.workstream_id, sessionId, payload.resumable !== false],
    );
  }

  async onComplete(runtimeId: string, msg: LeaseCompleteMessage) {
    const turn = await this.fence(runtimeId, msg);
    const status = msg.status === "completed" ? "completed" : msg.status === "cancelled" ? "cancelled" : "failed";
    await this.finish(turn, status, msg.error ?? null, msg.summary ?? null, msg.output ?? null);
    return null;
  }

  async expire(): Promise<EndedTurn[]> {
    if (this.serverOwnsTurns) return [];
    const rows = await this.db.rows<Row>(
      `select * from node_turns where status = 'running' and lease_expires_at < now()`,
    );
    const ended: EndedTurn[] = [];
    for (const turn of rows) {
      const runtimeId = turn.runtime_id ? String(turn.runtime_id) : null;
      await this.finish(turn, "failed", "The lease ran out before the turn finished.", null, null);
      if (runtimeId) ended.push({ runtimeId, ref: null });
    }
    return ended;
  }

  async recover() {
    if (this.serverOwnsTurns) return 0;
    const rows = await this.db.rows<Row>(`select * from node_turns where status in ('leased','running')`);
    for (const turn of rows) {
      await this.finish(turn, "failed", "The platform restarted while this turn was in flight.", null, null);
    }
    return rows.length;
  }

  async cancel(turnId: string) {
    const turn = await this.db.one<Row>(`select * from node_turns where id = $1`, [turnId]);
    if (!turn || !["queued", "leased", "running"].includes(String(turn.status))) return null;
    const runtimeId = turn.runtime_id ? String(turn.runtime_id) : null;
    await this.finish(turn, "cancelled", "Stopped.", null, null);
    return { runtimeId, released: true };
  }

  private async fence(runtimeId: string, msg: LeaseFence): Promise<Row> {
    const turn = await this.db.one<Row>(
      `select * from node_turns where id = $1 and lease_id = $2 and epoch = $3 and runtime_id = $4 and status = 'running'`,
      [msg.runId, msg.leaseId, msg.epoch, runtimeId],
    );
    if (!turn) throw new StaleLeaseError(`stale lease epoch for run ${msg.runId}`);
    return turn;
  }

  private async finish(turn: Row, status: NodeTurnResult["status"], error: string | null, summary: string | null, output: unknown) {
    this.active.delete(String(turn.id));
    const updated = await this.db.rows(
      `update node_turns
          set status = $2, error = $3, summary = $4, output = $5::jsonb, finished_at = now(), lease_expires_at = null
        where id = $1 and status not in ('completed','failed','cancelled')
        returning id`,
      [turn.id, status, error, summary, output === undefined || output === null ? null : JSON.stringify(output)],
    );
    if (updated.length === 0) return;
    const result = NodeTurnResultSchema.parse({
      turnId: String(turn.id),
      projectId: String(turn.project_id),
      agent: String(turn.agent),
      workstreamId: turn.workstream_id ? String(turn.workstream_id) : null,
      status,
      summary,
      error,
      output: output ?? null,
    });
    try {
      await handlerFor(result.agent)?.onResult(result);
    } catch {
      // The turn is already recorded. A handler that throws does not unfinish it.
    }
  }
}

function instructionsOf(value: unknown): string[] {
  const parsed = typeof value === "string" ? JSON.parse(value) : value;
  return Array.isArray(parsed) ? parsed.filter((line): line is string => typeof line === "string" && line.trim().length > 0) : [];
}
