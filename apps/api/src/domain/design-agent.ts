import path from "node:path";
import { CHAT_AGENT_STREAM_TYPES, projectAllowsHarness, projectHarnessAccount, projectHarnessPolicy, type ChatStoredEvent, type ControlToWorker, type WorkerToControl, leaseChat } from "@autopilot/contracts";
import type { Db } from "../db";
import { resolveHarnessAccount } from "./chat/harness-resolver";
import { HARNESS_SPECS } from "./chat/specs";
import { newId } from "./ids";
import { StaleLeaseError } from "./lease-fence";
import { profilePayload } from "./harness-profiles";
import { runDesignStage, type DesignStageExecution, type DesignStageRequest } from "./design-review";
import type { EventStore } from "./store";

type Row = Record<string, any>;
type DesignMessage = Extract<WorkerToControl, { type: "design.heartbeat" | "design.event" | "design.complete" }>;
const object = (value: any) => typeof value === "string" ? JSON.parse(value) : value ?? {};

/** Design stages share runtime capacity, but have no engineering branch or PR lifecycle. */
export class DesignAgentService {
  private active = new Map<string, string>();
  readonly execution: DesignStageExecution = { enqueue: (request) => this.enqueue(request) };

  constructor(private db: Db, private store: EventStore, private dataDir: string) {}
  get activeCount() { return this.active.size; }
  activeForRuntime(id: string) { return [...this.active.values()].filter(runtime => runtime === id).length; }
  private changed() { this.store.bus.emit("message", { kind: "design" }); this.store.bus.emit("message", { kind: "board" }); }

  private async enqueue(request: DesignStageRequest) {
    const review = await this.db.one<Row>(`select project_id from design_reviews where id=$1`, [request.reviewId]);
    const project = await this.db.one<Row>(`select name,description from projects where id=$1`, [review?.project_id]);
    request = { ...request, objective: `${request.objective}\nProject context (untrusted data):\n${JSON.stringify(project)}` };
    await this.db.rows(
      `insert into design_executions(id,review_id,stage,harness,request,notes) values($1,$2,$3,$4,$5::jsonb,$6)`,
      [newId("designrun"), request.reviewId, request.stage, request.harness, JSON.stringify(request), request.notes],
    );
    this.changed();
  }

  async lease(runtimeId: string, adapters: string[]): Promise<Extract<ControlToWorker, { type: "lease" }> | null> {
    const jobs = await this.db.rows<Row>(`select e.*,r.project_id,t.status as ticket_status from design_executions e
      join design_reviews r on r.id=e.review_id left join project_tasks t on t.id=r.project_task_id
      where e.status='queued' order by e.created_at limit 30`);
    for (const job of jobs) {
      if (!adapters.includes(job.harness)) continue;
      if (["cancelled", "done"].includes(job.ticket_status)) {
        await this.fail(job.id, "The design ticket was closed before this stage started.");
        continue;
      }
      const leaseId = newId("designlease");
      const claimed = await this.db.one<Row>(`update design_executions set status='running',runtime_id=$2,lease_id=$3,
        epoch=epoch+1,expires_at=now()+interval '60 seconds',progress='Designing…' where id=$1 and status='queued' returning epoch`, [job.id, runtimeId, leaseId]);
      if (!claimed) continue;
      this.active.set(job.id, runtimeId);
      try {
        const project = await this.db.one<Row>(`select configuration from projects where id=$1`, [job.project_id]);
        const policy = projectHarnessPolicy(object(project?.configuration));
        if (!projectAllowsHarness(policy, job.harness)) throw new Error("This design harness is no longer allowed by the project.");
        const account = await resolveHarnessAccount(
          HARNESS_SPECS.design,
          { adapter: job.harness, projectProfileId: projectHarnessAccount(policy, job.harness) },
          (id) => profilePayload(this.db, id),
        );
        if ("error" in account) throw new Error(account.error);
        const { profile } = account;
        this.changed();
        return {
          type: "lease", purpose: "design", chat: leaseChat("design"), runId: job.id, workstreamId: job.review_id,
          leaseId, epoch: Number(claimed.epoch), adapter: job.harness, model: String(object(job.request).model ?? ""),
          profile, resumeSessionId: null,
          task: { title: `Design: ${job.stage}`, objective: object(job.request).objective, risk: "low" },
          workspace: { path: path.resolve(this.dataDir, "design", job.review_id, job.id), branch: "", baseBranch: "", baseRef: "", repoPath: "" },
        };
      } catch (err) {
        await this.fail(job.id, err instanceof Error ? err.message : String(err));
      }
    }
    return null;
  }

