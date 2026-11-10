import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import type { RepositoryModel } from "@autopilot/contracts";
import { PGlite } from "@electric-sql/pglite";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import type { Db } from "../db";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { PlanningService } from "./planning";
import { RepoManager } from "./repo-manager";
import { RepoModelService } from "./repo-model";
import { EventStore } from "./store";

const run = promisify(execFile);

async function git(args: string[], cwd: string): Promise<string> {
  const { stdout } = await run("git", args, {
    cwd,
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Test",
      GIT_AUTHOR_EMAIL: "test@example.test",
      GIT_COMMITTER_NAME: "Test",
      GIT_COMMITTER_EMAIL: "test@example.test",
    },
  });
  return stdout.trim();
}

async function makeDb(): Promise<{ db: Db; client: PGlite }> {
  const client = new PGlite();
  await client.waitReady;
  const db = {
    rows: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query(sql, params as any[])).rows as T[],
    one: async <T>(sql: string, params: unknown[] = []) => {
      const rows = (await client.query(sql, params as any[])).rows as T[];
      return rows[0] ?? null;
    },
    exec: async (sql: string) => {
      await client.exec(sql);
    },
    tx: async <T>(fn: (inner: Db) => Promise<T>) => fn(db as Db),
    close: async () => {},
  } as Db;
  await db.exec(SCHEMA);
  for (const migration of MIGRATIONS) await db.exec(migration);
  return { db, client };
}

async function writeTree(root: string, files: Record<string, string>): Promise<void> {
  for (const [relative, contents] of Object.entries(files)) {
    const file = path.join(root, relative);
    await mkdir(path.dirname(file), { recursive: true });
    await writeFile(file, contents);
  }
}

const BASE_FILES: Record<string, string> = {
  "package.json": JSON.stringify(
    {
      name: "notes-app",
      private: true,
      type: "module",
      packageManager: "pnpm@11.21.0",
      scripts: {
        dev: "tsx src/server.ts",
        test: "node --import tsx --test src/*.test.ts",
        typecheck: "tsc --noEmit",
        build: "tsc -p tsconfig.json",
      },
    },
    null,
    2,
  ),
  "pnpm-workspace.yaml": 'packages:\n  - "apps/*"\n',
  "tsconfig.json": JSON.stringify({ compilerOptions: { module: "ESNext" } }),
  "pnpm-lock.yaml": "lockfileVersion: '9.0'\n",
  "README.md": "# Notes app\n",
  "AGENTS.md": "Read the architecture doc before editing.\n",
  "docs/architecture/00-overview.md": "# Overview\n",
  ".github/workflows/ci.yml": "name: ci\non: push\n",
  Dockerfile: "FROM node:22\n",
  "src/server.ts": "export const server = true;\n",
  "src/index.ts": "export const index = true;\n",
  "src/index.test.ts": "export {};\n",
  "apps/api/package.json": JSON.stringify(
    { name: "@notes/api", main: "src/index.ts", scripts: { test: "node --test" } },
    null,
    2,
  ),
  "apps/api/src/index.ts": "export const api = true;\n",
  "apps/api/src/server.ts": "export const apiServer = true;\n",
  "apps/api/src/index.test.ts": "export {};\n",
  ".env": "SUPER_SECRET_VALUE=do-not-store-me\n",
  ".env.example": "TOKEN=placeholder\n",
  "secrets.json": '{"token":"do-not-store-me"}\n',
  id_rsa: "PRIVATE KEY MATERIAL\n",
  "logo.png": "not really a png\n",
  "dist/bundle.js": "generated output\n",
};

