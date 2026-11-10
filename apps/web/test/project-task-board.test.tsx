import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { ProjectTaskView, WorkstreamStatus } from "@autopilot/contracts";
import { ProjectTaskBoard } from "../src/components/ProjectTaskBoard";
import { ProjectTaskDetail } from "../src/components/ProjectTaskDetail";
import { ProjectTaskDialog } from "../src/components/ProjectTaskDialog";
import { NewTaskDialog } from "../src/components/NewTaskDialog";
import { PlanningContext } from "../src/components/PlanningWorkspace";
import { store, Store, type UiState } from "../src/lib/store";

function state(overrides: Partial<UiState> = {}): UiState {
  return {
    ready: true,
    cursor: 0,
    projects: [
      { id: "p1", name: "Notes API", slug: "notes-api" },
      { id: "p2", name: "Payments", slug: "payments" },
    ] as UiState["projects"],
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

function workstreamStatus(status: WorkstreamStatus) {
  return status;
}

function task(overrides: Partial<ProjectTaskView> = {}): ProjectTaskView {
  return {
    id: "ptask_1",
    projectId: "p1",
    title: "Ship onboarding",
    objective: "New users reach their first note",
    status: "planned",
    sortOrder: 0,
    externalSource: null,
    externalId: null,
    externalUrl: null,
    delivery: {
      source: "platform",
      label: "Platform",
      provider: null,
      active: false,
      reason: "No issue tracker is configured; the Autopilot board is the source of truth.",
    },
    createdAt: "2026-11-08T10:00:00.000Z",
    updatedAt: "2026-11-08T10:00:00.000Z",
    workstreams: [
      {
        id: "ws_1",
        title: "Add onboarding checklist",
        status: workstreamStatus("ready_for_review"),
        branch: "agent/onboarding",
        updatedAt: "2026-11-08T10:00:00.000Z",
        prUrl: "https://github.com/acme/app/pull/7",
        prNumber: 7,
        prProvider: "github",
        changeRequest: null,
        latestRun: null,
        runCount: 1,
        stats: {
          filesChanged: 2,
          additions: 12,
          deletions: 3,
          commits: 1,
          testsPassed: 2,
          testsFailed: 0,
          stepsDone: 3,
          stepsTotal: 3,
        },
        resultSummary: "Added the checklist, empty state and a first-run test.",
        resultImages: [
          { id: "att_1", name: "after.png", mimeType: "image/png", size: 100, caption: "after" },
        ],
        resultDiffstat: { files: 2, additions: 12, deletions: 3 },
      },
    ],
    stats: {
      filesChanged: 2,
      additions: 12,
      deletions: 3,
      commits: 1,
      testsPassed: 2,
      testsFailed: 0,
    },
    progress: { total: 1, done: 0, running: 0, needsAction: 0 },
    ...overrides,
  };
}

test("the board renders every planning column", () => {
  const html = renderToStaticMarkup(createElement(ProjectTaskBoard, { state: state() }));

  for (const label of ["Backlog", "Planned", "In Progress", "In Review", "Done"]) {
    assert.match(html, new RegExp(`>${label}<`));
  }
});

test("a card shows its workstream result and can spawn a worker without opening detail", () => {
  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, { state: state({ projectTasks: [task()] }) }),
  );

  assert.match(html, /Ship onboarding/);
  assert.match(html, /Added the checklist/);
  assert.match(html, />Spawn</);
  assert.match(html, /ready_for_review|ready for review/i);
  assert.match(html, /after\.png/);
});

test("project filters show several projects on one board", () => {
  const other = task({ id: "ptask_2", projectId: "p2", title: "Charge cards" });
  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, {
      state: state({
        projectTasks: [task(), other],
        boardFilters: { projectIds: ["p1", "p2"], query: "", showDesignBlocked: false },
      }),
    }),
  );

  assert.match(html, /Ship onboarding/);
  assert.match(html, /Charge cards/);
  assert.match(html, /2 tasks across 2 projects/);
});

