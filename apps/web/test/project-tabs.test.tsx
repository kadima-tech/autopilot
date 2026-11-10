import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ProjectTabs } from "../src/components/ProjectTabs";
import type { UiState } from "../src/lib/store";

function tabsState(overrides: Partial<UiState> = {}): UiState {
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

test("the project filter is an icon-only control", () => {
  const html = renderToStaticMarkup(createElement(ProjectTabs, { state: tabsState() }));

  assert.match(html, /aria-label="Filter projects"/);
  assert.match(html, /project-filter-btn/);
  assert.equal(html.includes(">Projects<"), false, "the filter control should not repeat its label");
});

test("import is not a project bar button", () => {
  const html = renderToStaticMarkup(createElement(ProjectTabs, { state: tabsState() }));

  assert.equal(html.includes(">Import<"), false);
  assert.equal(html.includes("Import workspaces from Conductor"), false);
});
