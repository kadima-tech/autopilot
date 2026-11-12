import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { NoteRefinementSession, PlanningAction, PlanningConversation, PlanningDetail, PlanningSettings } from "@autopilot/contracts";
import type { UiState } from "../src/lib/store";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.HTMLTextAreaElement = dom.window.HTMLTextAreaElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.localStorage = dom.window.localStorage;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, act } = await import("react");
const { createRoot } = await import("react-dom/client");
const { renderToStaticMarkup } = await import("react-dom/server");
const { PlanningWorkspace, RefinementSessionCard } = await import("../src/components/PlanningWorkspace");
const { store } = await import("../src/lib/store");
const { chatEntriesFromPlanning } = await import("@autopilot/contracts");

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

function response(body: unknown): Response {
  return { ok: true, status: 200, json: async () => body } as Response;
}

function planningState(): UiState {
  return {
    ready: true,
    cursor: 0,
    projects: [{ id: "p1", name: "Checkout", slug: "checkout" }],
    workstreams: [],
    projectTasks: [],
    projectTasksLoaded: true,
    archived: [],
    archivedLoaded: true,
    runtimes: [],
    harnesses: [],
    providers: [],
    connection: "live",
    view: "board",
    selectedId: null,
    projectId: "p1",
    projectFilters: { organizations: [], activeOnly: false, query: "" },
    boardFilters: { projectIds: ["p1"], query: "", showDesignBlocked: false },
    groups: {
      needs_action: true,
      running: true,
      in_progress: true,
      backlog: true,
      ready: true,
      queued: true,
      recent: true,
      archived: false,
    },
    harnessesOpen: false,
    paletteOpen: false,
    sidebarCollapsed: false,
    sidebarWidth: 296,
    composerOpen: false,
    composerTaskId: null,
    projectTaskDetailId: null,
    projectTaskEditId: null,
    projectTaskNew: false,
    projectTaskNewStatus: "backlog",
    importOpen: false,
    harnessOpen: null,
    error: null,
    banner: null,
    boardError: null,
    noteCaptures: [],
    noteCapturesLoaded: true,
    captureOpen: false,
    captureResolveOpen: false,
    captureNotice: null,
  } as UiState;
}

test("a refinement session stays at its place in the conversation history", async (t) => {
  const originalFetch = globalThis.fetch;
  const conversation: PlanningConversation = {
    id: "conversation",
    projectId: "p1",
    title: "Release planning",
    updatedAt: "2026-11-08T10:00:00.000Z",
  };
  const settings: PlanningSettings = { autonomy: "review", maxWorkers: 2 };
  const detail: PlanningDetail = {
    conversation,
    settings,
    plan: null,
    actions: [],
    turn: null,
    events: [
      {
        seq: 1,
        turnId: "turn_1",
        type: "user.message",
        payload: { text: "Earlier request" },
        createdAt: "2026-11-08T09:00:00.000Z",
      },
      {
        seq: 2,
        turnId: "turn_1",
        type: "agent.message",
        payload: { text: "Earlier reply" },
        createdAt: "2026-11-08T09:10:00.000Z",
      },
      {
        seq: 3,
        turnId: "turn_2",
        type: "user.message",
        payload: { text: "This came afterwards" },
        createdAt: "2026-11-08T10:00:00.000Z",
      },
    ],
    // The started event has fallen outside the current 100-event page. The
    // session still belongs between the two turns, where it started.
    refinements: [
      {
        ...session,
        id: "nref_old",
        notes: [],
        createdAt: "2026-11-08T09:30:00.000Z",
        updatedAt: "2026-11-08T09:30:00.000Z",
      },
    ],
  };
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url === "/api/projects/p1/planning") {
      return response({ conversations: [conversation], settings, plan: null });
    }
    if (url === "/api/planning/conversations/conversation") return response(detail);
    // The server projects the same stored events (GET /api/chat).
    if (url === "/api/chat/planning/conversation?limit=1000") {
      return response({ ref: { surface: "planning", id: "conversation" }, turn: null, entries: chatEntriesFromPlanning(detail.events, detail), hasOlder: false });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });

  store.state = planningState();
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(createElement(PlanningWorkspace, { state: store.state })));
    await settle(20);

    const transcript = host.querySelector<HTMLElement>(".planning-transcript");
    assert.ok(transcript, "the conversation transcript renders");
    const card = transcript.querySelector<HTMLElement>('[data-session-id="nref_old"]');
    assert.ok(card, "the refinement session renders");
    const earlier = [...transcript.querySelectorAll<HTMLElement>(".planning-user-message")].find(
      (node) => node.textContent?.includes("Earlier request"),
    );
    const later = [...transcript.querySelectorAll<HTMLElement>(".planning-user-message")].find(
      (node) => node.textContent?.includes("This came afterwards"),
    );
    assert.ok(earlier && later, "both user messages render");
    assert.ok(
      earlier.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING,
      "the session is rendered after the message it followed",
    );
    assert.ok(
      card.compareDocumentPosition(later) & Node.DOCUMENT_POSITION_FOLLOWING,
      "the session no longer covers the message said afterwards",
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
