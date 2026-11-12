import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import {
  projectAllowsHarness,
  projectHarnessAccount,
  projectHarnessModel,
  projectHarnessPolicy,
  type HarnessInstance,
  type HarnessProfile,
  type HarnessView,
  type ProjectView,
} from "@autopilot/contracts";
import { NewTaskDialog } from "../src/components/NewTaskDialog";
import { ProjectDetail } from "../src/components/ProjectDetail";
import { store, type UiState } from "../src/lib/store";

function harness(
  id: string,
  name: string,
  adapter: string,
  overrides: Partial<HarnessView> = {},
): HarnessView {
  return {
    id,
    name,
    installed: true,
    status: "ready",
    path: `/usr/local/bin/${id}`,
    others: [],
    version: "1.0.0",
    adapter,
    detail: "detected",
    homepage: "https://example.test",
    checkedAt: "2026-11-09T10:00:00.000Z",
    runtimeId: "runtime_1",
    configCandidates: [],
    profiles: [],
    instances: [],
    settingsFields: [],
    sandbox: null,
    ...overrides,
  };
}

function profile(id: string, harnessId: string, name: string): HarnessProfile {
  return {
    id,
    harnessId,
    name,
    sourcePath: `/Users/me/.${harnessId}-${id}`,
    configDirEnv: null,
    fileCount: 3,
    settings: {},
    createdAt: "2026-11-09T10:00:00.000Z",
  };
}

function instance(harnessId: string, profileId: string, name: string): HarnessInstance {
  return {
    id: `${harnessId}:profile:${profileId}`,
    harnessId,
    runtimeId: "runtime_1",
    name,
    account: "me@work.test",
    configPath: `/Users/me/.${harnessId}-${profileId}`,
    profileId,
    usage: {
      status: "ok",
      allowance: "windowed",
      subscription: "max",
      plan: "Claude Max",
      windows: [],
      stale: false,
      detail: null,
      fetchedAt: "2026-11-09T10:00:00.000Z",
    },
  };
}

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
    harnesses: [harness("claude", "Claude Code", "claude"), harness("codex", "Codex", "codex")],
    providers: [],
    connection: "live",
    view: "projects",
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

test("the project harness policy distinguishes unrestricted from an empty assignment", () => {
  assert.deepEqual(projectHarnessPolicy(undefined), {
    allowedHarnesses: null,
    defaultHarness: null,
    harnessAccounts: {},
    harnessModels: {},
    autoRouteModels: true,
  });
  assert.deepEqual(projectHarnessPolicy({}), {
    allowedHarnesses: null,
    defaultHarness: null,
    harnessAccounts: {},
    harnessModels: {},
    autoRouteModels: true,
  });
  assert.deepEqual(projectHarnessPolicy({ allowedHarnesses: [] }), {
    allowedHarnesses: [],
    defaultHarness: null,
    harnessAccounts: {},
    harnessModels: {},
    autoRouteModels: true,
  });
  assert.deepEqual(projectHarnessPolicy({ allowedHarnesses: ["claude", "claude", " codex "] }), {
    allowedHarnesses: ["claude", "codex"],
    defaultHarness: null,
    harnessAccounts: {},
    harnessModels: {},
    autoRouteModels: true,
  });
  // Older clients wrote `harnesses`; it is read but saved canonically.
  assert.deepEqual(projectHarnessPolicy({ harnesses: ["opencode"], defaultAdapter: "opencode" }), {
    allowedHarnesses: ["opencode"],
    defaultHarness: "opencode",
    harnessAccounts: {},
    harnessModels: {},
    autoRouteModels: true,
  });

  const unrestricted = projectHarnessPolicy({});
  assert.equal(projectAllowsHarness(unrestricted, "claude"), true);
  const restricted = projectHarnessPolicy({ allowedHarnesses: ["claude"] });
  assert.equal(projectAllowsHarness(restricted, "claude"), true);
  assert.equal(projectAllowsHarness(restricted, "codex"), false);
  // The deterministic adapter is not an external harness and stays available.
  assert.equal(projectAllowsHarness(restricted, "scripted"), true);
});

