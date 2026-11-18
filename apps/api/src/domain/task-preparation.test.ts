import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { WorkstreamTurnSource } from "./chat/sources/workstream";
import { CommandService } from "./commands";
import { setForges, type RepoProvider } from "./providers";
import { GitTimeoutError, RepoManager } from "./repo-manager";
import { EventStore } from "./store";

const run = promisify(execFile);
type Row = Record<string, any>;

/** A repository manager whose mirror step waits for the test, or fails. */
class GatedRepos extends RepoManager {
  private open!: () => void;
  private gate = new Promise<void>((resolve) => { this.open = resolve; });
  failure: Error | null = null;
  mirrorCalls = 0;

  release() { this.open(); }

  override async prepareMirror(repoId: string, sourcePath: string | null, remoteUrl: string | null): Promise<string> {
    this.mirrorCalls += 1;
    await this.gate;
    if (this.failure) throw this.failure;
    return super.prepareMirror(repoId, sourcePath, remoteUrl);
  }
}

async function fixture(t: { after(fn: () => Promise<void>): void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-task-preparation-"));
  const source = path.join(root, "source");
  const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" };
  await run("git", ["init", "-q", "-b", "main", source], { env });
  await writeFile(path.join(source, "README.md"), "# base\n");
  await run("git", ["-C", source, "add", "-A"], { env });
  await run("git", ["-C", source, "commit", "-qm", "base"], { env });

  const db = await openMemoryDb();
  const store = new EventStore(db);
  const repos = new GatedRepos(path.join(root, "data"));
  const commands = new CommandService(db, store, repos, {} as AppUpdater);
  let wakes = 0;
  commands.attachHub({ wake: () => { wakes += 1; } } as unknown as Parameters<CommandService["attachHub"]>[0]);
  t.after(async () => {
    repos.release();
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','web',$1,$2,'main')`,
    [repos.mirrorPath("repo_1"), source],
  );
  await db.rows(
    `insert into runtimes (id, name, status, token, capabilities) values ('rt_1','test','online','token',$1::jsonb)`,
    [JSON.stringify({ adapters: ["scripted"] })],
  );

  const create = async () => {
    const result = await commands.execute({
      type: "task.create",
      payload: { projectId: "proj_1", repoId: "repo_1", title: "Add checkout", adapter: "scripted" },
    } as any);
    assert.equal(result.ok, true, result.error);
    return result.result as { workstreamId: string; runId: string; branch: string };
  };
  const source_ = new WorkstreamTurnSource(db, store, commands, repos, "http://127.0.0.1:0");
  const claim = () => source_.claimNext("rt_1", ["scripted"]);
  /** A task whose first claim, by a runtime that needs the mirror, has started its preparation. */
  const start = async () => {
    const created = await create();
    assert.equal(await claim(), null, "a run is not leased while its repository is being prepared");
    return created;
  };
  return { root, db, store, repos, commands, create, start, claim, wakes: () => wakes };
}

const runStatus = async (db: Db, runId: string) => (await db.one<Row>(`select status, error from runs where id = $1`, [runId]))!;
const ready = async (db: Db, workstreamId: string) =>
  (await db.one<Row>(`select repo_ready from workstreams where id = $1`, [workstreamId]))?.repo_ready;

test("a task's repository is prepared when a runtime that needs the mirror first claims it, and the run waits for it", async (t) => {
  const f = await fixture(t);

  const created = await f.create();
  assert.equal(await ready(f.db, created.workstreamId), false);
  assert.equal((await runStatus(f.db, created.runId)).status, "queued");
  await f.commands.preparationSettled();
  assert.equal(f.repos.mirrorCalls, 0, "creating a task clones nothing");
  assert.equal(await f.claim(), null, "a run is not leased while its repository is being prepared");
  assert.equal(await f.claim(), null);


  f.repos.release();
  await f.commands.preparationSettled();
  assert.equal(await ready(f.db, created.workstreamId), true);
  assert.equal(f.wakes(), 1, "the hub is woken once the run can be leased");
  assert.equal(f.repos.mirrorCalls, 1, "a dispatch pass does not start a second preparation");
  const mirror = f.repos.mirrorPath("repo_1");
  assert.equal(await f.repos.hasRef(mirror, `refs/heads/${created.branch}`), true);
  const home = f.repos.homePath(created.workstreamId);
  assert.equal(existsSync(home), false, "no checkout until a run is leased");

  const lease = await f.claim();
  assert.equal(lease?.runId, created.runId);
  assert.equal(await f.repos.currentBranch(home), created.branch);
});

test("a preparation failure fails the run on its workstream, naming the account that cloned", async (t) => {
  const f = await fixture(t);
  setForges([
    {
      id: "fake-forge",
      label: "Fake forge",
      matchesRemote: (host: string) => host === "forge.example",
      detect: async () => ({ account: "octo" }),
    } as unknown as RepoProvider,
  ]);
  t.after(async () => setForges([]));
  await f.db.rows(`update repos set source_path = null, remote_url = 'https://forge.example/acme/app.git' where id = 'repo_1'`);
  f.repos.failure = new Error("fatal: repository not found");

  const created = await f.start();
  f.repos.release();
  await f.commands.preparationSettled();

  const failed = await runStatus(f.db, created.runId);
  assert.equal(failed.status, "failed");
  assert.equal(
    failed.error,
    `Could not prepare repository "web": fatal: repository not found. The control plane cloned https://forge.example/acme/app.git as Fake forge account octo. Check that account can read the repository; an organisation may also need to approve Autopilot's sign-in. Or add a local source path to the repository.`,
  );
  const event = await f.db.one<Row>(
    `select payload from events where workstream_id = $1 and type = 'run.failed'`,
    [created.workstreamId],
  );
  assert.equal(event?.payload.error, failed.error);
  assert.equal(await ready(f.db, created.workstreamId), false);
  assert.equal(await f.claim(), null);
});

test("a preparation failure the forge did not cause is reported without account advice", async (t) => {
  const f = await fixture(t);
  await f.db.rows(`update repos set source_path = null, remote_url = 'https://forge.example/acme/app.git' where id = 'repo_1'`);
  const failure = async (error: Error) => {
    f.repos.failure = error;
    const created = await f.start();
    f.repos.release();
    await f.commands.preparationSettled();
    return (await runStatus(f.db, created.runId)).error;
  };

  assert.equal(
    await failure(new Error("fatal: destination path '/data/repos/repo_1.git' already exists and is not an empty directory")),
    `Could not prepare repository "web": fatal: destination path '/data/repos/repo_1.git' already exists and is not an empty directory.`,
  );
  assert.equal(
    await failure(new GitTimeoutError("git clone did not finish within 30 minutes and was stopped; the remote may be unreachable or too slow")),
    `Could not prepare repository "web": git clone did not finish within 30 minutes and was stopped; the remote may be unreachable or too slow. Retry the run once the remote is reachable.`,
  );
});

test("a repository with nothing to clone from says to add a remote or a source path", async (t) => {
  const f = await fixture(t);
  await f.db.rows(`update repos set source_path = null where id = 'repo_1'`);
  f.repos.failure = new Error("No remote URL or local source path to clone from");

  const created = await f.start();
  f.repos.release();
  await f.commands.preparationSettled();

  assert.equal(
    (await runStatus(f.db, created.runId)).error,
    `Could not prepare repository "web": No remote URL or local source path to clone from. Add a remote or local source path to it and retry.`,
  );
});

test("a restart re-prepares a workstream left mid-preparation, or fails its run", async (t) => {
  const f = await fixture(t);
  const first = await f.start();
  const second = await f.start();
  const unclaimed = await f.create();

  // The first process never finishes; a new one starts over the same database.
  const restarted = new CommandService(f.db, f.store, new RepoManager(path.join(f.root, "data")), {} as AppUpdater);
  await restarted.preparePending();
  await restarted.preparationSettled();
  for (const created of [first, second]) {
    assert.equal(await ready(f.db, created.workstreamId), true);
    assert.equal((await runStatus(f.db, created.runId)).status, "queued");
  }
  assert.equal(await ready(f.db, unclaimed.workstreamId), false, "a workstream no runtime has claimed may yet live on its forge");

  // As a runtime that needs the mirror left it when it claimed the run before the restart.
  const third = unclaimed;
  await f.db.rows(`update workstreams set workspace_mode = 'mirror', base_branch = 'missing' where id = $1`, [third.workstreamId]);
  await f.db.rows(`update repos set source_path = null, remote_url = $1 where id = 'repo_1'`, [path.join(f.root, "gone")]);
  await restarted.preparePending();
  await restarted.preparationSettled();
  const failed = await runStatus(f.db, third.runId);
  assert.equal(failed.status, "failed");
  assert.match(failed.error, /^Could not fetch the latest missing from the remote for web: /);
});
