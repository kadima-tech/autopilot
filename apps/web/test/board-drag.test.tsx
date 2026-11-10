import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { ProjectTaskView } from "@autopilot/contracts";
import type { UiState } from "../src/lib/store";

/**
 * The board tests used to stop at the store: they proved the command payload,
 * but not that a drag on a rendered card reached that command. These tests
 * render the actual shared board in a DOM and drive the same drag events a
 * browser fires, on both the full page and the compact context pane.
 */
const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, useSyncExternalStore, act } = await import("react");
const { createRoot } = await import("react-dom/client");
const { ProjectTaskBoard } = await import("../src/components/ProjectTaskBoard");
const { store } = await import("../src/lib/store");

function state(overrides: Partial<UiState> = {}): UiState {
  return {
    ready: true,
    cursor: 0,
    projects: [{ id: "p1", name: "Notes API", slug: "notes-api" }] as UiState["projects"],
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
    externalSource: null,
    externalId: null,
    externalUrl: null,
    delivery: {
      source: "platform",
      label: "Platform",
      provider: null,
      active: false,
      reason: "The Autopilot board is the source of truth.",
    },
    createdAt: "2026-11-08T10:00:00.000Z",
    updatedAt: "2026-11-08T10:00:00.000Z",
    workstreams: [],
    stats: { filesChanged: 0, additions: 0, deletions: 0, commits: 0, testsPassed: 0, testsFailed: 0 },
    progress: { total: 0, done: 0, running: 0, needsAction: 0 },
    ...overrides,
  };
}

/** Minimal DataTransfer stand-in that mirrors the browser's type bookkeeping. */
function transfer(initial: Record<string, string> = {}) {
  const data = new Map(Object.entries(initial));
  return {
    effectAllowed: "all",
    dropEffect: "none",
    get types() {
      return [...data.keys()];
    },
    setData(type: string, value: string) {
      data.set(type, value);
    },
    getData(type: string) {
      return data.get(type) ?? "";
    },
  };
}

function dispatch(target: EventTarget, type: string, dataTransfer: ReturnType<typeof transfer>) {
  const event = new dom.window.Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, "dataTransfer", { value: dataTransfer });
  target.dispatchEvent(event);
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

function cardByTitle(host: HTMLElement, title: string): HTMLElement {
  const card = [...host.querySelectorAll<HTMLElement>(".board-card")].find((node) =>
    node.textContent?.includes(title),
  );
  assert.ok(card, `card ${title} rendered`);
  return card;
}

function column(host: HTMLElement, status: string): HTMLElement {
  const section = [...host.querySelectorAll<HTMLElement>(".board-column")].find(
    (node) => node.dataset.status === status,
  );
  assert.ok(section, `column ${status} rendered`);
  return section;
}

/** Drag a rendered card and drop it on a destination column. */
async function dragCardToColumn(host: HTMLElement, title: string, status: string) {
  const card = cardByTitle(host, title);
  const target = column(host, status);
  const data = transfer();

  await act(async () => {
    dispatch(card, "dragstart", data);
  });
  assert.equal(card.dataset.dragging, "true", "the card shows its drag state");

  await act(async () => {
    dispatch(target, "dragenter", data);
    dispatch(target, "dragover", data);
  });
  assert.equal(target.dataset.dropActive, "true", "the destination column accepts the card");

  await act(async () => {
    dispatch(target, "drop", data);
  });
  return { card, target, data };
}