test("a project filter hides cards from other projects", () => {
  const other = task({ id: "ptask_2", projectId: "p2", title: "Charge cards" });
  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, {
      state: state({
        projectTasks: [task(), other],
        boardFilters: { projectIds: ["p1"], query: "", showDesignBlocked: false },
      }),
    }),
  );

  assert.match(html, /Ship onboarding/);
  assert.equal(html.includes("Charge cards"), false);
});

test("the text filter also matches a task's workstream titles", () => {
  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, {
      state: state({
        projectTasks: [task()],
        boardFilters: { projectIds: [], query: "onboarding checklist", showDesignBlocked: false },
      }),
    }),
  );

  assert.match(html, /Ship onboarding/);
});

test("a GitHub auth failure on the board is labelled and offers the reconnect action", () => {
  const reauthTask = task({
    externalSource: "github",
    externalIdentifier: "acme/web#42",
    externalUrl: "https://github.com/acme/web/issues/42",
    delivery: {
      source: "platform",
      label: "Platform",
      provider: "github",
      active: false,
      reason:
        "GitHub Issues needs reauthorization before it can sync tickets. The Autopilot board is the source of truth until then.",
      needsReauthorization: true,
    },
  });
  const projects = [
    {
      id: "p1",
      name: "Notes API",
      slug: "notes-api",
      integrations: [
        {
          id: "int_github",
          projectId: "p1",
          provider: "github",
          name: "GitHub Issues",
          enabled: true,
          config: { hasToken: true, repository: "acme/web", oauthAvailable: true },
          configured: true,
          auth: {
            state: "needs_reauth",
            message:
              "GitHub rejected the saved credential. Reconnect GitHub to authorize this project again.",
            reconnectable: true,
          },
          status: { state: "error", message: "GitHub rejected the saved credential." },
          lastSyncedAt: null,
          createdAt: new Date().toISOString(),
          updatedAt: new Date().toISOString(),
        },
      ],
    },
  ] as unknown as UiState["projects"];

  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, {
      state: state({ projects, projectTasks: [reauthTask] }),
    }),
  );
  assert.match(html, /GitHub auth needed/);
  assert.match(html, /needs reauthorization before it can sync tickets/);
  assert.doesNotMatch(html, /gho_|ghp_|ghr_/);
});

test("a feature blocked by an unapproved design is hidden by default and counted", () => {
  const blocked = task({
    id: "ptask_blocked",
    title: "Checkout redesign",
    designBlock: {
      designTaskId: "ptask_design",
      designTaskTitle: "Design: Checkout review",
      stage: "spec",
      awaitingGate: "g3",
    },
  });
  const plain = task({ id: "ptask_plain", title: "Charge cards" });
  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, { state: state({ projectTasks: [blocked, plain] }) }),
  );

  assert.equal(html.includes("Checkout redesign"), false);
  assert.match(html, /Charge cards/);
  assert.match(html, /1 blocked by design hidden/);
  assert.match(html, /aria-pressed="false"/);
});

test("the design filter reveals a greyed card labelled with its blocking design", () => {
  const blocked = task({
    id: "ptask_blocked",
    title: "Checkout redesign",
    designBlock: {
      designTaskId: "ptask_design",
      designTaskTitle: "Design: Checkout review",
      stage: "spec",
      awaitingGate: "g3",
    },
  });
  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, {
      state: state({
        projectTasks: [blocked],
        boardFilters: { projectIds: [], query: "", showDesignBlocked: true },
      }),
    }),
  );

  assert.match(html, /Checkout redesign/);
  assert.match(html, /data-blocked="true"/);
  assert.match(html, /Blocked by Design: Checkout review/);
  assert.match(html, /Spec · G3 pending/);
  assert.match(html, /Open design ticket Design: Checkout review blocking Checkout redesign/);
  assert.match(html, /1 blocked by design shown/);
});

