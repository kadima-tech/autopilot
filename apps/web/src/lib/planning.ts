import { PlanningFocusSchema, type NoteRefinementSession, type PlanningEvent, type PlanningFocus } from "@autopilot/contracts";

export interface PlanningPanelState { target: PlanningFocus; follow: boolean; lastSeq: number; pending: PlanningFocus | null; open: boolean }
export const initialPlanningPanel: PlanningPanelState = { target: { panel: "plan", reason: "" }, follow: true, lastSeq: 0, pending: null, open: true };
export type PanelAction = { type: "reset" } | { type: "event"; event: PlanningEvent } | { type: "navigate"; target: PlanningFocus } | { type: "follow" } | { type: "pause" } | { type: "toggle" };
/** Only structured focus events can move the panel. Replays never override a user's choice. */
export function planningPanelReducer(state: PlanningPanelState, action: PanelAction): PlanningPanelState {
  if (action.type === "reset") return { ...initialPlanningPanel };
  if (action.type === "navigate") return { ...state, target: action.target, follow: false, pending: null, open: true };
  if (action.type === "toggle") return { ...state, open: !state.open, follow: false };
  if (action.type === "pause") return { ...state, follow: false };
  if (action.type === "follow") return { ...state, follow: true, target: state.pending ?? state.target, pending: null, open: true };
  if (action.event.type !== "panel.focus" || action.event.seq <= state.lastSeq) return state;
  const parsed = PlanningFocusSchema.safeParse(action.event.payload);
  if (!parsed.success) return { ...state, lastSeq: action.event.seq };
  return state.follow
    ? { ...state, target: parsed.data, lastSeq: action.event.seq, pending: null, open: true }
    : { ...state, pending: parsed.data, lastSeq: action.event.seq };
}
export async function planningRequest<T>(path: string, method = "GET", body?: unknown, signal?: AbortSignal): Promise<T> {
  const response = await fetch(path, { method, headers: body === undefined ? undefined : { "content-type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body), signal });
  const data = await response.json();
  if (!response.ok || data.ok === false) throw new Error(data.error || "Planning request failed");
  return data as T;
}

export type PlanningConversationEntry =
  | { kind: "event"; key: string; at: string; event: PlanningEvent }
  | { kind: "refinement"; key: string; at: string; session: NoteRefinementSession };

/**
 * A refinement session belongs at the point in the conversation where it
 * started, like a message or proposal. Sessions whose `refinement.started`
 * event is outside the current event page keep that place by `createdAt`
 * instead of being appended below everything said afterwards.
 */
export function planningConversationEntries(
  events: PlanningEvent[],
  sessions: NoteRefinementSession[],
  options: { includeSessionsWithoutEvents?: boolean } = {},
): PlanningConversationEntry[] {
  const orderedEvents = [...events].sort((a, b) => a.seq - b.seq);
  const started = new Set(
    orderedEvents
      .filter((event) => event.type === "refinement.started")
      .map((event) => String(event.payload.sessionId ?? "")),
  );
  const sessionEntries = (options.includeSessionsWithoutEvents === false ? [] : sessions)
    .filter((session) => !started.has(session.id))
    .sort((a, b) => Date.parse(a.createdAt) - Date.parse(b.createdAt) || a.id.localeCompare(b.id));
  const entries: PlanningConversationEntry[] = [];
  let cursor = 0;
  for (const event of orderedEvents) {
    const eventAt = Date.parse(event.createdAt);
    while (cursor < sessionEntries.length && Date.parse(sessionEntries[cursor]!.createdAt) <= eventAt) {
      const session = sessionEntries[cursor++]!;
      entries.push({ kind: "refinement", key: `refinement-${session.id}`, at: session.createdAt, session });
    }
    entries.push({ kind: "event", key: `event-${event.seq}`, at: event.createdAt, event });
  }
  for (; cursor < sessionEntries.length; cursor++) {
    const session = sessionEntries[cursor]!;
    entries.push({ kind: "refinement", key: `refinement-${session.id}`, at: session.createdAt, session });
  }
  return entries;
}

/** Keep completed execution out of the operational workers view. */
export function isActivePlanningWorker(worker: {archived:boolean;status:string}) {
  return !worker.archived && ["queued","running","in_progress","needs_action","ready_for_review","ready_to_merge"].includes(worker.status);
}

/**
 * A proposal is live only while it can still be acted on.
 *
 * Superseded, dismissed, applied and failed rows stay in `detail.actions` for
 * the History tab, but must not come back as pending cards in the conversation
 * or the decision panel.
 */
export function isLivePlanningAction(action: {status:string}) {
  return action.status === "pending" || action.status === "applying";
}
export function livePlanningActions<T extends {status:string}>(actions:T[]):T[] {
  return actions.filter(isLivePlanningAction);
}

export function planningHistoryEntry(event: PlanningEvent, actions: import("@autopilot/contracts").PlanningAction[], tasks: {id:string;title:string}[] = []) {
  const action=actions.find(a=>a.id===event.payload.actionId)??(event.payload.action?{action:event.payload.action as import("@autopilot/contracts").PlanningActionInput,reason:String(event.payload.reason??"")}:undefined);
  const target=action ? ("title" in action.action && action.action.title ? action.action.title : "taskId" in action.action ? tasks.find(t=>t.id===(action.action as {taskId:string}).taskId)?.title??action.action.taskId : "task") : "task";
  const operation=action?.action.kind==="create_task"?`Create task: ${target}`:action?.action.kind==="update_task"?`${action.action.status==="cancelled"?"Cancel":"Update"} task: ${target}`:action?.action.kind==="delegate"?`Start worker for ${target}`:action?.action.kind==="refine_note"?`${action.action.intent==="update"?"Update ticket from note":"Create ticket from note"}: ${target}`:"Project change";
  const description=action?.reason??"";
  switch(event.type) {
    case "action.proposed": return {title:`Proposed · ${operation}`,description:event.payload.reason??description};
    case "action.superseded": return {title:`Superseded · ${operation}`,description:String(event.payload.message??description)};
    case "action.result": return {title:`${event.payload.ok?"Applied":"Could not apply"} · ${operation}`,description:event.payload.error??description};
    case "action.dismissed": return {title:`Dismissed · ${operation}`,description};
    case "refinement.started": return {title:"Started a note refinement session",description:String(event.payload.reason??"Read scoped note context before proposing tickets.")};
    case "refinement.note_dismissed": return {title:"Dismissed a note from refinement",description:String(event.payload.reason??"No ticket was created; the note remains recoverable.")};
    case "refinement.proposal_rejected": return {title:"Rejected a refinement proposal",description:"The note was left untouched and no ticket was created."};
    case "refinement.decided": return {title:`${event.payload.decision==="approve"?"Approved":"Rejected"} refinement proposals`,description:`${event.payload.applied??0} applied, ${event.payload.failed??0} could not be applied.`};
    case "plan.updated": return {title:"Updated the project plan",description:String(event.payload.summary??"")};
    case "breakout.opened": return {title:`Opened breakout: ${String(event.payload.title??"focused problem")}`,description:String(event.payload.problem??"")};
    case "breakout.returned": return {title:`Returned breakout findings: ${String(event.payload.title??"breakout")}`,description:String(event.payload.summary??"")};
    case "breakout.linked": return {title:"Linked to a PM thread",description:String(event.payload.parentConversationTitle??"Breakout")};
    case "panel.focus": return {title:"Highlighted context",description:String(event.payload.reason??"")};
    case "turn.status": return {title:({queued:"Waiting for a PM runtime",running:"Reviewing your request",completed:"Finished responding",cancelled:"Stopped at your request",failed:"Could not finish responding"} as Record<string,string>)[String(event.payload.status)]??"PM status changed",description:String(event.payload.error??"")};
    case "agent.progress": {
      const message=String(event.payload.message??"").trim();
      return !message || /^(bash|shell|working|agent progress|tool)$/i.test(message) ? null : {title:message,description:""};
    }
    default:return null;
  }
}

export interface PlanningReplyRequest {
  text: string;
  requestId: string;
  /** Per-turn harness and model override; absent means the project setting. */
  adapter?: string;
  model?: string;
}

export type PlanningReplyResult =
  | { status: "sent"; conversationId: string; requestId: string }
  | { status: "ignored" }
  | { status: "failed"; error: string };

/**
 * The single send path for a reply.
 *
 * The synchronous `inFlight` guard closes the gap between a second Return (or a
 * click arriving before React disables the button) and the next render. A
 * request key is kept after a failure so retrying the same draft is idempotent
 * on the server, and cleared after success so the next reply gets a new one.
 */
export async function sendPlanningReply({
  text,
  busy,
  active,
  inFlight,
  requestKey,
  createRequestId,
  resolveConversation,
  post,
  adapter,
  model,
}: {
  text: string;
  busy: boolean;
  active: boolean;
  inFlight: { current: boolean };
  requestKey: { current: string | null };
  createRequestId: () => string;
  resolveConversation: () => Promise<string>;
  post: (conversationId: string, body: PlanningReplyRequest) => Promise<unknown>;
  adapter?: string;
  model?: string;
}): Promise<PlanningReplyResult> {
  const trimmed = text.trim();
  if (!trimmed || busy || active || inFlight.current) return { status: "ignored" };

  inFlight.current = true;
  try {
    const conversationId = await resolveConversation();
    requestKey.current ??= createRequestId();
    const requestId = requestKey.current;
    await post(conversationId, {
      text: trimmed,
      requestId,
      ...(adapter?.trim() ? { adapter: adapter.trim() } : {}),
      ...(model?.trim() ? { model: model.trim() } : {}),
    });
    requestKey.current = null;
    return { status: "sent", conversationId, requestId };
  } catch (error) {
    return { status: "failed", error: error instanceof Error ? error.message : String(error) };
  } finally {
    inFlight.current = false;
  }
}

export const PLANNING_STATUS_LABELS: Record<string,string> = { backlog:"Backlog",planned:"Planned",in_progress:"In Progress",in_review:"In Review",done:"Done",cancelled:"Cancelled" };
