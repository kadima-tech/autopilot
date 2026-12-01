import {
  SUPERVISOR_INITIATIVE_SUMMARY_MAX, SUPERVISOR_LIMITS, VOICE_CHAT_ID, PmReportSchema, projectConditions, supervisorStatusText,
  INTENT_ACTIVITY_TYPES, chatEntriesFromEvents, intentActivityEntries, AGENT_THREAD_EVENT,
  type ChatProjectionStrategy, type ChatRef, type ChatTurnState, type SupervisorOverview, type SupervisorProject,
  type SupervisorReport, type SupervisorDelegation, type SupervisorInitiative,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { listWorkstreamViews } from "./views";
import type { EventStore } from "./store";
import type { PlanningService } from "./planning";
import { ensurePmConversation } from "./pm-reports";
import { listInitiatives, type InitiativeView } from "./initiatives";
import { SUPERVISOR_CHAT_IDS, SupervisorAgent } from "./supervisor-agent";
import { once } from "./voice-fast";
import { ChatError, type ChatHandler, type ChatSendInput, type ChatEngine } from "./chat/engine";
import { HEAD_OF_PRODUCT_REQUEST_PREFIX } from "./agent-threads";

type Row = Record<string, any>;

/** A project's major initiative one level up: the outcome and its standing, without items, phases or evidence. */
export function supervisorInitiative(initiative: InitiativeView): SupervisorInitiative {
  const summary = initiative.summary.trim();
  return {
    id: initiative.id, title: initiative.title, owner: initiative.owner,
    summary: summary.length > SUPERVISOR_INITIATIVE_SUMMARY_MAX ? `${summary.slice(0, SUPERVISOR_INITIATIVE_SUMMARY_MAX - 1).trimEnd()}…` : summary,
    status: initiative.status, statusLabel: initiative.statusLabel, tone: initiative.tone, headline: initiative.headline,
    updatedAt: initiative.updatedAt,
  };
}

/** Messages as text, with the agent's work folded into intent-only activity like a PM chat. */
const SUPERVISOR_PROJECTION: ChatProjectionStrategy<null> = {
  activityTypes: INTENT_ACTIVITY_TYPES,
  prepare: () => null,
  entries: (row) => INTENT_ACTIVITY_TYPES.has(row.type) ? intentActivityEntries(row) : row.type === AGENT_THREAD_EVENT ? [{
    // One line per question the Head of Product asked a PM; the thread fills in when the page is read.
    key: `supervisor:${row.seq}`, seq: row.seq, turnId: row.turnId, createdAt: row.createdAt, eventType: row.type,
    role: "system", kind: "widget", widget: { type: "agent.thread", data: { threadId: String(row.payload.threadId), exchangeId: String(row.payload.exchangeId) } },
  }] : [{
    key: `supervisor:${row.seq}`, seq: row.seq, turnId: row.turnId, createdAt: row.createdAt,
    role: row.type !== "user.message" ? "agent" : row.payload.origin === "system" ? "system" : "user", kind: "text", text: String(row.payload.text),
  }],
};

/**
 * Operator-only portfolio read model. The current control plane authenticates one
 * operator, not independent user accounts (auth.ts). These routes use that same
 * boundary; no planning/runtime tool token can read or dispatch across projects.
 * PM reports stay in their originating thread. Only explicitly scoped user text
 * and that project's escalation are ever delivered to a PM.
 */
export class SupervisorService implements ChatHandler {
  readonly surfaces = ["supervisor"] as const;
  readonly busyMessage = "The supervisor is routing your message.";
  readonly agent: SupervisorAgent;
  constructor(private db: Db, private store: EventStore, private planning: PlanningService,
    private engine: () => ChatEngine, dataDir = ".data", private cancelRuntime?: (turn: string, runtime: string | null) => void) {
    this.agent = new SupervisorAgent(db,store,()=>this.overview(),dataDir,planning.threads);
    planning.threads.attachWaker("supervisor", ref => this.agent.continueWithReplies(ref));
  }

  async assertExists(ref: ChatRef) {
    if (!SUPERVISOR_CHAT_IDS.includes(ref.id)) throw new ChatError("Supervisor not found", 404);
  }

  async existing(ref: ChatRef, requestKey: string) {
    const turn = await this.db.one<Row>(`select id from chat_turns where surface='supervisor' and chat_id=$1 and request_key=$2`, [ref.id,requestKey]);
    if (turn) return {turnId:String(turn.id)};
    const row = await this.db.one<Row>(
      `select payload from events where chat_surface='supervisor' and chat_id=$1
        and type='supervisor.receipt' and payload->>'requestKey'=$2 order by seq limit 1`, [ref.id, requestKey]);
    return row?.payload.result ?? null;
  }

  private projects() {
    return this.db.rows<Row>(`select id,name,stage from projects order by sort_order,name,id`);
  }

  async overview(): Promise<SupervisorOverview> {
    const projects = await this.projects();
    const views = await listWorkstreamViews(this.db);
    const result: SupervisorProject[] = [];
    for (const project of projects) {
      const conversation = await this.db.one<Row>(
        `select id from planning_conversations where project_id=$1 and kind='pm' order by updated_at desc,id limit 1`, [project.id]);
      // Reports are source events, not a second reporting store. Retain the latest
      // report per workstream and decision, so a newer unrelated success cannot
      // conceal an outstanding escalation.
      // The report events are read once and matched to pm_reports by its key. Joined the other
      // way, each report scanned every event of the PM conversation: seconds on a busy project.
      const rows = await this.db.rows<Row>(
        `with reported as materialized (
           select e.seq,e.chat_id,e.payload,e.payload->>'dedupeKey' as dedupe_key from events e
            where e.chat_surface='planning' and e.type='pm.report'
              and e.chat_id in (select id from planning_conversations where project_id=$1))
         select distinct on (r.workstream_id, case when r.kind='needs_decision' then r.dedupe_key else '' end)
           e.seq,e.chat_id,e.payload,w.status,
           exists(select 1 from attention_items a where a.workstream_id=w.id and a.dedupe_key=e.payload->>'attentionKey') as unresolved
         from reported e join pm_reports r on r.dedupe_key=e.dedupe_key and r.conversation_id=e.chat_id
         join workstreams w on w.id=r.workstream_id
         where r.project_id=$1 and w.project_id=$1 and not w.archived
         order by r.workstream_id, case when r.kind='needs_decision' then r.dedupe_key else '' end, e.seq desc`, [project.id]);
      const reports: SupervisorReport[] = rows.flatMap(row => {
        const parsed = PmReportSchema.safeParse(row.payload);
        return parsed.success ? [{ seq: Number(row.seq), conversationId: String(row.chat_id), report: parsed.data, unresolved: !!row.unresolved }] : [];
      }).sort((a,b) => b.seq-a.seq);
      const work = views.filter((view) => view.projectId === project.id);
      const attention = await this.db.one<Row>(`select count(*)::int as n from attention_items a join workstreams w on w.id=a.workstream_id where w.project_id=$1 and not w.archived`, [project.id]);
      const newestAt = reports[0]?.report.occurredAt ?? null;
      // Older reports remain inspectable, but never certify current health.
      const coveredWork = new Set(reports.map(r=>r.report.workstreamId));
      const coverage = !newestAt || !Number.isFinite(Date.parse(newestAt)) ? "missing"
        : Date.now()-Date.parse(newestAt) > 24*60*60*1000 ? "older"
        : work.some(w=>!coveredWork.has(w.id)) ? "partial" : "current";
      const conditions = projectConditions({ reports, coverageKnown: coverage === "current",
        blocked: reports.some(r => r.unresolved && ["blocked", "needs_decision"].includes(r.report.kind)),
        failed: work.some(w => w.presentation.stopped || w.presentation.state === "run_failed") || reports.some(r => r.unresolved && r.report.kind === "failed"),
        needsDecision: Number(attention?.n ?? 0) > 0,
      });
      // The PM's own record, read the same way its panel reads it, so the two accounts agree.
      const initiatives = await listInitiatives(this.db, project.id);
      const open = initiatives.filter(initiative => initiative.status !== "signed_off")
        .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt));
      result.push({ id: project.id, name: project.name, stage: project.stage,
        conversationId: conversation?.id ?? null, conditions, reports,
        // Work executing or about to, not everything still in play: voice says it as "running".
        activeWork: work.filter(w => w.presentation.state === "working" || w.presentation.state === "queued").length,
        sourceAt: newestAt, coverage,
        initiatives: open.map(supervisorInitiative), initiativesSignedOff: initiatives.length - open.length });
    }
    return { readAt: new Date().toISOString(), limits: SUPERVISOR_LIMITS, projects: result,
      attentionCount: result.filter(p => p.conditions.some(c => ["blocked","at_risk","needs_decision"].includes(c))).length,
      delegations: await this.delegations() };
  }

  private async delegations(): Promise<SupervisorDelegation[]> {
    const rows = await this.db.rows<Row>(
      `select e.seq,e.payload,e.created_at,p.name,t.status,t.summary,t.error
         from events e join projects p on p.id=e.payload->>'projectId'
         join planning_conversations c on c.id=e.payload->>'conversationId' and c.project_id=p.id and c.kind='pm'
         left join chat_turns t on t.id=e.payload->>'turnId' and t.conversation_id=c.id
         where e.chat_surface='supervisor' and e.chat_id=any($1::text[]) and e.type='supervisor.delegated'
         order by e.seq desc limit 200`, [SUPERVISOR_CHAT_IDS]);
    return rows.map(row => ({ seq: Number(row.seq), ...row.payload,
      projectName: row.name, createdAt: toIso(row.created_at)!,
      state: row.status === "running" ? "acknowledged" : row.status === "completed" ? "responded" :
        ["failed","cancelled"].includes(row.status) ? row.status : "queued",
      // A completed PM turn is a response, never a completed engineering outcome.
      response: row.summary ?? row.error ?? null,
    }));
  }

  /**
   * Queue an instruction for one project's PM. The caller records the returned
   * `payload` as a `supervisor.delegated` event on its own chat, which is the receipt.
   */
  async delegate(input: { projectId: string; text: string; requestKey: string; sourceSeq?: number }, overview?: SupervisorOverview) {
    const { projectId, sourceSeq } = input;
    const project = (overview ?? await this.overview()).projects.find(p => p.id === projectId);
    if (!project) throw new ChatError("Project is no longer available", 404);
    let text = input.text;
    let conversationId: string;
    const prior = await this.db.one<Row>(
      `select t.id,t.conversation_id from chat_turns t join planning_conversations c on c.id=t.conversation_id
        where t.request_key=$1 and c.project_id=$2 and c.kind='pm'`, [`${HEAD_OF_PRODUCT_REQUEST_PREFIX}${input.requestKey}`, projectId]);
    if (prior) {
      // Reconcile a PM enqueue that survived an API crash, even if the source
      // escalation has since been resolved. No second PM turn is started.
      conversationId = prior.conversation_id;
    } else if (sourceSeq) {
      const source = project.reports.find(r => r.seq === sourceSeq);
      if (!source || !source.unresolved) throw new ChatError("This escalation has changed. Refresh its source report before replying.", 409);
      conversationId = source.conversationId;
      text = `User reply to your escalation (source report ${sourceSeq}):\n${source.report.text}\n\n${input.text}`;
    } else {
      conversationId = String((await ensurePmConversation(this.db, projectId)).id);
    }
    // A deterministic PM key survives a crash after enqueue but before our
    // receipt. Retrying cannot enqueue a second operation, even after restart.
    const result = await this.engine().send({ surface: "planning", id: conversationId }, {
      text, requestKey: `${HEAD_OF_PRODUCT_REQUEST_PREFIX}${input.requestKey}`, actorId: "supervisor",
    });
    return { project, result, payload: { projectId, conversationId, turnId: result.turnId, text: input.text, sourceSeq: sourceSeq ?? null } };
  }

  async enqueue(ref: ChatRef, input: ChatSendInput) {
    const read = once(() => this.overview());
    const voice = !input.supervisorTarget && ref.id === VOICE_CHAT_ID ? this.agent.voiceTurns : null;
    const fast = voice ? await voice.answer(input, {
      projects: (await this.projects()).map(p => ({ id: String(p.id), name: String(p.name) })), overview: read,
    }) : null;
    if (fast && "turnId" in fast) return fast;
    const overview = await read();
    const projectIds = overview.projects.map(p => p.id);
    if (!input.supervisorTarget) {
      const queued = await this.agent.enqueue(ref,input,overview,fast?.escalated);
      if (queued) return queued;
    }
    let result: Record<string, unknown> = {};
    let answer = `No usable supervisor agent is available. Showing the sourced portfolio report instead.\n\n${supervisorStatusText(overview)}`;
    let payload: Record<string, unknown> | null = null;
    if (input.supervisorTarget) {
      const delegated = await this.delegate({ ...input.supervisorTarget, text: input.text, requestKey: String(input.requestKey) }, overview);
      ({ result, payload } = delegated);
      answer = `Queued for ${delegated.project.name} · Project manager. Awaiting PM acknowledgement. The project's condition and approval rules are unchanged. I will show the PM response separately; it does not mean the requested work is complete.`;
    }
    // Write the user message, receipt and delegation atomically. These are
    // normal unified-chat events, with project provenance for access changes.
    const events = await this.db.tx(async db => {
      const provenance = payload ? [payload.projectId] : projectIds;
      const user = await this.store.appendChat(ref, null, "user.message", { text: input.text, projectIds: provenance, ...(input.voice ? { origin: input.voice.origin } : {}) }, { db });
      const agent = await this.store.appendChat(ref, null, "agent.message", { text: answer, projectIds: provenance, final: true }, { db });
      const confirmed = await this.store.appendChat(ref, null, "supervisor.receipt", { requestKey: input.requestKey, result, projectIds: provenance }, { db });
      const receipt = payload ? await this.store.appendChat(ref, null, "supervisor.delegated", payload, { db }) : null;
      return receipt ? [user, agent, confirmed, receipt] : [user, agent, confirmed];
    });
    this.store.publishChat(events);
    return result;
  }

  async stop(_ref: ChatRef, active: Row) {
    const ended = await this.agent.cancel(String(active.id));
    if (ended) this.cancelRuntime?.(String(active.id),ended.runtimeId);
  }
  async decide(): Promise<never> { throw new ChatError("Use the originating project's existing approval controls."); }

  async project(ref: ChatRef, page: { before?: number; limit: number; turn?: ChatTurnState | null }) {
    const rows = await this.db.rows<Row>(
      `select e.seq,e.turn_id,e.type,e.payload,e.created_at from events e
       where e.chat_surface='supervisor' and e.chat_id=$1 and ($2::bigint is null or e.seq<$2)
         and e.type = any($4::text[]) and coalesce(e.payload->>'final','true')<>'false'
         and (e.type<>'agent.message' or coalesce(e.payload->>'text','')<>'')
         and not exists (select 1 from jsonb_array_elements_text(e.payload->'projectIds') as scoped(project_id)
           where not exists(select 1 from projects p where p.id=scoped.project_id))
       order by e.seq desc limit $3`, [ref.id, page.before ?? null, page.limit+1, ["user.message","agent.message",AGENT_THREAD_EVENT,...INTENT_ACTIVITY_TYPES]]);
    const hasOlder = rows.length > page.limit;
    const entries = await this.planning.threads.withThreads(chatEntriesFromEvents(SUPERVISOR_PROJECTION, rows.slice(0,page.limit).map(row => ({
      seq: Number(row.seq), type: String(row.type), payload: row.payload, createdAt: toIso(row.created_at)!, turnId: row.turn_id??null,
    })), { live: page.before === undefined && page.turn?.status === "running" }));
    if (page.before === undefined && ref.id !== VOICE_CHAT_ID) {
      // Escalations arrive as live views of the originating PM reports, not
      // copied notifications or a second source of approval state.
      for (const project of (await this.overview()).projects) {
        for (const source of project.reports.filter(r=>r.unresolved)) {
          entries.push({key:`supervisor-source:${project.id}:${source.seq}`,seq:null,turnId:null,
            createdAt:source.report.occurredAt,role:"system",kind:"widget",eventType:"pm.report",
            widget:{type:"pm.report",data:{...source.report,supervisorProjectId:project.id,
              supervisorProjectName:project.name,supervisorSourceSeq:source.seq}}});
        }
      }
    }
    return { entries, hasOlder };
  }
}
