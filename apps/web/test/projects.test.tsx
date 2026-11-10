import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { ProjectView } from "@autopilot/contracts";
import { NewTaskDialog } from "../src/components/NewTaskDialog";
import { ProjectDetail } from "../src/components/ProjectDetail";
import { ProjectDialog } from "../src/components/ProjectDialog";
import { ProjectTabs } from "../src/components/ProjectTabs";
import { ProjectsOverview } from "../src/components/ProjectsOverview";
import { store, type UiState } from "../src/lib/store";

function project(overrides: Partial<ProjectView> = {}): ProjectView {
  return {
    id: "p1",
    name: "Checkout",
    slug: "checkout",
    stage: "active",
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
    boardFilters: { projectIds: [], query: "", showDesignBlocked: false },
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
    projectTaskDetailId: null,
    projectTaskEditId: null,
    projectTaskNew: false,
    projectTaskNewStatus: "backlog",
    importOpen: false,
    projectDialogOpen: false,
    projectManageId: null,
    harnessOpen: null,
    error: null,
    banner: null,
    boardError: null,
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

test("the project settings dialog lists repositories and can assign an existing one", () => {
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

  assert.match(html, /Project settings · Checkout/);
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


test("the projects page groups the whole portfolio by lifecycle stage", () => {
  const concept = project({
    id: "p_concept",
    name: "Idea shelf",
    slug: "idea-shelf",
    stage: "concept",
    description: "Not started",
    repositoryCount: 0,
    repositories: [],
    repoName: null,
    hasRemote: false,
    provider: null,
    taskCount: 0,
    activeWorkstreams: 0,
  });
  const paused = project({ id: "p_paused", name: "Old portal", slug: "old-portal", stage: "paused" });
  const view = state({
    view: "projects",
    projectStage: "all",
    projectQuery: "",
    projects: [project(), concept, paused],
  });
  const html = renderToStaticMarkup(createElement(ProjectsOverview, { state: view }));

  assert.match(html, /Portfolio/);
  assert.match(html, />Projects</);
  assert.match(html, /3 projects/);
  assert.match(html, /stage-badge active/);
  assert.match(html, /stage-badge concept/);
  assert.match(html, /Idea shelf/);
  assert.match(html, /Checkout/);
  assert.match(html, /Old portal/);
  assert.match(html, /Open Checkout/);
});

test("the projects page respects the stage filter and search", () => {
  const concept = project({
    id: "p_concept",
    name: "Idea shelf",
    slug: "idea-shelf",
    stage: "concept",
    repositoryCount: 0,
    repositories: [],
  });
  const view = state({
    view: "projects",
    projectStage: "active",
    projectQuery: "checkout",
    projects: [project(), concept],
  });
  const html = renderToStaticMarkup(createElement(ProjectsOverview, { state: view }));

  assert.match(html, /Checkout/);
  assert.equal(html.includes("Idea shelf"), false, "a concept project is hidden by the active filter");
  assert.match(html, /stage-badge active/);
});

test("opening a project shows its portfolio detail and management surface", () => {
  const view = state({ view: "projects", projectDetailId: "p1", projects: [project()] });
  const html = renderToStaticMarkup(createElement(ProjectDetail, { state: view, project: project() }));

  assert.match(html, /All projects/);
  assert.match(html, /Project settings/);
  assert.match(html, /Open planning/);
  assert.match(html, /Open engineering/);
  assert.match(html, /Repositories/);
  assert.match(html, /Harnesses/);
  assert.match(html, /Integrations/);
  assert.match(html, /Rules/);
  assert.match(html, /Skills/);
  assert.match(html, /Planning tasks/);
  assert.match(html, /Recent workstreams/);
  assert.match(html, /Stage/);
});

test("a project detail tab explains the harness and skill surfaces", () => {
  const harness = renderToStaticMarkup(
    createElement(ProjectDetail, { state: state({ view: "projects", projects: [project()] }), project: project(), initialTab: "harnesses" }),
  );
  assert.match(harness, /Harness instances available to this project/);
  assert.match(harness, /No harness is detected/);

  const skills = renderToStaticMarkup(
    createElement(ProjectDetail, { state: state({ view: "projects", projects: [project()] }), project: project(), initialTab: "skills" }),
  );
  assert.match(skills, /Project skills/);
  assert.match(skills, /No project-specific skills yet/);
});

test("the project settings dialog no longer hosts the Linear connection", () => {
  const connected = project({
    integrations: [
      {
        id: "int_linear",
        projectId: "p1",
        provider: "linear",
        name: "Linear",
        enabled: true,
        config: { teamId: "8d5a0f68-7bb7-4f6e-b0c7-3e6b1c2a9d10", hasApiKey: true },
        configured: true,
        status: { state: "ok", message: null },
        lastSyncedAt: "2026-01-01T10:00:00.000Z",
        createdAt: "2026-01-01T10:00:00.000Z",
        updatedAt: "2026-01-01T10:00:00.000Z",
      },
    ],
  });
  const view = state({ projectDialogOpen: true, projectManageId: "p1", projects: [connected] });
  const html = renderToStaticMarkup(createElement(ProjectDialog, { state: view }));

  assert.equal(html.includes("Linear API key"), false);
  assert.equal(html.includes("team_…"), false);
  assert.match(html, /Project settings · Checkout/);
});

test("the integrations tab hosts the project's Linear connection", () => {
  const connected = project({
    integrations: [
      {
        id: "int_linear",
        projectId: "p1",
        provider: "linear",
        name: "Linear",
        enabled: true,
        config: { teamId: "8d5a0f68-7bb7-4f6e-b0c7-3e6b1c2a9d10", hasApiKey: true },
        configured: true,
        status: { state: "ok", message: null },
        lastSyncedAt: "2026-01-01T10:00:00.000Z",
        createdAt: "2026-01-01T10:00:00.000Z",
        updatedAt: "2026-01-01T10:00:00.000Z",
      },
    ],
  });
  const view = state({ view: "projects", projects: [connected] });
  const html = renderToStaticMarkup(
    createElement(ProjectDetail, { state: view, project: connected, initialTab: "integrations" }),
  );

  assert.match(html, />Linear</);
  assert.match(html, /Linear team UUID/);
  assert.match(html, /00000000-0000-0000-0000-000000000000/);
  assert.match(html, /8d5a0f68-7bb7-4f6e-b0c7-3e6b1c2a9d10/);
  assert.match(html, /Connected/);
  assert.equal(html.includes("team_…"), false);
  assert.match(html, /Forge integrations/);
});

test("the project settings dialog exposes the lifecycle stage", () => {
  const view = state({ projectDialogOpen: true, projectManageId: "p1" });
  const html = renderToStaticMarkup(createElement(ProjectDialog, { state: view }));

  assert.match(html, /id="project-stage"/);
  assert.match(html, /value="active"/);
  assert.match(html, /Maintenance/);
});