test("the project harness policy reads per-harness account assignments", () => {
  const policy = projectHarnessPolicy({
    harnessAccounts: { claude: " prof_work ", codex: "  ", " ": "prof_ignored", grok: 42 },
  });
  assert.deepEqual(policy.harnessAccounts, { claude: "prof_work" });
  assert.equal(projectHarnessAccount(policy, "claude"), "prof_work");
  assert.equal(projectHarnessAccount(policy, "codex"), null);

  // The `accounts` alias keeps a hand-edited config readable.
  assert.deepEqual(projectHarnessPolicy({ accounts: { codex: "prof_codex" } }).harnessAccounts, {
    codex: "prof_codex",
  });
});

test("the project harness policy persists an explicit model without confusing it with unset", () => {
  const policy = projectHarnessPolicy({
    allowedHarnesses: ["claude", "codex"],
    harnessModels: { claude: " claude/opus-4 ", codex: "default", " ": "ignored", grok: 42 },
  });
  assert.deepEqual(policy.harnessModels, { claude: "claude/opus-4", codex: "default" });
  assert.equal(projectHarnessModel(policy, "claude"), "opus-4", "the adapter prefix is not part of the model id");
  assert.equal(projectHarnessModel(policy, "codex"), "default", "an explicit harness default is preserved");
  assert.equal(projectHarnessModel(policy, "opencode"), null, "an absent entry is not a chosen model");

  // The legacy `models` alias keeps a hand-edited configuration readable.
  assert.equal(projectHarnessModel(projectHarnessPolicy({ models: { claude: "haiku" } }), "claude"), "haiku");
});

test("the project harness tab lists instances and shows the project default", () => {
  const view = state();
  const configured = project({
    configuration: { allowedHarnesses: ["claude"], defaultHarness: "claude" },
  });
  const html = renderToStaticMarkup(
    createElement(ProjectDetail, { state: view, project: configured, initialTab: "harnesses" }),
  );

  assert.match(html, /Harness instances available to this project/);
  assert.match(html, /Assign Claude Code ambient config to this project/);
  assert.match(html, /Assign Codex ambient config to this project/);
  assert.match(html, /data-allowed="true"/);
  assert.match(html, /data-allowed="false"/);
  assert.match(html, /class="tag">default<\/span>/);
  assert.match(html, /Project default harness/);
  assert.match(html, /Enable all harnesses/);
  assert.match(html, /Save harness assignment/);
  assert.match(html, /1 of 2 detected instances assigned to this project/);
});

test("a project with no assignment keeps every detected instance available", () => {
  const view = state();
  const html = renderToStaticMarkup(
    createElement(ProjectDetail, { state: view, project: project(), initialTab: "harnesses" }),
  );

  assert.equal((html.match(/data-allowed="true"/g) ?? []).length, 2);
  assert.equal((html.match(/data-allowed="false"/g) ?? []).length, 0);
  assert.match(html, /2 of 2 detected instances assigned to this project/);
});

test("the new-task composer only offers harnesses assigned to the project", () => {
  const configured = project({ configuration: { allowedHarnesses: ["claude"], defaultHarness: "claude" } });
  const view = state({ projects: [configured] });
  store.state = view;
  const html = renderToStaticMarkup(createElement(NewTaskDialog, { state: view }));

  assert.match(html, /id="task-model"/);
  assert.match(html, />Claude Code v1.0.0</);
  assert.equal(html.includes(">Codex v1.0.0<"), false, "an unassigned harness is not offered");
  assert.match(html, /Allowed by this project: Claude Code\./);
  assert.match(html, /<option value="claude" selected="">Claude Code v1\.0\.0<\/option>/);
});

