import assert from "node:assert/strict";
import test from "node:test";
import type { ChangeRequestStatus } from "@autopilot/contracts";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { ChangeRequestSync } from "./change-sync";
import { CiWatch, ciObserver } from "./ci-observation";
import { CommandService } from "./commands";
import { turnBrief } from "./planning-brief";
import { PlanningService } from "./planning";
import { setForges, type RepoProvider } from "./providers";
import { SUMMARY_LIMIT } from "./repository-ci";
import { REPOSITORY_STALE_AFTER_MS, readingFreshness, recordRepositoryReading, repositoryFreshness } from "./repository-freshness";
import { EventStore } from "./store";

type Row = Record<string, any>;

const status = (state: string, merged = false): ChangeRequestStatus => ({
  provider: "fake",
  number: 7,
  url: "https://fake.test/acme/app/pull/7",
  state,
  merged,
  draft: false,
  mergeable: merged ? null : true,
  mergeableState: merged ? "merged" : "clean",
  headBranch: "agent/feature",
  headSha: "abc",
  baseSha: "def",
  mergeCommitSha: merged ? "fff" : null,
});

/** A forge whose one change request can be changed, or made to refuse reads, between passes. */
function fakeForge(initial: ChangeRequestStatus) {
  const forge = {
    current: initial,
    failing: null as string | null,
    provider: {
      id: "fake",
      label: "Fake",
      matchesRemote: (host: string) => host === "fake.test",
      async detect() {
        return { id: "fake", label: "Fake", available: true, account: "octo", host: "fake.test", detail: "", capabilities: { push: true, changeRequests: true } };
      },
      async getChangeRequest() {
        if (forge.failing) throw new Error(forge.failing);
        return forge.current;
      },
    } as unknown as RepoProvider,
  };
  return forge;
}

