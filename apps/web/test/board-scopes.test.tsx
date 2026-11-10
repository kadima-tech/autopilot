import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { ProjectTaskView } from "@autopilot/contracts";
import type { UiState } from "../src/lib/store";

/**
 * Board scopes share the full board surface with the compact context pane.
 * These tests exercise the pure filter (ownership / ready rules), the rendered
 * counts and empty states, the persisted preference, and owner assignment from
 * the ticket detail.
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
const { renderToStaticMarkup } = await import("react-dom/server");
const { createRoot } = await import("react-dom/client");
const { ProjectTaskBoard } = await import("../src/components/ProjectTaskBoard");
const { ProjectTaskDetail } = await import("../src/components/ProjectTaskDetail");
const {
  store,
  filterProjectTasks,
  applyBoardScope,
  taskAssignedTo,
  isTaskReadyToPickUp,
  loadBoardFilters,
  BOARD_FILTER_STORAGE_KEY,
  DEFAULT_BOARD_FILTERS,
} = await import("../src/lib/store");

const PROJECTS = [
  { id: "p1", name: "Checkout", slug: "checkout" },
  { id: "p2", name: "Payments", slug: "payments" },
] as UiState["projects"];

function state(overrides: Partial<UiState> = {}): UiState {
  return {
    ready: true,
    cursor: 0,
    projects: PROJECTS,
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

const viewer = { id: "user_me", name: "Ada Lovelace", email: "ada@example.com" };

test("My work scopes by assignee id, email or name and excludes other owners", () => {
  const byId = task({
    id: "ptask_id",
    title: "Owned by id",
    assignee: { id: "user_me", name: "Ada L.", email: null },
  });
  const byEmail = task({
    id: "ptask_email",
    title: "Owned by email",
    assignee: { id: null, name: "Ada", email: "ADA@example.com" },
  });
  const byName = task({
    id: "ptask_name",
    title: "Owned by name",
    assignee: { id: null, name: "ada lovelace", email: null },
  });
  const someoneElse = task({
    id: "ptask_other",
    title: "Someone else's work",
    assignee: { id: "user_other", name: "Grace Hopper", email: "grace@example.com" },
  });

  assert.equal(taskAssignedTo(byId, viewer), true);
  assert.equal(taskAssignedTo(byEmail, viewer), true);
  assert.equal(taskAssignedTo(byName, viewer), true);
  assert.equal(taskAssignedTo(someoneElse, viewer), false);

  const scoped = filterProjectTasks(
    [byId, byEmail, byName, someoneElse],
    PROJECTS,
    { ...DEFAULT_BOARD_FILTERS, scope: "mine", viewer },
  );
  assert.deepEqual(
    scoped.map((item) => item.id),
    ["ptask_id", "ptask_email", "ptask_name"],
  );

  // Without an identity the scope is explicitly empty, not everyone.
  assert.deepEqual(
    filterProjectTasks([byId], PROJECTS, { ...DEFAULT_BOARD_FILTERS, scope: "mine" }),
    [],
  );
});

test("Ready to pick up excludes assigned, design-blocked and already-running tickets", () => {
  const ready = task({ id: "ready_planned", title: "Ready planned" });
  const readyBacklog = task({ id: "ready_backlog", title: "Ready backlog", status: "backlog" });
  const assigned = task({
    id: "assigned",
    title: "Assigned",
    assignee: { id: "u1", name: "Ada", email: null },
  });
  const blocked = task({
    id: "blocked",
    title: "Blocked by design",
    designBlock: {
      designTaskId: "design_1",
      designTaskTitle: "Design: Checkout",
      stage: "spec",
      awaitingGate: "g3",
    },
  });
  const runningWorkstream = task({
    id: "running_ws",
    title: "Running workstream",
    progress: { total: 1, done: 0, running: 1, needsAction: 0 },
  });
  const inProgressColumn = task({ id: "in_progress", title: "In progress column", status: "in_progress" });
  const inReview = task({ id: "in_review", title: "In review", status: "in_review" });
  const done = task({ id: "done", title: "Done", status: "done" });
  const cancelled = task({ id: "cancelled", title: "Cancelled", status: "cancelled" });

  for (const item of [assigned, blocked, runningWorkstream, inProgressColumn, inReview, done, cancelled]) {
    assert.equal(isTaskReadyToPickUp(item), false, `${item.title} must not be ready`);
  }
  assert.equal(isTaskReadyToPickUp(ready), true);
  assert.equal(isTaskReadyToPickUp(readyBacklog), true);

  const scoped = filterProjectTasks(
    [ready, readyBacklog, assigned, blocked, runningWorkstream, inProgressColumn, inReview, done, cancelled],
    PROJECTS,
    {
      ...DEFAULT_BOARD_FILTERS,
      scope: "ready",
      // Ready is independent of the reveal toggle: a blocked ticket stays out.
      showDesignBlocked: true,
    },
  );
  assert.deepEqual(scoped.map((item) => item.id), ["ready_planned", "ready_backlog"]);
});

test("scopes compose with the project, text and design filters", () => {
  const mineP1 = task({
    id: "mine_p1",
    title: "Checkout mine",
    assignee: { id: "user_me", name: "Ada Lovelace", email: null },
  });
  const mineP2 = task({
    id: "mine_p2",
    projectId: "p2",
    title: "Payments mine",
    assignee: { id: "user_me", name: "Ada Lovelace", email: null },
  });
  const blockedMine = task({
    id: "blocked_mine",
    title: "Blocked checkout",
    assignee: { id: "user_me", name: "Ada Lovelace", email: null },
    designBlock: {
      designTaskId: "design_1",
      designTaskTitle: "Design: Checkout",
      stage: "brief",
      awaitingGate: "g1",
    },
  });

  const filters = {
    ...DEFAULT_BOARD_FILTERS,
    projectIds: ["p1"],
    query: "checkout",
    scope: "mine" as const,
    viewer,
  };
  assert.deepEqual(
    filterProjectTasks([mineP1, mineP2, blockedMine], PROJECTS, filters).map((item) => item.id),
    ["mine_p1"],
    "project + text + design-hidden filters still apply inside My work",
  );
  assert.deepEqual(
    filterProjectTasks([mineP1, mineP2, blockedMine], PROJECTS, {
      ...filters,
      showDesignBlocked: true,
    }).map((item) => item.id),
    ["mine_p1", "blocked_mine"],
    "revealing blocked designs composes with My work",
  );

  // Ready never shows the design-blocked ticket even when the reveal toggle is on.
  assert.deepEqual(
    applyBoardScope([blockedMine, mineP1], { ...filters, scope: "ready", showDesignBlocked: true }),
    [],
    "assigned and blocked are both out of Ready",
  );
});

test("the board renders scope controls, scoped column counts and the hidden count", async () => {
  const minePlanned = task({
    id: "mine_planned",
    title: "Mine planned",
    assignee: { id: "user_me", name: "Ada Lovelace", email: null },
  });
  const mineProgress = task({
    id: "mine_progress",
    title: "Mine in progress",
    status: "in_progress",
    assignee: { id: "user_me", name: "Ada Lovelace", email: null },
  });
  const otherPlanned = task({ id: "other_planned", title: "Other planned" });
  const otherBacklog = task({ id: "other_backlog", title: "Other backlog", status: "backlog" });

  const view = state({
    projectTasks: [minePlanned, mineProgress, otherPlanned, otherBacklog],
    boardFilters: { ...DEFAULT_BOARD_FILTERS, scope: "mine", viewer },
  });
  store.state = view;

  const board = mount(createElement(ProjectTaskBoard, { state: view }));
  try {
    await board.render();
    assert.match(board.host.textContent ?? "", /Mine planned/);
    assert.match(board.host.textContent ?? "", /Mine in progress/);
    assert.equal(board.host.textContent?.includes("Other planned"), false);
    assert.match(board.host.textContent ?? "", /2 hidden by My work/);

    const myWork = board.host.querySelector<HTMLButtonElement>('[data-scope="mine"]');
    const everyone = board.host.querySelector<HTMLButtonElement>('[data-scope="all"]');
    assert.ok(myWork && everyone);
    assert.equal(myWork.getAttribute("aria-pressed"), "true");
    assert.equal(everyone.getAttribute("aria-pressed"), "false");

    const planned = board.host.querySelector<HTMLElement>('[data-status="planned"]');
    const progress = board.host.querySelector<HTMLElement>('[data-status="in_progress"]');
    assert.ok(planned && progress);
    assert.match(planned.textContent ?? "", /Other planned|1/, "scope count is visible");
    const hiddenBadge = planned.querySelector<HTMLElement>(".board-column-hidden");
    assert.equal(hiddenBadge?.textContent, "+1", "per-column scope hidden count is visible");
    assert.match(hiddenBadge?.getAttribute("title") ?? "", /hidden by My work/);
    assert.match(progress.textContent ?? "", /Mine in progress/);
    assert.equal(progress.textContent?.includes("Other planned"), false);
  } finally {
    await board.unmount();
  }
});

test("a user with no assignments gets an explicit My work empty state", () => {
  const other = task({
    id: "other",
    title: "Someone else's ticket",
    assignee: { id: "user_other", name: "Grace Hopper", email: null },
  });
  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, {
      state: state({
        projectTasks: [other],
        boardFilters: { ...DEFAULT_BOARD_FILTERS, scope: "mine", viewer },
      }),
    }),
  );

  assert.match(html, /No tickets are assigned to Ada Lovelace/);
  assert.match(html, /1 ticket is hidden by My work/);
  assert.equal(html.includes("Someone else&#x27;s ticket"), false);
  assert.match(html, /Show everyone/);
});

test("My work without an identity explains how to set one instead of showing a blank board", () => {
  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, {
      state: state({
        projectTasks: [task()],
        boardFilters: { ...DEFAULT_BOARD_FILTERS, scope: "mine" },
      }),
    }),
  );

  assert.match(html, /No one is set as you yet/);
  assert.match(html, /Set who you are/);
});

test("the active scope and viewer persist across a reload", () => {
  localStorage.clear();
  assert.deepEqual(loadBoardFilters(), DEFAULT_BOARD_FILTERS);

  store.setBoardFilters({ scope: "ready" });
  store.setBoardFilters({ viewer });

  const saved = JSON.parse(localStorage.getItem(BOARD_FILTER_STORAGE_KEY) ?? "{}");
  assert.equal(saved.scope, "ready");
  assert.deepEqual(saved.viewer, viewer);

  const reloaded = loadBoardFilters();
  assert.equal(reloaded.scope, "ready");
  assert.deepEqual(reloaded.viewer, viewer);
  assert.equal(reloaded.showDesignBlocked, false);

  // A stale or malformed scope falls back to Everyone rather than hiding work.
  localStorage.setItem(
    BOARD_FILTER_STORAGE_KEY,
    JSON.stringify({ scope: "nonsense", viewer: { name: "   " } }),
  );
  assert.equal(loadBoardFilters().scope, "all");
  assert.equal(loadBoardFilters().viewer, null);
});

test("assigning from the ticket detail writes the existing owner command", async () => {
  const realFetch = globalThis.fetch;
  const commands: Array<{ type: string; payload: Record<string, unknown> }> = [];
  const assigned = task({
    id: "ptask_1",
    title: "Ship onboarding",
    assignee: { id: "user_me", name: "Ada Lovelace", email: "ada@example.com" },
  });
  const view = state({
    projectTaskDetailId: assigned.id,
    projectTasks: [assigned],
    projectTasksFull: { [assigned.id]: assigned },
    boardFilters: { ...DEFAULT_BOARD_FILTERS, scope: "mine", viewer },
  });
  store.state = view;

  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    if (String(input).startsWith("/api/project-tasks")) {
      return {
        ok: true,
        json: async () => ({ tasks: [assigned], task: assigned }),
      } as Response;
    }
    commands.push(JSON.parse(String(init?.body)));
    return { ok: true, json: async () => ({ ok: true, result: {} }) } as Response;
  }) as typeof fetch;

  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(createElement(ProjectTaskDetail, { state: view })));
    assert.match(host.textContent ?? "", /Ada Lovelace/);
    const button = [...host.querySelectorAll<HTMLButtonElement>("button")].find(
      (node) => node.textContent?.trim() === "Assign to me",
    );
    assert.ok(button, "the detail offers Assign to me");
    assert.equal(button.disabled, false);
    await act(async () => button.click());
    await act(async () => {});

    assert.deepEqual(commands, [
      {
        type: "projectTask.assign",
        payload: {
          taskId: "ptask_1",
          assigneeId: "user_me",
          assigneeName: "Ada Lovelace",
          assigneeEmail: "ada@example.com",
        },
      },
    ]);
  } finally {
    await act(async () => root.unmount());
    globalThis.fetch = realFetch;
  }
});
