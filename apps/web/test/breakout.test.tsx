import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { BreakoutDialog, BreakoutLinkStrip, BreakoutProjectList, BreakoutReturnCard, BreakoutReturnDialog } from "../src/components/BreakoutWorkspace";
import type { BreakoutNote, BreakoutSummary, PlanningAction } from "@autopilot/contracts";

const now = new Date().toISOString();
const breakout: BreakoutSummary = {
  id: "pconv_breakout",
  projectId: "p1",
  parentConversationId: "pconv_pm",
  parentTitle: "Project manager",
  title: "Compare the import approaches",
  problem: "Compare the two import approaches and recommend one.",
  status: "open",
  createdAt: now,
  updatedAt: now,
  returnedAt: null,
};
const returned: BreakoutSummary = { ...breakout, status: "returned", returnedAt: now };
const note: BreakoutNote = { id: "pnote_1", title: "Import finding", excerpt: "Both paths share the parser.", status: "raw" };
const proposal: PlanningAction = {
  id: "paction_1",
  conversationId: breakout.id,
  action: { kind: "create_task", title: "Simplify the import", objective: "Ship one simpler path.", status: "backlog" },
  reason: "The breakout recommends one outcome.",
  status: "pending",
  result: null,
  createdAt: now,
};

test("the PM thread links each breakout and shows its state", () => {
  const html = renderToStaticMarkup(createElement(BreakoutLinkStrip, { breakouts: [breakout, returned], onOpen: () => {} }));
  assert.match(html, /Breakouts from this conversation/);
  assert.match(html, /Compare the import approaches/);
  assert.match(html, /Open/);
  assert.match(html, /Returned to PM/);
});

test("the project list keeps every breakout findable with its parent thread", () => {
  const html = renderToStaticMarkup(createElement(BreakoutProjectList, { breakouts: [returned], onOpen: () => {} }));
  assert.match(html, /Compare the import approaches/);
  assert.match(html, /From Project manager/);
  assert.match(html, /Open breakout/);
  const empty = renderToStaticMarkup(createElement(BreakoutProjectList, { breakouts: [], onOpen: () => {} }));
  assert.match(empty, /No breakouts yet/);
});

test("a returned breakout shows its summary and proposals still need explicit approval", () => {
  const html = renderToStaticMarkup(createElement(BreakoutReturnCard, {
    payload: {
      breakoutId: breakout.id,
      title: breakout.title,
      summary: "The second approach preserves ordering.",
      noteTitles: [{ id: note.id, title: note.title }],
      actionIds: [proposal.id],
    },
    proposals: [proposal],
    busy: false,
    onOpenBreakout: () => {},
    onOpenNote: () => {},
    onDecision: () => {},
  }));
  assert.match(html, /Breakout returned/);
  assert.match(html, /The second approach preserves ordering/);
  assert.match(html, /Import finding/);
  assert.match(html, /Simplify the import/);
  assert.match(html, /Create ticket/);
  assert.match(html, /each needs your explicit approval/);
  assert.doesNotMatch(html, /Approve worker start|Start worker/);
});

test("the return dialog states that returning creates nothing and selects the findings", () => {
  const html = renderToStaticMarkup(createElement(BreakoutReturnDialog, {
    notes: [note],
    proposals: [proposal],
    defaultSummary: "The second approach preserves ordering.",
    busy: false,
    error: null,
    onClose: () => {},
    onSubmit: () => {},
  }));
  assert.match(html, /Return findings to the PM thread/);
  assert.match(html, /Returning creates no ticket and starts no worker/);
  assert.match(html, /stay pending until you approve them/);
  assert.match(html, /Import finding/);
  assert.match(html, /Simplify the import/);
  assert.match(html, /Send to PM thread/);
});

test("the open dialog asks for one described problem", () => {
  const html = renderToStaticMarkup(createElement(BreakoutDialog, { busy: false, error: null, onClose: () => {}, onSubmit: () => {} }));
  assert.match(html, /Open a breakout/);
  assert.match(html, /Problem to work through/);
  assert.match(html, /No ticket is created and no worker starts until you approve it/);
});
