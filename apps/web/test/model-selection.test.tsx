import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import {
  HARNESS_DEFAULT_MODEL,
  emptyHarnessModelCatalog,
  type HarnessModelCatalog,
  type HarnessView,
  type ProjectView,
} from "@autopilot/contracts";
import { HarnessPanel } from "../src/components/HarnessPanel";
import { ModelPicker } from "../src/components/ModelPicker";
import { NewTaskDialog } from "../src/components/NewTaskDialog";
import { ProjectDetail } from "../src/components/ProjectDetail";
import { catalogForAdapter, modelSupport } from "../src/lib/models";
import { store, type UiState } from "../src/lib/store";

function catalog(overrides: Partial<HarnessModelCatalog> = {}): HarnessModelCatalog {
  return {
    status: "ok",
    models: [
      { id: "sonnet", label: "Sonnet" },
      { id: "opus", label: "Opus" },
    ],
    stale: false,
    checkedAt: new Date().toISOString(),
    detail: null,
    ...overrides,
  };
}

function harness(overrides: Partial<HarnessView> = {}): HarnessView {
  return {
    id: "claude",
    name: "Claude Code",
    installed: true,
    status: "ready",
    path: "/usr/local/bin/claude",
    others: [],
    version: "1.0.0",
    adapter: "claude",
    detail: "detected",
    homepage: "https://example.test",
    checkedAt: "2026-11-09T10:00:00.000Z",
    runtimeId: "rt_1",
    configCandidates: [],
    profiles: [],
    instances: [],
    settingsFields: [],
    sandbox: null,
    models: catalog(),
    ...overrides,
  };
}

