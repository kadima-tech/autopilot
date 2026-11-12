import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { PlanningConversation, PlanningDetail, PlanningSettings, ProjectView } from "@autopilot/contracts";
import type { UiState } from "../src/lib/store";

/**
 * The PM chat and the full board share one component (and one route). These
 * tests mount the real chat shell so the round trip covers the two things a
 * local state swap must not lose: the unsent reply and the transcript scroll.
 */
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
const { PlanningWorkspace } = await import("../src/components/PlanningWorkspace");
const { store } = await import("../src/lib/store");

const settings: PlanningSettings = { autonomy: "review", maxWorkers: 2 };

function state(overrides: Partial<UiState> = {}): UiState {
  return {
    ready: true,
    cursor: 0,
    projects: [{ id: "p1", name: "Checkout", slug: "checkout" }] as ProjectView[],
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
    ...overrides,
  };
}

function response(body: unknown): Response {
  return { ok: true, status: 200, json: async () => body } as Response;
}

function mount(element: ReturnType<typeof createElement>) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  return {
    host,
    render: (next = element) => act(async () => root.render(next)),
    unmount: () => act(async () => root.unmount()),
  };
}

function button(host: HTMLElement, text: string): HTMLButtonElement {
  const match = [...host.querySelectorAll<HTMLButtonElement>("button")].find((node) =>
    node.textContent?.includes(text),
  );
  assert.ok(match, `button "${text}" rendered`);
  return match;
}

async function settle(ms = 0) {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms));
  });
}

function typeInto(element: HTMLTextAreaElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLTextAreaElement.prototype, "value")?.set;
  assert.ok(setter, "native textarea value setter exists");
  setter.call(element, value);
  element.dispatchEvent(new dom.window.Event("input", { bubbles: true }));
}

test("the chat header opens the project board and returns to the same draft and scroll position", async (t) => {
  const originalFetch = globalThis.fetch;
  const conversation: PlanningConversation = {
    id: "conv_1",
    projectId: "p1",
    title: "Release planning",
    updatedAt: "2026-11-08T10:00:00.000Z",
  };
  const detail: PlanningDetail = {
    conversation,
    settings,
    plan: null,
    events: [],
    actions: [],
    turn: null,
  };
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url === "/api/projects/p1/planning") {
      return response({ conversations: [conversation], settings, plan: null });
    }
    if (url === "/api/planning/conversations/conv_1") return response(detail);
    if (url === "/api/chat/planning/conv_1?limit=1000") return response({ turn: null, entries: [], hasOlder: false });
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });

  store.state = state();
  const view = mount(createElement(PlanningWorkspace, { state: store.state }));
  try {
    await view.render();
    await settle(20);

    const textarea = view.host.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message project manager"]');
    assert.ok(textarea, "the PM composer renders");
    const draft = "Keep this reply while I check the board.";
    await act(async () => typeInto(textarea, draft));

    const transcript = view.host.querySelector<HTMLElement>(".planning-transcript");
    assert.ok(transcript, "the conversation transcript renders");
    transcript.scrollTop = 180;

    const open = button(view.host, "Full board");
    assert.equal(open.tagName, "BUTTON", "the shortcut is a native keyboard-reachable control");
    assert.match(open.getAttribute("aria-label") ?? "", /Checkout/, "the control names the conversation project");

    await act(async () => open.click());

    assert.equal(view.host.querySelector(".planning-project-picker"), null, "no project picker is shown");
    assert.ok(view.host.querySelector('.board-view[data-board-variant="full"]'), "the full board renders");
    assert.match(view.host.textContent ?? "", /across 1 project/, "the board is scoped to the conversation project");

    const back = button(view.host, "Back to conversation");
    assert.equal(back.getAttribute("aria-label"), "Back to project manager conversation");
    await act(async () => back.click());

    const restored = view.host.querySelector<HTMLTextAreaElement>(
      'textarea[aria-label="Message project manager"]',
    );
    assert.ok(restored, "the conversation returns");
    assert.equal(restored.value, draft, "the unsent draft survives the round trip");
    assert.equal(
      view.host.querySelector<HTMLElement>(".planning-transcript")?.scrollTop,
      180,
      "the transcript returns to the same scroll position",
    );
  } finally {
    await view.unmount();
  }
});
