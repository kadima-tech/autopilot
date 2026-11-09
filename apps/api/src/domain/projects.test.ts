import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { parseCommand } from "@autopilot/contracts";
import type { Db } from "../db";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import { CommandService, projectRepositoryInputs, repositoryNameFromRemote } from "./commands";
import type { CommandResult } from "./commands";
import { listProjectViews } from "./views";

function projectRow(overrides: Record<string, unknown> = {}) {
  return {
    id: "proj_1",
    name: "Checkout",
    slug: "checkout",
    description: "The storefront and its API",
    stage: "active",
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
  assert.equal(project.stage, "active");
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

  const assign = parseCommand({
    type: "project.assignRepository",
    payload: { projectId: "proj_1", repoId: "repo_api" },
  });
  assert.equal(assign.type, "project.assignRepository");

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

test("a project carries a lifecycle stage independent of its work", () => {
  const created = parseCommand({
    type: "project.create",
    payload: { name: "Idea", stage: "concept" },
  });
  assert.equal(created.type, "project.create");
  if (created.type !== "project.create") return;
  assert.equal(created.payload.stage, "concept");

  const updated = parseCommand({
    type: "project.update",
    payload: { projectId: "proj_1", stage: "maintenance" },
  });
  assert.equal(updated.type, "project.update");
  if (updated.type !== "project.update") return;
  assert.equal(updated.payload.stage, "maintenance");

  // Existing clients did not send a stage; they keep the old active behaviour.
  const legacy = parseCommand({ type: "project.create", payload: { name: "Legacy" } });
  assert.equal(legacy.type, "project.create");
  if (legacy.type !== "project.create") return;
  assert.equal(legacy.payload.stage, "active");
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

/** A booted in-memory database for the command-level project tests. */
async function testDb(): Promise<Db> {
  const client = new PGlite();
  await client.waitReady;
  await client.exec(SCHEMA);
  for (const migration of MIGRATIONS) await client.exec(migration);

  const db: Db = {
    rows: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query<T>(sql, params as any[])).rows,
    one: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query<T>(sql, params as any[])).rows[0] ?? null,
    exec: async (sql: string) => {
      await client.exec(sql);
    },
    tx: async <T>(fn: (tx: Db) => Promise<T>) => {
      await client.exec("BEGIN");
      try {
        const result = await fn(db);
        await client.exec("COMMIT");
        return result;
      } catch (err) {
        await client.exec("ROLLBACK");
        throw err;
      }
    },
    close: () => client.close(),
  };
  return db;
}

function commandService(db: Db): CommandService {
  const store = { bus: new EventEmitter() } as any;
  return new CommandService(db, store, {} as any, {} as any);
}

async function assignRepository(
  db: Db,
  projectId: string,
  repoId: string,
): Promise<CommandResult> {
  return commandService(db).execute({ type: "project.assignRepository", payload: { projectId, repoId } } as any);
}

test("assigning an existing repository moves it and its workstreams into the project", async () => {
  const db = await testDb();
  await db.exec(`
    insert into projects (id, name, slug, organization, external_source)
    values ('proj_web', 'Web', 'web', 'acme', 'conductor'),
           ('proj_platform', 'Platform', 'platform', null, null);
    insert into repos (id, project_id, name, mirror_path, remote_url)
    values ('repo_web', 'proj_web', 'web', '/tmp/web.git', 'https://github.com/acme/web.git');
    insert into project_tasks (id, project_id, title)
    values ('task_old', 'proj_web', 'Old plan');
    insert into workstreams (id, project_id, repo_id, title, branch, project_task_id)
    values ('ws_web', 'proj_web', 'repo_web', 'Build it', 'agent/build', 'task_old');
  `);

  const result = await assignRepository(db, "proj_platform", "repo_web");

  assert.equal(result.ok, true);
  assert.equal(result.result?.movedWorkstreams, 1);
  assert.equal(result.result?.clearedPlanningLinks, 1);
  // The old project still owns a planning task, so it is not an empty
  // placeholder and must remain on the board.
  assert.equal(result.result?.sourceProjectRemoved, false);

  const repo = await db.rows<{ project_id: string; sort_order: number }>(
    `select project_id, sort_order from repos where id = 'repo_web'`,
  );
  assert.equal(repo[0]?.project_id, "proj_platform");
  assert.equal(repo[0]?.sort_order, 0);

  // The work follows the checkout, but a plan from the old project would now
  // point across project boundaries, so the link is detached.
  const workstream = await db.rows<{ project_id: string; project_task_id: string | null }>(
    `select project_id, project_task_id from workstreams where id = 'ws_web'`,
  );
  assert.equal(workstream[0]?.project_id, "proj_platform");
  assert.equal(workstream[0]?.project_task_id, null);

  // The target picks up the organisation from the repository it just gained.
  const target = await db.rows<{ organization: string | null }>(
    `select organization from projects where id = 'proj_platform'`,
  );
  assert.equal(target[0]?.organization, "acme");
  const source = await db.rows(`select id from projects where id = 'proj_web'`);
  assert.equal(source.length, 1);

  await db.close();
});

test("an empty imported placeholder is removed when its last repository moves", async () => {
  const db = await testDb();
  await db.exec(`
    insert into projects (id, name, slug, external_source)
    values ('proj_web', 'Web', 'web', 'conductor'),
           ('proj_platform', 'Platform', 'platform', null);
    insert into repos (id, project_id, name, mirror_path, remote_url)
    values ('repo_web', 'proj_web', 'web', '/tmp/web.git', 'https://github.com/acme/web.git');
    insert into workstreams (id, project_id, repo_id, title, branch)
    values ('ws_web', 'proj_web', 'repo_web', 'Build it', 'agent/build');
  `);

  const result = await assignRepository(db, "proj_platform", "repo_web");

  assert.equal(result.ok, true);
  assert.equal(result.result?.sourceProjectRemoved, true);
  const source = await db.rows(`select id from projects where id = 'proj_web'`);
  assert.equal(source.length, 0);
  const workstream = await db.rows<{ project_id: string }>(
    `select project_id from workstreams where id = 'ws_web'`,
  );
  assert.equal(workstream[0]?.project_id, "proj_platform");

  await db.close();
});

test("assigning a repository into a project that already has its remote is refused", async () => {
  const db = await testDb();
  await db.exec(`
    insert into projects (id, name, slug)
    values ('proj_web', 'Web', 'web'), ('proj_platform', 'Platform', 'platform');
    insert into repos (id, project_id, name, mirror_path, remote_url)
    values ('repo_web', 'proj_web', 'web', '/tmp/web.git', 'https://github.com/acme/web.git'),
           ('repo_web_copy', 'proj_platform', 'web', '/tmp/web-copy.git', 'git@github.com:acme/web.git');
  `);

  const result = await assignRepository(db, "proj_platform", "repo_web");

  assert.equal(result.ok, false);
  assert.match(result.error ?? "", /already part of this project/);
  const repo = await db.rows<{ project_id: string }>(`select project_id from repos where id = 'repo_web'`);
  assert.equal(repo[0]?.project_id, "proj_web");

  await db.close();
});

test("the project stage is persisted and updated through the command service", async () => {
  const db = await testDb();
  const commands = commandService(db);

  const created = await commands.execute({
    type: "project.create",
    payload: { name: "Concept", stage: "concept", description: "A thought" },
  } as any);
  assert.equal(created.ok, true);
  const projectId = String(created.result?.projectId);
  const inserted = await db.rows<{ stage: string }>(`select stage from projects where id = $1`, [projectId]);
  assert.equal(inserted[0]?.stage, "concept");

  const updated = await commands.execute({
    type: "project.update",
    payload: { projectId, stage: "maintenance" },
  } as any);
  assert.equal(updated.ok, true);
  const saved = await db.rows<{ stage: string }>(`select stage from projects where id = $1`, [projectId]);
  assert.equal(saved[0]?.stage, "maintenance");

  await db.close();
});

test("a user-created source project is kept when a repository moves away", async () => {
  const db = await testDb();
  await db.exec(`
    insert into projects (id, name, slug)
    values ('proj_platform', 'Platform', 'platform'), ('proj_notes', 'Notes', 'notes');
    insert into repos (id, project_id, name, mirror_path)
    values ('repo_notes', 'proj_notes', 'notes', '/tmp/notes.git');
  `);

  const result = await assignRepository(db, "proj_platform", "repo_notes");

  assert.equal(result.ok, true);
  assert.equal(result.result?.sourceProjectRemoved, false);
  const source = await db.rows(`select id from projects where id = 'proj_notes'`);
  assert.equal(source.length, 1);

  await db.close();
});
