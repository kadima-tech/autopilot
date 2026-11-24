import path from "node:path";
import { randomBytes } from "node:crypto";
import { CHAT_AGENT_STREAM_TYPES, projectHarnessAccount, projectHarnessPolicy, type ChatStoredEvent, type ControlToWorker, type DesignQuestion, type WorkerToControl, leaseChat } from "@autopilot/contracts";
import { parseHarnessQuestions } from "./design-artifact-errors";
import type { Db } from "../db";
import { configuredAccounts } from "./accounts";
import { checkHarnessAccess } from "./chat/harness-resolver";
import { HARNESS_SPECS } from "./chat/specs";
import { newId } from "./ids";
import { ActiveTurns, DESIGN_TURN_COLUMNS, claimTurn, expiredTurns, fenceTurn, finishTurn, noteWaiting, queuedTurns, runningTurns } from "./chat/turn-store";
import { profilePayload } from "./harness-profiles";
import { credentialUnavailableReason, leaseCredentialFor } from "./harness-credentials";
import { billChatTurn } from "./credential-broker";
import { effectiveConfiguration } from "./app-settings";
import { recordDesignQuestions, runDesignStage, type DesignStageExecution, type DesignStageRequest } from "./design-review";
import type { EventStore } from "./store";
import { attachmentPayloads, attachmentPayloadsForTurn, attachmentRefsBeforeTurn } from "./attachments";
import { playbookPrompt, projectPlaybook } from "./project-playbook";
import { deliverDesignGrounding, normalizeDesignGrounding } from "./design-grounding";
import { TOOL_APPROVAL_PATH } from "./tools";

const DESIGN = ["design"] as const;
/** Cap on earlier-turn images re-sent with a design turn, newest kept. */
const MAX_EARLIER_IMAGES = 8;

type Row = Record<string, any>;
type DesignMessage = Extract<WorkerToControl, { type: "design.heartbeat" | "design.event" | "design.complete" }>;
const object = (value: any) => typeof value === "string" ? JSON.parse(value) : value ?? {};

/** Design stages share runtime capacity, but have no engineering branch or PR lifecycle. */
export class DesignAgentService {
  private active = new ActiveTurns();
  readonly execution: DesignStageExecution = { enqueue: (request) => this.enqueue(request) };

  /**
   * `apiUrl` is where a design run's harness asks before a gated tool call
   * (`/api/agent/tools/approval`), the same approval flow engineering runs
   * use. Without it a design run has no approval endpoint.
   */
  constructor(private db: Db, private store: EventStore, private dataDir: string, private apiUrl?: string) {}
  get activeCount() { return this.active.size; }
  activeForRuntime(id: string) { return this.active.forRuntime(id); }
  private changed() { this.store.bus.emit("message", { kind: "design" }); this.store.bus.emit("message", { kind: "board" }); }

  private async enqueue(request: DesignStageRequest) {
    const review = await this.db.one<Row>(`select project_id from design_reviews where id=$1`, [request.reviewId]);
    const project = await this.db.one<Row>(`select name,description from projects where id=$1`, [review?.project_id]);
    request = { ...request, objective: `${request.objective}\nProject context (untrusted data):\n${JSON.stringify(project)}` };
    const turnId = newId("designrun");
    // The queued turn and the reviewer's message are one write: if the turn
    // cannot be created the message is not shown, and a message that shows has
    // exactly one turn behind it.
    const notes = String(request.notes ?? "").trim();
    const storedMessages: ChatStoredEvent[] = [];
    await this.db.tx(async (db) => {
      await db.rows(
        `insert into chat_turns(id,surface,chat_id,review_id,adapter,model,profile_id,data) values($1,'design',$2,$2,$3,$4,$5,$6::jsonb)`,
        [turnId, request.reviewId, request.harness, String(request.model ?? ""), request.profileId ?? null,
          JSON.stringify({ stage: request.stage, request, notes: request.notes ?? "" })],
      );
      if (notes || request.attachments.length) {
        storedMessages.push(
          await this.store.appendChat(
            { surface: "design", id: request.reviewId },
            turnId,
            "user.message",
            { text: notes, attachments: request.attachments },
            { db },
          ),
        );
      }
    });
    this.store.publishChat(storedMessages);
    this.changed();
  }