test("a project with no assigned harnesses says so in the composer", () => {
  const configured = project({ configuration: { allowedHarnesses: [] } });
  const view = state({ projects: [configured] });
  store.state = view;
  const html = renderToStaticMarkup(createElement(NewTaskDialog, { state: view }));

  assert.equal(html.includes(">Claude Code v1.0.0<"), false);
  assert.equal(html.includes(">Codex v1.0.0<"), false);
  assert.match(html, /This project has no harness assigned yet/);
});

test("the project harness tab pins an account by selecting its instance", () => {
  const work = profile("prof_work", "claude", "Work account");
  const view = state({
    harnesses: [
      harness("claude", "Claude Code", "claude", {
        profiles: [work],
        instances: [instance("claude", "prof_work", "Work account")],
      }),
      harness("codex", "Codex", "codex"),
    ],
  });
  const configured = project({
    configuration: {
      allowedHarnesses: ["claude", "codex"],
      defaultHarness: "claude",
      harnessAccounts: { claude: "prof_work" },
    },
  });
  const html = renderToStaticMarkup(
    createElement(ProjectDetail, { state: view, project: configured, initialTab: "harnesses" }),
  );

  // The imported account is its own card, with no account dropdown left.
  assert.match(html, /Assign Claude Code Work account to this project/);
  assert.match(html, /Assign Claude Code ambient config to this project/);
  assert.match(html, /data-allowed="true" data-account="prof_work"/);
  assert.match(html, /data-account="prof_work"/);
  assert.equal(html.includes("Account for Claude Code in this project"), false);
  assert.equal(html.includes("project-harness-account"), false);
  // Work is selected for Claude, Codex keeps its ambient instance, and the
  // synthesized Claude ambient row is not selected.
  assert.match(html, /2 of 3 detected instances assigned to this project/);
});

test("every imported account is displayed as a selectable instance", () => {
  const work = profile("prof_work", "claude", "Work account");
  const personal = profile("prof_personal", "claude", "Personal account");
  const view = state({
    harnesses: [
      harness("claude", "Claude Code", "claude", {
        profiles: [work, personal],
        instances: [
          instance("claude", "prof_work", "Work account"),
          instance("claude", "prof_personal", "Personal account"),
        ],
      }),
    ],
  });
  const configured = project({
    configuration: {
      allowedHarnesses: ["claude"],
      defaultHarness: "claude",
      harnessAccounts: { claude: "prof_work" },
    },
  });
  const html = renderToStaticMarkup(
    createElement(ProjectDetail, { state: view, project: configured, initialTab: "harnesses" }),
  );

  assert.match(html, /Assign Claude Code Work account to this project/);
  assert.match(html, /Assign Claude Code Personal account to this project/);
  assert.match(html, /data-account="prof_work"/);
  assert.match(html, /data-account="prof_personal"/);
  assert.equal((html.match(/data-allowed="true"/g) ?? []).length, 1);
  assert.match(html, /1 of 3 detected instances assigned to this project/);
});

test("the new-task composer starts on the project's account for the harness", () => {
  const work = profile("prof_work", "claude", "Work account");
  const configured = project({
    configuration: {
      allowedHarnesses: ["claude"],
      defaultHarness: "claude",
      harnessAccounts: { claude: "prof_work" },
    },
  });
  const view = state({
    projects: [configured],
    harnesses: [
      harness("claude", "Claude Code", "claude", {
        profiles: [work],
        instances: [instance("claude", "prof_work", "Work account")],
      }),
    ],
  });
  store.state = view;
  const html = renderToStaticMarkup(createElement(NewTaskDialog, { state: view }));

  assert.match(html, /id="task-profile"/);
  assert.match(html, /<option value="prof_work" selected="">Work account/);
  assert.match(html, /This project assigns this account to Claude Code\./);
  assert.match(html, /<option value="">Ambient config \(whatever is on the machine\)<\/option>/);
});
