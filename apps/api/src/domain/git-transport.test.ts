import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import Fastify from "fastify";
import { WebSocket } from "ws";
import { openForgeGitAccess, runtimeFingerprint, type ControlToWorker, type LeaseGitMirror } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { registerGitRoutes } from "../git-routes";
import type { CommandService } from "./commands";
import { workspaceWaitReason, type WorkspaceReport } from "./forge-workspace";
import { GitHttpBackend } from "./git-http";
import { setForges, type RepoProvider } from "./providers";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { WorkerHub } from "./worker-hub";
import { until } from "../test-support";

const run = promisify(execFile);
type Lease = Extract<ControlToWorker, { type: "lease" }>;

/** The `git` block of a lease these tests expect to be a mirror lease. */
function mirrorGit(lease: Lease): LeaseGitMirror {
  assert.notEqual(lease.git?.mode, "forge");
  return lease.git as LeaseGitMirror;
}

const GIT_ENV = {
  ...process.env,
  GIT_AUTHOR_NAME: "t",
  GIT_AUTHOR_EMAIL: "t@t",
  GIT_COMMITTER_NAME: "t",
  GIT_COMMITTER_EMAIL: "t@t",
  GIT_TERMINAL_PROMPT: "0",
};

// Async on purpose: the endpoint under test runs in this process.
async function git(cwd: string, ...args: string[]): Promise<string> {
  const { stdout } = await run("git", args, { cwd, env: GIT_ENV });
  return stdout.trim();
}

async function gitFails(cwd: string, ...args: string[]): Promise<string> {
  try {
    await run("git", args, { cwd, env: GIT_ENV });
  } catch (err) {
    return String((err as { stderr?: string }).stderr ?? err);
  }
  throw new Error(`git ${args.join(" ")} succeeded`);
}


class FakeWorker {
  readonly received: ControlToWorker[] = [];
  constructor(readonly ws: WebSocket) {
    ws.on("message", (raw) => this.received.push(JSON.parse(String(raw)) as ControlToWorker));
  }
  send(msg: unknown) {
    this.ws.send(JSON.stringify(msg));
  }
  leases(): Lease[] {
    return this.received.filter((msg): msg is Lease => msg.type === "lease");
  }
  async nextLease(): Promise<Lease> {
    await until(() => this.leases().length > 0);
    const lease = this.leases()[0]!;
    this.received.splice(this.received.indexOf(lease), 1);
    return lease;
  }
}

interface Options {
  gitTransport?: boolean;
}

