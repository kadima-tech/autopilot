import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { NoteRefinementSession, PlanningAction } from "@autopilot/contracts";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, act } = await import("react");
const { createRoot } = await import("react-dom/client");
const { renderToStaticMarkup } = await import("react-dom/server");
const { RefinementSessionCard } = await import("../src/components/PlanningWorkspace");

const action = (id: string, noteId: string, title: string): PlanningAction => ({
  id,
  conversationId: "conversation",
  action: {
    kind: "refine_note",
    sessionId: "nref_1",
    noteId,
    intent: "create",
    title,
    outcome: `${title} outcome`,
    boundaries: `${title} boundaries`,
    acceptanceCriteria: `${title} acceptance criteria`,
    status: "backlog",
    designDecision: title === "Ship onboarding" ? "required" : "not_required",
    designReason:
      title === "Ship onboarding"
        ? "The onboarding screen needs a reviewed design before engineering."
        : "No new visual design is needed for this copy change.",
  },
  reason: "One independent outcome",
  status: "pending",
  result: null,
  createdAt: "2026-11-08T10:00:00.000Z",
});

const session: NoteRefinementSession = {
  id: "nref_1",
  projectId: "p1",
  conversationId: "conversation",
  status: "open",
  createdAt: "2026-11-08T10:00:00.000Z",
  updatedAt: "2026-11-08T10:00:00.000Z",
  notes: [
    {
      noteId: "note_1",
      title: "Onboarding idea",
      noteStatus: "shaping",
      state: "proposed",
      reason: "",
      producedTickets: [],
      proposals: [
        { actionId: "a1", intent: "create", title: "Ship onboarding", status: "pending", taskId: null },
        { actionId: "a2", intent: "create", title: "Explain first run", status: "pending", taskId: null },
      ],
    },
    {
      noteId: "note_2",
      title: "Unnecessary tangent",
      noteStatus: "dismissed",
      state: "dismissed",
      reason: "Already covered by the onboarding ticket",
      producedTickets: [],
      proposals: [],
    },
  ],
};
const actions = [action("a1", "note_1", "Ship onboarding"), action("a2", "note_1", "Explain first run")];

async function settle() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

test("a refinement session renders note states and one card per ticket proposal", () => {
  const html = renderToStaticMarkup(
    createElement(RefinementSessionCard, {
      session,
      actions,
      busy: false,
      onDecide: () => undefined,
    }),
  );
  assert.match(html, /Refinement session/);
  assert.doesNotMatch(html, /role="dialog"|aria-modal/);
  assert.match(html, /aria-label="Note refinement session"/);
  assert.match(html, /Onboarding idea/);
  assert.match(html, /Ship onboarding/);
  assert.match(html, /Explain first run/);
  assert.match(html, /Design:/);
  assert.match(html, /Required/);
  assert.match(html, /Not required/);
  assert.match(html, /needs a reviewed design before engineering/);
  assert.match(html, /No new visual design is needed/);
  assert.match(html, /Approve all/);
  assert.match(html, /Reject all/);
  assert.match(html, /Unnecessary tangent/);
  assert.match(html, /Already covered by the onboarding ticket/);
  assert.match(html, /dismissed/);
});

test("bulk and individual actions send the same refine decision contract", async () => {
  const calls: Array<{ sessionId: string; decision: string; actionIds?: string[] }> = [];
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(
      createElement(RefinementSessionCard, {
        session,
        actions,
        busy: false,
        onDecide: (sessionId: string, decision: "apply" | "dismiss", actionIds?: string[]) =>
          calls.push({ sessionId, decision, actionIds }),
      }),
    ),
  );
  await settle();
  const buttons = [...host.querySelectorAll<HTMLButtonElement>("button")];
  const click = async (label: string) => {
    const match = buttons.find((node) => node.textContent?.trim() === label);
    assert.ok(match, `${label} button rendered`);
    await act(async () => match.click());
  };

  await click("Approve selected");
  assert.deepEqual(calls.at(-1), {
    sessionId: "nref_1",
    decision: "apply",
    actionIds: ["a1", "a2"],
  });

  await click("Approve all");
  assert.deepEqual(calls.at(-1), { sessionId: "nref_1", decision: "apply", actionIds: undefined });

  await click("Reject all");
  assert.deepEqual(calls.at(-1), { sessionId: "nref_1", decision: "dismiss", actionIds: undefined });

  await click("Approve proposal");
  assert.deepEqual(calls.at(-1), {
    sessionId: "nref_1",
    decision: "apply",
    actionIds: ["a1"],
  });

  await act(async () => root.unmount());
  host.remove();
});
