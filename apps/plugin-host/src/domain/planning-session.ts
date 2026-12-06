/**
 * How a PM or breakout turn uses its harness session.
 *
 * A turn resumes the session the previous turn of the same conversation left,
 * so the agent keeps what it already read and only receives what is new. That
 * saves the tokens of re-sending the brief and the conversation on every turn.
 * A session is not kept forever: after a number of turns, or once it has been
 * sent enough text, the next turn starts a fresh session from the curated
 * project brief and the recent conversation. That restart is the compaction:
 * whatever the old session accumulated (tool output, stale briefs) is dropped,
 * and the brief carries what still matters.
 *
 * The state lives on the turn row (`chat_turns.data.session`), so no extra
 * table is needed and every turn says how it started.
 */

type Row = Record<string, any>;

/** Turns one harness session serves before the next turn compacts into a fresh one. */
export const PM_SESSION_MAX_TURNS = 10;
/**
 * Characters of turn input one session may receive before it is compacted.
 * Roughly 60k tokens of what the platform sent; tool output adds to the real
 * context, which the turn cap bounds.
 */
export const PM_SESSION_MAX_CHARS = 240_000;

/** What a turn records about its harness session. */
export interface PlanningSessionState {
  mode: "fresh" | "resumed";
  /** Why a fresh session started instead of resuming. */
  reason?: string;
  /** The turn whose session this one resumed. */
  resumedFrom?: string;
  /** This turn's position in its session, starting at 1. */
  turn: number;
  /** Turn input sent into this session so far, including this turn. */
  chars: number;
  /** This turn's own input. */
  inputChars: number;
  /** The account the session belongs to; a harness keeps sessions per account. */
  profileId: string | null;
  /** The last conversation event this turn's input covered. */
  throughSeq: number;
  /** Reported by the harness once the session started. */
  harnessSessionId?: string;
}

export type SessionPlan =
  | { mode: "resume"; sessionId: string; previousTurnId: string; turn: number; charsBefore: number; throughSeq: number }
  | { mode: "fresh"; reason: string };

/** The session state a turn row carries, when it has one. */
export function sessionState(turn: Row | null | undefined): PlanningSessionState | null {
  const state = turn?.data?.session;
  return state && typeof state === "object" ? (state as PlanningSessionState) : null;
}

/**
 * Decide whether a turn resumes the previous session or starts fresh.
 *
 * `previous` is the conversation's latest completed or steered turn. A harness
 * keeps sessions on the computer and account that ran them, so a session is
 * resumed only on the same runtime, adapter and account.
 */
export function planSession(previous: Row | null, next: { adapter: string; runtimeId: string; profileId: string | null }): SessionPlan {
  const state = sessionState(previous);
  if (!previous || !state) return { mode: "fresh", reason: "no earlier session" };
  if (!state.harnessSessionId) return { mode: "fresh", reason: "the earlier turn reported no session" };
  if (previous.adapter !== next.adapter) return { mode: "fresh", reason: "the harness changed" };
  if (previous.runtime_id !== next.runtimeId) return { mode: "fresh", reason: "a different computer runs this turn" };
  if ((state.profileId ?? null) !== (next.profileId ?? null)) return { mode: "fresh", reason: "the account changed" };
  if (state.turn >= PM_SESSION_MAX_TURNS) return { mode: "fresh", reason: `compacted after ${state.turn} turns` };
  if (state.chars >= PM_SESSION_MAX_CHARS) return { mode: "fresh", reason: "compacted: the session grew past its budget" };
  return { mode: "resume", sessionId: state.harnessSessionId, previousTurnId: String(previous.id), turn: state.turn + 1, charsBefore: state.chars, throughSeq: state.throughSeq };
}

/** The state a turn records when it is leased. */
export function startedSession(plan: SessionPlan, input: { chars: number; throughSeq: number; profileId: string | null }): PlanningSessionState {
  const common = { inputChars: input.chars, throughSeq: input.throughSeq, profileId: input.profileId };
  return plan.mode === "resume"
    ? { mode: "resumed", resumedFrom: plan.previousTurnId, turn: plan.turn, chars: plan.charsBefore + input.chars, ...common }
    : { mode: "fresh", reason: plan.reason, turn: 1, chars: input.chars, ...common };
}

/**
 * The state once the harness reports its session. A harness that could not
 * find the session to resume starts a new one (Claude does this when the
 * session is gone), so the count restarts with this turn.
 */
export function reportedSession(state: PlanningSessionState, report: { sessionId: string; resumed: boolean }): PlanningSessionState {
  if (state.mode === "resumed" && !report.resumed) {
    const { resumedFrom: _resumedFrom, ...rest } = state;
    return { ...rest, mode: "fresh", reason: "the harness could not resume the earlier session", turn: 1, chars: state.inputChars, harnessSessionId: report.sessionId };
  }
  return { ...state, harnessSessionId: report.sessionId };
}

/**
 * Conversation events a resumed session has not seen: everything after the
 * previous turn's input, except what the previous turn itself said (it is in
 * the session already). Results of its proposals are kept, since an approval
 * or rejection after the turn ended is news to it.
 */
export function unseenEvents(events: Row[], plan: Extract<SessionPlan, { mode: "resume" }>): Row[] {
  return events.filter((event) => Number(event.seq) > plan.throughSeq && !(String(event.turn_id ?? "") === plan.previousTurnId && (event.type === "agent.message" || event.type === "action.proposed")));
}

export const RESUMED_TURN_HINT = [
  "This turn resumes your harness session for this conversation: the project brief you started from, your earlier turns and your tool results are already in your context. Below is only what is new since your last turn.",
  "If your context does not hold this conversation's earlier turns (the harness started a new session), first run `autopilot planning context --input '{\"turn\":\"full\"}'`: it returns the project brief and the recent conversation.",
  "The project may have changed since your brief; `autopilot planning context` reads the current state.",
].join("\n");