async function fixture(t: { after(fn: () => Promise<void>): void }, options: Options = {}) {
  const root = await mkdtemp(path.join(tmpdir(), "autopilot-git-transport-"));
  const dataDir = path.join(root, "data");
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const repos = new RepoManager(dataDir);
  const completed: Array<{ runId: string; status: string; error?: string }> = [];
  const reports = new Map<string, WorkspaceReport | undefined>();
  const commands = {
    completeRun: async (runId: string, status: string, _summary: string, error?: string, _usage?: unknown, reported?: WorkspaceReport) => {
      completed.push({ runId, status, error });
      reports.set(runId, reported);
      await db.rows(`update runs set status = $2, finished_at = now() where id = $1`, [runId, status]);
    },
    isInterrupted: () => false,
  } as unknown as CommandService;
  const hub = new WorkerHub(db, store, commands, repos, "http://127.0.0.1:1");
  const backend = await GitHttpBackend.create(dataDir, (token, repoId) => hub.authorizeGit(token, repoId));
  assert.ok(backend, "git http-backend must be available to run these tests");
  hub.configureAccess({ apiToken: null, workerToken: null }, { path: path.join(dataDir, "install-id"), id: "api-install" }, {
    gitTransport: options.gitTransport ?? true,
  });

  const app = Fastify({ logger: false });
  registerGitRoutes(app, backend);
  await app.listen({ port: 0, host: "127.0.0.1" });
  hub.attach(app.server);
  const base = `http://127.0.0.1:${(app.server.address() as AddressInfo).port}`;

  // A source repository with a base branch and a workstream branch one commit ahead.
  const source = path.join(root, "source");
  await git(root, "init", "-q", "-b", "main", source);
  await writeFile(path.join(source, "a.txt"), "a\n");
  await git(source, "add", "a.txt");
  await git(source, "commit", "-q", "-m", "base");
  await git(source, "branch", "secret/other");
  const mirror = await repos.ensureMirror("repo_1", source);
  await git(mirror, "branch", "ws/one", "main");
  await git(mirror, "branch", "ws/two", "main");

  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'One', 'one')`);
  await db.rows(`insert into repos (id, project_id, name, mirror_path) values ('repo_1', 'proj_1', 'one', $1)`, [mirror]);

  const sockets: WebSocket[] = [];
  t.after(async () => {
    hub.stop();
    for (const ws of sockets) ws.terminate();
    await until(async () => {
      const online = await db.rows(`select id from runtimes where status = 'online'`);
      return online.length === 0 && !(hub as unknown as { ticking: boolean }).ticking;
    });
    await new Promise((resolve) => setTimeout(resolve, 50));
    await app.close();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  return {
    db,
    hub,
    repos,
    mirror,
    root,
    base,
    completed,
    reports,
    /** `prepared: false` is a workstream no runtime has claimed yet: no mode, nothing in the mirror. */
    async queueRun(id: string, branch = "ws/one", withRepo = true, prepared = true) {
      const ws = `ws_${id}`;
      await db.rows(`insert into workstreams (id, project_id, repo_id, title, branch, repo_ready) values ($1, 'proj_1', $2, $1, $3, $4)`, [
        ws,
        withRepo ? "repo_1" : null,
        branch,
        prepared,
      ]);
      await db.rows(`insert into tasks (id, workstream_id, title) values ($1, $2, 'Task')`, [`task_${id}`, ws]);
      await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ($1, $2, $3, 'scripted', 'queued')`, [
        id,
        `task_${id}`,
        ws,
      ]);
      hub.wake();
    },
    async connect(
      runtimeId: string,
      worker: { workspaces?: string[]; forgeWorkspace?: boolean; checkoutOnDemand?: boolean; installId: string | null },
    ) {
      const { publicKey, privateKey } = generateKeyPairSync("x25519");
      const spki = publicKey.export({ type: "spki", format: "der" });
      const pkcs8 = privateKey.export({ type: "pkcs8", format: "der" });
      const secretKey = pkcs8.subarray(pkcs8.length - 32).toString("base64url");
      const key = `x25519:${spki.subarray(spki.length - 32).toString("base64url")}`;
      const fingerprint = runtimeFingerprint(key)!;
      await db.rows(
        `insert into runtimes (id, name, token, public_key, fingerprint, approval_state)
         values ($1, $1, 'secret', $2, $3, 'approved') on conflict (id) do nothing`,
        [runtimeId, key, fingerprint],
      );
      const ws = new WebSocket(`${base.replace("http", "ws")}/api/worker`);
      sockets.push(ws);
      await new Promise<void>((resolve, reject) => {
        ws.once("open", () => resolve());
        ws.once("error", reject);
      });
      const fake = new FakeWorker(ws);
      fake.send({
        type: "hello",
        runtimeId,
        token: "secret",
        name: runtimeId,
        host: "h",
        os: "linux",
        arch: "x64",
        publicKey: key,
        fingerprint,
        capabilities: {
          adapters: ["scripted"],
          models: [],
          cwdWorktrees: true,
          protocol: 2,
          ...(worker.workspaces ? { workspaces: worker.workspaces } : {}),
          ...(worker.forgeWorkspace ? { forgeWorkspace: true } : {}),
          ...(worker.checkoutOnDemand ? { checkoutOnDemand: true } : {}),
        },
      });
      await until(() => fake.received.some((msg) => msg.type === "hello.ok"));
      fake.send({ type: "workspace.probe", installId: worker.installId });
      return Object.assign(fake, { secretKey });
    },
    /** A clone the way a worker makes one: fetch the lease's refs with its token. */
    async workerClone(lease: Lease, name = "clone") {
      const dir = path.join(root, name);
      await git(root, "init", "-q", dir);
      const url = `${base}${mirrorGit(lease).url}`;
      await git(dir, "remote", "add", "origin", url);
      await git(dir, "config", "http.extraHeader", `Authorization: Bearer ${mirrorGit(lease).token}`);
      await git(dir, "fetch", "-q", "origin", `+refs/heads/${mirrorGit(lease).branch}:refs/remotes/origin/${mirrorGit(lease).branch}`);
      await git(dir, "checkout", "-q", "-B", mirrorGit(lease).branch, mirrorGit(lease).headSha);
      return dir;
    },
  };
}