test("tickets without a design and with an approved design stay visible", () => {
  const plain = task({ id: "ptask_plain", title: "No design ticket" });
  const approved = task({
    id: "ptask_approved",
    title: "Approved design",
    designTicket: {
      id: "ptask_design",
      title: "Design: Approved work",
      status: "done",
      stage: "handoff",
      awaitingGate: null,
      intent: "new_feature",
      mode: "annotated-spec",
    },
    designBlock: null,
  });
  const html = renderToStaticMarkup(
    createElement(ProjectTaskBoard, { state: state({ projectTasks: [plain, approved] }) }),
  );

  assert.match(html, /No design ticket/);
  assert.match(html, /Approved design/);
  assert.equal(html.includes("blocked by design hidden"), false);
});

test("the task editor shows linked results instead of only the objective", () => {
  const view = state({ projectTaskEditId: "ptask_1", projectTasks: [task()] });
  store.state = view;
  const html = renderToStaticMarkup(createElement(ProjectTaskDialog, { state: view }));

  assert.match(html, /Workstreams/);
  assert.match(html, /Add onboarding checklist/);
  assert.match(html, /Added the checklist/);
  assert.match(html, /Spawn worker/);
  assert.match(html, /agent\/onboarding/);
});

test("spawning from a planning task derives the project and prefills the copy", () => {
  const planning = task();
  const view = state({ projectTasks: [planning] });
  const html = renderToStaticMarkup(
    createElement(NewTaskDialog, { state: view, projectTask: planning }),
  );

  assert.match(html, /Spawn worker/);
  assert.match(html, /Notes API/);
  assert.match(html, /Derived from the planning task/);
  assert.match(html, /Ship onboarding/);
});

test("a task detail is a full page that shows the objective, tracker metadata and workstreams", () => {
  const planning = task({
    externalSource: "linear",
    externalId: "abc-1",
    externalIdentifier: "ENG-42",
    externalUrl: "https://linear.app/acme/issue/ENG-42",
    externalState: { id: "state-1", name: "In Review", type: "started" },
    assignee: { id: "user-1", name: "Ada Lovelace", email: "ada@example.com" },
    sync: { provider: "linear", lastSyncedAt: "2026-11-08T10:00:00.000Z", pending: false, error: null },
  });
  // The detail page reads the full task (objective) separately from the board's
  // summary, so the cache stands in for the fetch that happens on open.
  const view = state({
    projectTaskDetailId: planning.id,
    projectTasks: [planning],
    projectTasksFull: { [planning.id]: planning },
  });
  const html = renderToStaticMarkup(createElement(ProjectTaskDetail, { state: view }));

  assert.match(html, /Planning board/);
  assert.match(html, /Ship onboarding/);
  assert.match(html, /New users reach their first note/);
  assert.match(html, /Objective/);
  assert.match(html, /Workstreams/);
  assert.match(html, /Add onboarding checklist/);
  assert.match(html, /Added the checklist/);
  assert.match(html, /agent\/onboarding/);
  assert.match(html, /Edit task/);
  assert.match(html, /Spawn worker/);
  assert.match(html, /Open workstream/);
  assert.match(html, /External tracker/);
  assert.match(html, /ENG-42/);
  assert.match(html, /Ada Lovelace/);
  assert.match(html, /Result totals/);
  assert.match(html, /after\.png/);
});

test("opening a task from the board navigates to its page instead of a modal", () => {
  const planning = task();
  store.state = state({ projectTasks: [planning], projectTasksLoaded: true });

  store.openProjectTask(planning.id);

  assert.equal(store.state.view, "board");
  assert.equal(store.state.projectTaskDetailId, planning.id);
  assert.equal(store.state.projectTaskEditId, null);
  assert.equal(store.state.projectTaskNew, false);
});

