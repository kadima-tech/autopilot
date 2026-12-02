import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import Fastify from "fastify";
import { openForgeGitAccess, parseCommand, sealedBoxPublicKey, type ChangeRequestStatus, type ControlToWorker } from "@autopilot/contracts";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import { startBuiltinPlugins } from "../plugins/testing";
import { registerRoutes } from "../routes";
import type { AppUpdater } from "./app-update";
import { WorkstreamTurnSource } from "./chat/sources/workstream";
import type { ClaimOptions } from "./chat/turn-source";
import { CommandService } from "./commands";
import {
  branchNotOnForgeMessage,
  comparisonDiff,
  decideUnpushedClaim,
  decideWorkspaceClaim,
  fixedWorkspaceMode,
  FORGE_ACCESS_PATH,
  forgeTerminalMessage,
  unpushedAfterRun,
  unpushedAttentionDetail,
  unpushedDiscardedMessage,
  unpushedRefusedAttention,
  unpushedRefusedWaitReason,
  unpushedRetriedMessage,
  unpushedWaitReason,
  workspaceWaitReason,
  type WorkspaceClaimInput,
} from "./forge-workspace";
import { decideIntegration } from "./integration";
import { setForges, type BranchComparison, type RepoProvider } from "./providers";
import { ForgeRefNotFoundError } from "./providers/types";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";

type Row = Record<string, any>;
type Lease = Extract<ControlToWorker, { type: "lease" }>;

const REMOTE = "https://forge.example/acme/app.git";
const GIT_WORKER: ClaimOptions = { transport: "git", forgeWorkspace: true };
const HEAD_1 = "1".repeat(40);
const HEAD_2 = "2".repeat(40);
const BASE = "b".repeat(40);

test("the first claim fixes the mode: forge only for a git runtime that can push to the repository's forge", () => {
  const claim = (input: Partial<WorkspaceClaimInput>) =>
    decideWorkspaceClaim({ fixed: null, transport: "git", forgeWorkspace: true, forgeProvider: true, forgeCredential: true, ...input });

  assert.deepEqual(claim({}), { mode: "forge" });
  assert.deepEqual(claim({ transport: "shared" }), { mode: "mirror" });
  assert.deepEqual(claim({ forgeWorkspace: false }), { mode: "mirror" }, "a worker older than forge workspaces is leased as before");
  assert.deepEqual(claim({ forgeProvider: false }), { mode: "mirror" }, "no remote, or a remote on no registered forge");
  assert.deepEqual(claim({ forgeCredential: false }), { mode: "mirror" });

  assert.deepEqual(claim({ fixed: "forge" }), { mode: "forge" });
  assert.deepEqual(claim({ fixed: "forge", forgeCredential: false }), { mode: "forge" }, "the lease then fails for want of a credential");
  assert.deepEqual(claim({ fixed: "forge", transport: "shared" }), { skip: "forge" });
  assert.deepEqual(claim({ fixed: "forge", forgeWorkspace: false }), { skip: "forge" });

  assert.deepEqual(claim({ fixed: "mirror", transport: "shared" }), { mode: "mirror" });
  assert.deepEqual(claim({ fixed: "mirror", forgeProvider: false }), { mode: "mirror" }, "a git runtime still takes a repository with no forge");
  assert.deepEqual(claim({ fixed: "mirror", forgeWorkspace: false }), { mode: "mirror" });
  assert.deepEqual(claim({ fixed: "mirror" }), { skip: "mirror" }, "its commits are not on the forge");
});

test("a workstream prepared with no mode recorded is a mirror workstream", () => {
  assert.equal(fixedWorkspaceMode({ workspace_mode: null, repo_ready: false }), null);
  assert.equal(fixedWorkspaceMode({ workspace_mode: null, repo_ready: true }), "mirror");
  assert.equal(fixedWorkspaceMode({ workspace_mode: "forge", repo_ready: false }), "forge");
  assert.equal(fixedWorkspaceMode({ workspace_mode: "mirror", repo_ready: false }), "mirror");
});

test("a forge workspace merges without a mirror base to sync", () => {
  const input = {
    capabilities: { push: true, changeRequests: true },
    hasChangeRequest: true,
    mergeableState: "mergeable",
    localBaseSha: null,
    remoteBaseSha: null,
  };
  assert.equal(decideIntegration(input).action, "refuse");
  assert.equal(decideIntegration({ ...input, mirror: false }).action, "merge-pr");
  assert.equal(decideIntegration({ ...input, mirror: false, mergeableState: "conflicting" }).action, "refuse");
  assert.equal(decideIntegration({ ...input, mirror: false, mergeableState: "merged" }).action, "sync-merged-pr");
});

/** A repository manager on which every git operation throws, and is recorded. */
function noGitRepos(dataDir: string) {
  const used: string[] = [];
  const paths = new Set(["mirrorPath", "homePath", "runPath"]);
  const repos = new Proxy(new RepoManager(dataDir), {
    get(target, property, receiver) {
      const value = Reflect.get(target, property, receiver);
      if (typeof value !== "function" || paths.has(String(property))) return value;
      return () => {
        used.push(String(property));
        throw new Error(`the control plane ran git (${String(property)})`);
      };
    },
  });
  return { repos, used };
}

const COMPARISON: BranchComparison = {
  aheadBy: 1,
  behindBy: 0,
  files: [
    { path: "src/a.ts", additions: 9, deletions: 1, status: "modified" },
    { path: "README.md", additions: 1, deletions: 0, status: "added" },
  ],
  commits: [{ sha: HEAD_1, subject: "Add checkout" }],
  patch: "diff --git a/src/a.ts b/src/a.ts\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1 +1 @@\n-a\n+b",
  truncated: false,
  url: "https://forge.example/acme/app/compare/main...ws",
};