function complete(worker: FakeWorker, lease: Lease, fields: Record<string, unknown>) {
  worker.send({ type: "complete", surface: "workstream", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed", summary: "done", ...fields });
}

test("a runtime that shares the data directory keeps the shared transport", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_shared", { workspaces: ["shared", "git"], installId: "api-install" });
  await f.queueRun("run_s");
  const lease = await worker.nextLease();
  assert.equal(lease.workspace.transport, undefined);
  assert.equal(lease.git, undefined);
  assert.equal(lease.workspace.path, f.repos.homePath("ws_run_s"));
});

test("a shared checkout gets the forge credential for the run's own fetch", async (t) => {
  const f = await fixture(t);
  setForges([
    {
      id: "fake-forge",
      label: "Fake forge",
      matchesRemote: (host: string) => host === "forge.example",
      gitEnv: async () => ({ FAKE_FORGE_TOKEN: "tok-123" }),
    } as unknown as RepoProvider,
  ]);
  t.after(() => setForges([]));
  await f.db.rows(`update repos set remote_url = 'https://forge.example/acme/app.git' where id = 'repo_1'`);
  // The test forge is not reachable; the grant's fresh-base fetch is stubbed
  // so the lease's credential delivery is what this test checks.
  f.repos.fetchBase = (async () => ({ sha: "1".repeat(40), ref: "refs/remotes/origin/main" })) as typeof f.repos.fetchBase;
  const worker = await f.connect("rt_shared_forge", { workspaces: ["shared", "git"], installId: "api-install" });
  await f.queueRun("run_shared_forge");
  const lease = await worker.nextLease();
  assert.equal(lease.workspace.transport, undefined);
  assert.equal(lease.workspace.forge?.url, "https://forge.example/acme/app.git");
  assert.ok(lease.workspace.forge?.access, "the forge credential is sealed to the runtime");
  assert.doesNotMatch(JSON.stringify(lease), /tok-123/);
  assert.deepEqual(await openForgeGitAccess(lease.workspace.forge!.access!, worker.secretKey), {
    env: { FAKE_FORGE_TOKEN: "tok-123" },
    config: [],
  });
});

test("a runtime on another disk that supports git gets git leases", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_remote", { workspaces: ["shared", "git"], installId: null });
  await f.queueRun("run_g");
  const lease = await worker.nextLease();
  assert.equal(lease.workspace.transport, "git");
  assert.equal(mirrorGit(lease).url, "/api/git/repo_1.git");
  assert.equal(mirrorGit(lease).branch, "ws/one");
  assert.equal(mirrorGit(lease).headSha, await f.repos.revParse(f.mirror, "refs/heads/ws/one"));
  assert.equal(mirrorGit(lease).baseRef, "refs/heads/main");
  assert.equal(mirrorGit(lease).pushRef, "refs/autopilot/runs/run_g");
  // A repository without a network remote has no forge to fetch from.
  assert.equal(mirrorGit(lease).forge, undefined);
});

