import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { ProjectTaskSummary, ProjectView } from "@autopilot/contracts";
import { GithubIntegrationPanel } from "../src/components/GithubIntegrationPanel";
import { ProjectTaskDetail } from "../src/components/ProjectTaskDetail";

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
    repositories: [],
    ...overrides,
  };
}

function githubTask(overrides: Partial<ProjectTaskSummary> = {}): ProjectTaskSummary {
  const now = new Date().toISOString();
  return {
    id: "ptask_1",
    projectId: "p1",
    title: "Ship onboarding",
    status: "planned",
    sortOrder: 0,
    externalSource: "github",
    externalId: "101",
    externalIdentifier: "acme/web#42",
    externalNumber: 42,
    externalUrl: "https://github.com/acme/web/issues/42",
    externalState: { id: "open", name: "Open", type: "open" },
    assignee: null,
    sync: { provider: "github", lastSyncedAt: now, pending: false, error: null },
    delivery: {
      source: "github",
      label: "GitHub Issues",
      provider: "github",
      active: true,
      reason: null,
    },
    createdAt: now,
    updatedAt: now,
    workstreams: [],
    stats: {
      filesChanged: 0,
      additions: 0,
      deletions: 0,
      commits: 0,
      testsPassed: 0,
      testsFailed: 0,
    },
    progress: { total: 0, done: 0, running: 0, needsAction: 0 },
    ...overrides,
  };
}

test("an unconnected project shows the GitHub Issues connection card", () => {
  const html = renderToStaticMarkup(
    createElement(GithubIntegrationPanel, { project: project() }),
  );
  assert.match(html, /GitHub Issues/);
  assert.match(html, /Not connected/);
  assert.match(html, /Connect with GitHub/);
  assert.match(html, /Connect GitHub to choose one/);
  assert.match(html, /No personal access token/);
  assert.doesNotMatch(html, /placeholder="owner\/name"/);
  assert.doesNotMatch(html, /type="password"/);
});

test("a configured GitHub connection shows the saved repository without the token", () => {
  const html = renderToStaticMarkup(
    createElement(GithubIntegrationPanel, {
      project: project({
        integrations: [
          {
            id: "int_github",
            projectId: "p1",
            provider: "github",
            name: "GitHub Issues",
            enabled: true,
            config: { hasToken: true, repository: "acme/web", excludeLabels: ["wontfix"] },
            configured: true,
            status: { state: "ok", message: null, stats: { imported: 2 } },
            lastSyncedAt: new Date().toISOString(),
            createdAt: new Date().toISOString(),
            updatedAt: new Date().toISOString(),
          },
        ],
      }),
    }),
  );
  assert.match(html, /Connected/);
  assert.match(html, /acme\/web/);
  assert.match(html, />Change</);
  assert.match(html, /wontfix/);
  assert.match(html, /Reconnect with GitHub/);
  assert.match(html, /saved access token/);
  assert.doesNotMatch(html, /ghp_test/);
  assert.doesNotMatch(html, /type="password"/);
});

test("an authorized connection with no repository asks for one instead of accepting text", () => {
  const html = renderToStaticMarkup(
    createElement(GithubIntegrationPanel, {
      project: project({
        integrations: [
          {
            id: "int_github",
            projectId: "p1",
            provider: "github",
            name: "GitHub Issues",
            enabled: true,
            config: {
              hasToken: true,
              tokenSource: "oauth",
              oauthLogin: "octocat",
              oauthScopes: ["repo"],
              oauthAvailable: true,
              repository: "",
            },
            configured: false,
            status: { state: "idle", message: null },
            lastSyncedAt: null,
            createdAt: new Date().toISOString(),
            updatedAt: new Date().toISOString(),
          },
        ],
      }),
    }),
  );
  assert.match(html, /Choose repository/);
  assert.match(html, /No repository linked yet/);
  assert.match(html, /Search the repositories/);
  assert.doesNotMatch(html, /placeholder="owner\/name"/);
  assert.doesNotMatch(html, /gho_/);
});