function fakeForge() {
  const calls: string[] = [];
  /** The remotes a git credential was resolved for. */
  const credentialsFor: string[] = [];
  const refusals: Array<{ projectId: string; remoteUrl: string }> = [];
  const state = {
    comparison: COMPARISON as BranchComparison | Error,
    /** What a pull request's own files answer; a comparison cannot after merge. */
    changeDiff: COMPARISON as BranchComparison | Error,
    credential: true,
    token: "tok-123",
    change: {
      provider: "fake-forge",
      number: 7,
      url: "https://forge.example/acme/app/pull/7",
      state: "open",
      merged: false,
      mergeable: true,
      mergeableState: "mergeable",
      headBranch: null,
      headSha: HEAD_2,
      baseSha: "b".repeat(40),
      mergeCommitSha: null,
    } as ChangeRequestStatus,
  };
  const provider = {
    id: "fake-forge",
    label: "Fake forge",
    matchesRemote: (host: string) => host === "forge.example",
    gitEnv: async (remoteUrl?: string | null) => {
      credentialsFor.push(String(remoteUrl));
      return state.credential ? { FAKE_FORGE_TOKEN: state.token } : {};
    },
    detect: async () => ({
      id: "fake-forge",
      label: "Fake forge",
      available: true,
      account: "octo",
      host: "forge.example",
      detail: "",
      capabilities: { push: true, changeRequests: true },
    }),
    push: async () => {
      calls.push("push");
      throw new Error("the control plane pushed a forge workspace's branch");
    },
    compare: async (_remoteUrl: string, base: string, head: string) => {
      calls.push(`compare ${base}...${head}`);
      if (state.comparison instanceof Error) throw state.comparison;
      return state.comparison;
    },
    changeRequestDiff: async (_remoteUrl: string, number: number) => {
      calls.push(`change ${number}`);
      if (state.changeDiff instanceof Error) throw state.changeDiff;
      return state.changeDiff;
    },
    createChangeRequest: async (input: { head: string; base: string }) => {
      calls.push(`open ${input.head} -> ${input.base}`);
      return { number: 7, url: state.change.url, state: "open", provider: "fake-forge" };
    },
    getChangeRequest: async () => state.change,
    markChangeRequestReady: async () => state.change,
    mergeChangeRequest: async (input: { sha?: string | null }) => {
      calls.push(`merge ${input.sha}`);
      return { merged: true, sha: "c".repeat(40), message: "merged" };
    },
    gitAuthFailure: async (input: { projectId: string; remoteUrl: string }) => {
      refusals.push({ projectId: input.projectId, remoteUrl: input.remoteUrl });
      return 'Fake forge refused the git credential as octo. Reconnect and grant the "repo" scope.';
    },
  } satisfies RepoProvider;
  return { provider, calls, credentialsFor, refusals, state };
}

