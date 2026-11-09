import assert from "node:assert/strict";
import test from "node:test";
import { parseCommand } from "@autopilot/contracts";
import type { Db } from "../db";
import { projectRepositoryInputs, repositoryNameFromRemote } from "./commands";
import { listProjectViews } from "./views";

function projectRow(overrides: Record<string, unknown> = {}) {
  return {
    id: "proj_1",
    name: "Checkout",
    slug: "checkout",
    description: "The storefront and its API",
    organization: null,
    sort_order: 0,
    configuration: JSON.stringify({ conventions: "trunk" }),
    created_at: "2026-11-08T10:00:00.000Z",
    updated_at: "2026-11-08T10:00:00.000Z",
    external_source: null,
    workspace_count: 0,
    open_workspace_count: 0,
    last_active_at: null,
    task_count: 2,
    active_workstreams: 1,
    ...overrides,
  };
}

function repoRow(overrides: Record<string, unknown> = {}) {
  return {
    id: "repo_web",
    project_id: "proj_1",
    name: "web",
    remote_url: "https://github.com/acme/web.git",
    default_branch: "main",
    sort_order: 0,
    workstream_count: 3,
    repo_active_workstreams: 1,
    ...overrides,
  };
}

function viewDb(projects: unknown[], repos: unknown[]): Db {
  return {
    rows: async (sql: string) => {
      if (sql.includes("from projects p")) return projects;
      if (sql.includes("from repos r")) return repos;
      if (sql.includes("from project_tasks")) return [{ project_id: "proj_1", task_count: 2 }];
      return [];
    },
    one: async () => null,
    exec: async () => {},
    tx: async (fn: (tx: Db) => Promise<unknown>) => fn(viewDb(projects, repos)),
    close: async () => {},
  } as unknown as Db;
}

test("a project exposes every repository it owns, in order", async () => {
  const views = await listProjectViews(
    viewDb(
      [projectRow()],
      [
        repoRow(),
        repoRow({ id: "repo_api", name: "api", remote_url: null, default_branch: "develop", sort_order: 1, workstream_count: 0, repo_active_workstreams: 0 }),
      ],
    ),
  );

  assert.equal(views.length, 1);
  const project = views[0]!;
  assert.equal(project.name, "Checkout");
  assert.equal(project.description, "The storefront and its API");
  assert.equal(project.repositoryCount, 2);
  assert.deepEqual(
    project.repositories?.map((repo) => repo.name),
    ["web", "api"],
  );
  // The legacy single-repository fields still describe the primary checkout.
  assert.equal(project.repoName, "web");
  assert.equal(project.provider, "github");
  assert.equal(project.organization, "acme");
  assert.equal(project.hasRemote, true);
  // Planning belongs to the project, not to any one repository.
  assert.equal(project.taskCount, 2);
  assert.deepEqual(project.configuration, { conventions: "trunk" });
});

test("a local repository in the collection is not reported as a forge", async () => {
  const views = await listProjectViews(
    viewDb(
      [projectRow({ id: "proj_2", name: "Local tools", slug: "local-tools", organization: null, task_count: 0, active_workstreams: 0 })],
      [repoRow({ id: "repo_local", project_id: "proj_2", name: "tools", remote_url: null, workstream_count: 0, repo_active_workstreams: 0 })],
    ),
  );

  assert.equal(views[0]!.provider, "local");
  assert.equal(views[0]!.hasRemote, false);
  assert.equal(views[0]!.repositories?.[0]?.provider, "local");
  assert.equal(views[0]!.repositories?.[0]?.organization, null);
});

test("repository input accepts the new collection shape and the legacy single-repo shape", () => {
  const newShape = parseCommand({
    type: "project.create",
    payload: {
      name: "Checkout",
      description: "Web and API",
      repositories: [
        { name: "web", remoteUrl: "https://github.com/acme/web.git" },
        { name: "api", remoteUrl: "https://github.com/acme/api.git", defaultBranch: "develop" },
      ],
    },
  });
  assert.equal(newShape.type, "project.create");
  if (newShape.type !== "project.create") return;
  assert.equal(newShape.payload.repositories.length, 2);
  assert.equal(newShape.payload.description, "Web and API");
  assert.deepEqual(newShape.payload.configuration, {});

  const legacy = parseCommand({
    type: "project.create",
    payload: { name: "Legacy", remoteUrl: "https://github.com/acme/legacy.git", defaultBranch: "trunk" },
  });
  assert.equal(legacy.type, "project.create");
  if (legacy.type !== "project.create") return;
  assert.equal(legacy.payload.remoteUrl, "https://github.com/acme/legacy.git");
  assert.equal(legacy.payload.defaultBranch, "trunk");
});

test("adding a repository and choosing one for a task are first-class commands", () => {
  const add = parseCommand({
    type: "project.addRepository",
    payload: { projectId: "proj_1", name: "api", remoteUrl: "https://github.com/acme/api.git" },
  });
  assert.equal(add.type, "project.addRepository");

  const remove = parseCommand({
    type: "project.removeRepository",
    payload: { projectId: "proj_1", repoId: "repo_api" },
  });
  assert.equal(remove.type, "project.removeRepository");

  const task = parseCommand({
    type: "task.create",
    payload: { projectId: "proj_1", repoId: "repo_api", title: "Add checkout" },
  });
  assert.equal(task.type, "task.create");
  if (task.type !== "task.create") return;
  assert.equal(task.payload.repoId, "repo_api");
});

test("project creation normalises nested, legacy and array repository payloads", () => {
  const nested = projectRepositoryInputs({
    name: "Checkout",
    repository: { remoteUrl: "git@github.com:acme/web.git" },
  });
  assert.equal(nested.length, 1);
  assert.equal(nested[0]!.remoteUrl, "git@github.com:acme/web.git");

  const legacy = projectRepositoryInputs({
    name: "Legacy",
    remoteUrl: "https://github.com/acme/legacy.git",
    defaultBranch: "trunk",
  });
  assert.equal(legacy.length, 1);
  assert.equal(legacy[0]!.defaultBranch, "trunk");

  const many = projectRepositoryInputs({
    name: "Checkout",
    repositories: [{ name: "web" }, { name: "api" }],
  });
  assert.deepEqual(
    many.map((repo) => repo.name),
    ["web", "api"],
  );

  // A project may be created before its first repository exists.
  assert.deepEqual(projectRepositoryInputs({ name: "Planning only" }), []);
});

test("a repository name is derived from both https and ssh remotes", () => {
  assert.equal(repositoryNameFromRemote("https://github.com/acme/notes-api.git"), "notes-api");
  assert.equal(repositoryNameFromRemote("git@github.com:acme/notes-api.git"), "notes-api");
  assert.equal(repositoryNameFromRemote("https://github.com/acme/notes-api/"), "notes-api");
  assert.equal(repositoryNameFromRemote(null), null);
});
