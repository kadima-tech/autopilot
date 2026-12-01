import { createHash, randomBytes } from "node:crypto";
import { performance } from "node:perf_hooks";
import { z } from "zod";
import {
  SUPERVISOR_ID, VOICE_CHAT_ID, VoiceMessage, VoiceTargetSchema,
  type LeaseToolGrant, type ProjectTaskSummary, type SupervisorOverview, type VoiceTarget, type VoiceTier, type VoiceVia, type WorkstreamView,
} from "@autopilot/contracts";
import { toIso, type Db } from "../db";
import type { EventStore } from "./store";
import type { CommandService } from "./commands";
import type { PlanningService } from "./planning";
import type { SupervisorService } from "./supervisor";
import { supervisorBusyMessage, supervisorRef, type VoiceTurns } from "./supervisor-agent";
import { ChatError, type ChatEngine, type ChatSendInput } from "./chat/engine";
import { turnForToken } from "./chat/turn-store";
import { findProjectTaskRow, listProjectTaskViews } from "./project-tasks";
import { boardStartRequiresApproval, projectRepoChoice } from "./project-task-start";
import { listWorkstreamViews } from "./views";
import { clip, describeVoiceTarget, listVoicePending, loadVoiceScreens, resolveVoiceTarget, spokenTicket } from "./voice-pending";
import { newId } from "./ids";
import { HEAD_OF_PRODUCT_NAME, pmName } from "./agent-threads";
import {
  JEV_VOICE_ESCALATE, chooseVoiceIntentWithJev, loadJevCredential, resolveJevVoiceMinConfidence, type JevDeps,
} from "./jev-routing";
import {
 spokenPending, spokenProjectStatus, spokenScreen, spokenShow, voiceCandidates, voiceConfirmationReply,
  voiceHint, voiceItemTarget, voiceMatchScore, voiceOptions, voiceRoute, voiceScene, type VoiceAction, type VoicePortfolio, type VoiceScene,
} from "./voice-fast";

type Row = Record<string, any>;
const REF = supervisorRef(VOICE_CHAT_ID);

export const VOICE_TOOLS = ["status", "pending", "show", "instruct_pm", "start_work", "stop_work", "decide"] as const;
/** Every tool a chat on the supervisor surface may hold: the voice chat's, and asking a PM a question. */
const SUPERVISOR_TOOLS = [...VOICE_TOOLS, "ask_pm"] as const;
export type VoiceTool = (typeof SUPERVISOR_TOOLS)[number];

/**
 * The Head of Product's tools: read any project, direct its PM and ask its PM
 * a question. It never starts, stops or approves anything itself; a PM it
 * instructs acts within that project's own autonomy and approval rules.
 */
export const HEAD_OF_PRODUCT_TOOLS = ["status", "pending", "instruct_pm", "ask_pm"] as const satisfies readonly VoiceTool[];

/** Which tools each chat on the supervisor surface holds, and the prefix its agent calls them by. */
const CHAT_TOOLS: Record<string, { prefix: string; tools: readonly VoiceTool[] }> = {
  [VOICE_CHAT_ID]: { prefix: "voice", tools: VOICE_TOOLS },
  [SUPERVISOR_ID]: { prefix: "supervisor", tools: HEAD_OF_PRODUCT_TOOLS },
};