test("a local card and an unconnected project show Platform as the delivery source", () => {
  const task = githubTask({
    externalSource: null,
    externalId: null,
    externalIdentifier: null,
    externalNumber: null,
    externalUrl: null,
    externalState: null,
    sync: null,
    delivery: {
      source: "platform",
      label: "Platform",
      provider: null,
      active: false,
      reason: "No issue tracker is configured; the Autopilot board is the source of truth.",
    },
  });
  const page = renderToStaticMarkup(
    createElement(ProjectTaskDetail, {
      state: {
        projects: [project()],
        projectTasks: [task],
        projectTasksLoaded: true,
        projectTaskDetailId: task.id,
        projectTasksFull: {},
      } as any,
    }),
  );
  assert.match(page, />Platform</);
  assert.match(page, /No issue tracker is configured/);

  const panel = renderToStaticMarkup(
    createElement(GithubIntegrationPanel, { project: project() }),
  );
  assert.match(panel, /Delivery source of truth:<\/strong> Platform/);
});

test("a GitHub-backed task shows its issue chip on the detail page", () => {
  const task = githubTask();
  const html = renderToStaticMarkup(
    createElement(ProjectTaskDetail, {
      state: {
        projects: [project()],
        projectTasks: [task],
        projectTasksLoaded: true,
        projectTaskDetailId: task.id,
        projectTasksFull: {},
      } as any,
    }),
  );
  assert.match(html, /GitHub Issues/);
  assert.match(html, /acme\/web#42/);
  assert.match(html, /https:\/\/github.com\/acme\/web\/issues\/42/);
});

test("an OAuth-connected GitHub integration shows the account, not the access token", () => {
  const html = renderToStaticMarkup(
    createElement(GithubIntegrationPanel, {
      project: project({
        integrations: [
          {
            id: "int_github",
            projectId: "p1",
            provider: "github",
            name: "GitHub Issues",
            enabled: true,
            config: {
              hasToken: true,
              tokenSource: "oauth",
              oauthLogin: "octocat",
              oauthScopes: ["repo"],
              oauthAvailable: true,
              repository: "acme/web",
            },
            configured: true,
            auth: { state: "connected", message: null, reconnectable: false },
            status: { state: "ok", message: null },
            lastSyncedAt: null,
            createdAt: new Date().toISOString(),
            updatedAt: new Date().toISOString(),
          },
        ],
      }),
    }),
  );
  assert.match(html, /Connected as/);
  assert.match(html, /@octocat/);
  assert.match(html, /Reconnect with GitHub/);
  assert.doesNotMatch(html, /gho_/);
});

function reauthIntegration(overrides: Record<string, unknown> = {}) {
  return {
    id: "int_github",
    projectId: "p1",
    provider: "github",
    name: "GitHub Issues",
    enabled: true,
    config: {
      hasToken: true,
      hasRefreshToken: false,
      tokenSource: "oauth",
      oauthLogin: "octocat",
      oauthScopes: ["repo"],
      oauthAvailable: true,
      repository: "acme/web",
    },
    configured: true,
    auth: {
      state: "needs_reauth",
      message:
        "GitHub rejected the saved credential (Bad credentials). Reconnect GitHub to authorize this project again.",
      reconnectable: true,
    },
    status: { state: "error", message: "GitHub rejected the saved credential." },
    lastSyncedAt: new Date().toISOString(),
    createdAt: new Date().toISOString(),
    updatedAt: new Date().toISOString(),
    ...overrides,
  };
}

test("a rejected GitHub credential is shown as needs reauthorization with the reconnect action in place", () => {
  const html = renderToStaticMarkup(
    createElement(GithubIntegrationPanel, {
      project: project({ integrations: [reauthIntegration()] }),
    }),
  );
  assert.match(html, /Needs reauthorization/);
  assert.match(html, /GitHub needs reauthorization/);
  assert.match(html, /Reconnect GitHub/);
  assert.match(html, /needs reauthorization before it can sync tickets/);
  assert.doesNotMatch(html, /gho_|ghp_|ghr_/);
});

test("the task page shows the needs-reauthorization state with an in-place reconnect action", () => {
  const task = githubTask({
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
  const html = renderToStaticMarkup(
    createElement(ProjectTaskDetail, {
      state: {
        projects: [project({ integrations: [reauthIntegration()] })],
        projectTasks: [task],
        projectTasksLoaded: true,
        projectTaskDetailId: task.id,
        projectTasksFull: {},
      } as any,
    }),
  );
  assert.match(html, /GitHub needs reauthorization/);
  assert.match(html, /Reconnect GitHub/);
  assert.match(html, /needs reauthorization before it can sync tickets/);
  assert.doesNotMatch(html, /gho_|ghp_|ghr_/);
});
