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
import { openForgeGitAccess, runtimeFingerprint, type ControlToWorker } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { registerGitRoutes } from "../git-routes";
import type { CommandService } from "./commands";
import { GitHttpBackend } from "./git-http";
import { setForges, type RepoProvider } from "./providers";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { WorkerHub } from "./worker-hub";

const run = promisify(execFile);
type Lease = Extract<ControlToWorker, { type: "lease" }>;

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

async function until(check: () => boolean | Promise<boolean>, timeoutMs = 5000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!(await check())) {
    if (Date.now() > deadline) throw new Error("condition not reached in time");
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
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
  const commands = {
    completeRun: async (runId: string, status: string, _summary: string, error?: string) => {
      completed.push({ runId, status, error });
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
    async queueRun(id: string, branch = "ws/one", withRepo = true) {
      const ws = `ws_${id}`;
      await db.rows(`insert into workstreams (id, project_id, repo_id, title, branch) values ($1, 'proj_1', $2, $1, $3)`, [
        ws,
        withRepo ? "repo_1" : null,
        branch,
      ]);
      await db.rows(`insert into tasks (id, workstream_id, title) values ($1, $2, 'Task')`, [`task_${id}`, ws]);
      await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ($1, $2, $3, 'scripted', 'queued')`, [
        id,
        `task_${id}`,
        ws,
      ]);
      hub.wake();
    },
    async connect(runtimeId: string, worker: { workspaces?: string[]; installId: string | null }) {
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
      const url = `${base}${lease.git!.url}`;
      await git(dir, "remote", "add", "origin", url);
      await git(dir, "config", "http.extraHeader", `Authorization: Bearer ${lease.git!.token}`);
      await git(dir, "fetch", "-q", "origin", `+refs/heads/${lease.git!.branch}:refs/remotes/origin/${lease.git!.branch}`);
      await git(dir, "checkout", "-q", "-B", lease.git!.branch, lease.git!.headSha);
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

test("a runtime on another disk that supports git gets git leases", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_remote", { workspaces: ["shared", "git"], installId: null });
  await f.queueRun("run_g");
  const lease = await worker.nextLease();
  assert.equal(lease.workspace.transport, "git");
  assert.equal(lease.git?.url, "/api/git/repo_1.git");
  assert.equal(lease.git?.branch, "ws/one");
  assert.equal(lease.git?.headSha, await f.repos.revParse(f.mirror, "refs/heads/ws/one"));
  assert.equal(lease.git?.baseRef, "refs/heads/main");
  assert.equal(lease.git?.pushRef, "refs/autopilot/runs/run_g");
  // A repository without a network remote has no forge to fetch from.
  assert.equal(lease.git?.forge, undefined);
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
  assert.equal(lease.git?.forge?.url, "https://forge.example/acme/app.git");
  assert.ok(lease.git?.forge?.access, "the credential travels sealed");
  assert.doesNotMatch(JSON.stringify(lease), /tok-123/);
  assert.deepEqual(await openForgeGitAccess(lease.git!.forge!.access!, worker.secretKey), {
    env: { FAKE_FORGE_TOKEN: "tok-123" },
    config: [["credential.helper", "store"]],
  });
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
  const url = `${f.base}${lease.git!.url}`;

  assert.match(await gitFails(f.root, "ls-remote", url), /401|Authentication|could not read/i);
  assert.match(await gitFails(f.root, "-c", "http.extraHeader=Authorization: Bearer wrong", "ls-remote", url), /401|Authentication|could not read/i);
  // The token is scoped to its repository.
  await f.repos.ensureMirror("repo_2", f.mirror);
  assert.match(
    await gitFails(f.root, "-c", `http.extraHeader=Authorization: Bearer ${lease.git!.token}`, "ls-remote", `${f.base}/api/git/repo_2.git`),
    /401|Authentication|could not read/i,
  );
  // Dumb-protocol file access is never served.
  assert.equal((await fetch(`${url}/HEAD`, { headers: { authorization: `Bearer ${lease.git!.token}` } })).status, 404);

  const refs = (await git(f.root, "-c", `http.extraHeader=Authorization: Bearer ${lease.git!.token}`, "ls-remote", url))
    .split("\n")
    .map((line) => line.split("\t")[1])
    .sort();
  // HEAD is advertised as the default branch's tip, which is the base the lease already reads.
  assert.deepEqual(refs, ["HEAD", "refs/heads/main", "refs/heads/ws/one"]);

  // Basic auth with the token as password works too (credential helpers).
  const basic = Buffer.from(`x:${lease.git!.token}`).toString("base64");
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
  await git(clone, "push", "-q", "origin", `HEAD:${lease.git!.pushRef}`);
  assert.equal(await f.repos.revParse(f.mirror, lease.git!.pushRef), head);
  assert.match(await gitFails(clone, "push", "origin", `:${lease.git!.pushRef}`), /not allowed|rejected/);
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
  await git(clone, "push", "-q", "origin", `HEAD:${lease.git!.pushRef}`);
  complete(worker, lease, { headSha: head });
  await until(() => f.completed.some((entry) => entry.runId === "run_c"));
  assert.deepEqual(f.completed.find((entry) => entry.runId === "run_c"), { runId: "run_c", status: "completed", error: undefined });
  assert.equal(await f.repos.revParse(f.mirror, "refs/heads/ws/one"), head);
  assert.equal(await git(f.repos.homePath("ws_run_c"), "rev-parse", "HEAD"), head);
  assert.equal(await git(f.repos.homePath("ws_run_c"), "status", "--porcelain"), "");
  assert.equal(await f.repos.hasRef(f.mirror, lease.git!.pushRef), false);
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
  assert.equal(await f.repos.revParse(f.mirror, "refs/heads/ws/two"), second.git!.headSha);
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
  await until(async () => (await f.db.one<{ status: string }>(`select status from runs where id = 'run_x'`))?.status === "stalled");
  assert.match(await gitFails(clone, "push", "origin", `HEAD:${lease.git!.pushRef}`), /401|Authentication|could not read/i);
  assert.equal(await f.repos.hasRef(f.mirror, lease.git!.pushRef), false);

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

test("a retry after an interrupted run keeps the work it left in the shared worktree", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_shared", { workspaces: ["shared"], installId: "api-install" });
  await f.queueRun("run_i");
  const first = await worker.nextLease();
  const home = f.repos.homePath("ws_run_i");
  const start = await f.repos.revParse(f.mirror, "refs/heads/ws/one");
  await writeFile(path.join(home, "half.txt"), "half done\n");
  await writeFile(path.join(home, "a.txt"), "edited\n");

  // The platform loses the worker mid-turn; the run stalls with its edits uncommitted.
  f.hub.expireLeaseNow(first.runId);
  await until(async () => (await f.db.one<{ status: string }>(`select status from runs where id = 'run_i'`))?.status === "stalled");

  await queueRetry(f, "run_i", "run_i2");
  const retry = await worker.nextLease();
  assert.equal(retry.runId, "run_i2");
  const tip = await f.repos.revParse(f.mirror, "refs/heads/ws/one");
  assert.notEqual(tip, start);
  assert.equal(await git(f.mirror, "rev-parse", `${tip}^`), start);
  assert.equal(await git(f.mirror, "log", "-1", "--format=%s", tip), "Interrupted: Task");
  assert.equal(await git(f.mirror, "show", `${tip}:half.txt`), "half done");
  assert.equal(await git(f.mirror, "show", `${tip}:a.txt`), "edited");
  assert.equal(await git(home, "status", "--porcelain"), "");

  // A deliberately cancelled run is still discarded by the next turn.
  complete(worker, retry, { status: "cancelled" });
  await until(() => f.completed.some((entry) => entry.runId === "run_i2"));
  await writeFile(path.join(home, "stray.txt"), "dropped\n");
  await queueRetry(f, "run_i", "run_i3");
  await worker.nextLease();
  assert.equal(await f.repos.revParse(f.mirror, "refs/heads/ws/one"), tip);
  assert.equal(await git(home, "status", "--porcelain"), "");
});

test("a git lease after an interrupted run tells the worker to keep its leftovers", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_remote", { workspaces: ["git"], installId: null });
  await f.queueRun("run_k");
  const first = await worker.nextLease();
  assert.equal(first.git?.keep, undefined);

  f.hub.expireLeaseNow(first.runId);
  await until(async () => (await f.db.one<{ status: string }>(`select status from runs where id = 'run_k'`))?.status === "stalled");
  await queueRetry(f, "run_k", "run_k2");
  const retry = await worker.nextLease();
  assert.equal(retry.git?.keep, "Interrupted: Task");
  assert.equal(retry.git?.headSha, first.git?.headSha);
});