test("a git lease names the forge and seals its credential to that runtime alone", async (t) => {
  const f = await fixture(t);
  setForges([
    {
      id: "fake-forge",
      label: "Fake forge",
      matchesRemote: (host: string) => host === "forge.example",
      gitEnv: async () => ({ FAKE_FORGE_TOKEN: "tok-123", GIT_CONFIG_COUNT: "3", GIT_CONFIG_KEY_2: "credential.helper", GIT_CONFIG_VALUE_2: "store" }),
    } as unknown as RepoProvider,
  ]);
  t.after(() => setForges([]));
  await f.db.rows(`update repos set remote_url = 'https://forge.example/acme/app.git' where id = 'repo_1'`);
  const worker = await f.connect("rt_forge", { workspaces: ["git"], installId: null });
  await f.queueRun("run_f");
  const lease = await worker.nextLease();
  assert.equal(mirrorGit(lease).forge?.url, "https://forge.example/acme/app.git");
  assert.ok(mirrorGit(lease).forge?.access, "the credential travels sealed");
  assert.doesNotMatch(JSON.stringify(lease), /tok-123/);
  assert.deepEqual(await openForgeGitAccess(mirrorGit(lease).forge!.access!, worker.secretKey), {
    env: { FAKE_FORGE_TOKEN: "tok-123" },
    config: [["credential.helper", "store"]],
  });
});

test("only a runtime that advertises forge workspaces is leased a branch that lives on the forge", async (t) => {
  const f = await fixture(t);
  setForges([
    {
      id: "fake-forge",
      label: "Fake forge",
      matchesRemote: (host: string) => host === "forge.example",
      gitEnv: async () => ({ FAKE_FORGE_TOKEN: "tok-123" }),
    } as unknown as RepoProvider,
  ]);
  t.after(() => setForges([]));
  await f.db.rows(`update repos set remote_url = 'https://forge.example/acme/app.git' where id = 'repo_1'`);
  const waiting = async (runId: string) => (await f.db.one<{ waiting: string | null }>(`select waiting from runs where id = $1`, [runId]))?.waiting;

  // A worker from before forge workspaces: leased through the control plane's git endpoint, as it always was.
  const old = await f.connect("rt_old", { workspaces: ["git"], installId: null });
  await f.queueRun("run_old");
  const mirror = await old.nextLease();
  assert.equal(mirrorGit(mirror).url, "/api/git/repo_1.git");
  complete(old, mirror, { headSha: mirrorGit(mirror).headSha });
  await until(() => f.completed.length === 1);
  old.ws.close();
  await until(async () => (await f.db.rows(`select id from runtimes where status = 'online'`)).length === 0);

  const capable = await f.connect("rt_new", { workspaces: ["git"], forgeWorkspace: true, installId: null });
  await f.queueRun("run_new", "ws/new", true, false);
  const lease = await capable.nextLease();
  assert.equal(lease.workspace.transport, "git");
  assert.equal(lease.git?.mode, "forge");
  assert.deepEqual(Object.keys(lease.git!).sort(), ["baseBranch", "branch", "expectedHead", "forge", "mode", "repoId"]);
  assert.equal(f.hub.authorizeGit("anything", "repo_1"), null, "a forge lease holds no token for the git endpoint");
  complete(capable, lease, { headSha: "f".repeat(40), diffStat: { files: 1, additions: 2, deletions: 0 }, changedPaths: ["a.txt"] });
  await until(() => f.completed.length === 2);
  assert.deepEqual(f.reports.get("run_new"), {
    headSha: "f".repeat(40),
    diffStat: { files: 1, additions: 2, deletions: 0 },
    changedPaths: ["a.txt"],
    mergesCleanly: undefined,
    unpushedHead: undefined,
    pushRefused: undefined,
  });

  // In flight from before: its branch is only in the mirror, and no connected runtime works from there.
  await f.queueRun("run_inflight", "ws/two");
  await until(async () => Boolean(await waiting("run_inflight")));
  assert.equal(await waiting("run_inflight"), workspaceWaitReason("mirror"));
  assert.equal(capable.leases().length, 0);
});

test("archived workstreams are released on git runtimes, now and when they reconnect", async (t) => {
  const f = await fixture(t);
  await f.db.rows(`insert into workstreams (id, project_id, title, branch, archived) values ('ws_old', 'proj_1', 'Old', 'ws/old', true)`);
  const remote = await f.connect("rt_git", { workspaces: ["git"], installId: null });
  const shared = await f.connect("rt_shared", { workspaces: ["shared", "git"], installId: "api-install" });
  const releases = (worker: FakeWorker) =>
    worker.received.filter((msg): msg is Extract<ControlToWorker, { type: "workspaces.release" }> => msg.type === "workspaces.release");

  await until(() => releases(remote).length > 0);
  assert.deepEqual(releases(remote)[0]!.workstreamIds, ["ws_old"]);

  f.hub.releaseWorkspaces(["ws_new"]);
  await until(() => releases(remote).length > 1);
  assert.deepEqual(releases(remote)[1]!.workstreamIds, ["ws_new"]);
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.equal(releases(shared).length, 0, "a shared runtime works in the control plane's checkout");
});