async function setupRepo(t: { after: (fn: () => Promise<void>) => void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-repo-model-"));
  const source = path.join(root, "source");
  const dataDir = path.join(root, "data");
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
    await rm(root, { recursive: true, force: true });
  });

  await git(["init", "-q", "-b", "main", source], root);
  await writeTree(source, BASE_FILES);
  await git(["add", "-A"], source);
  await git(["commit", "-qm", "base"], source);

  const repos = new RepoManager(dataDir);
  const mirror = await repos.ensureMirror("repo_1", source);
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Notes','notes')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','Notes', $1, $2, 'main')`,
    [mirror, source],
  );

  const models = new RepoModelService(db, repos);
  return { root, source, dataDir, mirror, db, client, repos, models };
}

async function commitAndFetchMain(
  source: string,
  mirror: string,
  repos: RepoManager,
  files: Record<string, string>,
  message: string,
): Promise<string> {
  await writeTree(source, files);
  await git(["add", "-A"], source);
  await git(["commit", "-qm", message], source);
  const sha = await git(["rev-parse", "HEAD"], source);
  await repos.fetchBranch(mirror, source, "main");
  return sha;
}

test("the model maps layout, entry points, key files and conventions without secrets", async (t) => {
  const { db, models } = await setupRepo(t);
  const refreshed = await models.refresh("repo_1", { by: "test" });
  assert.equal(refreshed.refreshed, true);
  assert.equal(refreshed.error, null);

  const row = await db.one<Record<string, any>>(`select * from repo_models where repo_id = 'repo_1'`);
  assert.ok(row, "a model row exists");
  assert.equal(row.refreshed_by, "test");
  assert.ok(row.commit_sha, "the model records the commit it describes");

  const model = row.model as RepositoryModel;
  assert.equal(model.commit, row.commit_sha);
  assert.equal(model.layout.modules.some((module) => module.path === "apps/api" && module.kind === "app"), true);
  assert.equal(
    model.layout.modules.some((module) => module.path === "apps/api" && module.entryPoints.includes("apps/api/src/index.ts")),
    true,
  );
  assert.equal(model.entryPoints.some((entry) => entry.path === "src/server.ts" && entry.kind === "server"), true);
  assert.equal(model.keyFiles.some((file) => file.path === "README.md" && file.kind === "docs"), true);
  assert.equal(
    model.keyFiles.some((file) => file.path === ".github/workflows/ci.yml" && file.kind === "ci"),
    true,
  );
  assert.equal(model.conventions.packageManager, "pnpm");
  assert.equal(model.conventions.testCommand, "node --import tsx --test src/*.test.ts");
  assert.equal(model.conventions.testFramework, "node:test");
  assert.equal(model.conventions.moduleSystem, "ESM");
  assert.match(model.conventions.notes.join(" "), /apps\/\*/);
  assert.ok(model.excluded.sensitive >= 3, "sensitive paths are counted, not listed");
  assert.ok(model.excluded.generated >= 1);

  const serialized = JSON.stringify(model);
  for (const forbidden of ["SUPER_SECRET_VALUE", ".env", "secrets.json", "id_rsa", "logo.png", "dist/bundle.js"]) {
    assert.equal(serialized.includes(forbidden), false, `the model must not contain ${forbidden}`);
  }
});

test("staleness follows the merged base only and never an in-flight branch", async (t) => {
  const { source, mirror, repos, models, db } = await setupRepo(t);
  await models.refresh("repo_1", { by: "test" });
  const first = await db.one<Record<string, any>>(`select * from repo_models where repo_id = 'repo_1'`);

  const mergedSha = await commitAndFetchMain(
    source,
    mirror,
    repos,
    {
      "apps/merged/package.json": JSON.stringify({ name: "@notes/merged", main: "src/index.ts" }),
      "apps/merged/src/index.ts": "export const merged = true;\n",
    },
    "merged change",
  );
  const stale = await models.status("repo_1");
  assert.equal(stale.state, "stale");
  assert.equal(stale.commit, first!.commit_sha);
  assert.equal(stale.currentCommit, mergedSha);
  assert.equal(stale.behind, 1);

  await git(["checkout", "-qb", "agent/in-flight"], source);
  await writeTree(source, {
    "apps/inflight/package.json": JSON.stringify({ name: "@notes/inflight", main: "src/index.ts" }),
    "apps/inflight/src/index.ts": "export const inflight = true;\n",
  });
  await git(["add", "-A"], source);
  await git(["commit", "-qm", "in flight"], source);
  const inFlightSha = await git(["rev-parse", "HEAD"], source);
  await repos.fetchBranch(mirror, source, "agent/in-flight");

  // Refreshing after a branch was fetched still models the merged main, never
  // the branch that a worker is currently editing.
  const refreshed = await models.refresh("repo_1", { by: "test" });
  assert.equal(refreshed.refreshed, true);
  assert.equal(refreshed.status.state, "current");
  assert.equal(refreshed.status.commit, mergedSha);
  assert.notEqual(inFlightSha, mergedSha);

  const stored = await db.one<Record<string, any>>(`select * from repo_models where repo_id = 'repo_1'`);
  const serialized = JSON.stringify(stored!.model);
  assert.equal(serialized.includes("apps/merged"), true);
  assert.equal(serialized.includes("apps/inflight"), false);
  assert.equal(refreshed.status.commit, mergedSha);
});

test("a mismatch report refreshes from the merged base and is recorded on the workstream", async (t) => {
  const { source, mirror, repos, models, db } = await setupRepo(t);
  await models.refresh("repo_1", { by: "test" });

  await db.rows(
    `insert into workstreams (id, project_id, repo_id, title, objective, status, branch, base_branch)
     values ('ws_1','proj_1','repo_1','Work','Work','running','agent/work','main')`,
  );
  await db.rows(
    `insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
     values ('task_1','ws_1','Work','Work','low','running',false)`,
  );
  await db.rows(
    `insert into runs (id, task_id, workstream_id, attempt, status, adapter, model)
     values ('run_1','task_1','ws_1',1,'running','scripted','scripted/deterministic')`,
  );
  await db.rows(
    `insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token)
     values ('lease_1','run_1','runtime_1',1, now() + interval '30 seconds', 'active', 'run-token')`,
  );

  const mergedSha = await commitAndFetchMain(
    source,
    mirror,
    repos,
    { "src/moved.ts": "export {};\n" },
    "merge the moved file",
  );
  const commands = new CommandService(db, new EventStore(db), repos, {} as AppUpdater);
  const result = await commands.reportRepoModelMismatch({
    token: "run-token",
    detail: "The model points at src/old.ts but the tree has src/moved.ts.",
    paths: ["src/old.ts", "/etc/passwd", "../outside"],
    kind: "wrong-location",
  });
  assert.equal(result.ok, true);

  const row = await db.one<Record<string, any>>(`select * from repo_models where repo_id = 'repo_1'`);
  assert.equal(row!.commit_sha, mergedSha, "the report refreshes from the merged base");
  assert.equal(Number(row!.mismatch_count), 1);
  assert.ok(row!.last_mismatch_at);
  const storedReport = row!.last_mismatch as Record<string, any>;
  assert.equal(storedReport.detail, "The model points at src/old.ts but the tree has src/moved.ts.");
  assert.deepEqual(storedReport.paths, ["src/old.ts"], "absolute and parent-traversing paths are dropped");

  const status = await models.status("repo_1");
  assert.equal(status.lastMismatch?.detail, storedReport.detail);
  assert.equal(status.mismatchCount, 1);

  const event = await db.one<Record<string, any>>(
    `select * from events where type = 'repo.model_mismatch' order by seq desc limit 1`,
  );
  assert.ok(event, "the mismatch is visible in the workstream log");
  assert.equal(event!.workstream_id, "ws_1");
  assert.equal(event!.payload.detail, storedReport.detail);
  assert.equal(event!.payload.refreshed, true);
  assert.equal(event!.payload.modelCommit, mergedSha);
});

test("a successful local merge refreshes the model at the new base", async (t) => {
  const { source, mirror, repos, db, models } = await setupRepo(t);
  await git(["checkout", "-qb", "agent/feature"], source);
  await writeTree(source, {
    "apps/feature/package.json": JSON.stringify({ name: "@notes/feature", main: "src/index.ts" }),
    "apps/feature/src/index.ts": "export const feature = true;\n",
  });
  await git(["add", "-A"], source);
  await git(["commit", "-qm", "add feature"], source);
  const featureSha = await git(["rev-parse", "HEAD"], source);
  await repos.fetchBranch(mirror, source, "agent/feature");
  await db.rows(
    `insert into workstreams (id, project_id, repo_id, title, objective, status, branch, base_branch)
     values ('ws_merge','proj_1','repo_1','Feature','Ship it','ready_to_merge','agent/feature','main')`,
  );

  const commands = new CommandService(db, new EventStore(db), repos, {} as AppUpdater);
  const result = await commands.execute({
    type: "workstream.integrate",
    payload: { workstreamId: "ws_merge" },
  } as any);
  assert.equal(result.ok, true, result.error);

  const base = await repos.revParse(mirror, "refs/heads/main");
  assert.equal(base, featureSha);
  const row = await db.one<Record<string, any>>(`select * from repo_models where repo_id = 'repo_1'`);
  assert.ok(row, "the merge hook created the model");
  assert.equal(row!.commit_sha, featureSha);
  assert.equal(row!.refreshed_by, "merge");
  assert.equal(JSON.stringify(row!.model).includes("apps/feature"), true);

  const status = await models.status("repo_1");
  assert.equal(status.state, "current");
});

test("workers get a read-only map and the PM snapshot carries the full model", async (t) => {
  const { db, repos, models, root } = await setupRepo(t);
  await models.refresh("repo_1", { by: "test" });

  const worktree = path.join(root, "worktree");
  await mkdir(worktree, { recursive: true });
  const reference = await models.prepareWorkerReference("repo_1", worktree);
  assert.ok(reference);
  assert.equal(reference!.stale, false);
  const body = await readFile(reference!.path, "utf8");
  assert.match(body, /# Repository model: Notes/);
  assert.match(body, /Advisory map built from merged code/);
  assert.match(body, /autopilot repo mismatch/);
  assert.match(body, /## Entry points/);
  assert.equal(body.includes("SUPER_SECRET_VALUE"), false);

  const commands = new CommandService(db, new EventStore(db), repos, {} as AppUpdater);
  const planning = new PlanningService(db, new EventStore(db), commands, root, "http://localhost", models);
  const context = await planning.context("proj_1");
  const repository = context.project.repositories?.[0];
  assert.ok(repository);
  assert.equal((repository as any).modelStatus.state, "current");
  assert.equal(Array.isArray((repository as any).model.layout.modules), true);
});
