import { createHash, randomBytes } from "node:crypto";
import { z } from "zod";
import {
  VOICE_CHAT_ID, VoiceMessage, VoiceTargetSchema,
  type LeaseToolGrant, type ProjectTaskSummary, type SupervisorOverview, type VoiceTarget, type WorkstreamView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import type { EventStore } from "./store";
import type { CommandService } from "./commands";
import type { PlanningService } from "./planning";
import type { SupervisorService } from "./supervisor";
import { supervisorRef, type VoiceTurns } from "./supervisor-agent";
import { ChatError, type ChatEngine } from "./chat/engine";
import { turnForToken } from "./chat/turn-store";
import { findProjectTaskRow, listProjectTaskViews } from "./project-tasks";
import { boardStartRequiresApproval, projectRepoChoice } from "./project-task-start";
import { listWorkstreamViews } from "./views";
import { describeVoiceTarget, listVoicePending, resolveVoiceTarget, spokenTicket } from "./voice-pending";

type Row = Record<string, any>;
const REF = supervisorRef(VOICE_CHAT_ID);

export const VOICE_TOOLS = ["status", "pending", "show", "instruct_pm", "start_work", "stop_work", "decide"] as const;
export type VoiceTool = (typeof VOICE_TOOLS)[number];

const VOICE_TOOL_USAGE: Record<VoiceTool, string> = {
  status:
    'What is going on. No input for the whole portfolio; one project, ticket or workstream by id; or "query" to resolve what the user said (a tracker identifier or part of a title) into candidates: {"query":"COR-4262"} or {"projectId":"<project id>"}',
  pending:
    'Everything waiting on the user (approvals, proposed decisions, requested configuration, blocked or failed work), each with the target to show or decide: {} or {"projectId":"<project id>"}',
  show:
    'Navigate the app to an item and highlight it, with a few words on why: {"target":{"kind":"task","projectId":"<project id>","taskId":"<ticket id>"},"reason":"The ticket you asked about"}',
  instruct_pm:
    'Send the user\'s instruction to one project\'s project manager; returns the receipt: {"projectId":"<project id>","text":"Prioritise the login bug this week"}',
  start_work:
    'Start work on a ticket. Needs the user\'s spoken confirmation; in a project with several repositories it returns the choices until repoId is given: {"projectId":"<project id>","taskId":"<ticket id or identifier>","confirmationKey":"<only on the confirmed second call>"}',
  stop_work:
    'Stop the running work on a workstream. Needs the user\'s spoken confirmation: {"workstreamId":"<workstream id>","confirmationKey":"<only on the confirmed second call>"}',
  decide:
    'Approve or reject a pending decision or approval, using its target from pending. Needs the user\'s spoken confirmation: {"target":{"kind":"approval","workstreamId":"<workstream id>","approvalId":"<approval id>"},"decision":"approve","confirmationKey":"<only on the confirmed second call>"}',
};

const SYSTEM_NOTICE =
  "This message is a system notice raised by the app, not something the user said. Call voice.show on the item in \"about\", then ask the user one short question about it. Take no other action.";

const CONFIRMATION_TTL_MS = 5 * 60 * 1000;

const Id = z.string().trim().min(1).max(200);
const Confirmed = { confirmationKey: z.string().min(1).max(200).optional() };
const INPUTS = {
  status: z.object({ projectId: Id.optional(), taskId: Id.optional(), workstreamId: Id.optional(), query: z.string().trim().min(1).max(300).optional() }),
  pending: z.object({ projectId: Id.optional() }),
  show: z.object({ target: VoiceTargetSchema, reason: z.string().trim().min(1).max(500) }),
  instruct_pm: z.object({ projectId: Id, text: z.string().trim().min(1).max(20000) }),
  start_work: z.object({ projectId: Id, taskId: Id, repoId: Id.optional(), objective: z.string().trim().min(1).max(30000).optional(), ...Confirmed }),
  stop_work: z.object({ workstreamId: Id.optional(), runId: Id.optional(), ...Confirmed })
    .refine((input) => Boolean(input.workstreamId || input.runId), "Name the workstream or the run to stop"),
  decide: z.object({
    target: VoiceTargetSchema,
    decision: z.enum(["approve", "reject"]),
    /** The user's confirming words, kept as the approval's note. Never proof of consent: the key is. */
    confirmation: z.string().trim().max(500).optional(),
    ...Confirmed,
  }),
};

interface Confirmation {
  key: string;
  fingerprint: string;
  /** The voice chat's newest event when the key was issued; the user's answer must come after it. */
  afterSeq: number;
  issuedAt: string;
  used: boolean;
}

const words = (text: string) => text.toLowerCase().split(/[^a-z0-9]+/).filter(Boolean);
const compact = (text: string) => text.toLowerCase().replace(/[^a-z0-9]/g, "");

/**
 * How well a spoken reference names an item, 0 to 1. A tracker identifier
 * said in any form ("COR-4262", "cor 4262") is an exact match; otherwise the
 * share of the reference's words found in the title.
 */
export function voiceMatchScore(query: string, item: { identifier?: string | null; title: string }): number {
  const identifier = compact(item.identifier ?? "");
  if (identifier && compact(query).includes(identifier)) return 1;
  const wanted = words(query);
  const title = words(item.title);
  if (!wanted.length || !title.length) return 0;
  const hits = wanted.filter((word) => title.some((candidate) => candidate === word || (word.length > 3 && candidate.startsWith(word)))).length;
  const share = hits / wanted.length;
  return compact(item.title).includes(compact(query)) ? Math.max(share, 0.9) : share * 0.8;
}

/**
 * The voice agent's side of the control plane: its tool grants, what a turn is
 * told, and the tools themselves. Every tool reuses the service the app's own
 * controls call, so autonomy, approvals and scoping are decided in one place.
 */
export class VoiceService implements VoiceTurns {
  constructor(
    private db: Db,
    private store: EventStore,
    private supervisor: SupervisorService,
    private commands: CommandService,
    private planning: PlanningService,
    private engine: () => ChatEngine,
    private apiUrl: string,
    private now: () => number = Date.now,
  ) {
    supervisor.agent.attachVoice(this);
  }

  grants(): LeaseToolGrant[] {
    return VOICE_TOOLS.map((tool) => ({ id: `voice.${tool}`, url: `${this.apiUrl}/api/voice/tools/${tool}`, usage: VOICE_TOOL_USAGE[tool] }));
  }

  async objective(turn: Row, transcript: Row[], overview: SupervisorOverview) {
    const voice = turn.data?.voice ?? {};
    const latest = transcript.at(-1);
    return {
      now: new Date(this.now()).toISOString(),
      message: { text: latest?.text ?? "", origin: voice.origin ?? "user" },
      ...(voice.origin === "system" ? { notice: SYSTEM_NOTICE } : {}),
      ...(voice.about ? { about: { target: voice.about, description: await describeVoiceTarget(this.db, voice.about) } } : {}),
      transcript: transcript.map((entry) => ({
        role: entry.type === "agent.message" ? "you" : entry.origin === "system" ? "system notice" : "user",
        text: entry.text,
      })),
      portfolio: overview,
    };
  }

  /** `POST /api/voice/messages`: a spoken command, or a notice the app raises about an item. */
  async message(body: unknown) {
    const parsed = VoiceMessage.safeParse(body);
    if (!parsed.success) throw new ChatError(parsed.error.issues[0]?.message ?? "Invalid message");
    const { text, requestKey, origin, about } = parsed.data;
    const target = about ? await resolveVoiceTarget(this.db, about) : undefined;
    return this.engine().send(REF, { text, requestKey, voice: { origin: origin ?? "user", ...(target ? { about: target } : {}) } });
  }

  stop() {
    return this.engine().stop(REF);
  }

  private async authorize(token: string): Promise<Row> {
    const turn = await turnForToken(this.db, token);
    if (!turn || turn.surface !== "supervisor" || turn.chat_id !== VOICE_CHAT_ID) throw new Error("Invalid or expired voice tool token");
    return turn;
  }

  /** `POST /api/voice/tools/:key`, authorised only by a running voice turn's token. */
  async tool(token: string, key: string, body: unknown): Promise<{ ok: true; result: unknown }> {
    const turn = await this.authorize(token);
    if (!(VOICE_TOOLS as readonly string[]).includes(key)) throw new ChatError(`Unknown voice tool ${key}`, 404);
    const tool = key as VoiceTool;
    const raw = z.object({ input: z.unknown().optional() }).parse(body ?? {}).input ?? {};
    const parsed = INPUTS[tool].safeParse(raw);
    if (!parsed.success) throw new ChatError(parsed.error.issues[0]?.message ?? "Invalid input");
    const handlers: { [K in VoiceTool]: (turn: Row, input: z.infer<(typeof INPUTS)[K]>) => Promise<unknown> } = {
      status: (_turn, input) => this.status(input),
      pending: async (_turn, input) => {
        const items = await listVoicePending(this.db, input.projectId);
        return { count: items.length, items };
      },
      show: (turn, input) => this.show(turn, input),
      instruct_pm: (turn, input) => this.instructPm(turn, input),
      start_work: (turn, input) => this.startWork(turn, input),
      stop_work: (turn, input) => this.stopWork(turn, input),
      decide: (turn, input) => this.decide(turn, input),
    };
    return { ok: true, result: await (handlers[tool] as (turn: Row, input: unknown) => Promise<unknown>)(turn, parsed.data) };
  }

  private taskView(task: ProjectTaskSummary) {
    return {
      taskId: task.id, identifier: task.externalIdentifier, title: task.title, status: task.status, ticketKind: task.kind,
      target: { kind: "task", projectId: task.projectId, taskId: task.id } satisfies VoiceTarget,
    };
  }

  private workstreamView(workstream: WorkstreamView) {
    return {
      workstreamId: workstream.id, title: workstream.title, status: workstream.status, taskId: workstream.projectTaskId ?? null,
      run: workstream.latestRun ? { runId: workstream.latestRun.id, status: workstream.latestRun.status } : null,
      needsYou: workstream.attentions.map((item) => item.title),
      target: { kind: "workstream", projectId: workstream.projectId, workstreamId: workstream.id } satisfies VoiceTarget,
    };
  }

  private async status(input: z.infer<typeof INPUTS.status>) {
    const overview = await this.supervisor.overview();
    const projectView = (project: SupervisorOverview["projects"][number]) => ({
      projectId: project.id, name: project.name, stage: project.stage, conditions: project.conditions,
      activeWork: project.activeWork, coverage: project.coverage,
      unresolved: project.reports.filter((entry) => entry.unresolved).map((entry) => entry.report.text),
      target: { kind: "project", projectId: project.id } satisfies VoiceTarget,
    });
    if (!input.projectId && !input.taskId && !input.workstreamId && !input.query) {
      return { readAt: overview.readAt, attentionCount: overview.attentionCount, projects: overview.projects.map(projectView) };
    }
    const scope = input.projectId ? overview.projects.filter((project) => project.id === input.projectId) : overview.projects;
    if (input.projectId && !scope.length) throw new ChatError("Project not found", 404);
    const projectIds = scope.map((project) => project.id);
    const tasks = projectIds.length ? await listProjectTaskViews(this.db, projectIds) : [];
    const workstreams = (await listWorkstreamViews(this.db)).filter((workstream) => projectIds.includes(workstream.projectId));
    const name = (projectId: string) => scope.find((project) => project.id === projectId)?.name ?? "";

    if (input.workstreamId) {
      const workstream = workstreams.find((candidate) => candidate.id === input.workstreamId);
      if (!workstream) throw new ChatError("Workstream not found", 404);
      return { workstream: { ...this.workstreamView(workstream), projectName: name(workstream.projectId), objective: workstream.objective.slice(0, 2000) } };
    }
    if (input.taskId) {
      const wanted = input.taskId.toLowerCase();
      const task = tasks.find((candidate) => candidate.id === input.taskId)
        ?? tasks.find((candidate) => candidate.externalIdentifier?.toLowerCase() === wanted);
      if (!task) throw new ChatError("Ticket not found", 404);
      return {
        task: { ...this.taskView(task), projectName: name(task.projectId) },
        workstreams: workstreams.filter((workstream) => workstream.projectTaskId === task.id).map((workstream) => this.workstreamView(workstream)),
      };
    }
    if (input.query) {
      const query = input.query;
      const candidates = [
        ...scope.map((project) => ({ score: voiceMatchScore(query, { title: project.name }), kind: "project", title: project.name, projectName: project.name, ...projectView(project) })),
        ...tasks.map((task) => ({ score: voiceMatchScore(query, { identifier: task.externalIdentifier, title: task.title }), kind: "task", projectName: name(task.projectId), ...this.taskView(task) })),
        ...workstreams.map((workstream) => ({ score: voiceMatchScore(query, { title: workstream.title }), kind: "workstream", projectName: name(workstream.projectId), ...this.workstreamView(workstream) })),
      ].filter((candidate) => candidate.score >= 0.5).sort((a, b) => b.score - a.score);
      const exact = candidates.filter((candidate) => candidate.score === 1);
      return { query, candidates: (exact.length ? exact : candidates).slice(0, 8) };
    }
    return {
      project: projectView(scope[0]!),
      tasks: tasks.filter((task) => !task.ignored).slice(0, 200).map((task) => this.taskView(task)),
      workstreams: workstreams.slice(0, 100).map((workstream) => this.workstreamView(workstream)),
    };
  }

  private async show(turn: Row, input: z.infer<typeof INPUTS.show>) {
    const target = await resolveVoiceTarget(this.db, input.target);
    await this.store.appendChat(REF, String(turn.id), "ui.focus", { target, reason: input.reason });
    return { shown: true, target };
  }

  private async instructPm(turn: Row, input: z.infer<typeof INPUTS.instruct_pm>) {
    // Stable for this turn and instruction, so a repeated call cannot queue a second PM turn.
    const requestKey = `voice:${turn.id}:${createHash("sha256").update(`${input.projectId}\n${input.text}`).digest("hex").slice(0, 16)}`;
    const { project, result, payload } = await this.supervisor.delegate({ projectId: input.projectId, text: input.text, requestKey });
    if (!result.duplicate) await this.store.appendChat(REF, String(turn.id), "supervisor.delegated", payload);
    return {
      status: "queued", projectName: project.name, conversationId: payload.conversationId, turnId: payload.turnId,
      note: "Queued for the project manager. That is a receipt, not a completed outcome.",
      target: { kind: "project", projectId: project.id } satisfies VoiceTarget,
    };
  }

  private async startWork(turn: Row, input: z.infer<typeof INPUTS.start_work>) {
    const project = await this.db.one<Row>(`select id,name from projects where id=$1`, [input.projectId]);
    if (!project) throw new ChatError("Project not found", 404);
    const task = await findProjectTaskRow(this.db, input.projectId, input.taskId);
    if (!task) throw new ChatError("Ticket not found in this project", 404);
    const design = String(task.kind ?? "feature") === "design";
    const repo = design ? { ok: true as const, repoId: undefined } : await projectRepoChoice(this.db, input.projectId, input.repoId);
    if (!repo.ok) {
      return {
        status: "choose_repository",
        say: `${project.name} has ${repo.repos.length} repositories. Which one is this work for: ${repo.repos.map((entry) => entry.name).join(", ")}?`,
        repositories: repo.repos,
      };
    }
    const settings = await this.planning.settings(input.projectId);
    const gated = !design && boardStartRequiresApproval(settings.autonomy);
    const waiting = await this.confirm(turn, input.confirmationKey,
      { tool: "start_work", projectId: input.projectId, taskId: String(task.id), repoId: repo.repoId ?? null, objective: input.objective ?? null },
      `Start ${design ? "the design for" : "work on"} ${spokenTicket(task)} in ${project.name}?${gated ? " This project asks for approval before a worker starts, so it will then wait for that approval." : ""}`);
    if (waiting) return waiting;
    const started = await this.commands.startProjectTask(String(task.id), "voice", "voice", { repoId: repo.repoId, objective: input.objective });
    if (!started.ok) throw new ChatError(started.error ?? "The ticket could not be started.");
    const outcome = started.result ?? {};
    const workstreamId = typeof outcome.workstreamId === "string" ? outcome.workstreamId : undefined;
    const approvalId = typeof outcome.approvalId === "string" ? outcome.approvalId : undefined;
    return {
      status: "done", ...outcome,
      target: (workstreamId && approvalId ? { kind: "approval", projectId: input.projectId, workstreamId, approvalId }
        : workstreamId ? { kind: "workstream", projectId: input.projectId, workstreamId }
        : { kind: design ? "design" : "task", projectId: input.projectId, taskId: String(task.id) }) satisfies VoiceTarget,
    };
  }

  private async stopWork(turn: Row, input: z.infer<typeof INPUTS.stop_work>) {
    const run = await this.db.one<Row>(
      `select r.id,r.workstream_id,w.title,w.project_id,p.name as project_name
         from runs r join workstreams w on w.id=r.workstream_id join projects p on p.id=w.project_id
        where r.status in ('queued','leased','running','pending_approval') and ($1::text is null or r.id=$1) and ($2::text is null or w.id=$2)
        order by r.created_at desc limit 1`, [input.runId ?? null, input.workstreamId ?? null]);
    if (!run) return { status: "nothing_to_stop", say: "Nothing is running there right now." };
    const waiting = await this.confirm(turn, input.confirmationKey, { tool: "stop_work", runId: String(run.id) },
      `Stop the running work on workstream "${run.title}" in ${run.project_name}?`);
    if (waiting) return waiting;
    const stopped = await this.commands.execute({ type: "run.cancel", payload: { runId: String(run.id) } }, "voice");
    if (!stopped.ok) throw new ChatError(stopped.error ?? "The run could not be stopped.");
    return {
      status: "done", stopped: true, runId: String(run.id),
      target: { kind: "workstream", projectId: String(run.project_id), workstreamId: String(run.workstream_id) } satisfies VoiceTarget,
    };
  }

  private async decide(turn: Row, input: z.infer<typeof INPUTS.decide>) {
    const target = await resolveVoiceTarget(this.db, input.target);
    if (target.kind !== "approval" && target.kind !== "decision") throw new ChatError("Only a pending decision or approval can be decided by voice.");
    const id = target.kind === "approval" ? target.approvalId! : target.actionId!;
    const row = await this.db.one<Row>(`select status from ${target.kind === "approval" ? "approvals" : "planning_actions"} where id=$1`, [id]);
    if (row?.status !== "pending") throw new ChatError("This is no longer waiting for a decision.", 409);
    const waiting = await this.confirm(turn, input.confirmationKey, { tool: "decide", kind: target.kind, id, decision: input.decision },
      `${await describeVoiceTarget(this.db, target)} ${input.decision === "approve" ? "Approve" : "Reject"} it?`);
    if (waiting) return waiting;
    const approve = input.decision === "approve";
    if (target.kind === "approval") {
      const resolved = await this.commands.execute({ type: "approval.resolve", payload: {
        approvalId: id, decision: approve ? "approved" : "denied",
        note: `${approve ? "Approved" : "Denied"} by voice${input.confirmation ? `: "${input.confirmation}"` : ""}`,
      } }, "voice");
      if (!resolved.ok) throw new ChatError(resolved.error ?? "The approval could not be resolved.");
      return { status: "done", decision: input.decision, target, ...resolved.result };
    }
    const outcome = approve ? await this.planning.applyAction(id) : await this.planning.dismiss(id);
    return { status: "done", decision: input.decision, target, outcome };
  }

  /**
   * The spoken-confirmation gate. Without a key it issues one and the caller
   * performs nothing. With one it returns null (go ahead) only when the key was
   * issued for exactly this action in an earlier voice turn, is unused and
   * unexpired, and the user has spoken since; a system notice is not an answer.
   */
  private async confirm(turn: Row, key: string | undefined, action: Record<string, unknown>, say: string) {
    const fingerprint = createHash("sha256").update(JSON.stringify(Object.entries(action).sort(([a], [b]) => a.localeCompare(b)))).digest("hex");
    if (!key) {
      const newest = await this.db.one<Row>(`select coalesce(max(seq),0) as seq from events where chat_surface='supervisor' and chat_id=$1`, [VOICE_CHAT_ID]);
      const issued: Confirmation = {
        key: randomBytes(16).toString("hex"), fingerprint, afterSeq: Number(newest?.seq ?? 0),
        issuedAt: new Date(this.now()).toISOString(), used: false,
      };
      await this.db.rows(
        `update chat_turns set data=jsonb_set(data,'{confirmations}',coalesce(data->'confirmations','[]'::jsonb)||$2::jsonb) where id=$1`,
        [turn.id, JSON.stringify([issued])]);
      return { status: "confirm", say, confirmationKey: issued.key };
    }
    const refuse = (why: string) => new ChatError(`Not confirmed: ${why}`, 409);
    await this.db.tx(async (db) => {
      const issuer = await db.one<Row>(
        `select id,data from chat_turns where surface='supervisor' and chat_id=$1 and data->'confirmations' @> $2::jsonb for update`,
        [VOICE_CHAT_ID, JSON.stringify([{ key }])]);
      const confirmations: Confirmation[] = issuer?.data?.confirmations ?? [];
      const issued = confirmations.find((entry) => entry.key === key);
      if (!issuer || !issued) throw refuse("unknown confirmation key. Ask the user again.");
      if (issued.fingerprint !== fingerprint) throw refuse("this key was issued for a different action. Call again without a key and ask the user about this one.");
      if (issued.used) throw refuse("this key was already used.");
      if (this.now() - Date.parse(issued.issuedAt) > CONFIRMATION_TTL_MS) throw refuse("the confirmation expired. Call again without a key and ask the user again.");
      if (issuer.id === turn.id) throw refuse("the user has to answer first. Say the question and end your turn.");
      const answered = await db.one(
        `select seq from events where chat_surface='supervisor' and chat_id=$1 and type='user.message' and seq>$2
           and coalesce(payload->>'origin','user')<>'system' limit 1`, [VOICE_CHAT_ID, issued.afterSeq]);
      if (!answered) throw refuse("the user has not answered yet; a system notice is not an answer.");
      await db.rows(`update chat_turns set data=jsonb_set(data,'{confirmations}',$2::jsonb) where id=$1`,
        [issuer.id, JSON.stringify(confirmations.map((entry) => (entry.key === key ? { ...entry, used: true } : entry)))]);
    });
    return null;
  }
}