test("an older runtime on another disk, or a control plane without git, gets no leases", async (t) => {
  const f = await fixture(t);
  const old = await f.connect("rt_old", { installId: "someone-else" });
  await f.queueRun("run_o");
  await new Promise((resolve) => setTimeout(resolve, 300));
  assert.equal(old.leases().length, 0);
  assert.equal((await f.db.one<{ status: string }>(`select status from runs where id = 'run_o'`))?.status, "queued");

  const g = await fixture(t, { gitTransport: false });
  const capable = await g.connect("rt_capable", { workspaces: ["shared", "git"], installId: null });
  await g.queueRun("run_n");
  await new Promise((resolve) => setTimeout(resolve, 300));
  assert.equal(capable.leases().length, 0);
});

test("the git endpoint needs the lease token and shows only the lease's refs", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_remote", { workspaces: ["git"], installId: null });
  await f.queueRun("run_a");
  const lease = await worker.nextLease();
  const url = `${f.base}${mirrorGit(lease).url}`;

  assert.match(await gitFails(f.root, "ls-remote", url), /401|Authentication|could not read/i);
  assert.match(await gitFails(f.root, "-c", "http.extraHeader=Authorization: Bearer wrong", "ls-remote", url), /401|Authentication|could not read/i);
  // The token is scoped to its repository.
  await f.repos.ensureMirror("repo_2", f.mirror);
  assert.match(
    await gitFails(f.root, "-c", `http.extraHeader=Authorization: Bearer ${mirrorGit(lease).token}`, "ls-remote", `${f.base}/api/git/repo_2.git`),
    /401|Authentication|could not read/i,
  );
  // Dumb-protocol file access is never served.
  assert.equal((await fetch(`${url}/HEAD`, { headers: { authorization: `Bearer ${mirrorGit(lease).token}` } })).status, 404);

  const refs = (await git(f.root, "-c", `http.extraHeader=Authorization: Bearer ${mirrorGit(lease).token}`, "ls-remote", url))
    .split("\n")
    .map((line) => line.split("\t")[1])
    .sort();
  // HEAD is advertised as the default branch's tip, which is the base the lease already reads.
  assert.deepEqual(refs, ["HEAD", "refs/heads/main", "refs/heads/ws/one"]);

  // Basic auth with the token as password works too (credential helpers).
  const basic = Buffer.from(`x:${mirrorGit(lease).token}`).toString("base64");
  assert.equal((await fetch(`${url}/info/refs?service=git-upload-pack`, { headers: { authorization: `Basic ${basic}` } })).status, 200);
});

test("a lease may push only its own ref, never the branch, the base or a deletion", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_remote", { workspaces: ["git"], installId: null });
  await f.queueRun("run_p");
  const lease = await worker.nextLease();
  const clone = await f.workerClone(lease);
  await writeFile(path.join(clone, "b.txt"), "b\n");
  await git(clone, "add", "b.txt");
  await git(clone, "commit", "-q", "-m", "work");
  const head = await git(clone, "rev-parse", "HEAD");

  assert.match(await gitFails(clone, "push", "origin", "HEAD:refs/heads/ws/one"), /may push only|rejected/);
  assert.match(await gitFails(clone, "push", "origin", "HEAD:refs/heads/main"), /rejected|hidden/);
  assert.match(await gitFails(clone, "push", "origin", "HEAD:refs/heads/new-branch"), /rejected|hidden/);
  await git(clone, "push", "-q", "origin", `HEAD:${mirrorGit(lease).pushRef}`);
  assert.equal(await f.repos.revParse(f.mirror, mirrorGit(lease).pushRef), head);
  assert.match(await gitFails(clone, "push", "origin", `:${mirrorGit(lease).pushRef}`), /not allowed|rejected/);
  assert.equal(await f.repos.revParse(f.mirror, "refs/heads/main"), await git(f.mirror, "rev-parse", "main"));
  assert.notEqual(await f.repos.revParse(f.mirror, "refs/heads/ws/one"), head);
});