const VOICE_TOOL_USAGE: Record<VoiceTool, string> = {
  status:
    'What is going on. No input for the whole portfolio; one project, ticket or workstream by id; or "query" to resolve what the user said (a tracker identifier or part of a title) into candidates: {"query":"COR-4262"} or {"projectId":"<project id>"}',
  pending:
    'Everything waiting on the user (approvals, proposed decisions, requested configuration, blocked or failed work), each with the target to show or decide: {} or {"projectId":"<project id>"}',
  show:
    'Navigate the app to an item and highlight it, with a few words on why: {"target":{"kind":"task","projectId":"<project id>","taskId":"<ticket id>"},"reason":"The ticket you asked about"}. One of the app\'s views, listed under "views" in your context, is {"kind":"view","screen":"<view id>","tab":"<optional tab id>"}',
  instruct_pm:
    'Send an instruction to one project\'s project manager, who acts on it within that project\'s autonomy and approval rules; returns the receipt: {"projectId":"<project id>","text":"Prioritise the login bug this week"}',
  ask_pm:
    'Ask one project\'s project manager a question in an agent-to-agent thread, apart from both of your conversations with the user. The PM\'s reply comes back to you in a later turn that starts by itself: {"projectId":"<project id>","question":"What is the brief for the checkout initiative?"}',
  start_work:
    'Start work on a ticket. Needs the user\'s spoken confirmation; in a project with several repositories it returns the choices until repoId is given: {"projectId":"<project id>","taskId":"<ticket id or identifier>","confirmationKey":"<only on the confirmed second call>"}',
  stop_work:
    'Stop the running work on a workstream. Needs the user\'s spoken confirmation: {"workstreamId":"<workstream id>","confirmationKey":"<only on the confirmed second call>"}',
  decide:
    'Approve or reject a pending decision or approval, using its target from pending. Needs the user\'s spoken confirmation: {"target":{"kind":"approval","workstreamId":"<workstream id>","approvalId":"<approval id>"},"decision":"approve","confirmationKey":"<only on the confirmed second call>"}',
};

const SYSTEM_NOTICE =
  "This message is a system notice raised by the app, not something the user said. Call voice.show on the item in \"about\", then ask the user one short question about it. Take no other action.";

/** What a voice turn's agent is told before its context, which follows inline as JSON. */
export const VOICE_OBJECTIVE =
  "Answer the latest message in the JSON below. It also holds the conversation so far and the state of every project, so read it before reaching for a tool; use your tools for anything it does not show, and before acting on anything that may have changed.";

const CONFIRMATION_TTL_MS = 5 * 60 * 1000;
/** A queued turn's lease and its status calls reuse the overview read for the message while it is this fresh. */
const OVERVIEW_REUSE_MS = 30_000;

