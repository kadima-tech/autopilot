import assert from "node:assert/strict";
import test from "node:test";
import { chatEntriesFromPlanning, type NoteRefinementSession, type PlanningAction, type PlanningEvent } from "@autopilot/contracts";
import { planningConversationEntries } from "../src/lib/planning";

const VISIBLE = ["user.message", "agent.message", "action.proposed", "action.result", "panel.focus", "refinement.started", "breakout.opened", "breakout.returned"];
const at = (minute: number) => new Date(Date.UTC(2026, 10, 11, 10, minute)).toISOString();
const event = (seq: number, type: string, payload: Record<string, unknown>, minute: number): PlanningEvent => ({ seq, turnId: "turn_1", type, payload, createdAt: at(minute) });
const session = (id: string, minute: number): NoteRefinementSession => ({ id, projectId: "p", conversationId: "c", status: "open", notes: [], createdAt: at(minute), updatedAt: at(minute) });
const action = (id: string, minute: number): PlanningAction => ({
  id,
  conversationId: "c",
  action: { kind: "create_task", title: id, objective: "Outcome", status: "backlog" } as PlanningAction["action"],
  reason: "",
  status: "pending",
  result: null,
  createdAt: at(minute),
});

test("the contracts planning projector keeps PlanningWorkspace's transcript order", () => {
  // Out of seq order on purpose, with sessions before, between and after the events.
  const events = [
    event(7, "agent.message", { text: "Done" }, 8),
    event(1, "user.message", { text: "Plan" }, 1),
    event(2, "agent.progress", { message: "Reading" }, 1),
    event(3, "panel.focus", { panel: "board", reason: "Look" }, 2),
    event(4, "action.proposed", { actionId: "a1" }, 3),
    event(5, "refinement.started", { sessionId: "s_started" }, 5),
    event(6, "action.result", { actionId: "a0", ok: true }, 6),
  ];
  const sessions = [session("s_first", 0), session("s_started", 5), session("s_mid", 4), session("s_tie", 6), session("s_last", 30)];
  const detail = { actions: [action("a1", 3)], refinements: sessions, breakout: null, breakouts: [] };

  for (const latestPage of [true, false]) {
    const web = planningConversationEntries(events.filter((item) => VISIBLE.includes(item.type)), sessions, { includeSessionsWithoutEvents: latestPage })
      .map((entry) => entry.key);
    const chat = chatEntriesFromPlanning(events, detail, { latestPage })
      .map((entry) => entry.key.replace(/^(event-\d+)-.+$/, "$1"));
    assert.deepEqual(chat, web);
  }
});
