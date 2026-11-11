import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { PlanningAction, PlanningBreakout, PlanningEvent } from "@autopilot/contracts";
import { BreakoutCard, BreakoutList, BreakoutReturnDialog } from "../src/components/PlanningWorkspace";
import { planningHistoryEntry } from "../src/lib/planning";

const breakout: PlanningBreakout = {
  id: "breakout1",
  projectId: "p1",
  parentConversationId: "pm1",
  parentConversationTitle: "Project manager",
  conversationId: "conv1",
  title: "Pricing model",
  problem: "Decide how usage pricing should work.",
  status: "open",
  summary: null,
  noteIds: [],
  actionIds: [],
  createdAt: "2026-01-01T00:00:00.000Z",
  updatedAt: "2026-01-01T00:00:00.000Z",
  returnedAt: null,
};

test("a breakout card links back to the PM thread and shows its open state", () => {
  const html = renderToStaticMarkup(createElement(BreakoutCard, { breakout, busy: false, onOpen: () => {} }));
  assert.match(html, /Pricing model/);
  assert.match(html, /Decide how usage pricing should work/);
  assert.match(html, /Open breakout/);
  assert.match(html, /Linked from Project manager/);
  assert.match(html, /not returned to this PM thread yet/);
  assert.match(html, /data-breakout-status="open"/);
});

test("a returned breakout shows the summary and traceable findings without claiming work started", () => {
  const returned: PlanningBreakout = {
    ...breakout,
    status: "returned",
    summary: "Weekly digest first; one ticket proposal is pending.",
    noteIds: ["note1"],
    actionIds: ["action1"],
    returnedAt: "2026-01-02T00:00:00.000Z",
  };
  const html = renderToStaticMarkup(createElement(BreakoutCard, { breakout: returned, busy: false, onOpen: () => {} }));
  assert.match(html, /Returned to PM/);
  assert.match(html, /Weekly digest first/);
  assert.match(html, /1 note · 1 ticket proposal returned/);
  assert.match(html, /Nothing was created or started by returning/);
  assert.match(html, /data-breakout-status="returned"/);
});

test("the project breakout list is findable later, with an honest empty state", () => {
  const html = renderToStaticMarkup(createElement(BreakoutList, { breakouts: [breakout], busy: false, onOpen: () => {} }));
  assert.match(html, /aria-label="Project breakouts"/);
  assert.match(html, /Pricing model/);
  const empty = renderToStaticMarkup(createElement(BreakoutList, { breakouts: [], busy: false, onOpen: () => {} }));
  assert.match(empty, /No breakouts yet/);
  assert.match(empty, /Open one from a PM conversation/);
});

test("the return dialog requires a reviewed summary and leaves ticket approval explicit", () => {
  const events: PlanningEvent[] = [
    {
      seq: 1,
      turnId: "t1",
      type: "notes.created",
      payload: { created: [{ noteId: "note1", title: "First-run setup is too long" }] },
      createdAt: "2026-01-01T00:00:00.000Z",
    },
    {
      seq: 2,
      turnId: "t1",
      type: "agent.message",
      payload: { text: "Findings: shorten first-run setup. One ticket proposal is ready." },
      createdAt: "2026-01-01T00:00:01.000Z",
    },
  ];
  const actions: PlanningAction[] = [
    {
      id: "action1",
      conversationId: "conv1",
      action: { kind: "create_task", title: "Shorten first-run setup", objective: "Fewer steps.", status: "backlog" },
      reason: "One focused outcome",
      status: "pending",
      result: null,
      createdAt: "2026-01-01T00:00:02.000Z",
    },
  ];
  const html = renderToStaticMarkup(createElement(BreakoutReturnDialog, {
    breakout,
    events,
    actions,
    busy: false,
    onClose: () => {},
    onReturn: () => {},
  }));
  assert.match(html, /Return findings to PM/);
  assert.match(html, /Findings: shorten first-run setup/);
  assert.match(html, /First-run setup is too long/);
  assert.match(html, /Shorten first-run setup/);
  assert.match(html, /No ticket is created and no worker starts until you approve a proposal/);
  assert.match(html, /Returned proposals stay pending/);
  assert.match(html, /Return to PM thread/);
  assert.match(html, /type="checkbox"/);
  assert.match(html, /checked=""/);
});

test("breakout events appear in planning history as links, not silent side chats", () => {
  const opened = planningHistoryEntry({
    seq: 1,
    turnId: null,
    type: "breakout.opened",
    payload: { breakoutId: "breakout1", title: "Pricing model", problem: "Decide pricing." },
    createdAt: "2026-01-01T00:00:00.000Z",
  }, [], []);
  assert.equal(opened?.title, "Opened breakout: Pricing model");
  assert.equal(opened?.description, "Decide pricing.");
  const returned = planningHistoryEntry({
    seq: 2,
    turnId: null,
    type: "breakout.returned",
    payload: { breakoutId: "breakout1", title: "Pricing model", summary: "Decided tiering." },
    createdAt: "2026-01-01T00:00:00.000Z",
  }, [], []);
  assert.equal(returned?.title, "Returned breakout findings: Pricing model");
  assert.equal(returned?.description, "Decided tiering.");
});