test("a card dropped on another column moves through the shared board", async () => {
  const view = state({
    projectTasks: [
      task(),
      task({ id: "ptask_3", title: "Review shell", status: "in_review", sortOrder: 0 }),
    ],
  });
  const board = mount(createElement(ProjectTaskBoard, { state: view }));
  const calls: unknown[][] = [];
  const original = store.reorderProjectTask;
  store.reorderProjectTask = (async (...args: unknown[]) => {
    calls.push(args);
    return { ok: true };
  }) as typeof store.reorderProjectTask;

  try {
    await board.render();
    const { target } = await dragCardToColumn(board.host, "Ship onboarding", "in_review");

    assert.deepEqual(calls, [["ptask_1", "in_review", undefined, undefined, "drag"]]);
    assert.equal(target.dataset.dropActive, "false", "the drop clears the accept state");
    assert.equal(cardByTitle(board.host, "Ship onboarding").dataset.dragging, "false");
  } finally {
    store.reorderProjectTask = original;
    await board.unmount();
  }
});

test("the compact context-pane board uses the same cross-column drop", async () => {
  const view = state({
    projectTasks: [task(), task({ id: "ptask_3", title: "Review shell", status: "done", sortOrder: 0 })],
  });
  const board = mount(createElement(ProjectTaskBoard, { state: view, compact: true }));
  const calls: unknown[][] = [];
  const original = store.reorderProjectTask;
  store.reorderProjectTask = (async (...args: unknown[]) => {
    calls.push(args);
    return { ok: true };
  }) as typeof store.reorderProjectTask;

  try {
    await board.render();
    assert.equal(board.host.querySelector('[data-board-variant="compact"]') !== null, true);
    await dragCardToColumn(board.host, "Ship onboarding", "done");
    assert.deepEqual(calls, [["ptask_1", "done", undefined, undefined, "drag"]]);
  } finally {
    store.reorderProjectTask = original;
    await board.unmount();
  }
});

test("dropping outside a column does not move the card", async () => {
  const view = state({
    projectTasks: [task(), task({ id: "ptask_3", title: "Review shell", status: "in_review" })],
  });
  const board = mount(createElement(ProjectTaskBoard, { state: view }));
  const calls: unknown[][] = [];
  const original = store.reorderProjectTask;
  store.reorderProjectTask = (async (...args: unknown[]) => {
    calls.push(args);
    return { ok: true };
  }) as typeof store.reorderProjectTask;

  try {
    await board.render();
    const card = cardByTitle(board.host, "Ship onboarding");
    const data = transfer();
    await act(async () => dispatch(card, "dragstart", data));
    await act(async () => {
      const nowhere = board.host.querySelector<HTMLElement>(".board-view");
      assert.ok(nowhere);
      dispatch(nowhere, "dragover", data);
      dispatch(nowhere, "drop", data);
    });

    assert.deepEqual(calls, []);
    assert.equal(cardByTitle(board.host, "Ship onboarding").closest(".board-column")?.getAttribute("data-status"), "planned");
  } finally {
    store.reorderProjectTask = original;
    await board.unmount();
  }
});

test("a project-tab drag is not treated as a card drop", async () => {
  const view = state({
    projectTasks: [task(), task({ id: "ptask_3", title: "Review shell", status: "in_review" })],
  });
  const board = mount(createElement(ProjectTaskBoard, { state: view }));
  const calls: unknown[][] = [];
  const original = store.reorderProjectTask;
  store.reorderProjectTask = (async (...args: unknown[]) => {
    calls.push(args);
    return { ok: true };
  }) as typeof store.reorderProjectTask;

  try {
    await board.render();
    const data = transfer({ "text/plain": "proj_notes" });
    const target = column(board.host, "in_review");
    await act(async () => {
      dispatch(target, "dragenter", data);
      dispatch(target, "dragover", data);
      dispatch(target, "drop", data);
    });

    assert.deepEqual(calls, []);
    assert.equal(target.dataset.dropActive, "false");
  } finally {
    store.reorderProjectTask = original;
    await board.unmount();
  }
});