test("complete fast-forwards the branch to the pushed head; a mismatched head fails the run", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_remote", { workspaces: ["git"], installId: null });
  await f.queueRun("run_c");
  const lease = await worker.nextLease();
  const clone = await f.workerClone(lease);
  await writeFile(path.join(clone, "c.txt"), "c\n");
  await git(clone, "add", "c.txt");
  await git(clone, "commit", "-q", "-m", "work");
  const head = await git(clone, "rev-parse", "HEAD");
  await git(clone, "push", "-q", "origin", `HEAD:${mirrorGit(lease).pushRef}`);
  complete(worker, lease, { headSha: head });
  await until(() => f.completed.some((entry) => entry.runId === "run_c"));
  assert.deepEqual(f.completed.find((entry) => entry.runId === "run_c"), { runId: "run_c", status: "completed", error: undefined });
  assert.equal(await f.repos.revParse(f.mirror, "refs/heads/ws/one"), head);
  assert.equal(await git(f.repos.homePath("ws_run_c"), "rev-parse", "HEAD"), head);
  assert.equal(await git(f.repos.homePath("ws_run_c"), "status", "--porcelain"), "");
  assert.equal(await f.repos.hasRef(f.mirror, mirrorGit(lease).pushRef), false);
  // The finished lease's token no longer opens the endpoint.
  assert.match(await gitFails(clone, "fetch", "origin"), /401|Authentication|could not read/i);

  await f.queueRun("run_m", "ws/two");
  const second = await worker.nextLease();
  const other = await f.workerClone(second, "clone-two");
  await writeFile(path.join(other, "d.txt"), "d\n");
  await git(other, "add", "d.txt");
  await git(other, "commit", "-q", "-m", "unpushed");
  const unpushed = await git(other, "rev-parse", "HEAD");
  complete(worker, second, { headSha: unpushed });
  await until(() => f.completed.some((entry) => entry.runId === "run_m"));
  const failed = f.completed.find((entry) => entry.runId === "run_m")!;
  assert.equal(failed.status, "failed");
  assert.match(failed.error ?? "", /was not integrated/);
  assert.equal(await f.repos.revParse(f.mirror, "refs/heads/ws/two"), mirrorGit(second).headSha);
});

test("an expired lease can no longer push or complete", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_remote", { workspaces: ["git"], installId: null });
  await f.queueRun("run_x");
  const lease = await worker.nextLease();
  const clone = await f.workerClone(lease);
  await writeFile(path.join(clone, "x.txt"), "x\n");
  await git(clone, "add", "x.txt");
  await git(clone, "commit", "-q", "-m", "late");

  f.hub.expireLeaseNow("run_x");
  // The same run is reclaimed on a new epoch; the old push token stops working.
  await until(async () =>
    (await f.db.rows(`select 1 from events where run_id = 'run_x' and type = 'run.resumed'`)).length > 0,
  );
  assert.match(await gitFails(clone, "push", "origin", `HEAD:${mirrorGit(lease).pushRef}`), /401|Authentication|could not read/i);
  assert.equal(await f.repos.hasRef(f.mirror, mirrorGit(lease).pushRef), false);

  // A late complete from the expired lease is fenced and integrates nothing.
  complete(worker, lease, { headSha: await git(clone, "rev-parse", "HEAD") });
  await until(() => worker.received.some((msg) => msg.type === "error" && /stale lease/.test(msg.message)));
  assert.equal(f.completed.length, 0);
});

