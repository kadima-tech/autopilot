import assert from "node:assert/strict";
import test from "node:test";
import type { ChangeRequestStatus } from "@autopilot/contracts";
import { openMemoryDb, seedAccounts } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import type { RepoManager } from "./repo-manager";
import { EventStore } from "./store";

const merged: ChangeRequestStatus = {
  provider: "fake",
  number: 7,
  url: "https://fake.test/acme/app/pull/7",
  state: "closed",
  merged: true,
  draft: false,
  mergeable: true,
  mergeableState: "merged",
  headBranch: "agent/feature",
  headSha: "abc",
  baseSha: "def",
  mergeCommitSha: "fed",
};

/** A control plane whose checkouts and runtimes record what was released. */
async function fixture(t: { after(fn: () => Promise<void>): void }, checkedOut: string[] = []) {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','App','app')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, remote_url, default_branch)
     values ('repo_1','proj_1','app','/tmp/autopilot-finished-mirror','https://fake.test/acme/app.git','main')`,
  );
  const released = { mirror: [] as string[], runtimes: [] as string[] };
  const repos = {
    async checkedOutWorkstreams() {
      return checkedOut.filter((id) => !released.mirror.includes(id));
    },
    async releaseWorkstream(_repoPath: string, workstreamId: string) {
      released.mirror.push(workstreamId);
      return null;
    },
  } as unknown as RepoManager;
  const commands = new CommandService(db, new EventStore(db), repos, {} as AppUpdater);
  commands.attachHub({
    wake() {},
    releaseWorkspaces(ids: string[]) {
      released.runtimes.push(...ids);
    },
  } as unknown as Parameters<CommandService["attachHub"]>[0]);
  t.after(() => db.close());
  const workstream = (id: string, fields: { status?: string; archived?: boolean; mode?: string } = {}) =>
    db.rows(
      `insert into workstreams (id, project_id, repo_id, title, status, archived, branch, base_branch, workspace_mode, pr_url, pr_number, pr_provider)
       values ($1,'proj_1','repo_1',$1,$2,$3,'agent/' || $1,'main',$4,'https://fake.test/acme/app/pull/7',7,'fake')`,
      [id, fields.status ?? "ready_to_merge", fields.archived ?? false, fields.mode ?? "mirror"],
    );
  const run = async (id: string, workstreamId: string, status: string) => {
    await db.rows(`insert into tasks (id, workstream_id, title) values ($1, $2, 'Work')`, [`task_${id}`, workstreamId]);
    await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status, mode) values ($1, $2, $3, 'scripted', $4, 'chat')`, [
      id,
      `task_${id}`,
      workstreamId,
      status,
    ]);
  };
  return { db, commands, released, workstream, run };
}

test("a merged pull request's worktrees are removed on every runtime", async (t) => {
  const { db, commands, released, workstream } = await fixture(t);
  await workstream("ws_merged", { mode: "forge" });

  const result = await commands.reconcileMergedChange("ws_merged", "provider-sync", merged);

  assert.equal(result.ok, true, result.error);
  assert.equal((await db.one<{ status: string }>(`select status from workstreams where id = 'ws_merged'`))?.status, "done");
  assert.deepEqual(released.runtimes, ["ws_merged"]);
  assert.deepEqual(released.mirror, [], "a forge workspace has no control-plane checkout");
});

test("the sweep removes checkouts of merged and archived workstreams, never live ones", async (t) => {
  const { commands, released, workstream, run } = await fixture(t, ["ws_done", "ws_archived", "ws_open", "ws_busy", "ws_unknown"]);
  await workstream("ws_done", { status: "done" });
  await workstream("ws_archived", { archived: true });
  await workstream("ws_open");
  await workstream("ws_busy", { status: "done" });
  await run("run_busy", "ws_busy", "running");
  await workstream("ws_elsewhere", { status: "done" });

  assert.equal(await commands.releaseFinishedCheckouts(), 2);
  assert.deepEqual(released.mirror.sort(), ["ws_archived", "ws_done"]);
  assert.deepEqual(released.runtimes.sort(), ["ws_archived", "ws_done"]);

  assert.equal(await commands.releaseFinishedCheckouts(), 0, "a second sweep finds nothing left");
});