test("a deleted task page explains the task is gone instead of rendering a blank page", () => {
  const view = state({ projectTaskDetailId: "ptask_missing", projectTasks: [] });
  const html = renderToStaticMarkup(createElement(ProjectTaskDetail, { state: view }));

  assert.match(html, /no longer exists/);
  assert.match(html, /Planning board/);
});

test("a cross-column move sends the complete destination column", async () => {
  const realFetch = globalThis.fetch;
  const commands: Array<{ type: string; payload: Record<string, unknown> }> = [];
  const planned = task();
  const sibling = task({ id: "ptask_2", title: "Charge cards", sortOrder: 1 });
  const review = task({ id: "ptask_3", title: "Review shell", status: "in_review", sortOrder: 0 });
  const view = state({ projectTasks: [planned, sibling, review] });

  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    if (String(input) === "/api/project-tasks") {
      return { ok: true, json: async () => ({ tasks: [planned, sibling, review] }) } as Response;
    }
    commands.push(JSON.parse(String(init?.body)));
    return { ok: true, json: async () => ({ ok: true, result: {} }) } as Response;
  }) as typeof fetch;

  try {
    const board = new Store();
    board.state = view;
    const pending = board.reorderProjectTask("ptask_1", "in_review", null, "ptask_3");

    // The card follows the pointer immediately; the server confirms afterwards.
    assert.equal(board.state.projectTasks.find((item) => item.id === "ptask_1")?.status, "in_review");
    assert.equal((await pending).ok, true);
    assert.deepEqual(commands, [
      {
        type: "projectTask.reorder",
        payload: { taskId: "ptask_1", status: "in_review", taskIds: ["ptask_3", "ptask_1"], trigger: "board" },
      },
    ]);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test("a rejected move rolls the board back and shows a visible error", async () => {
  const realFetch = globalThis.fetch;
  const planned = task();
  const sibling = task({ id: "ptask_2", title: "Charge cards", sortOrder: 1 });
  const review = task({ id: "ptask_3", title: "Review shell", status: "in_review", sortOrder: 0 });
  const view = state({ projectTasks: [planned, sibling, review] });

  globalThis.fetch = (async (input: string | URL | Request) => {
    if (String(input) === "/api/project-tasks") {
      return { ok: true, json: async () => ({ tasks: [planned, sibling, review] }) } as Response;
    }
    return {
      ok: false,
      json: async () => ({ ok: false, error: "The board changed; refresh and try again" }),
    } as Response;
  }) as typeof fetch;

  try {
    const board = new Store();
    board.state = view;
    const pending = board.reorderProjectTask("ptask_1", "in_review", null, "ptask_3");
    assert.equal(board.state.projectTasks.find((item) => item.id === "ptask_1")?.status, "in_review");

    const result = await pending;

    assert.equal(result.ok, false);
    assert.equal(board.state.projectTasks.find((item) => item.id === "ptask_1")?.status, "planned");
    assert.match(board.state.boardError ?? "", /Could not move the card/);
    const html = renderToStaticMarkup(createElement(ProjectTaskBoard, { state: board.state }));
    assert.match(html, /role="alert"/);
    assert.match(html, /Could not move the card\./);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test("the project context pane renders the same draggable board as the full page", () => {
  const planning = task();
  const view = state({ projectTasks: [planning] });
  const html = renderToStaticMarkup(
    createElement(PlanningContext, {
      state: view,
      projectId: "p1",
      focus: { panel: "board", reason: "" },
      tasks: [planning],
      actions: [],
      busy: false,
      onDecision: () => {},
      onFocus: () => {},
      onExpandBoard: () => {},
      plan: null,
    }),
  );

  assert.match(html, /data-board-variant="compact"/);
  assert.match(html, /draggable="true"/);
  assert.match(html, /aria-label="Move Ship onboarding to In Progress"/);
  assert.match(html, /aria-label="Move Ship onboarding to Backlog"/);
});
