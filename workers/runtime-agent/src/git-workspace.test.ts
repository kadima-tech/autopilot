import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";
import { promisify } from "node:util";
import { randomBytes } from "node:crypto";
import { leaseChat, sealForgeGitAccess, sealedBoxPublicKey } from "@autopilot/contracts";
import { runScripted } from "./adapters/scripted";
import type { AdapterContext } from "./adapters/types";
import { runChatLease, type ChatRunnerDeps, type Lease } from "./chat-runner";
import { controlBaseFromUrl, rebaseControlUrl, releaseGitWorktrees } from "./git-workspace";

const run = promisify(execFile);
const ENV = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" };

async function git(cwd: string, ...args: string[]): Promise<string> {
  const { stdout } = await run("git", args, { cwd, env: ENV });
  return stdout.trim();
}

/** A bare repository standing in for the control plane's mirror. */
async function controlPlane(t: { after(fn: () => Promise<void>): void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-git-worker-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const source = path.join(root, "source");
  await git(root, "init", "-q", "-b", "main", source);
  await writeFile(path.join(source, "package.json"), '{"name":"fixture","type":"module"}\n');
  await git(source, "add", ".");
  await git(source, "commit", "-q", "-m", "base");
  const mirror = path.join(root, "mirror.git");
  await git(root, "clone", "-q", "--bare", source, mirror);
  await git(mirror, "branch", "ws/feature", "main");
  return { root, mirror, dataDir: path.join(root, "worker-data") };
}

function gitLease(mirror: string, headSha: string, overrides: Partial<Lease> = {}): Lease {
  return {
    type: "lease",
    leaseId: "lease_1",
    epoch: 1,
    runId: "run_1",
    workstreamId: "ws_1",
    adapter: "scripted",
    model: "scripted/deterministic",
    task: { title: "Add greeting", objective: "Add a greeting helper", risk: "low" },
    profile: null,
    chat: leaseChat("workstream", {}),
    git: {
      url: pathToFileURL(mirror).toString(),
      repoId: "repo_1",
      branch: "ws/feature",
      headSha,
      baseRef: "refs/heads/main",
      pushRef: "refs/autopilot/runs/run_1",
      token: "token-1",
    },
    workspace: { path: "/control-plane/only/path", transport: "git", branch: "ws/feature", baseRef: "ws/feature", baseBranch: "main", repoPath: "" },
    ...overrides,
  };
}

async function runLease(
  lease: Lease,
  dataDir: string,
  adapter = runScripted,
  controller = new AbortController(),
  extra: Partial<ChatRunnerDeps> = {},
) {
  const sent: Array<Record<string, any>> = [];
  let seen: AdapterContext | null = null;
  await runChatLease(lease, controller, {
    adapters: {
      [lease.adapter]: async (ctx) => {
        seen = ctx;
        return adapter(ctx);
      },
    },
    send: (msg) => sent.push(msg),
    protocol: () => 2,
    log: () => {},
    heartbeatMs: 60_000,
    git: { dataDir, controlBase: "https://control.example:8443/prefix" },
    ...extra,
  });
  return { sent, seen: seen as AdapterContext | null, complete: sent.find((msg) => msg.type === "complete")! };
}

test("control URLs: the worker's own address replaces the control plane's loopback one", () => {
  assert.equal(controlBaseFromUrl("ws://pi.local:3001/api/worker"), "http://pi.local:3001");
  assert.equal(controlBaseFromUrl("wss://autopilot.example/prefix/api/worker"), "https://autopilot.example/prefix");
  assert.equal(rebaseControlUrl("https://a.example", "http://127.0.0.1:3001/api/agent/tools/open-change"), "https://a.example/api/agent/tools/open-change");
  assert.equal(rebaseControlUrl("https://a.example", "https://elsewhere.example/hook"), "https://elsewhere.example/hook");
});

test("a git lease clones into the worker's data dir, starts at the lease head, and pushes before complete", async (t) => {
  const cp = await controlPlane(t);
  const start = await git(cp.mirror, "rev-parse", "refs/heads/ws/feature");
  const first = await runLease(gitLease(cp.mirror, start), cp.dataDir);

  assert.equal(first.complete.status, "completed", first.complete.error);
  const worktree = path.join(cp.dataDir, "worktrees", "ws_1", "home");
  assert.equal(first.seen?.worktree, worktree);
  assert.ok(existsSync(path.join(cp.dataDir, "repos", "repo_1.git")));
  const pushed = await git(cp.mirror, "rev-parse", "refs/autopilot/runs/run_1");
  assert.equal(first.complete.headSha, pushed);
  assert.notEqual(pushed, start);
  assert.equal(await git(cp.mirror, "rev-parse", `${pushed}^`), start);
  // The branch itself is the control plane's to move.
  assert.equal(await git(cp.mirror, "rev-parse", "refs/heads/ws/feature"), start);
  // The base was fetched as origin/<base> for a conflict fix to merge.
  assert.equal(await git(worktree, "rev-parse", "refs/remotes/origin/main"), await git(cp.mirror, "rev-parse", "main"));

  // The control plane integrates, then a follow-up turn starts from the new tip in the same worktree.
  await git(cp.mirror, "update-ref", "refs/heads/ws/feature", pushed);
  await git(cp.mirror, "update-ref", "-d", "refs/autopilot/runs/run_1");
  await writeFile(path.join(worktree, "stray.txt"), "left behind by a failed attempt\n");
  const second = await runLease(
    gitLease(cp.mirror, pushed, {
      runId: "run_2",
      leaseId: "lease_2",
      task: { title: "Add greeting", objective: "Also say goodbye", risk: "low" },
      git: { ...gitLease(cp.mirror, pushed).git!, headSha: pushed, pushRef: "refs/autopilot/runs/run_2", token: "token-2" },
    }),
    cp.dataDir,
  );
  assert.equal(second.complete.status, "completed", second.complete.error);
  assert.equal(second.seen?.worktree, worktree);
  assert.equal(existsSync(path.join(worktree, "stray.txt")), false);
  const followUp = await git(cp.mirror, "rev-parse", "refs/autopilot/runs/run_2");
  assert.equal(second.complete.headSha, followUp);
  assert.equal(await git(cp.mirror, "rev-parse", `${followUp}^`), pushed);
  assert.equal(await git(worktree, "config", "--worktree", "http.extraHeader"), "Authorization: Bearer token-2");
});

test("a git lease with nothing committed reports the lease head and pushes nothing", async (t) => {
  const cp = await controlPlane(t);
  const start = await git(cp.mirror, "rev-parse", "refs/heads/ws/feature");
  const result = await runLease(gitLease(cp.mirror, start, { adapter: "idle" }), cp.dataDir, async () => ({ summary: "nothing to do" }));
  assert.equal(result.complete.status, "completed");
  assert.equal(result.complete.headSha, start);
  await assert.rejects(git(cp.mirror, "rev-parse", "--verify", "refs/autopilot/runs/run_1"));
});

test("an interrupted git lease commits and pushes its partial work with the cancellation", async (t) => {
  const cp = await controlPlane(t);
  const start = await git(cp.mirror, "rev-parse", "refs/heads/ws/feature");
  const controller = new AbortController();
  const result = await runLease(
    gitLease(cp.mirror, start, { adapter: "partial" }),
    cp.dataDir,
    async (ctx) => {
      await writeFile(path.join(ctx.worktree, "half.txt"), "half done\n");
      controller.abort();
      throw new Error("cancelled by user");
    },
    controller,
  );
  assert.equal(result.complete.status, "cancelled");
  const pushed = await git(cp.mirror, "rev-parse", "refs/autopilot/runs/run_1");
  assert.equal(result.complete.headSha, pushed);
  assert.match(await git(cp.mirror, "log", "-1", "--format=%s", pushed), /^Interrupted: Add greeting/);
});

test("a retry after an interrupted attempt keeps the worktree's leftovers instead of resetting them away", async (t) => {
  const cp = await controlPlane(t);
  const start = await git(cp.mirror, "rev-parse", "refs/heads/ws/feature");
  // The first attempt's worker lost the control plane: its work never left the worktree.
  const first = await runLease(gitLease(cp.mirror, start, { adapter: "idle" }), cp.dataDir, async (ctx) => {
    await writeFile(path.join(ctx.worktree, "half.txt"), "half done\n");
    return { summary: "never reported" };
  });
  assert.equal(first.complete.headSha, start);
  const worktree = path.join(cp.dataDir, "worktrees", "ws_1", "home");
  assert.ok(existsSync(path.join(worktree, "half.txt")));

  const retryLease = (runId: string, keep?: string) =>
    gitLease(cp.mirror, start, {
      runId,
      leaseId: `lease_${runId}`,
      adapter: "idle",
      git: { ...gitLease(cp.mirror, start).git!, pushRef: `refs/autopilot/runs/${runId}`, token: `token-${runId}`, ...(keep ? { keep } : {}) },
    });
  let seenHalf = false;
  const retry = await runLease(retryLease("run_2", "Interrupted: Add greeting"), cp.dataDir, async (ctx) => {
    seenHalf = existsSync(path.join(ctx.worktree, "half.txt"));
    return { summary: "continued" };
  });
  assert.equal(retry.complete.status, "completed", retry.complete.error);
  assert.equal(seenHalf, true);
  const pushed = await git(cp.mirror, "rev-parse", "refs/autopilot/runs/run_2");
  assert.equal(retry.complete.headSha, pushed);
  assert.equal(await git(cp.mirror, "rev-parse", `${pushed}^`), start);
  assert.equal(await git(cp.mirror, "log", "-1", "--format=%s", pushed), "Interrupted: Add greeting");
  assert.equal(await git(cp.mirror, "show", `${pushed}:half.txt`), "half done");

  // Without `keep` (a cancelled or clean previous attempt) the lease head wins.
  await writeFile(path.join(worktree, "stray.txt"), "discarded\n");
  const fresh = await runLease(retryLease("run_3"), cp.dataDir, async () => ({ summary: "fresh" }));
  assert.equal(fresh.complete.headSha, start);
  assert.equal(existsSync(path.join(worktree, "stray.txt")), false);
  assert.equal(existsSync(path.join(worktree, "half.txt")), false);
});

test("a git transport scratch turn runs in the worker's own directory with tool URLs on the worker's address", async (t) => {
  const cp = await controlPlane(t);
  const tools = { openChangeUrl: null, imageUrl: "", planningUrl: "http://127.0.0.1:3001/api/planning/tools", token: "tok" };
  const lease: Lease = {
    type: "lease",
    purpose: "planning",
    chat: leaseChat("planning", { tools }),
    leaseId: "lease_p",
    epoch: 1,
    runId: "turn_1",
    workstreamId: "conv_1",
    adapter: "fake",
    model: "fake/default",
    task: { title: "PM", objective: "the project snapshot", risk: "low" },
    tools,
    profile: null,
    workspace: { path: "/data/planning/conv_1/turn_1", transport: "git", branch: "", baseRef: "", baseBranch: "", repoPath: "" },
  };
  const result = await runLease(lease, cp.dataDir, async () => ({ summary: "ok" }));
  assert.equal(result.complete.status, "completed", result.complete.error);
  assert.equal(result.complete.headSha, undefined);
  const scratch = path.join(cp.dataDir, "scratch", "planning", "conv_1", "turn_1");
  assert.equal(result.seen?.worktree, scratch);
  assert.match(await readFile(path.join(scratch, "project-context.txt"), "utf8"), /the project snapshot/);
  assert.equal(result.seen?.tools?.planningUrl, "https://control.example:8443/prefix/api/planning/tools");
  assert.ok(result.seen?.toolGrants?.every((grant) => grant.url.startsWith("https://control.example:8443/prefix/api/")));
});

test("a pinned design sent inline is written into the worker's worktree", async (t) => {
  const cp = await controlPlane(t);
  const start = await git(cp.mirror, "rev-parse", "refs/heads/ws/feature");
  const design = {
    reviewId: "rev_1",
    versionId: "ver_1",
    version: 2,
    title: "Checkout",
    mode: "annotated-spec" as const,
    format: "markdown" as const,
    path: "/data/worktrees/ws_1/home/.autopilot/design/rev_1/ver_1-v2.md",
    relativePath: ".autopilot/design/rev_1/ver_1-v2.md",
    body: "# The pinned spec\n",
  };
  const result = await runLease(
    gitLease(cp.mirror, start, { adapter: "reader", task: { title: "T", objective: "O", risk: "low", design } }),
    cp.dataDir,
    async () => ({ summary: "read it" }),
  );
  assert.equal(result.complete.status, "completed", result.complete.error);
  const file = path.join(cp.dataDir, "worktrees", "ws_1", "home", ".autopilot", "design", "rev_1", "ver_1-v2.md");
  assert.equal(result.seen?.task.design?.path, file);
  assert.equal("body" in (result.seen?.task.design ?? {}), false);
  assert.equal(await readFile(file, "utf8"), "# The pinned spec\n");
  assert.match(result.seen?.prompt.combined ?? "", new RegExp(file.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
  assert.equal(result.complete.headSha, start);
});

/** A bare repository standing in for the forge, one commit ahead of the mirror's base. */
async function forgeAhead(cp: { root: string; mirror: string }) {
  const forge = path.join(cp.root, "forge.git");
  await git(cp.root, "clone", "-q", "--bare", cp.mirror, forge);
  const scratch = path.join(cp.root, "forge-work");
  await git(cp.root, "clone", "-q", forge, scratch);
  await writeFile(path.join(scratch, "upstream.txt"), "landed on the forge after the mirror fetched\n");
  await git(scratch, "add", ".");
  await git(scratch, "commit", "-q", "-m", "upstream");
  await git(scratch, "push", "-q", "origin", "HEAD:main");
  return { forge, main: await git(forge, "rev-parse", "main") };
}

test("a git lease fetches the base from the forge, with the credential sealed to this runtime", async (t) => {
  const cp = await controlPlane(t);
  const { forge, main } = await forgeAhead(cp);
  const start = await git(cp.mirror, "rev-parse", "refs/heads/ws/feature");
  // The forge's URL only resolves through the sealed git configuration, so a
  // completed fetch proves the worker opened and applied the credential.
  const forgeUrl = "https://forge.example/acme/app.git";
  const secretKey = Buffer.from(randomBytes(32)).toString("base64url");
  const access = await sealForgeGitAccess(
    { env: { AUTOPILOT_TEST_FORGE_TOKEN: "s3cret-token" }, config: [[`url.${pathToFileURL(forge)}.insteadOf`, forgeUrl]] },
    await sealedBoxPublicKey(secretKey),
  );
  const lease = gitLease(cp.mirror, start);
  const logs: string[] = [];
  const result = await runLease(
    { ...lease, git: { ...lease.git!, forge: { url: forgeUrl, access } } },
    cp.dataDir,
    runScripted,
    new AbortController(),
    { runtimeSecretKey: () => secretKey, log: (msg) => logs.push(msg) },
  );
  assert.equal(result.complete.status, "completed", result.complete.error);
  const worktree = path.join(cp.dataDir, "worktrees", "ws_1", "home");
  assert.equal(await git(worktree, "rev-parse", "refs/remotes/origin/main"), main);
  assert.notEqual(main, await git(cp.mirror, "rev-parse", "main"));
  assert.equal(logs.some((line) => line.includes("could not fetch")), false, logs.join("\n"));
  // The credential is never written into the worktree's configuration.
  assert.doesNotMatch(await readFile(path.join(cp.dataDir, "repos", "repo_1.git", "config"), "utf8"), /forge|s3cret/);
});

test("a forge the worker cannot reach falls back to the control plane's base", async (t) => {
  const cp = await controlPlane(t);
  const start = await git(cp.mirror, "rev-parse", "refs/heads/ws/feature");
  const lease = gitLease(cp.mirror, start);
  const logs: string[] = [];
  const result = await runLease(
    { ...lease, git: { ...lease.git!, forge: { url: pathToFileURL(path.join(cp.root, "missing.git")).toString(), access: null } } },
    cp.dataDir,
    runScripted,
    new AbortController(),
    { log: (msg) => logs.push(msg) },
  );
  assert.equal(result.complete.status, "completed", result.complete.error);
  const worktree = path.join(cp.dataDir, "worktrees", "ws_1", "home");
  assert.equal(await git(worktree, "rev-parse", "refs/remotes/origin/main"), await git(cp.mirror, "rev-parse", "main"));
  assert.ok(logs.some((line) => line.includes("fetching the base from the control plane")), logs.join("\n"));
});

test("releasing an archived workstream removes its worktree and leaves the bare repository alone", async (t) => {
  const cp = await controlPlane(t);
  const start = await git(cp.mirror, "rev-parse", "refs/heads/ws/feature");
  const result = await runLease(gitLease(cp.mirror, start), cp.dataDir);
  assert.equal(result.complete.status, "completed", result.complete.error);
  const config = { dataDir: cp.dataDir, controlBase: "https://control.example" };
  const repo = path.join(cp.dataDir, "repos", "repo_1.git");
  const root = path.join(cp.dataDir, "worktrees", "ws_1");

  assert.deepEqual(await releaseGitWorktrees(config, ["ws_1"], new Set(["ws_1"])), []);
  assert.ok(existsSync(root), "a workstream with a running lease keeps its worktree");

  assert.deepEqual(await releaseGitWorktrees(config, ["ws_1", "ws_never_here"]), ["ws_1"]);
  assert.equal(existsSync(root), false);
  assert.ok(existsSync(repo));
  assert.equal(await git(repo, "worktree", "list", "--porcelain").then((out) => out.includes(root)), false);
  // The bare repository keeps its refs; pruning it is parked for now.
  assert.ok(await git(repo, "rev-parse", "--verify", "refs/heads/ws/feature"));
  assert.ok(await git(repo, "rev-parse", "--verify", "refs/remotes/origin/ws/feature"));

  // A restored workstream's next lease checks it out again.
  const again = await runLease(gitLease(cp.mirror, start, { runId: "run_2", leaseId: "lease_2" }), cp.dataDir);
  assert.equal(again.complete.status, "completed", again.complete.error);
  assert.ok(existsSync(path.join(root, "home")));
});
