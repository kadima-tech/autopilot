import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import type { ChangeRequestStatus } from "@autopilot/contracts";
import { openMemoryDb, seedAccounts } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { archivedChangeComment } from "./change-request";
import { CommandService } from "./commands";
import { setForges, type CloseChangeRequestInput, type RepoProvider } from "./providers";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { startBuiltinPlugins } from "../plugins/testing";

const run = promisify(execFile);

type Row = Record<string, any>;

const status = (state: string, merged = false): ChangeRequestStatus => ({
  provider: "fake",
  number: 7,
  url: "https://fake.test/acme/app/pull/7",
  state,
  merged,
  draft: false,
  mergeable: true,
  mergeableState: merged ? "merged" : "clean",
  headBranch: "agent/feature",
  headSha: "abc",
  baseSha: "def",
  mergeCommitSha: null,
});

/** A forge holding one change request; records reads and closes. */
function fakeForge(initial: ChangeRequestStatus, opts: { refuse?: boolean } = {}) {
  const calls = { reads: 0, closes: [] as CloseChangeRequestInput[] };
  let current = initial;
  const forge = {
    id: "fake",
    label: "Fake",
    matchesRemote: (host: string) => host === "fake.test",
    async detect() {
      return { id: "fake", label: "Fake", available: true, account: "octo", host: "fake.test", detail: "", capabilities: { push: true, changeRequests: true } };
    },
    async getChangeRequest() {
      calls.reads += 1;
      return current;
    },
    async closeChangeRequest(input: CloseChangeRequestInput) {
      if (opts.refuse) throw new Error("Fake refused to close pull request #7: forbidden");
      calls.closes.push(input);
      current = { ...current, state: "closed" };
      return current;
    },
  } as unknown as RepoProvider;
  return { forge, calls };
}