test("leaving the source column keeps the destination accept state", async () => {
  const view = state({
    projectTasks: [task(), task({ id: "ptask_3", title: "Review shell", status: "in_review" })],
  });
  const board = mount(createElement(ProjectTaskBoard, { state: view }));
  const original = store.reorderProjectTask;
  store.reorderProjectTask = (async () => ({ ok: true })) as typeof store.reorderProjectTask;

  try {
    await board.render();
    const card = cardByTitle(board.host, "Ship onboarding");
    const source = column(board.host, "planned");
    const target = column(board.host, "in_review");
    const data = transfer();

    await act(async () => dispatch(card, "dragstart", data));
    await act(async () => {
      dispatch(target, "dragenter", data);
      dispatch(target, "dragover", data);
    });
    assert.equal(target.dataset.dropActive, "true");

    // Browsers can deliver the source column's dragleave after the
    // destination has already claimed the hover. It must not clear it.
    await act(async () => dispatch(source, "dragleave", data));
    assert.equal(target.dataset.dropActive, "true", "the destination still accepts the card");
  } finally {
    store.reorderProjectTask = original;
    await board.unmount();
  }
});

test("a picked-up card still drops when DataTransfer hides its payload", async () => {
  const view = state({
    projectTasks: [task(), task({ id: "ptask_3", title: "Review shell", status: "in_review" })],
  });
  const board = mount(createElement(ProjectTaskBoard, { state: view }));
  const calls: unknown[][] = [];
  const original = store.reorderProjectTask;
  store.reorderProjectTask = (async (...args: unknown[]) => {
    calls.push(args);
    return { ok: true };
  }) as typeof store.reorderProjectTask;

  try {
    await board.render();
    const card = cardByTitle(board.host, "Ship onboarding");
    const target = column(board.host, "in_review");
    const data = transfer();
    // Some browsers expose the type during dragover but return no payload on
    // drop. The id remembered on dragstart must carry the move.
    const unreadable = {
      effectAllowed: "all",
      dropEffect: "none",
      get types() {
        return data.types;
      },
      setData: data.setData,
      getData: () => "",
    };

    // One act: a very fast drop can arrive before React commits dragstart's
    // state update, so the handler cannot rely on `draggingId` from render.
    await act(async () => {
      dispatch(card, "dragstart", unreadable);
      dispatch(target, "dragenter", unreadable);
      dispatch(target, "dragover", unreadable);
      dispatch(target, "drop", unreadable);
    });

    assert.deepEqual(calls, [["ptask_1", "in_review", undefined, undefined, "drag"]]);
  } finally {
    store.reorderProjectTask = original;
    await board.unmount();
  }
});

test("a rejected drop rolls the card back and shows a readable reason", async () => {
  const planned = task();
  const review = task({ id: "ptask_3", title: "Review shell", status: "in_review", sortOrder: 0 });
  const view = state({ projectTasks: [planned, review] });
  const realFetch = globalThis.fetch;
  globalThis.fetch = (async (input: string | URL | Request) => {
    if (String(input) === "/api/project-tasks") {
      return { ok: true, json: async () => ({ tasks: [planned, review] }) } as Response;
    }
    return {
      ok: false,
      json: async () => ({ ok: false, error: "The board changed; refresh and try again" }),
    } as Response;
  }) as typeof fetch;

  store.state = view;
  function Harness() {
    const live = useSyncExternalStore(store.subscribe, store.getSnapshot);
    return createElement(ProjectTaskBoard, { state: live });
  }
  const board = mount(createElement(Harness));

  try {
    await board.render();
    await dragCardToColumn(board.host, "Ship onboarding", "in_review");

    // Let the rejected command and its read-back settle.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 25));
    });

    assert.equal(
      cardByTitle(board.host, "Ship onboarding").closest(".board-column")?.getAttribute("data-status"),
      "planned",
      "the card is back in the column the server kept",
    );
    const alert = board.host.querySelector('[role="alert"]');
    assert.match(alert?.textContent ?? "", /Could not move the card/);
    assert.match(alert?.textContent ?? "", /board changed/);
  } finally {
    globalThis.fetch = realFetch;
    await board.unmount();
  }
});