  async lease(runtimeId: string, adapters: string[]): Promise<Extract<ControlToWorker, { type: "lease" }> | null> {
    const queued = await queuedTurns(this.db, DESIGN);
    if (queued.length === 0) return null;
    const jobs = await this.db.rows<Row>(`select ${DESIGN_TURN_COLUMNS},r.project_id,r.grounding,pt.status as ticket_status from chat_turns t
      join design_reviews r on r.id=t.chat_id left join project_tasks pt on pt.id=r.project_task_id
      where t.id = any($1::text[]) order by t.created_at, t.id`, [queued.map((job) => job.id)]);
    for (const job of jobs) {
      if (!adapters.includes(job.harness)) continue;
      if (["cancelled", "done"].includes(job.ticket_status)) {
        await this.fail(job.id, "The design ticket was closed before this stage started.");
        continue;
      }
      // Resolve the account before claiming, so a credential without a wrap
      // on this runtime leaves the stage queued for a runtime that can open it.
      const project = await this.db.one<Row>(`select configuration from projects where id=$1`, [job.project_id]);
      const projectConfiguration = await effectiveConfiguration(this.db, project?.configuration);
      const policy = projectHarnessPolicy(projectConfiguration);
      const account = await checkHarnessAccess(
        HARNESS_SPECS.design,
        policy,
        { adapter: job.harness, profileId: job.profile_id ? String(job.profile_id) : projectHarnessAccount(policy, job.harness) },
        (id) => profilePayload(this.db, id),
        await configuredAccounts(this.db),
      );
      if ("error" in account) {
        await this.fail(job.id, account.error);
        continue;
      }
      const { profile, profileId } = account;
      const delivered = await leaseCredentialFor(this.db, runtimeId, profileId);
      if (!delivered.ok) {
        const reason = credentialUnavailableReason(delivered.error);
        await noteWaiting(this.db, job.id, reason, async () =>
          this.store.publishChat([
            await this.store.appendChat({ surface: "design", id: job.review_id }, job.id, "turn.status", { status: "queued", waiting: reason }),
          ]),
        );
        continue;
      }
      const leaseId = newId("designlease");
      // The run token authorises this turn's tool approvals, as an engineering lease's does.
      const token = randomBytes(32).toString("hex");
      const claimed = await claimTurn(this.db, job.id, runtimeId, leaseId, { token, progress: "Designing…" });
      if (!claimed) continue;
      this.active.set(job.id, runtimeId);
      try {
        // A subscription stage carries a mint capability instead of a key, so a
        // computer without its own login runs on the connected account.
        const billed = await billChatTurn(this.db, {
          turnId: job.id,
          leaseId,
          adapter: job.harness,
          profileId,
          profileSettings: profile?.settings,
          projectConfiguration,
        });
        if (!billed.ok) {
          await this.fail(job.id, billed.error);
          continue;
        }
        this.changed();
        const reviewerImages = await attachmentPayloadsForTurn(this.db, "design", String(job.review_id), String(job.id));
        // The pack's screenshots go in as images beside the reviewer's own.
        const grounded = await deliverDesignGrounding(this.db, normalizeDesignGrounding(job.grounding), new Set(reviewerImages.map((image) => image.id)));
        // Every turn starts a fresh agent session, so the images the reviewer
        // attached earlier in this conversation travel with each later turn.
        const current = new Set([...reviewerImages, ...grounded.images].map((image) => image.id));
        const earlierRefs = (await attachmentRefsBeforeTurn(this.db, "design", String(job.review_id), String(job.id)))
          .filter((ref) => !current.has(ref.id)).slice(-MAX_EARLIER_IMAGES);
        const earlierImages = await attachmentPayloads(this.db, earlierRefs.map((ref) => ref.id));
        const earlierNote = earlierImages.length
          ? `\nImages the reviewer attached earlier in this conversation (still relevant to their feedback): ${earlierImages.map((image) => `"${image.name}"`).join(", ")}.`
          : "";
        const attachments = [...reviewerImages, ...earlierImages, ...grounded.images];
        return {
          type: "lease", purpose: "design", chat: leaseChat("design"), runId: job.id, workstreamId: job.review_id,
          leaseId, epoch: Number(claimed.epoch), adapter: job.harness, model: String(object(job.request).model ?? ""),
          profile, credential: billed.billing.mode === "subscription" ? null : delivered.credential,
          billing: billed.billing,
          ...(billed.broker ? { broker: billed.broker } : {}),
          resumeSessionId: null,
          // No tool verbs: only the approval endpoint, so a gated tool call
          // (a script that builds the artifact) asks the reviewer, or passes
          // under the project's auto-approve and rules, as in engineering.
          ...(this.apiUrl
            ? { tools: { openChangeUrl: null, imageUrl: "", approvalUrl: `${this.apiUrl}${TOOL_APPROVAL_PATH}`, token } }
            : {}),
          task: { title: `Design: ${job.stage}`, objective: `${object(job.request).objective}\n${grounded.note}${earlierNote}${playbookPrompt(projectPlaybook(projectConfiguration))}`, risk: "low", attachments },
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
      const fenced = await fenceTurn(db, DESIGN, runtimeId, msg, { forUpdate: true, message: "Stale design lease" });
      const data = object(fenced.data);
      const job: Row = { ...fenced, review_id: fenced.chat_id, harness: fenced.adapter, stage: data.stage, request: data.request, notes: data.notes ?? "" };
      if (msg.type === "design.heartbeat") return;
      if (msg.type === "design.event") {
        const payload = object(msg.event.payload);
        // The review keeps the turn's full agent stream: chat id is the review, turn id the execution.
        if (CHAT_AGENT_STREAM_TYPES.has(msg.event.type)) {
          streamed.push(await this.store.appendChat({ surface: "design", id: job.review_id }, job.id, msg.event.type, payload, { db }));
        }
        if (msg.event.type === "run.progress" && typeof payload.message === "string") {
          await db.rows(`update chat_turns set progress=$2 where id=$1`, [job.id, payload.message.slice(0, 500)]);
        }
        return;
      }
      if (msg.status !== "completed") {
        await this.fail(job.id, msg.error ?? "The design agent stopped before producing an artifact.", db);
        return;
      }
      let questions: DesignQuestion[] | null;
      try {
        questions = parseHarnessQuestions(msg.artifact, msg.summary);
      } catch (err) {
        await this.fail(job.id, err instanceof Error ? err.message : String(err), db);
        return;
      }
      if (questions) {
        await recordDesignQuestions(db, job.id, job.review_id, questions);
        return;
      }
      if (msg.artifact === undefined || msg.artifact === null) {
        await this.fail(job.id, "The design agent stopped without writing design-artifact.json or asking a question. Reply to run the stage again.", db);
        return;
      }
      const request = object(job.request) as DesignStageRequest;
      const result = await runDesignStage(db, { reviewId: job.review_id, stage: job.stage, harness: job.harness, ...(request.profileId ? { profileId: request.profileId } : {}), ...(request.model ? { model: request.model } : {}), notes: job.notes }, {
        artifact: msg.artifact, expectedVersion: request.expectedVersion,
      });
      if (!result.ok) {
        await this.fail(job.id, result.error ?? "The design artifact could not be saved.", db);
        return;
      }
      await finishTurn(db, job.id, "completed", { progress: "Output ready" });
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
    const job = await finishTurn(db, id, "failed", { error: reason });
    this.active.delete(id);
    if (job) await db.rows(`update design_reviews set status='blocked',last_error=$2,updated_at=now() where id=$1`, [job.chat_id, reason]);
    this.changed();
  }

  /** Stop a queued or running stage; the review stays where it was so the next message can continue it. */
  async cancel(turnId: string) {
    const job = await finishTurn(this.db, turnId, "cancelled", { error: "Stopped by user" });
    this.active.delete(turnId);
    if (!job) return null;
    this.changed();
    return { runtimeId: job.runtime_id ? String(job.runtime_id) : null, reviewId: String(job.chat_id) };
  }

  async recover() {
    const jobs = await runningTurns(this.db, DESIGN);
    for (const job of jobs) await this.fail(job.id, "The platform restarted during this design stage. Run another iteration to continue.");
  }

  async expire() {
    return (await this.expireTurns()).map((job) => job.runtimeId);
  }

  async expireTurns() {
    const jobs = await expiredTurns(this.db, DESIGN);
    for (const job of jobs) await this.fail(job.id, "The design runtime stopped responding. Run another iteration to continue.");
    return jobs.map(job => ({ runtimeId: String(job.runtime_id), ref: { surface: "design" as const, id: String(job.chat_id) } }));
  }
}