async function fixture(t: { after(fn: () => Promise<void>): void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-forge-workspace-"));
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const { repos, used } = noGitRepos(path.join(root, "data"));
  const commands = new CommandService(db, store, repos, {} as AppUpdater);
  commands.attachHub({ wake() {}, releaseWorkspaces() {}, cancelRun() {} } as unknown as Parameters<CommandService["attachHub"]>[0]);
  const forge = fakeForge();
  setForges([forge.provider]);
  t.after(async () => {
    setForges([]);
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  const secretKey = randomBytes(32).toString("base64url");
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, remote_url, default_branch) values ('repo_1','proj_1','web',$1,$2,'main')`,
    [repos.mirrorPath("repo_1"), REMOTE],
  );
  await db.rows(
    `insert into runtimes (id, name, status, token, capabilities, public_key) values ('rt_1','Studio','online','token',$1::jsonb,$2)`,
    [JSON.stringify({ adapters: ["scripted"] }), await sealedBoxPublicKey(secretKey)],
  );

  const source = new WorkstreamTurnSource(db, store, commands, repos, "http://127.0.0.1:0");
  const create = async () => {
    const result = await commands.execute({
      type: "task.create",
      payload: { projectId: "proj_1", repoId: "repo_1", title: "Add checkout", adapter: "scripted" },
    } as any);
    assert.equal(result.ok, true, result.error);
    return result.result as { workstreamId: string; runId: string; branch: string };
  };
  /** A second run on a workstream, as a follow-up message queues one. */
  const queueRun = async (workstreamId: string, runId: string, mode = "work") => {
    await db.rows(`insert into tasks (id, workstream_id, title) values ($1, $2, 'Follow up')`, [`task_${runId}`, workstreamId]);
    await db.rows(
      `insert into runs (id, task_id, workstream_id, adapter, status, mode) values ($1, $2, $3, 'scripted', 'queued', $4)`,
      [runId, `task_${runId}`, workstreamId, mode],
    );
  };
  const complete = (lease: Lease, fields: Record<string, unknown>) =>
    source.onComplete("rt_1", {
      runId: lease.runId,
      leaseId: lease.leaseId,
      epoch: lease.epoch,
      status: "completed",
      summary: "done",
      ...fields,
    } as Parameters<WorkstreamTurnSource["onComplete"]>[1]);
  /** The worker's at-start report of the base it actually fetched. */
  const started = (lease: Lease, baseSha = BASE) =>
    source.onEvent("rt_1", {
      runId: lease.runId,
      leaseId: lease.leaseId,
      epoch: lease.epoch,
      event: { type: "run.started", payload: { runId: lease.runId, adapter: "scripted", model: "", baseSha, baseRef: "refs/remotes/origin/main" } },
    } as Parameters<WorkstreamTurnSource["onEvent"]>[1]);
  return {
    root,
    db,
    commands,
    repos,
    used,
    forge,
    secretKey,
    source,
    create,
    queueRun,
    complete,
    started,
    claim: (options: ClaimOptions = GIT_WORKER) => source.claimNext("rt_1", ["scripted"], options),
  };
}

const workstream = async (db: Db, id: string) => (await db.one<Row>(`select * from workstreams where id = $1`, [id]))!;
const runRow = async (db: Db, id: string) => (await db.one<Row>(`select * from runs where id = $1`, [id]))!;

test("a forge workspace runs, opens its pull request and merges without the control plane touching git", async (t) => {
  const f = await fixture(t);
  const created = await f.create();
  assert.equal((await workstream(f.db, created.workstreamId)).workspace_mode, null);

  const lease = (await f.claim())!;
  assert.equal(lease.runId, created.runId, "no repository preparation stands between the task and its lease");
  assert.deepEqual(
    { ...lease.git, forge: { ...lease.git!.forge, access: null } },
    {
      mode: "forge",
      repoId: "repo_1",
      branch: created.branch,
      baseBranch: "main",
      expectedHead: null,
      forge: { url: REMOTE, access: null, refreshUrl: FORGE_ACCESS_PATH },
    },
  );
  assert.deepEqual(await openForgeGitAccess(lease.git!.forge!.access!, f.secretKey), { env: { FAKE_FORGE_TOKEN: "tok-123" }, config: [] });
  assert.doesNotMatch(JSON.stringify(lease), /\/api\/git|tok-123/);
  assert.equal(lease.workspace.path, "");
  const leased = await workstream(f.db, created.workstreamId);
  assert.deepEqual([leased.workspace_mode, leased.repo_ready, leased.head_sha], ["forge", false, null]);
  assert.equal((await f.db.rows(`select id from worktrees`)).length, 0);

  await f.complete(lease, { headSha: HEAD_1, diffStat: { files: 2, additions: 10, deletions: 1 }, changedPaths: ["src/a.ts", "README.md"] });
  assert.equal((await runRow(f.db, created.runId)).status, "completed");
  const completed = await f.db.one<Row>(`select payload from events where run_id = $1 and type = 'run.completed'`, [created.runId]);
  assert.deepEqual(completed?.payload.diffstat, { files: 2, additions: 10, deletions: 1 });
  const opened = await workstream(f.db, created.workstreamId);
  assert.equal(opened.head_sha, HEAD_1);
  assert.equal(opened.pr_url, "https://forge.example/acme/app/pull/7");
  assert.deepEqual(f.forge.calls, [`compare main...${created.branch}`, `open ${created.branch} -> main`, "change 7"]);

  // A follow-up run starts from the recorded head, and its push is the pull request's update.
  await f.queueRun(created.workstreamId, "run_2");
  const second = (await f.claim())!;
  assert.equal(second.git?.mode === "forge" && second.git.expectedHead, HEAD_1);
  assert.equal((await runRow(f.db, "run_2")).base_sha, null, "the expected branch head is not the base commit");
  await f.started(second);
  assert.equal((await runRow(f.db, "run_2")).base_sha, BASE, "the worker's fetched base is recorded before it finishes");
  await f.complete(second, { headSha: HEAD_2, diffStat: { files: 3, additions: 12, deletions: 1 }, changedPaths: ["src/b.ts"] });
  assert.equal((await workstream(f.db, created.workstreamId)).head_sha, HEAD_2);
  assert.deepEqual(f.forge.calls.slice(0, 2), [`compare main...${created.branch}`, `open ${created.branch} -> main`]);
  assert.ok(!f.forge.calls.slice(2).some((call) => call.startsWith("open ")), "an open pull request is not reopened; it is only read to announce pr.updated");

  const merged = await f.commands.execute({ type: "workstream.integrate", payload: { workstreamId: created.workstreamId } } as any);
  assert.equal(merged.ok, true, merged.error);
  assert.deepEqual(merged.result, { branch: "main", sha: "c".repeat(40), mergedSha: "c".repeat(40), action: "merge-pr" });
  assert.equal(f.forge.calls.at(-1), `merge ${HEAD_2}`);
  const done = await workstream(f.db, created.workstreamId);
  assert.equal(done.pr_status.mergeCommitSha, "c".repeat(40));
  assert.equal(done.status, "done");

  const archived = await f.commands.execute({ type: "workstream.archive", payload: { workstreamId: created.workstreamId } } as any);
  assert.equal(archived.ok, true, archived.error);

  assert.deepEqual(f.used, [], "no clone, fetch, checkout, merge or diff ran on the control plane");
  assert.equal(existsSync(path.join(f.root, "data")), false, "nothing was written under the data directory");
  assert.equal(f.forge.calls.includes("push"), false);
});

test("adding a forge repository to a project clones nothing", async (t) => {
  const f = await fixture(t);
  const created = await f.commands.execute(
    parseCommand({ type: "project.create", payload: { name: "Second", remoteUrl: "https://forge.example/acme/other.git" } }),
  );
  assert.equal(created.ok, true, created.error);
  assert.deepEqual(f.used, []);

  // A remote on no registered forge has only the mirror to live in, so it is still cloned up front.
  const elsewhere = await f.commands.execute(
    parseCommand({ type: "project.create", payload: { name: "Third", remoteUrl: "https://git.example/acme/other.git" } }),
  );
  assert.equal(elsewhere.ok, false);
  assert.deepEqual(f.used, ["prepareMirror"]);
});

test("a pull request merged on the forge finishes a forge workspace without a mirror", async (t) => {
  const f = await fixture(t);
  const created = await f.create();
  await f.complete((await f.claim())!, { headSha: HEAD_1, diffStat: { files: 1, additions: 1, deletions: 0 } });

  const change = { ...f.forge.state.change, merged: true, state: "closed", mergeableState: "merged", mergeCommitSha: "d".repeat(40) };
  const synced = await f.commands.reconcileMergedChange(created.workstreamId, "provider-sync", change);
  assert.deepEqual(synced, { ok: true, result: { branch: "main", sha: "d".repeat(40), action: "sync-merged-pr" } });
  assert.equal((await workstream(f.db, created.workstreamId)).status, "done");
  assert.deepEqual(f.used, []);
});

/** A forge workstream merged on a project whose workflow links Engineering's `pr.merged` to the debt node on `harness`. */
async function mergedWithDebtNode(t: { after(fn: () => Promise<void>): void }, harness: Record<string, unknown>) {
  const f = await fixture(t);
  const node = (id: string, agent: string, order: number, extra: Record<string, unknown> = {}) => ({ id, title: id, plugin: agent.split("/")[0], agent, order, lead: false, ...extra });
  const configuration = {
    workflow: {
      version: 1,
      name: "With debt",
      entry: "planning",
      nodes: [
        { ...node("planning", "autopilot.planning/pm", 0), lead: true },
        node("engineering", "autopilot.engineering/agent", 1),
        node("debt", "autopilot.tech-debt/post-merge", 2, { harness }),
      ],
      links: [{ from: "engineering", to: "debt", trigger: "pr.merged" }],
    },
  };
  const created = await f.create();
  await f.complete((await f.claim())!, { headSha: HEAD_1, diffStat: { files: 1, additions: 1, deletions: 0 } });
  await f.db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [JSON.stringify(configuration)]);
  await startBuiltinPlugins(f.db);
  const change = { ...f.forge.state.change, merged: true, state: "closed", mergeableState: "merged", mergeCommitSha: "d".repeat(40) };
  const synced = await f.commands.reconcileMergedChange(created.workstreamId, "provider-sync", change);
  return { synced, created, status: (await workstream(f.db, created.workstreamId)).status, turns: await f.db.rows<Row>(`select agent, workstream_id from node_turns`) };
}

test("a merged pull request reaches the node the project linked to pr.merged", async (t) => {
  const merged = await mergedWithDebtNode(t, { adapter: "scripted" });
  assert.equal(merged.synced.ok, true);
  assert.deepEqual(merged.turns.map((turn) => [turn.agent, turn.workstream_id]), [["autopilot.tech-debt/post-merge", merged.created.workstreamId]]);
});

test("a debt node that cannot start does not undo or fail the merge", async (t) => {
  const merged = await mergedWithDebtNode(t, { adapter: "nobody-offers-this" });
  assert.equal(merged.synced.ok, true);
  assert.equal(merged.status, "done");
  assert.equal(merged.turns.length, 0);
});

test("a run that pushed nothing opens no pull request, and a branch with nothing ahead says so", async (t) => {
  const f = await fixture(t);
  const created = await f.create();
  await f.complete((await f.claim())!, { diffStat: { files: 0, additions: 0, deletions: 0 }, changedPaths: [] });
  assert.equal((await runRow(f.db, created.runId)).status, "completed");
  assert.equal((await workstream(f.db, created.workstreamId)).head_sha, null);
  assert.deepEqual(f.forge.calls, [], "the branch is not on the forge, so there is nothing to compare or open");

  f.forge.state.comparison = { ...COMPARISON, aheadBy: 0, files: [], commits: [], patch: "" };
  const manual = await f.commands.execute({ type: "workstream.openChange", payload: { workstreamId: created.workstreamId } } as any);
  assert.equal(manual.ok, false);
  assert.match(manual.error ?? "", /has no commits beyond the latest main/);
  assert.deepEqual(f.used, []);
});

test("a conflict fix on a forge workspace passes only when the worker reports a clean merge", async (t) => {
  const f = await fixture(t);
  const created = await f.create();
  await f.complete((await f.claim())!, { headSha: HEAD_1, diffStat: { files: 1, additions: 1, deletions: 0 } });

  await f.queueRun(created.workstreamId, "run_conflict", "conflict_fix");
  await f.complete((await f.claim())!, { headSha: HEAD_1, mergesCleanly: false });
  const failed = await runRow(f.db, "run_conflict");
  assert.equal(failed.status, "failed");
  assert.match(failed.error, /still conflicts with origin\/main\. The branch was not pushed/);

  await f.queueRun(created.workstreamId, "run_unknown", "conflict_fix");
  await f.complete((await f.claim())!, { headSha: HEAD_1 });
  assert.match((await runRow(f.db, "run_unknown")).error, /Could not verify whether .* still conflicts/);

  await f.queueRun(created.workstreamId, "run_fixed", "conflict_fix");
  await f.complete((await f.claim())!, { headSha: HEAD_2, mergesCleanly: true, diffStat: { files: 1, additions: 2, deletions: 0 } });
  assert.equal((await runRow(f.db, "run_fixed")).status, "completed");
  assert.equal((await workstream(f.db, created.workstreamId)).head_sha, HEAD_2);
  assert.deepEqual(f.used, []);
});

test("a workstream goes only to runtimes that take its mode, and a run nobody can take says why", async (t) => {
  const f = await fixture(t);
  const waiting = async (runId: string) => (await f.db.one<Row>(`select waiting from chat_turns_all where id = $1`, [runId]))?.waiting;

  // On the forge: a runtime sharing the control plane's disk, or a worker older than forge workspaces, never gets it.
  const onForge = await f.create();
  await f.db.rows(`update workstreams set workspace_mode = 'forge' where id = $1`, [onForge.workstreamId]);
  assert.equal(await f.claim({ transport: "shared", fleet: { forge: true, mirror: true } }), null);
  assert.equal(await waiting(onForge.runId), null, "a runtime that can take it is connected, so it is not stuck");
  assert.equal(await f.claim({ transport: "git", forgeWorkspace: false }), null);
  assert.equal(await waiting(onForge.runId), workspaceWaitReason("forge"));
  assert.equal((await runRow(f.db, onForge.runId)).status, "queued");

  // In flight from before: its branch is in the mirror only, so a forge runtime must not start it from the base.
  await f.db.rows(`update workstreams set workspace_mode = null, repo_ready = true where id = $1`, [onForge.workstreamId]);
  assert.equal(await f.claim({ ...GIT_WORKER, fleet: { forge: true, mirror: false } }), null);
  assert.equal(await waiting(onForge.runId), workspaceWaitReason("mirror"));
  assert.match(workspaceWaitReason("mirror"), /Start the ticket again as a new workstream/);
  assert.equal((await workstream(f.db, onForge.workstreamId)).workspace_mode, null, "a skipped claim fixes nothing");
  assert.deepEqual(f.used, []);
});

test("a worker older than forge workspaces is leased through the mirror, as before", async (t) => {
  const f = await fixture(t);
  const created = await f.create();

  assert.equal(await f.claim({ transport: "git", forgeWorkspace: false }), null, "the mirror is prepared first");
  await f.commands.preparationSettled();
  assert.deepEqual(f.used, ["prepareMirror"], "the first mirror claim, not task creation, clones");
  const failed = await runRow(f.db, created.runId);
  assert.equal(failed.status, "failed");
  assert.match(failed.error, /Could not prepare repository "web"/);
  assert.equal((await workstream(f.db, created.workstreamId)).workspace_mode, null, "a failed preparation leaves the mode open");
});

test("a forge workspace whose credential is gone fails the lease instead of falling back", async (t) => {
  const f = await fixture(t);
  const created = await f.create();
  await f.complete((await f.claim())!, { headSha: HEAD_1, diffStat: { files: 1, additions: 1, deletions: 0 } });

  f.forge.state.credential = false;
  await f.queueRun(created.workstreamId, "run_2");
  assert.equal(await f.claim(), null);
  const failed = await runRow(f.db, "run_2");
  assert.equal(failed.status, "failed");
  assert.match(failed.error, /lives on Fake forge, and the control plane has no Fake forge credential/);
  assert.deepEqual(f.used, []);
});

test("a refused forge credential stops the run in the reconnect state and opens no change", async (t) => {
  const f = await fixture(t);
  const created = await f.create();
  const lease = (await f.claim())!;
  f.forge.calls.length = 0;
  await f.complete(lease, { status: "failed", error: "fatal: Authentication failed for https://forge.example/acme/app.git" });

  const failed = await runRow(f.db, created.runId);
  assert.equal(failed.status, "failed");
  assert.match(failed.error, /Fake forge refused the git credential as octo.*repo.*scope/);
  assert.deepEqual(f.forge.refusals, [{ projectId: "proj_1", remoteUrl: REMOTE }]);
  assert.deepEqual(f.forge.calls, [], "a refused credential never compares or opens a change");
});

test("the diff routes answer a forge workspace from the forge's comparison, and say when it is partial", async (t) => {
  const f = await fixture(t);
  const created = await f.create();
  await f.complete((await f.claim())!, { headSha: HEAD_1, diffStat: { files: 2, additions: 10, deletions: 1 } });
  await f.queueRun(created.workstreamId, "run_2");
  const second = (await f.claim())!;
  await f.started(second);

  const app = Fastify({ logger: false });
  t.after(() => app.close());
  const stub = {} as any;
  registerRoutes(app, {
    db: f.db,
    store: stub,
    commands: f.commands,
    repos: f.repos,
    updates: stub,
    changes: stub,
    terminals: { create: async () => assert.fail("a terminal was opened on the control plane") } as any,
    noteCaptures: stub,
    hub: stub,
  });
  const get = async (url: string) => (await app.inject({ method: "GET", url })).json();

  f.forge.calls.length = 0;
  assert.deepEqual(await get(`/api/workstreams/${created.workstreamId}/diff`), {
    patch: COMPARISON.patch,
    files: 2,
    additions: 10,
    deletions: 1,
    numstat: [
      { path: "src/a.ts", additions: 9, deletions: 1 },
      { path: "README.md", additions: 1, deletions: 0 },
    ],
    commits: COMPARISON.commits,
    base: "main",
    head: created.branch,
    compareUrl: COMPARISON.url,
    state: "changed",
  });
  const ofRun = await get(`/api/runs/run_2/diff`);
  assert.equal(ofRun.base, BASE);
  assert.deepEqual(f.forge.calls, [`compare main...${created.branch}`, `compare ${BASE}...${created.branch}`]);

  f.forge.state.comparison = { ...COMPARISON, truncated: true };
  const partial = await get(`/api/workstreams/${created.workstreamId}/diff`);
  assert.equal(partial.truncated, true);
  assert.equal(partial.note, `Fake forge returned only part of this change (2 files). See all of it at ${COMPARISON.url}`);
  assert.deepEqual(
    { ...comparisonDiff("Fake forge", { ...COMPARISON, truncated: true }, "main", created.branch), state: "changed" },
    partial,
  );

  f.forge.state.comparison = new Error("Fake forge could not compare main with ws: Not Found");
  f.forge.state.changeDiff = new Error("Fake forge could not read pull request #7");
  const missing = await get(`/api/workstreams/${created.workstreamId}/diff`);
  assert.equal(missing.patch, "");
  assert.equal(missing.state, "unavailable");
  assert.match(missing.note, /Could not read the changes from Fake forge: .*Not Found/);
  assert.match(missing.note, /could not read pull request #7/);

  const terminal = await app.inject({ method: "POST", url: `/api/workstreams/${created.workstreamId}/terminals`, payload: {} });
  // A terminal is no longer refused: Autopilot prepares the checkout itself
  // (here the fixture's repo manager refuses to run git, which proves it tried).
  assert.equal(terminal.statusCode, 400);
  assert.match(terminal.json().error, /ensureHomeCheckout/);
  assert.match(forgeTerminalMessage("Studio"), /lives on Studio, the computer that last ran it/);
  assert.deepEqual(f.used, ["ensureHomeCheckout"]);
});

test("a merged forge workstream shows its pull request's diff when the branch comparison is empty or gone", async (t) => {
  const f = await fixture(t);
  const created = await f.create();
  await f.complete((await f.claim())!, { headSha: HEAD_1, diffStat: { files: 2, additions: 10, deletions: 1 } });

  const app = Fastify({ logger: false });
  t.after(() => app.close());
  const stub = {} as any;
  registerRoutes(app, {
    db: f.db,
    store: stub,
    commands: f.commands,
    repos: f.repos,
    updates: stub,
    changes: stub,
    terminals: stub,
    noteCaptures: stub,
    hub: stub,
  });
  const get = async () => (await app.inject({ method: "GET", url: `/api/workstreams/${created.workstreamId}/diff` })).json();

  // The base now contains the branch: comparing main with the branch is empty,
  // but the pull request still holds the change that was reviewed.
  f.forge.calls.length = 0;
  f.forge.state.comparison = { ...COMPARISON, aheadBy: 0, files: [], commits: [], patch: "" };
  const merged = await get();
  assert.equal(merged.patch, COMPARISON.patch);
  assert.equal(merged.state, "changed");
  assert.deepEqual(f.forge.calls, [`compare main...${created.branch}`, "change 7"]);

  // GitHub deletes the head branch after merge, so the comparison itself fails.
  f.forge.calls.length = 0;
  f.forge.state.comparison = new ForgeRefNotFoundError("Not Found");
  const gone = await get();
  assert.equal(gone.patch, COMPARISON.patch);
  assert.equal(gone.state, "changed");
  assert.deepEqual(f.forge.calls, [`compare main...${created.branch}`, "change 7"]);
});

const UNPUSHED = "9".repeat(40);

test("only the runtime that holds a workstream's unpushed commits takes its runs", () => {
  assert.equal(decideUnpushedClaim(null, "rt_1"), "take");
  assert.equal(decideUnpushedClaim("rt_1", "rt_1"), "take");
  assert.equal(decideUnpushedClaim("rt_1", "rt_2"), "wait");

  assert.equal(unpushedWaitReason("Studio", true), "Waiting for Studio: it holds this workstream's unpushed commits");
  assert.equal(
    unpushedWaitReason("Studio", false),
    "Waiting for Studio, which is offline: it holds this workstream's unpushed commits. Bring it back online, or discard those commits to continue on another computer from what the forge has.",
  );
});

test("unpushed commits are held by the runtime that reported them until it pushes them", () => {
  const held = { runtimeId: "rt_1", sha: UNPUSHED, refused: null };
  const ended = (fields: Partial<Parameters<typeof unpushedAfterRun>[1]>) =>
    unpushedAfterRun(held, { runtimeId: "rt_1", status: "failed", headSha: null, unpushedHead: null, ...fields });

  assert.deepEqual(unpushedAfterRun(null, { runtimeId: "rt_1", status: "failed", headSha: null, unpushedHead: UNPUSHED }), held);
  assert.equal(unpushedAfterRun(null, { runtimeId: "rt_1", status: "completed", headSha: HEAD_1, unpushedHead: null }), null);
  assert.equal(unpushedAfterRun(null, { runtimeId: null, status: "failed", headSha: null, unpushedHead: UNPUSHED }), null, "no runtime to wait for");

  assert.deepEqual(ended({}), held, "a run that failed before it reached its checkout says nothing about them");
  assert.deepEqual(ended({ status: "cancelled" }), held);
  assert.equal(ended({ headSha: HEAD_1 }), null, "the holder pushed");
  assert.equal(ended({ status: "completed" }), null, "the holder finished with nothing left over");
  assert.deepEqual(ended({ unpushedHead: HEAD_2 }), { runtimeId: "rt_1", sha: HEAD_2, refused: null }, "still unpushed, further on");
  assert.deepEqual(ended({ runtimeId: "rt_2", status: "completed", headSha: HEAD_1 }), held, "another runtime's push does not carry them");
  assert.deepEqual(ended({ runtimeId: "rt_2", unpushedHead: HEAD_2 }), { runtimeId: "rt_2", sha: HEAD_2, refused: null });
});

/** A second approved runtime that pushes to forges. */
async function secondRuntime(db: Db) {
  await db.rows(
    `insert into runtimes (id, name, status, token, capabilities, public_key) values ('rt_2','Laptop','online','token2',$1::jsonb,$2)`,
    [JSON.stringify({ adapters: ["scripted"] }), await sealedBoxPublicKey(randomBytes(32).toString("base64url"))],
  );
}

const attentionsOf = async (db: Db, workstreamId: string) =>
  db.rows<Row>(`select title, detail, action from attention_items where workstream_id = $1 order by title`, [workstreamId]);

test("a workstream whose push failed waits for the computer that holds its commits, and says which", async (t) => {
  const f = await fixture(t);
  await secondRuntime(f.db);
  const elsewhere = () => f.source.claimNext("rt_2", ["scripted"], GIT_WORKER);
  const created = await f.create();
  const lease = (await f.claim())!;
  await f.complete(lease, { status: "failed", error: "The work is committed on Studio but was not pushed.", unpushedHead: UNPUSHED });

  const held = await workstream(f.db, created.workstreamId);
  assert.deepEqual([held.unpushed_runtime_id, held.unpushed_sha, held.head_sha], ["rt_1", UNPUSHED, null]);
  assert.equal(held.status, "needs_action");
  const marked = await f.db.one<Row>(`select payload from events where workstream_id = $1 and type = 'workstream.unpushed.held'`, [created.workstreamId]);
  assert.deepEqual(marked?.payload, { runtimeId: "rt_1", runtimeName: "Studio", sha: UNPUSHED });
  const offered = (await attentionsOf(f.db, created.workstreamId)).find((item) => item.action === "discard");
  assert.deepEqual(offered, { title: "Unpushed commits on Studio", detail: unpushedAttentionDetail("Studio", UNPUSHED), action: "discard" });
  assert.match(offered!.detail, /If it will not come back, discard them/);

  // The pull request cannot open, and the reason is the missing push, not the forge's "Not Found".
  f.forge.state.comparison = new ForgeRefNotFoundError("Fake forge could not compare main with ws: Not Found");
  await f.db.rows(`update runs set status = 'completed' where id = $1`, [created.runId]);
  const open = await f.commands.execute({ type: "workstream.openChange", payload: { workstreamId: created.workstreamId } } as any);
  assert.equal(open.ok, false);
  assert.equal(open.error, branchNotOnForgeMessage("Fake forge", "Studio"));
  assert.equal(
    open.error,
    "This workstream's branch is not on Fake forge yet: its last run did not push (its commits are on Studio). Send a message or retry to push it.",
  );
  assert.equal(branchNotOnForgeMessage("GitHub", null), "This workstream's branch is not on GitHub yet: its last run did not push. Send a message or retry to push it.");
  f.forge.state.comparison = COMPARISON;

  await f.queueRun(created.workstreamId, "run_2");
  assert.equal(await elsewhere(), null, "another computer cannot see those commits");
  assert.equal((await runRow(f.db, "run_2")).waiting, unpushedWaitReason("Studio", true));
  await f.db.rows(`update runtimes set status = 'offline' where id = 'rt_1'`);
  assert.equal(await elsewhere(), null, "an offline holder is waited for, never replaced");
  assert.equal((await runRow(f.db, "run_2")).waiting, unpushedWaitReason("Studio", false));

  // The holder takes the run and pushes: the marker goes, and any runtime may take the next one.
  await f.db.rows(`update runtimes set status = 'online' where id = 'rt_1'`);
  const second = (await f.claim())!;
  assert.equal(second.runId, "run_2");
  assert.equal((await runRow(f.db, "run_2")).waiting, null);
  assert.equal((await attentionsOf(f.db, created.workstreamId)).some((item) => item.action === "discard"), false, "not while the holder works");
  await f.complete(second, { headSha: UNPUSHED, diffStat: { files: 1, additions: 1, deletions: 0 }, changedPaths: ["a.ts"] });
  const pushed = await workstream(f.db, created.workstreamId);
  assert.deepEqual([pushed.unpushed_runtime_id, pushed.unpushed_sha, pushed.head_sha], [null, null, UNPUSHED]);
  const cleared = await f.db.one<Row>(`select payload from events where workstream_id = $1 and type = 'workstream.unpushed.cleared'`, [created.workstreamId]);
  assert.deepEqual(cleared?.payload, { reason: "pushed", runtimeName: "Studio", sha: UNPUSHED });
  assert.equal((await attentionsOf(f.db, created.workstreamId)).some((item) => item.action === "discard"), false);
  await f.queueRun(created.workstreamId, "run_3");
  assert.equal((await elsewhere())?.runId, "run_3");
});

test("a refused push is held as refused only when pushing again would repeat the refusal", () => {
  const run = { runtimeId: "rt_1", status: "failed" as const, headSha: null, unpushedHead: UNPUSHED };
  assert.deepEqual(unpushedAfterRun(null, { ...run, pushRefused: { kind: "workflow_scope", retryable: false } }), {
    runtimeId: "rt_1",
    sha: UNPUSHED,
    refused: "workflow_scope",
  });
  assert.deepEqual(unpushedAfterRun(null, { ...run, pushRefused: { kind: "branch_moved", retryable: true } }), { runtimeId: "rt_1", sha: UNPUSHED, refused: null });
  assert.deepEqual(unpushedAfterRun(null, run), { runtimeId: "rt_1", sha: UNPUSHED, refused: null });
});

test("a push the forge refuses for good is not repeated by every run: it waits until the user retries it", async (t) => {
  const f = await fixture(t);
  const created = await f.create();
  const refusal = { kind: "workflow_scope", retryable: false };
  await f.complete((await f.claim())!, { status: "failed", error: "The work is committed on Studio but was not pushed.", unpushedHead: UNPUSHED, pushRefused: refusal });

  const held = await workstream(f.db, created.workstreamId);
  assert.deepEqual([held.unpushed_runtime_id, held.unpushed_sha, held.unpushed_refused], ["rt_1", UNPUSHED, "workflow_scope"]);
  const marked = await f.db.one<Row>(`select payload from events where workstream_id = $1 and type = 'workstream.unpushed.held'`, [created.workstreamId]);
  assert.deepEqual(marked?.payload, { runtimeId: "rt_1", runtimeName: "Studio", sha: UNPUSHED, refused: { kind: "workflow_scope" } });
  const offered = (await attentionsOf(f.db, created.workstreamId)).find((item) => item.action === "push");
  assert.deepEqual(offered, { ...unpushedRefusedAttention("Studio", UNPUSHED, "workflow_scope"), action: "push" });
  assert.match(offered!.detail, /Reconnect GitHub with the `workflow` scope/);

  // The holder itself does not take the next run: its push would be refused the same way.
  await f.queueRun(created.workstreamId, "run_2");
  assert.equal(await f.claim(), null);
  assert.equal((await runRow(f.db, "run_2")).waiting, unpushedRefusedWaitReason("Studio", "workflow_scope"));

  const retry = () => f.commands.execute(parseCommand({ type: "workstream.unpushed.retry", payload: { workstreamId: created.workstreamId } }));
  const retried = await retry();
  assert.equal(retried.ok, true, retried.error);
  assert.equal((retried.result as { message: string }).message, unpushedRetriedMessage("Studio", UNPUSHED, true));
  assert.equal((await workstream(f.db, created.workstreamId)).unpushed_refused, null);
  assert.equal((await runRow(f.db, "run_2")).waiting, null);
  assert.equal((await attentionsOf(f.db, created.workstreamId)).some((item) => item.action === "push"), false);
  const second = (await f.claim())!;
  assert.equal(second.runId, "run_2");
  assert.match(second.task.objective, /## Where this work stands \(recorded by the platform\)\n- The previous run failed: The work is committed on Studio but was not pushed\./);
  assert.match(second.task.objective, /exist only on Studio; the forge does not have them\./);
  const nothing = await retry();
  assert.deepEqual([nothing.ok, nothing.error], [false, "No push of this workstream is waiting to be retried"]);

  // Refused again with nothing queued: retrying starts the push itself.
  await f.complete(second, { status: "failed", error: "refused again", unpushedHead: UNPUSHED, pushRefused: refusal });
  const again = await retry();
  assert.equal(again.ok, true, again.error);
  const queued = await f.db.rows<Row>(`select id from runs where workstream_id = $1 and status = 'queued'`, [created.workstreamId]);
  assert.equal(queued.length, 1, "the failed run was retried");
  assert.equal((await f.claim())?.runId, queued[0].id);
});

test("discarding unpushed commits is an explicit command, after which any computer continues", async (t) => {
  const f = await fixture(t);
  await secondRuntime(f.db);
  const created = await f.create();
  const discard = () => f.commands.execute(parseCommand({ type: "workstream.unpushed.discard", payload: { workstreamId: created.workstreamId } }));

  const nothing = await discard();
  assert.deepEqual([nothing.ok, nothing.error], [false, "No computer holds unpushed commits of this workstream"]);

  await f.complete((await f.claim())!, { status: "failed", error: "not pushed", unpushedHead: UNPUSHED });
  await f.queueRun(created.workstreamId, "run_2");
  await f.db.rows(`update runtimes set status = 'offline' where id = 'rt_1'`);
  assert.equal(await f.source.claimNext("rt_2", ["scripted"], GIT_WORKER), null);

  const discarded = await discard();
  assert.equal(discarded.ok, true, discarded.error);
  assert.deepEqual(discarded.result, {
    workstreamId: created.workstreamId,
    runtimeName: "Studio",
    sha: UNPUSHED,
    message: unpushedDiscardedMessage("Studio", UNPUSHED),
  });
  assert.equal(
    unpushedDiscardedMessage("Studio", UNPUSHED),
    "Autopilot no longer waits for Studio. Its unpushed commits (9999999) will not be pushed; the next run starts from what the forge has, on any computer. They are not deleted from Studio's checkout.",
  );
  const after = await workstream(f.db, created.workstreamId);
  assert.deepEqual([after.unpushed_runtime_id, after.unpushed_sha], [null, null]);
  assert.equal((await runRow(f.db, "run_2")).waiting, null);
  const cleared = await f.db.one<Row>(`select payload from events where workstream_id = $1 and type = 'workstream.unpushed.cleared'`, [created.workstreamId]);
  assert.deepEqual(cleared?.payload, { reason: "discarded", runtimeName: "Studio", sha: UNPUSHED });
  assert.equal((await attentionsOf(f.db, created.workstreamId)).some((item) => item.action === "discard"), false);
  assert.equal((await f.source.claimNext("rt_2", ["scripted"], GIT_WORKER))?.runId, "run_2");
});

test("a live lease renews the forge credential of its own repository, sealed to its runtime", async (t) => {
  const f = await fixture(t);
  await f.db.rows(
    `insert into repos (id, project_id, name, mirror_path, remote_url, default_branch) values ('repo_2','proj_1','other',$1,'https://forge.example/acme/other.git','main')`,
    [f.repos.mirrorPath("repo_2")],
  );
  const created = await f.create();
  const lease = (await f.claim())!;
  assert.equal(lease.git?.forge?.refreshUrl, "/api/agent/tools/forge-access");

  const app = Fastify({ logger: false });
  t.after(() => app.close());
  const stub = {} as any;
  registerRoutes(app, { db: f.db, store: stub, commands: f.commands, repos: f.repos, updates: stub, changes: stub, terminals: stub, noteCaptures: stub, hub: stub });
  const renew = (token: string | null, payload: Record<string, unknown> = {}) =>
    app.inject({ method: "POST", url: FORGE_ACCESS_PATH, payload, headers: token ? { authorization: `Bearer ${token}` } : {} });

  for (const token of [null, "not-a-run-token"]) {
    const refused = await renew(token);
    assert.equal(refused.statusCode, 401);
    assert.equal(refused.json().access, undefined);
  }

  // The token the forge issues now is not the one the lease was sealed with.
  f.forge.state.token = "tok-456";
  f.forge.credentialsFor.length = 0;
  const renewed = await renew(lease.tools!.token, { repoId: "repo_2", remoteUrl: "https://forge.example/acme/other.git" });
  assert.equal(renewed.statusCode, 200);
  assert.doesNotMatch(renewed.body, /tok-456/);
  assert.deepEqual(await openForgeGitAccess(renewed.json().access, f.secretKey), { env: { FAKE_FORGE_TOKEN: "tok-456" }, config: [] });
  await assert.rejects(openForgeGitAccess(renewed.json().access, randomBytes(32).toString("base64url")), "only the leased runtime's key opens it");
  assert.deepEqual(f.forge.credentialsFor, [REMOTE], "a request cannot name another repository");

  f.forge.state.credential = false;
  const disconnected = await renew(lease.tools!.token);
  assert.equal(disconnected.statusCode, 409);
  assert.equal(disconnected.json().error, "The control plane has no Fake forge credential it can hand this computer. Reconnect Fake forge, then retry.");
  f.forge.state.credential = true;

  await f.complete(lease, { headSha: HEAD_1, diffStat: { files: 1, additions: 1, deletions: 0 } });
  const finished = await renew(lease.tools!.token);
  assert.equal(finished.statusCode, 401, "a finished lease's token renews nothing");
  assert.equal((await runRow(f.db, created.runId)).status, "completed");
});