async function fixture(t: { after(fn: () => Promise<void>): void }, initial: ChangeRequestStatus) {
  const forge = fakeForge(initial);
  setForges([forge.provider]);
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','App','app')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, remote_url, default_branch)
     values ('repo_1','proj_1','app','/tmp/autopilot-freshness-mirror','https://fake.test/acme/app.git','main')`,
  );
  await db.rows(
    `insert into workstreams (id, project_id, repo_id, title, status, branch, base_branch, pr_url, pr_number, pr_provider, pr_status, workspace_mode)
     values ('ws_1','proj_1','repo_1','Ship checkout','ready_to_merge','agent/feature','main',
             'https://fake.test/acme/app/pull/7',7,'fake',$1::jsonb,'forge')`,
    [JSON.stringify(status("open"))],
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const planning = new PlanningService(db, store, commands, "/tmp/autopilot-freshness-tests", "http://localhost");
  t.after(async () => {
    setForges([]);
    await db.close();
  });
  const pmView = async (): Promise<Row> => {
    const context = await planning.context("proj_1");
    return { context, workstream: context.workstreams.find((w: Row) => w.id === "ws_1") };
  };
  return { db, store, forge, commands, pmView };
}

test("a change request closed on the forge reaches the PM, with when it was checked", async (t) => {
  const { db, store, forge, pmView } = await fixture(t, status("open"));
  const sync = new ChangeRequestSync(db, store, { intervalMs: 0 });

  // Before any pass the PM sees what was stored and that it was never confirmed.
  let { workstream } = await pmView();
  assert.equal(workstream.repository.changeRequest.state, "open");
  assert.deepEqual(workstream.repository.freshness, {});

  // Closed without merging on the forge: the status alone would still say ready_to_merge.
  forge.current = status("closed");
  await sync.syncAll();
  ({ workstream } = await pmView());
  assert.equal(workstream.repository.changeRequest.state, "closed");
  assert.equal(workstream.repository.changeRequest.merged, false);
  const reading = workstream.repository.freshness.change_request;
  assert.ok(reading.checkedAt, "the successful read is timestamped");
  assert.equal(reading.error, null);
  assert.equal(reading.stale, false);
});

test("a read the forge refuses is visible, and the next pass recovers what it missed", async (t) => {
  const { db, store, forge, pmView } = await fixture(t, status("open"));
  const merged: string[] = [];
  const sync = new ChangeRequestSync(db, store, {
    intervalMs: 0,
    onMerged: async (id) => {
      merged.push(id);
    },
  });

  await sync.syncAll();
  const confirmed = (await pmView()).workstream.repository.freshness.change_request.checkedAt;

  // The PR merges while the forge is refusing: the dropped reading must not pass for current.
  forge.current = status("closed", true);
  forge.failing = "API rate limit exceeded";
  await sync.syncAll();
  let { context, workstream } = await pmView();
  assert.equal(workstream.repository.changeRequest.state, "open", "the last known reading stays");
  assert.equal(workstream.repository.freshness.change_request.error, "API rate limit exceeded");
  assert.equal(workstream.repository.freshness.change_request.checkedAt, confirmed, "a failed read does not move the confirmation time");
  assert.deepEqual(
    context.repositorySync.stale.map((entry: Row) => [entry.workstreamId, entry.kind, entry.error]),
    [["ws_1", "change_request", "API rate limit exceeded"]],
  );
  assert.equal(merged.length, 0);

  // The forge answers again: the merge is picked up without any event having arrived.
  forge.failing = null;
  await sync.syncAll();
  ({ context, workstream } = await pmView());
  assert.equal(workstream.repository.changeRequest.merged, true);
  assert.equal(workstream.repository.freshness.change_request.error, null);
  assert.deepEqual(context.repositorySync.stale, []);
  assert.deepEqual(merged, ["ws_1"]);
});

test("the turn brief carries each open workstream's repository and the sync summary", async (t) => {
  const { db, store, pmView } = await fixture(t, status("open"));
  await new ChangeRequestSync(db, store, { intervalMs: 0 }).syncAll();
  const brief = turnBrief((await pmView()).context);
  const active = [...(brief.activeWork ?? []), ...(brief.needsDecision?.workstreams ?? [])].find((w: Row) => w.id === "ws_1");
  assert.equal(active?.repository?.changeRequest?.number, 7);
  assert.ok(active?.repository?.freshness?.change_request?.checkedAt);
  assert.ok(brief.repositorySync?.oldestCheckedAt);
  assert.equal(brief.repositorySync?.staleAfterSeconds, REPOSITORY_STALE_AFTER_MS / 1000);
});

test("every CI reading is recorded as an attempt, and a failure keeps the last confirmation", async (t) => {
  const { db, store } = await fixture(t, status("open"));
  const observe = ciObserver(db, store);
  await observe("ws_1", { state: "ok", status: "passed", conclusion: null, verifiedAt: "2026-11-30T10:00:00Z" });
  const first = (await repositoryFreshness(db, ["ws_1"])).get("ws_1")?.ci;
  assert.ok(first?.checkedAt);
  assert.equal(first?.error, null);

  await observe("ws_1", { state: "error", status: null, conclusion: null, verifiedAt: null }, "GitHub answered 502");
  const failed = (await repositoryFreshness(db, ["ws_1"])).get("ws_1")?.ci;
  assert.equal(failed?.error, "GitHub answered 502");
  assert.equal(failed?.checkedAt, first?.checkedAt);
  const events = await db.rows(`select 1 from events where workstream_id = 'ws_1' and type = 'ci.observed'`);
  assert.equal(events.length, 1, "a failed read still records no CI change");
});

test("a reading not confirmed within the stale window is stale", () => {
  const now = Date.parse("2026-11-30T12:00:00Z");
  const at = (ms: number) => new Date(now - ms).toISOString();
  assert.equal(readingFreshness({ checked_at: at(60_000), attempted_at: at(60_000) }, now).stale, false);
  assert.equal(readingFreshness({ checked_at: at(REPOSITORY_STALE_AFTER_MS + 1), attempted_at: at(1000) }, now).stale, true);
  assert.equal(readingFreshness(null, now).stale, true, "never read is not fresh");
});

test("recording a reading for a deleted workstream is a no-op", async (t) => {
  const { db } = await fixture(t, status("open"));
  await recordRepositoryReading(db, "ws_gone", "ci", null);
  assert.equal((await repositoryFreshness(db, ["ws_gone"])).size, 0);
});

test("the CI watch reads running workstreams too, and every one past the summary limit", async (t) => {
  const { db } = await fixture(t, status("open"));
  const values = Array.from({ length: SUMMARY_LIMIT + 5 }, (_, i) => `('ws_n${i}','proj_1','repo_1','N${i}','running','agent/n${i}','main')`);
  await db.rows(`insert into workstreams (id, project_id, repo_id, title, status, branch, base_branch) values ${values.join(",")}`);
  await db.rows(
    `insert into workstreams (id, project_id, repo_id, title, status, branch, base_branch)
     values ('ws_done','proj_1','repo_1','Done','done','agent/d','main'), ('ws_nobranch','proj_1','repo_1','New','queued','','main')`,
  );
  const asked: string[] = [];
  const watch = new CiWatch(db, {
    summaries: async (ids: string[]) => {
      assert.ok(ids.length <= SUMMARY_LIMIT);
      asked.push(...ids);
      return [];
    },
  });
  await watch.tick();
  assert.equal(asked.length, SUMMARY_LIMIT + 6, "every open workstream with a branch, running ones included");
  assert.ok(asked.includes("ws_1"));
  assert.ok(!asked.includes("ws_done"));
  assert.ok(!asked.includes("ws_nobranch"));
});
