import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { ProjectTaskView } from "@autopilot/contracts";
import type { UiState } from "../src/lib/store";

/**
 * Ignoring is display state for imported tickets. These tests exercise the
 * shared board and its pure filter: hidden by default, a persisted reveal
 * toggle, a clear marker with the external source, restore, and the exemption
 * for tickets created on the Autopilot board.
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
const { ProjectTaskDetail } = await import("../src/components/ProjectTaskDetail");
const {
  store,
  filterProjectTasks,
  isTaskHiddenAsIgnored,
  isTaskIgnorable,
  loadBoardFilters,
  BOARD_FILTER_STORAGE_KEY,
  DEFAULT_BOARD_FILTERS,
} = await import("../src/lib/store");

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
    boardFilters: { ...DEFAULT_BOARD_FILTERS },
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
    ignored: false,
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
      needsReauthorization: false,
    },
    createdAt: "2026-11-08T10:00:00.000Z",
    updatedAt: "2026-11-08T10:00:00.000Z",
    workstreams: [],
    stats: { filesChanged: 0, additions: 0, deletions: 0, commits: 0, testsPassed: 0, testsFailed: 0 },
    progress: { total: 0, done: 0, running: 0, needsAction: 0 },
    ...overrides,
  };
}

function externalTask(overrides: Partial<ProjectTaskView> = {}): ProjectTaskView {
  return task({
    id: "ptask_ext",
    title: "pilotless: weekly status",
    externalSource: "github",
    externalId: "1",
    externalIdentifier: "kadima-tech/autopilot#1",
    externalNumber: 1,
    externalUrl: "https://github.com/kadima-tech/autopilot/issues/1",
    sync: { provider: "github", lastSyncedAt: "2026-11-08T10:00:00.000Z", pending: false, error: null },
    delivery: {
      source: "github",
      label: "GitHub Issues",
      provider: "github",
      active: true,
      reason: null,
      needsReauthorization: false,
    },
    ...overrides,
  });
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

test("ignore filters only external tickets and the reveal choice persists", async () => {
  localStorage.clear();
  assert.equal(loadBoardFilters().showIgnored, false, "ignored tickets are hidden by default");

  const ignored = externalTask({ ignored: true });
  const plainExternal = externalTask({ id: "ptask_ext_2", title: "Upstream docs", ignored: false });
  const local = task({ id: "ptask_local", title: "Our own onboarding", ignored: true });

  const filters = { ...DEFAULT_BOARD_FILTERS };
  const visible = filterProjectTasks([ignored, plainExternal, local], state().projects, filters);
  assert.deepEqual(
    visible.map((entry) => entry.id),
    ["ptask_ext_2", "ptask_local"],
    "an ignored external ticket is hidden; a local ticket is never hidden this way",
  );
  assert.equal(isTaskIgnorable(ignored), true);
  assert.equal(isTaskIgnorable(local), false);
  assert.equal(isTaskHiddenAsIgnored(ignored, filters), true);
  assert.equal(isTaskHiddenAsIgnored(local, filters), false);

  const base = state({ projectTasks: [ignored, local] });
  store.state = base;
  const view = mount(createElement(ProjectTaskBoard, { state: base }));
  try {
    await view.render();
    assert.equal(view.host.textContent?.includes("pilotless: weekly status"), false, "hidden by default");
    assert.match(view.host.textContent ?? "", /1 ignored hidden/);
    assert.match(view.host.textContent ?? "", /Our own onboarding/, "local work stays visible");

    const toggle = view.host.querySelector<HTMLButtonElement>(".board-ignored-btn");
    assert.ok(toggle, "the board offers an Ignored filter");
    assert.equal(toggle.tagName, "BUTTON", "the filter is keyboard reachable");
    assert.equal(toggle.getAttribute("aria-pressed"), "false");
    await act(async () => toggle.click());
    assert.equal(store.state.boardFilters.showIgnored, true);

    const saved = JSON.parse(localStorage.getItem(BOARD_FILTER_STORAGE_KEY) ?? "{}");
    assert.equal(saved.showIgnored, true, "the reveal choice is written with the other board filters");
    assert.equal(loadBoardFilters().showIgnored, true, "a reload keeps the reveal choice");

    await view.render(createElement(ProjectTaskBoard, { state: store.state }));
    const card = [...view.host.querySelectorAll<HTMLElement>(".board-card")].find((node) =>
      node.textContent?.includes("pilotless: weekly status"),
    );
    assert.ok(card, "the ignored card is revealed");
    assert.equal(card.dataset.ignored, "true");
    assert.match(card.textContent ?? "", /Ignored/);
    assert.match(card.textContent ?? "", /GitHub · kadima-tech\/autopilot#1/, "it names its external source");

    const restore = card.querySelector<HTMLButtonElement>(".board-card-ignore");
    assert.ok(restore, "the revealed card offers restore");
    assert.equal(restore.tagName, "BUTTON", "restore is keyboard reachable");
    assert.equal(restore.getAttribute("aria-pressed"), "true");
    assert.match(restore.textContent ?? "", /Restore/);

    const localCard = [...view.host.querySelectorAll<HTMLElement>(".board-card")].find((node) =>
      node.textContent?.includes("Our own onboarding"),
    );
    assert.ok(localCard);
    assert.equal(localCard.querySelector(".board-card-ignore"), null, "local tickets get no ignore affordance");
    assert.equal(localCard.dataset.ignored, "false");
  } finally {
    await view.unmount();
  }
});

test("restoring from the board posts the display-only command and keeps the external link", async () => {
  const realFetch = globalThis.fetch;
  const commands: Array<{ type: string; payload: Record<string, unknown> }> = [];
  const ignored = externalTask({ ignored: true });
  const restored = externalTask({ ignored: false });
  const base = state({
    projectTasks: [ignored],
    boardFilters: { ...DEFAULT_BOARD_FILTERS, showIgnored: true },
  });
  store.state = base;

  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    if (String(input).startsWith("/api/commands")) {
      commands.push(JSON.parse(String(init?.body)));
      return { ok: true, json: async () => ({ ok: true, result: {} }) } as Response;
    }
    if (String(input).startsWith("/api/project-tasks")) {
      return { ok: true, json: async () => ({ tasks: [restored] }) } as Response;
    }
    return { ok: false, status: 404, json: async () => ({}) } as Response;
  }) as typeof fetch;

  const view = mount(createElement(ProjectTaskBoard, { state: base }));
  try {
    await view.render();
    const button = view.host.querySelector<HTMLButtonElement>(".board-card-ignore");
    assert.ok(button);
    await act(async () => button.click());
    await act(async () => {});

    assert.deepEqual(commands, [
      { type: "projectTask.ignore", payload: { taskId: "ptask_ext", ignored: false } },
    ]);
    assert.equal(store.state.projectTasks[0]?.ignored, false);

    await view.render(createElement(ProjectTaskBoard, { state: store.state }));
    assert.equal(view.host.querySelector(".board-card-ignored"), null, "the marker is gone");
    assert.match(view.host.textContent ?? "", /GitHub · kadima-tech\/autopilot#1/, "the external link remains");
  } finally {
    await view.unmount();
    globalThis.fetch = realFetch;
  }
});

test("the ticket detail marks an ignored external ticket and offers restore", async () => {
  const ignored = externalTask({ ignored: true });
  const base = state({
    projectTaskDetailId: ignored.id,
    projectTasks: [ignored],
    projectTasksFull: { [ignored.id]: ignored },
  });
  store.state = base;
  const view = mount(createElement(ProjectTaskDetail, { state: base }));
  try {
    await view.render();
    assert.match(view.host.textContent ?? "", /Ignored/);
    const restore = [...view.host.querySelectorAll<HTMLButtonElement>("button")].find((node) =>
      node.textContent?.includes("Restore to board"),
    );
    assert.ok(restore, "the detail offers restore");
    assert.equal(restore.getAttribute("aria-pressed"), "true");

    const local = task({ id: "ptask_local_detail", title: "Our own ticket" });
    const localState = state({
      projectTaskDetailId: local.id,
      projectTasks: [local],
      projectTasksFull: { [local.id]: local },
    });
    await view.render(createElement(ProjectTaskDetail, { state: localState }));
    assert.equal(
      [...view.host.querySelectorAll("button")].some((node) =>
        node.textContent?.includes("Ignore on board"),
      ),
      false,
      "a local ticket has no ignore affordance",
    );
  } finally {
    await view.unmount();
  }
});