function project(overrides: Partial<ProjectView> = {}): ProjectView {
  return {
    id: "p1",
    name: "Checkout",
    slug: "checkout",
    stage: "active",
    description: "",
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
    repositoryCount: 1,
    taskCount: 0,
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
    harnesses: [harness()],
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

test("a browser catalog prefers the daemon's merged list and falls back to runtime reports", () => {
  const merged = catalog({ models: [{ id: "merged", label: "Merged" }] });
  assert.equal(
    catalogForAdapter({ harnesses: [harness({ models: merged })], runtimes: [] }, "claude").models[0]?.id,
    "merged",
  );

  const legacy = catalogForAdapter(
    {
      harnesses: [harness({ models: undefined })],
      runtimes: [
        {
          id: "rt_1",
          name: "runtime",
          host: null,
          os: null,
          arch: null,
          status: "online",
          lastSeen: null,
          capabilities: { models: ["claude/legacy-sonnet", "claude/default", "codex/o3"] },
          activeRuns: 0,
        },
      ],
    },
    "claude",
  );
  assert.equal(legacy.status, "ok");
  assert.deepEqual(legacy.models.map((model) => model.id), ["legacy-sonnet"]);

  // A current row with an empty unavailable catalog must not hide a legacy
  // runtime report that does have models.
  const legacyBehindEmpty = catalogForAdapter(
    {
      harnesses: [harness({ models: emptyHarnessModelCatalog("not reported yet") })],
      runtimes: [
        {
          id: "rt_1",
          name: "runtime",
          host: null,
          os: null,
          arch: null,
          status: "online",
          lastSeen: null,
          capabilities: { models: ["claude/legacy-sonnet"] },
          activeRuns: 0,
        },
      ],
    },
    "claude",
  );
  assert.deepEqual(legacyBehindEmpty.models.map((model) => model.id), ["legacy-sonnet"]);

  const missing = catalogForAdapter({ harnesses: [], runtimes: [] }, "grok");
  assert.equal(missing.status, "unavailable");
  assert.equal(missing.models.length, 0);
  assert.match(missing.detail ?? "", /No live model list/i);
});

test("model support distinguishes explicit default, supported, unsupported and unknown", () => {
  const live = catalog();
  assert.equal(modelSupport("claude", "", live).state, "unset");
  assert.equal(modelSupport("claude", HARNESS_DEFAULT_MODEL, live).state, "default");
  assert.equal(modelSupport("claude", "claude/sonnet", live).state, "supported");

  const removed = modelSupport("claude", "claude/retired", live);
  assert.equal(removed.state, "unsupported");
  assert.match(removed.message ?? "", /not currently reported/i);
  assert.match(removed.message ?? "", /sonnet, opus/, "valid alternatives are named");

  const unknown = modelSupport("claude", "retired", emptyHarnessModelCatalog("Claude is not signed in."));
  assert.equal(unknown.state, "unknown", "an unavailable catalog is unknown, not unsupported");
  assert.match(unknown.message ?? "", /could not be checked/i);

  // A failed refresh keeps the last known list; support is still evaluated but
  // the message says the list may be stale.
  const stale = modelSupport("claude", "retired", catalog({ status: "error", stale: true }));
  assert.equal(stale.state, "unsupported");
  assert.match(stale.message ?? "", /may be stale/i);
});

test("the picker offers an explicit harness default and labels every catalog state", () => {
  const html = renderToStaticMarkup(
    createElement(ModelPicker, {
      adapter: "claude",
      catalog: catalog(),
      value: "sonnet",
      onChange: () => {},
      onRefresh: () => ({ ok: true }),
    }),
  );
  assert.match(html, /Harness default — use the claude configured model/);
  assert.match(html, /Sonnet \(sonnet\)/);
  assert.match(html, /Last checked/);
  assert.match(html, />Refresh</);

  const stale = renderToStaticMarkup(
    createElement(ModelPicker, {
      adapter: "claude",
      catalog: catalog({ status: "error", stale: true, detail: "provider down" }),
      value: "sonnet",
      onChange: () => {},
      onRefresh: () => ({ ok: true }),
    }),
  );
  assert.match(stale, /may be stale/i);
  assert.match(stale, />Retry</);

  const unavailable = renderToStaticMarkup(
    createElement(ModelPicker, {
      adapter: "claude",
      catalog: emptyHarnessModelCatalog("Claude is not signed in, so its model list cannot be read."),
      value: "",
      onChange: () => {},
      onRefresh: () => ({ ok: true }),
    }),
  );
  assert.match(unavailable, /Model list unavailable/);
  assert.match(unavailable, /not signed in/);
  assert.match(unavailable, />Retry</);
  assert.match(unavailable, /Harness default/);
});

test("a project's unsupported saved model is flagged and blocks a new task", () => {
  const view = state({
    projects: [
      project({
        configuration: {
          allowedHarnesses: ["claude"],
          defaultHarness: "claude",
          harnessModels: { claude: "retired" },
        },
      }),
    ],
  });
  store.state = view;
  const html = renderToStaticMarkup(createElement(NewTaskDialog, { state: view }));

  assert.match(html, /&quot;retired&quot; is not currently reported by claude/);
  assert.match(html, /Choose one of: sonnet, opus/);
  assert.match(html, /retired \(unsupported\)/);
  assert.match(html, /disabled=""[^>]*>Create task/, "starting is blocked until the model is reconciled");
});

test("the project harness tab saves a model with each harness and blocks a removed choice", () => {
  const configured = project({
    configuration: {
      allowedHarnesses: ["claude"],
      defaultHarness: "claude",
      harnessModels: { claude: "retired" },
    },
  });
  const html = renderToStaticMarkup(
    createElement(ProjectDetail, { state: state(), project: configured, initialTab: "harnesses" }),
  );

  assert.match(html, /Model for each assigned harness/);
  assert.match(html, /Claude Code model/);
  assert.match(html, /&quot;retired&quot; is not currently reported by claude/);
  assert.match(html, /Choose one of: sonnet, opus/);
  assert.match(html, /A saved model is no longer reported/);
  assert.match(html, /disabled=""[^>]*>Save harness assignment/);
});

test("the harness settings panel shows the live catalog, freshness and retry", () => {
  const html = renderToStaticMarkup(
    createElement(HarnessPanel, {
      harness: harness({ models: catalog({ stale: true, status: "error", detail: "provider down" }) }),
    }),
  );
  assert.match(html, /Live model catalog/);
  assert.match(html, /Last checked/);
  assert.match(html, /may be stale/i);
  assert.match(html, /provider down/, "a failed refresh explains why the list is stale");

  const unavailable = renderToStaticMarkup(
    createElement(HarnessPanel, {
      harness: harness({
        models: emptyHarnessModelCatalog("Claude is not signed in, so its model list cannot be read."),
      }),
    }),
  );
  assert.match(unavailable, /Unavailable/);
  assert.match(unavailable, /not signed in/);
  assert.match(unavailable, />Retry</);
});

test("with no harness chosen the model picker shows no catalog error or retry", () => {
  const html = renderToStaticMarkup(
    createElement(ModelPicker, {
      adapter: "",
      catalog: catalogForAdapter({ instances: [], harnesses: [] } as never, ""),
      value: null,
      onChange: () => {},
      allowNotSet: true,
      onRefresh: async () => ({ ok: true }),
    }),
  );
  assert.doesNotMatch(html, /Model list unavailable/);
  assert.doesNotMatch(html, /Retry/);
});