const Id = z.string().trim().min(1).max(200);
const Confirmed = { confirmationKey: z.string().min(1).max(200).optional() };
const INPUTS = {
  status: z.object({ projectId: Id.optional(), taskId: Id.optional(), workstreamId: Id.optional(), query: z.string().trim().min(1).max(300).optional() }),
  pending: z.object({ projectId: Id.optional() }),
  show: z.object({ target: VoiceTargetSchema, reason: z.string().trim().min(1).max(500) }),
  instruct_pm: z.object({ projectId: Id, text: z.string().trim().min(1).max(20000) }),
  ask_pm: z.object({ projectId: Id, question: z.string().trim().min(1).max(20000) }),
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

type ConfirmedTool = "start_work" | "stop_work" | "decide";

interface Confirmation {
  key: string;
  fingerprint: string;
  /** The voice chat's newest event when the key was issued; the user's answer must come after it. */
  afterSeq: number;
  issuedAt: string;
  used: boolean;
  /** The call the key was issued for, so a spoken "yes" can run it without the agent. Absent on keys from before that. */
  tool?: ConfirmedTool;
  input?: Record<string, unknown>;
}

/**
 * The turn of a fast answer before it is written. Handlers add to it what
 * they would have appended to the chat, so the whole turn lands in one
 * transaction once the reply is known.
 */
interface DraftTurn {
  id: string;
  /** The message's request key: what makes a retried instruction the same instruction. */
  request: string;
  draft: { events: { type: string; payload: Record<string, unknown> }[]; confirmations: Confirmation[] };
}

/** Why the fast tiers handed a message to the agent, as the turn records it. */
type Escalation = "system_notice" | "no_key" | "jev_failed" | "escalate" | "low_confidence";

interface FastAnswer {
  tier: Exclude<VoiceTier, 2>;
  /** The rule matched or the option chosen. */
  intent: string;
  say: string;
  /** The refusal that became the reply, when the action could not be carried out. */
  error?: string;
  confidence?: number | null;
  jev?: Record<string, unknown> & { ms: number };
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
    /** Transport and env overrides for the Jev client; tests inject a fake fetch. */
    private jev: JevDeps = {},
  ) {
    supervisor.agent.attachVoice(this);
  }

  private overviews = new Map<string, { at: number; overview: SupervisorOverview }>();

  queued(turnId: string, overview: SupervisorOverview) {
    this.overviews.set(turnId, { at: this.now(), overview });
  }

  ended(turnId: string) {
    this.overviews.delete(turnId);
  }

  async overview(turnId: string): Promise<SupervisorOverview> {
    const held = this.overviews.get(turnId);
    if (held && this.now() - held.at < OVERVIEW_REUSE_MS) return held.overview;
    const overview = await this.supervisor.overview();
    this.queued(turnId, overview);
    return overview;
  }

  grants(chatId: string = VOICE_CHAT_ID): LeaseToolGrant[] {
    const chat = CHAT_TOOLS[chatId];
    if (!chat) return [];
    return chat.tools.map((tool) => ({ id: `${chat.prefix}.${tool}`, url: `${this.apiUrl}/api/voice/tools/${tool}`, usage: VOICE_TOOL_USAGE[tool] }));
  }

  async objective(turn: Row, transcript: Row[], overview: SupervisorOverview) {
    const voice = turn.data?.voice ?? {};
    const latest = transcript.at(-1);
    const likely: unknown[] = turn.data?.hint ?? [];
    const context = {
      now: new Date(this.now()).toISOString(),
      message: { text: latest?.text ?? "", origin: voice.origin ?? "user" },
      ...(voice.origin === "system" ? { notice: SYSTEM_NOTICE } : {}),
      ...(voice.about ? { about: { target: voice.about, description: await describeVoiceTarget(this.db, voice.about) } } : {}),
      ...(voice.view ? { screen: voice.view } : {}),
      views: (await loadVoiceScreens(this.db)).map((screen) => ({ id: screen.id, title: screen.title, tabs: screen.tabs.map((tab) => tab.id) })),
      ...(likely.length ? { likely: { note: "What the user's words most plausibly name, matched before you were asked. A guess: check it with voice.status before acting on it.", candidates: likely } } : {}),
      // An acknowledgement is answered with an empty reply, which is not part of the conversation.
      transcript: transcript.filter((entry) => entry.type !== "agent.message" || entry.text).map((entry) => ({
        role: entry.type === "agent.message" ? "you" : entry.origin === "system" ? "system notice" : "user",
        text: entry.text,
      })),
      portfolio: overview,
    };
    return `${VOICE_OBJECTIVE}\n\n${JSON.stringify(context)}`;
  }

  /**
   * `POST /api/voice/messages`: a spoken command, or a notice the app raises
   * about an item. The engine checks the request key and that no voice turn is
   * active, then the tiers are tried in order (`answer`): tier 0 and 1 reply
   * at once, tier 2 queues the agent's turn.
   */
  async message(body: unknown) {
    const parsed = VoiceMessage.safeParse(body);
    if (!parsed.success) throw new ChatError(parsed.error.issues[0]?.message ?? "Invalid message");
    const { text, requestKey, origin, about, view } = parsed.data;
    const target = about ? await resolveVoiceTarget(this.db, about) : undefined;
    return this.engine().send(REF, { text, requestKey, voice: { origin: origin ?? "user", ...(target ? { about: target } : {}), ...(view ? { view } : {}) } });
  }

  /**
   * The fast tiers for one message. The app answers the exact commands itself
   * and never sends them. Tier 0 here answers a pending confirmation without a
   * model; tier 1 lets Jev choose one offered action. Either writes the whole
   * turn and returns it. Otherwise the turn data for the agent's turn (tier 2)
   * says why, and what the message plausibly names.
   */
  async answer(input: ChatSendInput, portfolio: VoicePortfolio): Promise<{ turnId: string } | { escalated: Record<string, unknown> }> {
    const started = performance.now();
    const elapsed = () => Math.round(performance.now() - started);
    const voice = input.voice ?? { origin: "user" as const };
    const escalate = (reason: Escalation, more: { jev?: FastAnswer["jev"]; hint?: unknown[] } = {}) => ({
      escalated: {
        tier: 2, intent: "agent", escalated: reason, ...(more.jev ? { jev: more.jev } : {}), ...(more.hint?.length ? { hint: more.hint } : {}),
        timings: { fast: elapsed(), ...(more.jev ? { jev: more.jev.ms } : {}) },
      },
    });
    // A notice is the app speaking; only the user's own words confirm or command.
    if (voice.origin === "system") return escalate("system_notice");

    const turn: DraftTurn = { id: newId("sturn"), request: input.requestKey ?? "", draft: { events: [], confirmations: [] } };
    const scene = voiceScene(this.db, input.text, voice.view, portfolio,
      { pending: () => listVoicePending(this.db), screens: () => loadVoiceScreens(this.db) });
    const reply = (answer: Omit<FastAnswer, "say" | "error">, done: { say: string; error?: string }) =>
      this.record(turn, input, scene.projects, { ...answer, ...done }, elapsed);

    const confirmation = voiceConfirmationReply(input.text);
    const waiting = confirmation ? await this.waitingConfirmation() : null;
    if (confirmation && waiting) {
      return reply({ tier: 0, intent: `confirm:${confirmation}:${waiting.tool}` },
        confirmation === "yes" ? await this.attempt(() => this.confirmed(turn, waiting, input.text)) : await this.declined(waiting));
    }

    const env = this.jev.env ?? process.env;
    const items = await scene.items();
    const credential = await loadJevCredential(this.db, "", env);
    if (!credential) return escalate("no_key", { hint: voiceHint(voiceCandidates(input.text, items)) });
    const offered = voiceOptions(scene, items, await scene.pending(), await scene.overview(), await scene.screens());
    const hint = voiceHint(offered.candidates);
    const asked = performance.now();
    const chosen = await chooseVoiceIntentWithJev({ credential, query: input.text, state: offered.state, options: offered.options }, this.jev);
    const jev = {
      ms: Math.round(performance.now() - asked), offered: chosen.offered, trimmed: chosen.trimmed,
      ...(chosen.ok ? { choice: chosen.choice, confidence: chosen.confidence } : { code: chosen.code }),
    };
    if (!chosen.ok) return escalate("jev_failed", { jev, hint });
    if (chosen.choice === JEV_VOICE_ESCALATE) return escalate("escalate", { jev, hint });
    const threshold = resolveJevVoiceMinConfidence(env);
    const action = offered.actions.get(chosen.choice);
    if (!action || chosen.confidence === null || chosen.confidence < threshold) return escalate("low_confidence", { jev: { ...jev, threshold }, hint });
    return reply({ tier: 1, intent: chosen.choice, confidence: chosen.confidence, jev }, await this.attempt(() => this.perform(action, turn, scene)));
  }

  /** A refusal a handler raises is the reply; anything else is a failure of the request. */
  private async attempt(act: () => Promise<string>): Promise<{ say: string; error?: string }> {
    try {
      return { say: await act() };
    } catch (error) {
      if (!(error instanceof ChatError)) throw error;
      return { say: error.message.startsWith(NOT_CONFIRMED) ? "I could not confirm that. Please ask me again." : error.message, error: error.message };
    }
  }

  /** Carry out what a fast tier chose and return the sentence to speak. A changing tool gets no key, so it only asks. */
  private async perform(action: VoiceAction, turn: DraftTurn, scene: VoiceScene): Promise<string> {
    switch (action.do) {
      case "show": {
        const { target } = await this.show(turn, { target: action.target, reason: action.reason });
        if (target.kind === "view") return spokenScreen(await scene.screens(), target);
        return spokenShow(target, await describeVoiceTarget(this.db, target));
      }
      case "pending": {
        const items = await scene.pending();
        await this.show(turn, { target: { kind: "needs-you" }, reason: "What needs you" });
        return spokenPending(items);
      }
      case "status": {
        const { target } = await this.show(turn, { target: voiceItemTarget(action.item), reason: "What you asked about" });
        const project = action.item.kind === "project" ? (await scene.overview()).projects.find((candidate) => candidate.id === action.item.id) : undefined;
        return project ? spokenProjectStatus(project) : describeVoiceTarget(this.db, target);
      }
      case "instruct_pm": {
        const sent = await this.instructPm(turn, { projectId: action.projectId, text: scene.text });
        return `Sent to the project manager of ${sent.projectName}: ${clip(scene.text, 140)}. It is queued, not done yet.`;
      }
      case "tool": {
        const result = await this.run(action.tool, turn, action.input) as { say?: string };
        if (!result.say) throw new Error(`voice.${action.tool} returned nothing to say`);
        return result.say;
      }
    }
  }

  /** The confirmation a bare "yes" or "no" answers: one the newest voice turn asked for, still open. Anything said in between withdraws it. */
  private async waitingConfirmation(): Promise<(Confirmation & { tool: ConfirmedTool; input: Record<string, unknown> }) | null> {
    const latest = await this.db.one<Row>(
      `select data from chat_turns where surface='supervisor' and chat_id=$1 order by created_at desc, id desc limit 1`, [VOICE_CHAT_ID]);
    const open = ((latest?.data?.confirmations ?? []) as Confirmation[]).filter((entry) =>
      !entry.used && entry.tool && entry.input && this.now() - Date.parse(entry.issuedAt) <= CONFIRMATION_TTL_MS);
    return (open.at(-1) as (Confirmation & { tool: ConfirmedTool; input: Record<string, unknown> }) | undefined) ?? null;
  }

  /**
   * `GET /api/voice/turns`: how the newest voice messages were routed, newest
   * first, for working out why one reached the agent. Only the listed fields
   * leave the turn's data, so no confirmation key or token does.
   */
  async turns(limit: unknown) {
    const count = Math.min(100, Math.max(1, Math.trunc(Number(limit)) || 20));
    const rows = await this.db.rows<Row>(
      `select t.id,t.status,t.error,t.adapter,t.model,t.profile_id,t.data,t.created_at,t.finished_at,
          (select e.payload->>'text' from events e where e.turn_id=t.id and e.chat_surface='supervisor' and e.type='user.message' order by e.seq limit 1) as text
         from chat_turns t where t.surface='supervisor' and t.chat_id=$1 order by t.created_at desc, t.id desc limit $2`, [VOICE_CHAT_ID, count]);
    return {
      turns: rows.map((row) => {
        const data = row.data ?? {};
        const agent = data.tier === 2;
        return {
          id: String(row.id), text: String(row.text ?? ""), origin: data.voice?.origin ?? "user", status: String(row.status), error: row.error ?? null,
          tier: data.tier ?? null, intent: data.intent ?? null, confidence: data.confidence ?? null, jev: data.jev ?? null,
          escalated: data.escalated ?? null, route: agent ? voiceRoute(data) : null, timings: data.timings ?? null,
          agent: agent ? { adapter: String(row.adapter), model: String(row.model), profileId: row.profile_id ?? null } : null,
          createdAt: toIso(row.created_at), finishedAt: toIso(row.finished_at),
        };
      }),
    };
  }

  /** The user said yes: run the call the key was issued for, through the same handler and the same gate as the agent's second call. */
  private async confirmed(turn: DraftTurn, waiting: Confirmation & { tool: ConfirmedTool; input: Record<string, unknown> }, text: string): Promise<string> {
    const result = await this.run(waiting.tool, turn, {
      ...waiting.input, confirmationKey: waiting.key, ...(waiting.tool === "decide" ? { confirmation: text.slice(0, 500) } : {}),
    }) as { status?: string; say?: string; target?: VoiceTarget; approvalId?: unknown; decision?: string };
    if (result.status !== "done") return result.say ?? "That could not be done.";
    if (result.target) await this.show(turn, { target: result.target, reason: "What you confirmed" });
    if (waiting.tool === "stop_work") return "Stopped.";
    if (waiting.tool === "decide") return result.decision === "approve" ? "Approved." : "Rejected.";
    return result.approvalId ? "Done. It now waits for approval before a worker starts." : "Started.";
  }

  private async declined(waiting: Confirmation): Promise<{ say: string }> {
    await this.db.tx(async (db) => {
      const issuer = await this.issuer(db, waiting.key);
      if (issuer) await this.markUsed(db, issuer, waiting.key);
    });
    return { say: "Okay, I did not do that." };
  }

  /** Write a fast answer as one finished turn: the message, what the handlers added, then the reply. */
  private async record(turn: DraftTurn, input: ChatSendInput, projects: VoiceScene["projects"], answer: FastAnswer, elapsed: () => number) {
    const projectIds = projects.map((project) => project.id);
    const voice = input.voice ?? { origin: "user" as const };
    const events = await this.db.tx(async (db) => {
      // Entering as running makes the one-active-turn index refuse this answer while another voice turn holds the chat.
      const claimed = await db.one(
        `insert into chat_turns(id,surface,chat_id,request_key,status,adapter,model,started_at)
         values($1,'supervisor',$2,$3,'running','','',now()) on conflict do nothing returning id`, [turn.id, VOICE_CHAT_ID, input.requestKey ?? null]);
      if (!claimed) throw new ChatError(supervisorBusyMessage(true), 409);
      const written = [await this.store.appendChat(REF, turn.id, "user.message", { text: input.text, projectIds, origin: voice.origin }, { db })];
      for (const event of turn.draft.events) written.push(await this.store.appendChat(REF, turn.id, event.type, event.payload, { db }));
      const total = elapsed();
      const via: VoiceVia = { tier: answer.tier, ms: total };
      const final = await this.store.appendChat(REF, turn.id, "agent.message", { text: answer.say, projectIds, final: true, via }, { db });
      written.push(final);
      const { say, jev, ...outcome } = answer;
      const data = {
        projectIds, voice, ...outcome, ...(jev ? { jev } : {}), timings: { total, ...(jev ? { jev: jev.ms } : {}) },
        ...(turn.draft.confirmations.length ? { confirmations: turn.draft.confirmations.map((entry) => ({ ...entry, afterSeq: final.seq })) } : {}),
      };
      await db.rows(`update chat_turns set status='completed', summary=$2, data=$3::jsonb, finished_at=now() where id=$1`, [turn.id, say, JSON.stringify(data)]);
      return written;
    });
    this.store.publishChat(events);
    return { turnId: turn.id };
  }

  /** A handler's addition to the chat: appended now on the agent's turn, kept for the write on a draft. */
  private async emit(turn: Row, type: string, payload: Record<string, unknown>) {
    if (turn.draft) (turn as DraftTurn).draft.events.push({ type, payload });
    else await this.store.appendChat(supervisorRef(String(turn.chat_id ?? VOICE_CHAT_ID)), String(turn.id), type, payload);
  }

  stop() {
    return this.engine().stop(REF);
  }

  private async authorize(token: string): Promise<Row> {
    const turn = await turnForToken(this.db, token);
    if (!turn || turn.surface !== "supervisor" || !CHAT_TOOLS[String(turn.chat_id)]) throw new Error("Invalid or expired voice tool token");
    return turn;
  }

  /**
   * `POST /api/voice/tools/:key`, authorised only by a running voice or Head
   * of Product turn's token. Each chat may call only the tools it was granted.
   */
  async tool(token: string, key: string, body: unknown): Promise<{ ok: true; result: unknown }> {
    const turn = await this.authorize(token);
    if (!(CHAT_TOOLS[String(turn.chat_id)]!.tools as readonly string[]).includes(key)) throw new ChatError(`Unknown voice tool ${key}`, 404);
    const raw = z.object({ input: z.unknown().optional() }).parse(body ?? {}).input ?? {};
    return { ok: true, result: await this.run(key as VoiceTool, turn, raw) };
  }

  /** One tool call, for the agent's turn or a fast tier's draft: the input is checked, then the handler runs. */
  private async run(tool: VoiceTool, turn: Row, raw: unknown): Promise<unknown> {
    const parsed = INPUTS[tool].safeParse(raw);
    if (!parsed.success) throw new ChatError(parsed.error.issues[0]?.message ?? "Invalid input");
    const handlers: { [K in VoiceTool]: (turn: Row, input: z.infer<(typeof INPUTS)[K]>) => Promise<unknown> } = {
      status: (turn, input) => this.status(turn, input),
      pending: async (_turn, input) => {
        const items = await listVoicePending(this.db, input.projectId);
        return { count: items.length, items };
      },
      show: (turn, input) => this.show(turn, input),
      instruct_pm: (turn, input) => this.instructPm(turn, input),
      ask_pm: (turn, input) => this.askPm(turn, input),
      start_work: (turn, input) => this.startWork(turn, input),
      stop_work: (turn, input) => this.stopWork(turn, input),
      decide: (turn, input) => this.decide(turn, input),
    };
    return (handlers[tool] as (turn: Row, input: unknown) => Promise<unknown>)(turn, parsed.data);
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

  private async status(turn: Row, input: z.infer<typeof INPUTS.status>) {
    const overview = await this.overview(String(turn.id));
    const projectView = (project: SupervisorOverview["projects"][number]) => ({
      projectId: project.id, name: project.name, stage: project.stage, conditions: project.conditions,
      activeWork: project.activeWork, coverage: project.coverage,
      unresolved: project.reports.filter((entry) => entry.unresolved).map((entry) => entry.report.text),
      initiatives: project.initiatives.map((initiative) => ({ title: initiative.title, status: initiative.statusLabel, headline: initiative.headline })),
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
    await this.emit(turn, "ui.focus", { target, reason: input.reason });
    return { shown: true, target };
  }

  private async instructPm(turn: Row, input: z.infer<typeof INPUTS.instruct_pm>) {
    // Stable for this turn and instruction, so a repeated call cannot queue a second PM turn.
    const requestKey = `voice:${turn.request || turn.id}:${createHash("sha256").update(`${input.projectId}\n${input.text}`).digest("hex").slice(0, 16)}`;
    const { project, result, payload } = await this.supervisor.delegate({ projectId: input.projectId, text: input.text, requestKey });
    if (!result.duplicate) await this.emit(turn, "supervisor.delegated", payload);
    return {
      status: "queued", projectName: project.name, conversationId: payload.conversationId, turnId: payload.turnId,
      note: "Queued for the project manager. That is a receipt, not a completed outcome.",
      target: { kind: "project", projectId: project.id } satisfies VoiceTarget,
    };
  }

  /**
   * A question for one project's PM, in the thread between the Head of
   * Product and that PM. Both chats get one line; the reply comes back as the
   * Head of Product's next turn.
   */
  private async askPm(turn: Row, input: z.infer<typeof INPUTS.ask_pm>) {
    const project = (await this.overview(String(turn.id))).projects.find((candidate) => candidate.id === input.projectId);
    if (!project) throw new ChatError("Project is no longer available", 404);
    // Stable for this turn and question, so a repeated call cannot ask twice.
    const requestKey = `${turn.request || turn.id}:${createHash("sha256").update(`${input.projectId}\n${input.question}`).digest("hex").slice(0, 16)}`;
    const asked = await this.planning.threads.ask({
      projectId: project.id,
      asker: { kind: "head_of_product", ref: supervisorRef(String(turn.chat_id ?? SUPERVISOR_ID)), name: HEAD_OF_PRODUCT_NAME },
      answerer: { kind: "pm", id: project.id, name: pmName(project.name) },
    }, { question: input.question, requestKey, turnId: String(turn.id) });
    return {
      ...asked, projectName: project.name,
      note: "Asked. The PM's reply comes back to you in a later turn, which starts by itself; end this turn and tell the user what you asked.",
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
    const waiting = await this.confirm(turn, input,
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
        where r.status in ('queued','leased','running','recovering','pending_approval') and ($1::text is null or r.id=$1) and ($2::text is null or w.id=$2)
        order by r.created_at desc limit 1`, [input.runId ?? null, input.workstreamId ?? null]);
    if (!run) return { status: "nothing_to_stop", say: "Nothing is running there right now." };
    const waiting = await this.confirm(turn, input, { tool: "stop_work", runId: String(run.id) },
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
    const waiting = await this.confirm(turn, input, { tool: "decide", kind: target.kind, id, decision: input.decision },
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
  private async confirm(turn: Row, input: { confirmationKey?: string }, action: { tool: ConfirmedTool } & Record<string, unknown>, say: string) {
    const fingerprint = createHash("sha256").update(JSON.stringify(Object.entries(action).sort(([a], [b]) => a.localeCompare(b)))).digest("hex");
    const { confirmationKey: key, ...call } = input;
    if (!key) {
      const newest = await this.db.one<Row>(`select coalesce(max(seq),0) as seq from events where chat_surface='supervisor' and chat_id=$1`, [VOICE_CHAT_ID]);
      const issued: Confirmation = {
        key: randomBytes(16).toString("hex"), fingerprint, afterSeq: Number(newest?.seq ?? 0),
        issuedAt: new Date(this.now()).toISOString(), used: false, tool: action.tool, input: call,
      };
      if (turn.draft) (turn as DraftTurn).draft.confirmations.push(issued);
      else {
        await this.db.rows(
          `update chat_turns set data=jsonb_set(data,'{confirmations}',coalesce(data->'confirmations','[]'::jsonb)||$2::jsonb) where id=$1`,
          [turn.id, JSON.stringify([issued])]);
      }
      return { status: "confirm", say, confirmationKey: issued.key };
    }
    const refuse = (why: string) => new ChatError(`${NOT_CONFIRMED}: ${why}`, 409);
    await this.db.tx(async (db) => {
      const issuer = await this.issuer(db, key);
      const issued = issuer?.confirmations.find((entry) => entry.key === key);
      if (!issuer || !issued) throw refuse("unknown confirmation key. Ask the user again.");
      if (issued.fingerprint !== fingerprint) throw refuse("this key was issued for a different action. Call again without a key and ask the user about this one.");
      if (issued.used) throw refuse("this key was already used.");
      if (this.now() - Date.parse(issued.issuedAt) > CONFIRMATION_TTL_MS) throw refuse("the confirmation expired. Call again without a key and ask the user again.");
      if (issuer.id === turn.id) throw refuse("the user has to answer first. Say the question and end your turn.");
      // A draft is the answer to the user's own message, which is written with it.
      const answered = turn.draft || await db.one(
        `select seq from events where chat_surface='supervisor' and chat_id=$1 and type='user.message' and seq>$2
           and coalesce(payload->>'origin','user')<>'system' limit 1`, [VOICE_CHAT_ID, issued.afterSeq]);
      if (!answered) throw refuse("the user has not answered yet; a system notice is not an answer.");
      await this.markUsed(db, issuer, key);
    });
    return null;
  }

  /** The turn that issued a key, locked, with every confirmation it holds. */
  private async issuer(db: Db, key: string): Promise<{ id: string; confirmations: Confirmation[] } | null> {
    const row = await db.one<Row>(
      `select id,data from chat_turns where surface='supervisor' and chat_id=$1 and data->'confirmations' @> $2::jsonb for update`,
      [VOICE_CHAT_ID, JSON.stringify([{ key }])]);
    return row ? { id: String(row.id), confirmations: row.data?.confirmations ?? [] } : null;
  }

  private async markUsed(db: Db, issuer: { id: string; confirmations: Confirmation[] }, key: string) {
    await db.rows(`update chat_turns set data=jsonb_set(data,'{confirmations}',$2::jsonb) where id=$1`,
      [issuer.id, JSON.stringify(issuer.confirmations.map((entry) => (entry.key === key ? { ...entry, used: true } : entry)))]);
  }
}

const NOT_CONFIRMED = "Not confirmed";
