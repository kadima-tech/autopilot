import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { ProjectView } from "@autopilot/contracts";
import { NewTaskDialog } from "../src/components/NewTaskDialog";
import { ProjectDialog } from "../src/components/ProjectDialog";
import { ProjectTabs } from "../src/components/ProjectTabs";
import { store, type UiState } from "../src/lib/store";

function project(overrides: Partial<ProjectView> = {}): ProjectView {
  return {
    id: "p1",
    name: "Checkout",
    slug: "checkout",
    description: "Storefront and its API",
    repoName: "web",
    hasRemote: true,
    provider: "github",
    organization: "acme",
    sortOrder: 0,
    source: null,
    active: false,
    activeWorkstreams: 0,
    openWorkspaces: 0,
    totalWorkspaces: 0,
    lastActiveAt: null,
    repositoryCount: 2,
    taskCount: 1,
    configuration: {},
    repositories: [
      {
        id: "repo_web",
        name: "web",
        remoteUrl: "https://github.com/acme/web.git",
        hasRemote: true,
        provider: "github",
        organization: "acme",
        defaultBranch: "main",
        sortOrder: 0,
        workstreamCount: 2,
        activeWorkstreams: 0,
      },
      {
        id: "repo_api",
        name: "api",
        remoteUrl: "https://github.com/acme/api.git",
        hasRemote: true,
        provider: "github",
        organization: "acme",
        defaultBranch: "develop",
        sortOrder: 1,
        workstreamCount: 0,
        activeWorkstreams: 0,
      },
    ],
    ...overrides,
  };
}

function state(overrides: Partial<UiState> = {}): UiState {
  return {
    ready: true,
    cursor: 0,
    projects: [project()],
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
    projectId: "p1",
    projectFilters: { organizations: [], activeOnly: false, query: "" },
    boardFilters: { projectIds: [], query: "" },
    groups: {
      needs_action: true,
      running: true,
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
    composerOpen: true,
    composerTaskId: null,
    projectTaskEditId: null,
    projectTaskNew: false,
    projectTaskNewStatus: "backlog",
    importOpen: false,
    projectDialogOpen: false,
    projectManageId: null,
    harnessOpen: null,
    error: null,
    banner: null,
    ...overrides,
  };
}

test("the project bar can create a project and manage its repositories", () => {
  const tabs = state();
  store.state = tabs;
  const html = renderToStaticMarkup(createElement(ProjectTabs, { state: tabs }));

  assert.match(html, /aria-label="New project"/);
  assert.match(html, /aria-label="Manage project"/);
  assert.match(html, /2 repositories: web, api/);
});

test("the new-project dialog can create a project before a repository exists", () => {
  const view = state({ projectDialogOpen: true, projectManageId: null, projects: [] });
  const html = renderToStaticMarkup(createElement(ProjectDialog, { state: view }));

  assert.match(html, />New project</);
  assert.match(html, />Create project</);
  assert.match(html, />First repository</);
  assert.match(html, /Remote URL/);
  assert.match(html, /add repositories later/i);
});

test("the manage dialog is a project overview that can assign an existing repository", () => {
  const other = project({
    id: "p2",
    name: "Notes",
    slug: "notes",
    organization: null,
    repoName: "notes",
    repositories: [
      {
        id: "repo_notes",
        name: "notes",
        remoteUrl: null,
        hasRemote: false,
        provider: "local",
        organization: null,
        defaultBranch: "main",
        sortOrder: 0,
        workstreamCount: 1,
        activeWorkstreams: 1,
      },
    ],
  });
  const view = state({ projectDialogOpen: true, projectManageId: "p1", projects: [project(), other] });
  const html = renderToStaticMarkup(createElement(ProjectDialog, { state: view }));

  assert.match(html, /Project overview · Checkout/);
  assert.match(html, />web</);
  assert.match(html, />api</);
  assert.match(html, /Add repository/);
  assert.match(html, /Remove/);
  assert.match(html, /2 workstreams/);
  assert.match(html, /Assign an existing repository/);
  assert.match(html, /value="repo_notes"/);
  assert.match(html, /notes — Notes/);
  assert.match(html, /2<\/strong> repositories/);
  assert.match(html, /1<\/strong> planning task/);
});

test("a multi-repository project asks which repository a task should use", () => {
  const view = state();
  store.state = view;
  const html = renderToStaticMarkup(createElement(NewTaskDialog, { state: view }));

  assert.match(html, /id="task-repository"/);
  assert.match(html, /value="repo_web"/);
  assert.match(html, /value="repo_api"/);
});

test("a task cannot be created for a project without a repository", () => {
  const view = state({
    projects: [project({ repositoryCount: 0, repositories: [], repoName: null, hasRemote: false, provider: null })],
  });
  store.state = view;
  const html = renderToStaticMarkup(createElement(NewTaskDialog, { state: view }));

  assert.match(html, /no repository yet/i);
  assert.match(html, /disabled/);
});
