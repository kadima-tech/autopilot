import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { ProjectTaskView } from "@autopilot/contracts";
import type { UiState } from "../src/lib/store";

/**
 * The board's design-blocked behaviour is mostly visible in static markup, but
 * the filter toggle and the blocked-by link are interactions. These tests use
 * a DOM so they exercise the same shared board the app renders.
 */
const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.localStorage = dom.window.localStorage;
globals.HTMLElement = dom.window.HTMLElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, act } = await import("react");
const { createRoot } = await import("react-dom/client");
const { ProjectTaskBoard } = await import("../src/components/ProjectTaskBoard");
const { store, loadBoardFilters, BOARD_FILTER_STORAGE_KEY } = await import("../src/lib/store");

function state(overrides: Partial<UiState> = {}): UiState {
  return {
    ready: true,
    cursor: 0,
    projects: [{ id: "p1", name: "Checkout", slug: "checkout" }] as UiState["projects"],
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
    projectId: "all",
    projectFilters: { organizations: [], activeOnly: false, query: "" },
    boardFilters: { projectIds: [], query: "", showDesignBlocked: false },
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

function task(overrides: Partial<ProjectTaskView> = {}): ProjectTaskView {
  return {
    id: "ptask_1",
    projectId: "p1",
    title: "Ship onboarding",
    objective: "New users reach their first note",
    status: "planned",
    sortOrder: 0,
    kind: "feature",
    needsDesign: false,
    designForTaskId: null,
    designForTaskTitle: null,
    designTicket: null,
    designBlock: null,
    design: null,
    designSpec: null,
    externalSource: null,
    externalId: null,
    externalIdentifier: null,
    externalNumber: null,
    externalUrl: null,
    externalState: null,
    assignee: null,
    sync: null,
    delivery: {
      source: "platform",
      label: "Platform",
      provider: null,
      active: false,
      reason: "No tracker is configured.",
    },
    createdAt: "2026-11-08T10:00:00.000Z",
    updatedAt: "2026-11-08T10:00:00.000Z",
    workstreams: [],
    stats: { filesChanged: 0, additions: 0, deletions: 0, commits: 0, testsPassed: 0, testsFailed: 0 },
    progress: { total: 0, done: 0, running: 0, needsAction: 0 },
    ...overrides,
  };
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

test("the design-blocked filter persists across a reload", () => {
  assert.equal(loadBoardFilters().showDesignBlocked, false, "hidden by default");

  store.setBoardFilters({ showDesignBlocked: true });
  const saved = JSON.parse(localStorage.getItem(BOARD_FILTER_STORAGE_KEY) ?? "{}");
  assert.equal(saved.showDesignBlocked, true, "the choice is written with the other board filters");

  // A fresh read is what the next page load does.
  assert.equal(loadBoardFilters().showDesignBlocked, true);
});

test("the toggle reveals the blocked card and the blocked-by label opens its design ticket", async () => {
  const design = task({
    id: "ptask_design",
    title: "Design: Checkout review",
    kind: "design",
    status: "in_review",
  });
  const blocked = task({
    id: "ptask_blocked",
    title: "Checkout redesign",
    needsDesign: true,
    designTicket: {
      id: "ptask_design",
      title: "Design: Checkout review",
      status: "in_review",
      stage: "spec",
      awaitingGate: "g3",
      intent: "new_feature",
      mode: "annotated-spec",
    },
    designBlock: {
      designTaskId: "ptask_design",
      designTaskTitle: "Design: Checkout review",
      stage: "spec",
      awaitingGate: "g3",
    },
  });
  const base = state({ projectTasks: [blocked, design] });
  store.state = base;

  const view = mount(createElement(ProjectTaskBoard, { state: base }));
  try {
    await view.render();
    assert.equal(view.host.textContent?.includes("Checkout redesign"), false, "hidden by default");
    assert.match(view.host.textContent ?? "", /1 blocked by design hidden/);

    const toggle = view.host.querySelector<HTMLButtonElement>(".board-blocked-btn");
    assert.ok(toggle);
    assert.equal(toggle.getAttribute("aria-pressed"), "false");
    await act(async () => toggle.click());
    assert.equal(store.state.boardFilters.showDesignBlocked, true);

    await view.render(createElement(ProjectTaskBoard, { state: store.state }));
    const card = [...view.host.querySelectorAll<HTMLElement>(".board-card")].find((node) =>
      node.textContent?.includes("Checkout redesign"),
    );
    assert.ok(card, "the blocked card is revealed");
    assert.equal(card.dataset.blocked, "true");
    assert.match(card.textContent ?? "", /Blocked by Design: Checkout review/);
    assert.match(card.textContent ?? "", /Spec · G3 pending/);

    const label = card.querySelector<HTMLButtonElement>(".board-card-blocked");
    assert.ok(label);
    await act(async () => label.click());
    assert.equal(store.state.view, "design", "the label opens the design ticket");
    assert.equal(store.state.designTaskId, "ptask_design");
  } finally {
    await view.unmount();
  }
});