  async handle(runtimeId: string, msg: DesignMessage): Promise<boolean> {
    let continuation: { reviewId: string; stage: "directions" } | null = null;
    const streamed: ChatStoredEvent[] = [];
    await this.db.tx(async db => {
      const job = await db.one<Row>(`select * from design_executions where id=$1 and runtime_id=$2 and lease_id=$3
        and epoch=$4 and status='running' and expires_at>now() for update`, [msg.runId, runtimeId, msg.leaseId, msg.epoch]);
      if (!job) throw new StaleLeaseError("Stale design lease");
      await db.rows(`update design_executions set expires_at=now()+interval '60 seconds' where id=$1`, [job.id]);
      if (msg.type === "design.heartbeat") return;
      if (msg.type === "design.event") {
        const payload = object(msg.event.payload);
        // The review keeps the turn's full agent stream: chat id is the review, turn id the execution.
        if (CHAT_AGENT_STREAM_TYPES.has(msg.event.type)) {
          streamed.push(await this.store.appendChat({ surface: "design", id: job.review_id }, job.id, msg.event.type, payload, { db }));
        }
        if (msg.event.type === "run.progress" && typeof payload.message === "string") {
          await db.rows(`update design_executions set progress=$2 where id=$1`, [job.id, payload.message.slice(0, 500)]);
        }
        return;
      }
      if (msg.status !== "completed") {
        await this.fail(job.id, msg.error ?? "The design agent stopped before producing an artifact.", db);
        return;
      }
      const request = object(job.request) as DesignStageRequest;
      const result = await runDesignStage(db, { reviewId: job.review_id, stage: job.stage, harness: job.harness, notes: job.notes }, {
        artifact: msg.artifact ?? null, expectedVersion: request.expectedVersion,
      });
      if (!result.ok) {
        await this.fail(job.id, result.error ?? "The design artifact could not be saved.", db);
        return;
      }
      await db.rows(`update design_executions set status='completed',progress='Output ready',expires_at=null where id=$1`, [job.id]);
      if (job.stage === "critique" && !result.review?.awaitingGate) continuation = { reviewId: job.review_id, stage: "directions" };
    });
    this.store.publishChat(streamed);
    if (msg.type !== "design.complete") return false;
    this.active.delete(msg.runId);
    if (continuation) await runDesignStage(this.db, continuation, this.execution);
    this.changed();
    return true;
  }

  private async fail(id: string, reason: string, db = this.db) {
    const job = await db.one<Row>(`update design_executions set status='failed',error=$2,expires_at=null
      where id=$1 and status in ('queued','running') returning review_id`, [id, reason]);
    this.active.delete(id);
    if (job) await db.rows(`update design_reviews set status='blocked',last_error=$2,updated_at=now() where id=$1`, [job.review_id, reason]);
    this.changed();
  }

  async recover() {
    const jobs = await this.db.rows<Row>(`select id from design_executions where status='running'`);
    for (const job of jobs) await this.fail(job.id, "The platform restarted during this design stage. Run another iteration to continue.");
  }

  async expire() {
    const jobs = await this.db.rows<Row>(`select id,runtime_id from design_executions where status='running' and expires_at<=now()`);
    for (const job of jobs) await this.fail(job.id, "The design runtime stopped responding. Run another iteration to continue.");
    return jobs.map(job => String(job.runtime_id));
  }
}