/** Another run on a workstream `queueRun` created, as a retry or a follow-up turn would be. */
async function queueRetry(f: Awaited<ReturnType<typeof fixture>>, previous: string, id: string) {
  await f.db.rows(`insert into tasks (id, workstream_id, title) values ($1, $2, 'Task')`, [`task_${id}`, `ws_${previous}`]);
  await f.db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ($1, $2, $3, 'scripted', 'queued')`, [
    id,
    `task_${id}`,
    `ws_${previous}`,
  ]);
  f.hub.wake();
}

test("a reclaimed run keeps the work it left in the shared worktree", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_shared", { workspaces: ["shared"], installId: "api-install" });
  await f.queueRun("run_i");
  const first = await worker.nextLease();
  const home = f.repos.homePath("ws_run_i");
  const start = await f.repos.revParse(f.mirror, "refs/heads/ws/one");
  await writeFile(path.join(home, "half.txt"), "half done\n");
  await writeFile(path.join(home, "a.txt"), "edited\n");

  // The platform loses the worker mid-turn; the same run is reclaimed and its
  // uncommitted work is committed onto the branch before the reset.
  f.hub.expireLeaseNow(first.runId);
  const retry = await worker.nextLease();
  assert.equal(retry.runId, first.runId, "the same run is resumed, not a second attempt");
  assert.equal(retry.epoch, first.epoch + 1);
  const tip = await f.repos.revParse(f.mirror, "refs/heads/ws/one");
  assert.notEqual(tip, start);
  assert.equal(await git(f.mirror, "rev-parse", `${tip}^`), start);
  assert.equal(await git(f.mirror, "log", "-1", "--format=%s", tip), "Interrupted: Task");
  assert.equal(await git(f.mirror, "show", `${tip}:half.txt`), "half done");
  assert.equal(await git(f.mirror, "show", `${tip}:a.txt`), "edited");
  assert.equal(await git(home, "status", "--porcelain"), "");
  // One run, one branch and one worktree row: recovery reuses the checkpoint
  // instead of opening a second checkout for the same ticket.
  assert.equal((await f.db.rows(`select id from runs where workstream_id = 'ws_run_i'`)).length, 1);
  assert.equal((await f.db.rows(`select id from worktrees where run_id = $1`, [first.runId])).length, 1);

  // Stopping the resumed turn keeps its work too: the next run commits it.
  complete(worker, retry, { status: "cancelled" });
  await until(() => f.completed.some((entry) => entry.runId === first.runId));
  await writeFile(path.join(home, "stray.txt"), "kept\n");
  // A follow-up cancelled in the queue never touched the checkout, so it does
  // not hide what the stopped turn left.
  await f.db.rows(`insert into tasks (id, workstream_id, title) values ('task_i1', 'ws_run_i', 'Queued')`);
  await f.db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ('run_i1', 'task_i1', 'ws_run_i', 'scripted', 'cancelled')`);
  await queueRetry(f, "run_i", "run_i2");
  await worker.nextLease();
  const stopped = await f.repos.revParse(f.mirror, "refs/heads/ws/one");
  assert.notEqual(stopped, tip);
  assert.equal(await git(f.mirror, "rev-parse", `${stopped}^`), tip);
  assert.equal(await git(f.mirror, "show", `${stopped}:stray.txt`), "kept");
  assert.equal(await git(home, "status", "--porcelain"), "");
});

test("a reclaimed git lease tells the worker to keep its leftovers", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_remote", { workspaces: ["git"], installId: null });
  await f.queueRun("run_k");
  const first = await worker.nextLease();
  assert.equal(mirrorGit(first).keep, undefined);

  f.hub.expireLeaseNow(first.runId);
  const retry = await worker.nextLease();
  assert.equal(retry.runId, first.runId);
  assert.equal(mirrorGit(retry).keep, "Interrupted: Task");
  assert.equal(mirrorGit(retry).headSha, mirrorGit(first).headSha);
});

