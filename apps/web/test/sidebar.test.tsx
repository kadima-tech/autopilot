import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Sidebar } from "../src/components/Sidebar";
import type { UiState } from "../src/lib/store";

function sidebarState(overrides: Partial<UiState> = {}): UiState {
  return {
    ready: true,
    cursor: 0,
    projects: [],
    workstreams: [],
    projectTasks: [],
    projectTasksLoaded: false,
    archived: [],
    archivedLoaded: true,
    runtimes: [],
    harnesses: [],
    providers: [],
    connection: "live",
    view: "workspace",
    selectedId: null,
    projectId: "all",
    projectFilters: { organizations: [], activeOnly: false, query: "" },
    boardFilters: { projectIds: [], query: "", showDesignBlocked: false },
    groups: {
      needs_action: true,
      running: true,
      imported: true,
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

test("Review & Merge is the first sidebar group", () => {
  const html = renderToStaticMarkup(createElement(Sidebar, { state: sidebarState(), workstreams: [] }));

  const review = html.indexOf("Review &amp; Merge");
  const needsAction = html.indexOf("Needs Action");

  assert.notEqual(review, -1, "the Review & Merge group should render");
  assert.notEqual(needsAction, -1, "the Needs Action group should render");
  assert.ok(review < needsAction, "Review & Merge should sit above Needs Action");
});

test("New task is created from the sidebar", () => {
  const html = renderToStaticMarkup(createElement(Sidebar, { state: sidebarState(), workstreams: [] }));

  assert.match(html, /sidebar-new-task/);
  assert.match(html, />New task</);
});
