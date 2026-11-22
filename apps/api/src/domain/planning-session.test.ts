import assert from "node:assert/strict";
import test from "node:test";
import { PM_SESSION_MAX_CHARS, PM_SESSION_MAX_TURNS, planSession, reportedSession, startedSession, unseenEvents } from "./planning-session";

const next = { adapter: "claude", runtimeId: "rt", profileId: "work" };
const previous = (session: Record<string, unknown>, row: Record<string, unknown> = {}) => ({
  id: "turn1", adapter: "claude", runtime_id: "rt",
  data: { session: { mode: "fresh", turn: 1, chars: 1000, inputChars: 1000, throughSeq: 10, profileId: "work", harnessSessionId: "s1", ...session } },
  ...row,
});

test("a turn resumes the previous session on the same computer, harness and account", () => {
  assert.deepEqual(planSession(previous({}), next), { mode: "resume", sessionId: "s1", previousTurnId: "turn1", turn: 2, charsBefore: 1000, throughSeq: 10 });
});

test("a turn starts fresh when the session cannot or should not be resumed", () => {
  assert.equal(planSession(null, next).mode, "fresh");
  assert.match((planSession(previous({ harnessSessionId: undefined }), next) as any).reason, /no session/);
  assert.match((planSession(previous({}, { adapter: "codex" }), next) as any).reason, /harness changed/);
  assert.match((planSession(previous({}, { runtime_id: "other" }), next) as any).reason, /different computer/);
  assert.match((planSession(previous({ profileId: "home" }), next) as any).reason, /account changed/);
  assert.match((planSession(previous({ turn: PM_SESSION_MAX_TURNS }), next) as any).reason, /compacted after/);
  assert.match((planSession(previous({ chars: PM_SESSION_MAX_CHARS }), next) as any).reason, /budget/);
});

test("a session counts its turns and input, and restarts the count when the harness could not resume", () => {
  const plan = planSession(previous({}), next);
  const state = startedSession(plan, { chars: 500, throughSeq: 20, profileId: "work" });
  assert.equal(state.turn, 2);
  assert.equal(state.chars, 1500);
  assert.deepEqual(reportedSession(state, { sessionId: "s1", resumed: true }).harnessSessionId, "s1");
  const restarted = reportedSession(state, { sessionId: "s2", resumed: false });
  assert.equal(restarted.mode, "fresh");
  assert.equal(restarted.turn, 1);
  assert.equal(restarted.chars, 500);
  assert.equal(restarted.harnessSessionId, "s2");
});

test("a resumed turn receives only events its session has not seen", () => {
  const plan = planSession(previous({}), next) as Extract<ReturnType<typeof planSession>, { mode: "resume" }>;
  const events = [
    { seq: 9, turn_id: null, type: "user.message" },
    { seq: 11, turn_id: "turn1", type: "agent.message" },
    { seq: 12, turn_id: "turn1", type: "action.proposed" },
    { seq: 13, turn_id: "turn1", type: "action.result" },
    { seq: 14, turn_id: null, type: "pm.report" },
    { seq: 15, turn_id: "turn2", type: "user.message" },
  ];
  assert.deepEqual(unseenEvents(events, plan).map((event) => event.seq), [13, 14, 15]);
});