test("a Verify step for a computer that never ran the work carries a checkout lease whose token only fetches, and ends with it", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_verify", { workspaces: ["git"], checkoutOnDemand: true, installId: null });
  await until(async () => (await f.hub.verifyRuntimes()).some((runtime) => runtime.transport === "git"));
  const [runtime] = await f.hub.verifyRuntimes();
  assert.equal(runtime?.checkoutOnDemand, true);
  const head = await git(f.mirror, "rev-parse", "refs/heads/ws/one");
  const lease = f.hub.checkoutLeases.open({
    runtimeId: "rt_verify",
    workstreamId: "ws_v",
    repoId: "repo_1",
    readRefs: ["refs/heads/ws/one"],
    ttlMs: 60_000,
  });
  const progress: string[] = [];
  const pending = f.hub.execInWorkspace({
    runtimeId: "rt_verify",
    workstreamId: "ws_v",
    action: "test",
    command: "pnpm test",
    checkout: {
      leaseId: lease.id,
      ttlMs: 60_000,
      baseBranch: "main",
      expectedHead: head,
      git: { url: "/api/git/repo_1.git", repoId: "repo_1", branch: "ws/one", headSha: head, baseRef: null, pushRef: "refs/autopilot/verify/x", token: lease.token },
    },
    onProgress: (detail) => progress.push(detail),
  });
  await until(() => worker.received.some((msg) => msg.type === "workspace.exec"));
  const sent = worker.received.find((msg) => msg.type === "workspace.exec") as Extract<ControlToWorker, { type: "workspace.exec" }>;
  assert.equal(sent.checkout?.leaseId, lease.id);

  // The worker fetches the branch with the lease's token; it reads nothing else and pushes nothing.
  const dir = path.join(f.root, "verify-clone");
  await git(f.root, "init", "-q", dir);
  await git(dir, "remote", "add", "origin", `${f.base}/api/git/repo_1.git`);
  await git(dir, "config", "http.extraHeader", `Authorization: Bearer ${lease.token}`);
  await git(dir, "fetch", "-q", "origin", "+refs/heads/ws/one:refs/remotes/origin/ws/one");
  assert.equal(await git(dir, "rev-parse", "refs/remotes/origin/ws/one"), head);
  await gitFails(dir, "fetch", "-q", "origin", "+refs/heads/secret/other:refs/remotes/origin/secret/other");
  await git(dir, "checkout", "-q", "-B", "ws/one", head);
  await writeFile(path.join(dir, "b.txt"), "b\n");
  await git(dir, "add", "b.txt");
  await git(dir, "commit", "-q", "-m", "try to push");
  assert.match(await gitFails(dir, "push", "origin", "HEAD:refs/heads/ws/one"), /403|only fetch/);
  assert.equal(await git(f.mirror, "rev-parse", "refs/heads/ws/one"), head, "the branch did not move");

  worker.send({ type: "workspace.exec.progress", requestId: sent.requestId, detail: "Fetching the workstream: 50%" });
  await until(() => progress.length === 1);
  worker.send({ type: "workspace.exec.result", requestId: sent.requestId, ok: true, detail: "Finished successfully.", output: "ok", checkout: "prepared" });
  const result = await pending;
  assert.deepEqual([result.ok, result.checkout, progress], [true, "prepared", ["Fetching the workstream: 50%"]]);

  f.hub.checkoutLeases.end(lease.id);
  assert.match(await gitFails(dir, "fetch", "-q", "origin", "+refs/heads/ws/one:refs/remotes/origin/ws/one"), /401|lease token|Authentication|could not read Username/i);
});

test("a git runtime is sent a workspace only when it is a checkout recorded on its own computer", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_git", { workspaces: ["git"], installId: null });
  await until(async () => (await f.hub.verifyRuntimes()).some((runtime) => runtime.runtimeId === "rt_git"));
  const exec = async (workspaceOnRuntime: boolean) => {
    const before = worker.received.length;
    const pending = f.hub.execInWorkspace({
      runtimeId: "rt_git",
      workstreamId: "proj_1",
      action: "capture",
      command: "shot {out}",
      workspace: "/Users/me/autopilot",
      ...(workspaceOnRuntime ? { workspaceOnRuntime } : {}),
    });
    await until(() => worker.received.slice(before).some((msg) => msg.type === "workspace.exec"));
    const sent = worker.received.slice(before).find((msg) => msg.type === "workspace.exec") as Extract<ControlToWorker, { type: "workspace.exec" }>;
    worker.send({ type: "workspace.exec.result", requestId: sent.requestId, ok: true, detail: "Finished successfully." });
    await pending;
    return sent.workspace;
  };
  // The control plane's own path means nothing on a computer that keeps its own checkouts.
  assert.equal(await exec(false), undefined);
  assert.equal(await exec(true), "/Users/me/autopilot");
});