async function fixture(t: { after(fn: () => Promise<void>): void }, prStatus: ChangeRequestStatus | null) {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','App','app')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, remote_url, default_branch)
     values ('repo_1','proj_1','app','/tmp/autopilot-archive-change-mirror','https://fake.test/acme/app.git','main')`,
  );
  await db.rows(
    `insert into workstreams (id, project_id, repo_id, title, status, branch, base_branch, pr_url, pr_number, pr_provider, pr_status)
     values ('ws_1','proj_1','repo_1','Ship checkout','ready_to_merge','agent/feature','main',
             'https://fake.test/acme/app/pull/7',7,'fake',$1::jsonb)`,
    [prStatus ? JSON.stringify(prStatus) : null],
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, { releaseWorkstream: async () => {} } as unknown as RepoManager, {} as AppUpdater);
  t.after(async () => {
    setForges([]);
    await db.close();
  });
  const observed = async () =>
    (await db.rows<Row>(`select payload from events where workstream_id = 'ws_1' and type = 'change.observed' order by seq`)).map(
      (row) => (typeof row.payload === "string" ? JSON.parse(row.payload) : row.payload).status,
    );
  return { db, commands, observed };
}

test("archiving a workstream closes its open pull request and says why", async (t) => {
  const { forge, calls } = fakeForge(status("open"));
  setForges([forge]);
  const { db, commands, observed } = await fixture(t, status("open"));

  const result = await commands.execute({ type: "workstream.archive", payload: { workstreamId: "ws_1" } });

  assert.equal(result.ok, true, result.error);
  assert.deepEqual(result.result?.closedChange, { number: 7, url: "https://fake.test/acme/app/pull/7" });
  assert.equal(calls.closes.length, 1);
  assert.equal(calls.closes[0]?.number, 7);
  assert.equal(calls.closes[0]?.repo.slug, "acme/app");
  assert.equal(calls.closes[0]?.comment, archivedChangeComment("Ship checkout"));
  assert.equal((await observed()).at(-1)?.state, "closed", "the closed reading is cached for every view");
  const ws = await db.one<Row>(`select archived, pr_status from workstreams where id = 'ws_1'`);
  assert.equal(ws?.archived, true);
  assert.equal((typeof ws?.pr_status === "string" ? JSON.parse(ws.pr_status) : ws?.pr_status)?.state, "closed");
});

test("archiving leaves a merged pull request alone without asking the forge", async (t) => {
  const { forge, calls } = fakeForge(status("closed", true));
  setForges([forge]);
  const { commands } = await fixture(t, status("closed", true));

  const result = await commands.execute({ type: "workstream.archive", payload: { workstreamId: "ws_1" } });

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.closedChange, undefined);
  assert.equal(calls.reads, 0);
  assert.equal(calls.closes.length, 0);
});

test("archiving checks the live state: a pull request merged since the last poll stays merged", async (t) => {
  const { forge, calls } = fakeForge(status("closed", true));
  setForges([forge]);
  const { commands, observed } = await fixture(t, status("open"));

  const result = await commands.execute({ type: "workstream.archive", payload: { workstreamId: "ws_1" } });

  assert.equal(result.ok, true, result.error);
  assert.equal(calls.reads, 1);
  assert.equal(calls.closes.length, 0);
  assert.equal((await observed()).at(-1)?.merged, true);
});

test("a forge that refuses the close never blocks the archive", async (t) => {
  const { forge } = fakeForge(status("open"), { refuse: true });
  setForges([forge]);
  const { db, commands } = await fixture(t, null);
  const warn = t.mock.method(console, "warn", () => {});

  const result = await commands.execute({ type: "workstream.archive", payload: { workstreamId: "ws_1" } });

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.closedChange, undefined);
  assert.equal((await db.one<Row>(`select archived from workstreams where id = 'ws_1'`))?.archived, true);
  assert.match(String(warn.mock.calls[0]?.arguments[0]), /could not close the change request of archived workstream ws_1: Fake refused/);
});

test("restoring an archived workstream does not reopen its pull request", async (t) => {
  const { forge, calls } = fakeForge(status("open"));
  setForges([forge]);
  const { commands } = await fixture(t, status("open"));

  await commands.execute({ type: "workstream.archive", payload: { workstreamId: "ws_1" } });
  const restored = await commands.execute({ type: "workstream.unarchive", payload: { workstreamId: "ws_1" } });

  assert.equal(restored.ok, true, restored.error);
  assert.equal(calls.closes.length, 1);
  assert.equal(calls.reads, 1);
});

test("continuing in a new workstream keeps its branch and pull request instead of closing them", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-continue-close-"));
  const repoPath = path.join(root, "repo");
  const db = await seedAccounts(await openMemoryDb());
  await startBuiltinPlugins(db);
  const { forge, calls } = fakeForge(status("open"));
  setForges([forge]);
  const env = { ...process.env, GIT_AUTHOR_NAME: "T", GIT_AUTHOR_EMAIL: "t@e.test", GIT_COMMITTER_NAME: "T", GIT_COMMITTER_EMAIL: "t@e.test" };
  await run("git", ["init", "-b", "main", repoPath], { cwd: root, env });
  await writeFile(path.join(repoPath, "README.md"), "# test\n");
  await run("git", ["add", "."], { cwd: repoPath, env });
  await run("git", ["commit", "-m", "init"], { cwd: repoPath, env });
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','App','app')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','app',$1,$2,'main')`,
    [path.join(root, "mirror"), repoPath],
  );
  await db.rows(
    `insert into workstreams (id, project_id, repo_id, title, status, branch, base_branch, pr_url, pr_number, pr_provider)
     values ('ws_1','proj_1','repo_1','Ship checkout','needs_action','agent/feature','main',
             'https://fake.test/acme/app/pull/7',7,'fake')`,
  );
  const commands = new CommandService(db, new EventStore(db), new RepoManager(path.join(root, "data")), {} as AppUpdater);
  t.after(async () => {
    await commands.preparationSettled();
    setForges([]);
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  const result = await commands.execute({ type: "workstream.forkTranscript", payload: { workstreamId: "ws_1", archiveSource: true } });

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.archivedSource, true);
  assert.equal(calls.closes.length, 0, "the pull request carries on with the new workstream");
  const next = await db.one<Record<string, any>>(`select branch, pr_number, pr_url, archived from workstreams where id = $1`, [result.result?.workstreamId]);
  assert.deepEqual(
    { branch: next?.branch, pr: Number(next?.pr_number), url: next?.pr_url, archived: next?.archived },
    { branch: "agent/feature", pr: 7, url: "https://fake.test/acme/app/pull/7", archived: false },
  );
  assert.equal((await db.one<Record<string, any>>(`select archived from workstreams where id = 'ws_1'`))?.archived, true);
});
