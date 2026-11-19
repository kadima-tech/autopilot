import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import Fastify from "fastify";
import {
  PROJECT_VAULT_MAX_FILES,
  PROJECT_VAULT_MAX_FILE_BYTES,
  PROJECT_VAULT_MAX_TOTAL_BYTES,
  createRecoveryKey,
  createVaultKey,
  decryptProjectVaultFile,
  encryptProjectVaultFile,
  openForgeGitAccess,
  parseCommand,
  runtimeFingerprint,
  sealVaultKeyForRecipient,
  sealedBoxPublicKey,
  wrapVaultKeyForRecovery,
  type ControlToWorker,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { PROJECT_VAULT_WAIT, WorkstreamTurnSource } from "./chat/sources/workstream";
import type { ClaimOptions } from "./chat/turn-source";
import { registerRoutes } from "../routes";
import { registerAuth } from "./auth";
import { approveClientDevice, registerClientDevice } from "./client-devices";
import { CommandService } from "./commands";
import { rotateVault, saveVault } from "./harness-credentials";
import { getProjectVault, isLocalPath, listRotationProjectFiles } from "./project-vault";
import {
  RepositoryCatalogError,
  repositoryOwners,
  setForges,
  type RepoProvider,
  type RepositoryCatalog,
} from "./providers";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { getVaultRotation } from "./vault-settings";
import { loadProjectView } from "./views";

type Row = Record<string, any>;
type Lease = Extract<ControlToWorker, { type: "lease" }>;

const REMOTE = "https://forge.example/acme/app.git";
const GIT_WORKER: ClaimOptions = { transport: "git", forgeWorkspace: true };
const MAC = "mac-0001";
const SHA = "a".repeat(64);

/** A repository manager whose git operations all throw and are recorded; `benign` ones answer instead. */
function recordingRepos(dataDir: string, benign = false) {
  const used: string[] = [];
  const paths = new Set(["mirrorPath", "homePath", "runPath"]);
  const repos = new Proxy(new RepoManager(dataDir), {
    get(target, property, receiver) {
      const value = Reflect.get(target, property, receiver);
      if (typeof value !== "function" || paths.has(String(property))) return value;
      return async () => {
        used.push(String(property));
        if (!benign) throw new Error(`the control plane ran git (${String(property)})`);
        if (property === "fetchBase") return { sha: "1".repeat(40), ref: "refs/remotes/origin/main" };
        return "1".repeat(40);
      };
    },
  });
  return { repos, used };
}

function fakeForge() {
  const created: Array<Record<string, unknown>> = [];
  const state = { owners: ["me", "acme"] as string[] | Error, refuse: null as Error | null };
  const repositories: RepositoryCatalog = {
    list: async () => ({ repositories: [], truncated: false }),
    owners: async () => {
      if (state.owners instanceof Error) throw state.owners;
      return state.owners;
    },
    create: async (input) => {
      if (state.refuse) throw state.refuse;
      created.push(input);
      const owner = input.owner ?? "me";
      return {
        forge: "fake-forge",
        fullName: `${owner}/${input.name}`,
        owner,
        name: input.name,
        private: input.visibility === "private",
        defaultBranch: null,
        description: null,
        remoteUrl: `https://forge.example/${owner}/${input.name}.git`,
      };
    },
  };
  const provider = {
    id: "fake-forge",
    label: "Fake forge",
    repositories,
    matchesRemote: (host: string) => host === "forge.example",
    gitEnv: async () => ({ FAKE_FORGE_TOKEN: "tok-123" }),
    detect: async () => ({
      id: "fake-forge",
      label: "Fake forge",
      available: true,
      account: "me",
      host: "forge.example",
      detail: "",
      capabilities: { push: true, changeRequests: true },
    }),
  } as unknown as RepoProvider;
  return { provider, created, state };
}

async function fixture(t: { after(fn: () => Promise<void>): void }, options: { benignGit?: boolean } = {}) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-project-vault-"));
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const { repos, used } = recordingRepos(path.join(root, "data"), options.benignGit);
  const commands = new CommandService(db, store, repos, {} as AppUpdater);
  commands.attachHub({ wake() {}, releaseWorkspaces() {}, cancelRun() {}, pushVault: async () => {} } as unknown as Parameters<CommandService["attachHub"]>[0]);
  const forge = fakeForge();
  setForges([forge.provider]);
  t.after(async () => {
    setForges([]);
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  const secretKey = randomBytes(32).toString("base64url");
  const publicKey = await sealedBoxPublicKey(secretKey);
  const fingerprint = runtimeFingerprint(publicKey)!;
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  for (const id of ["repo_1", "repo_2"]) {
    await db.rows(
      `insert into repos (id, project_id, name, mirror_path, remote_url, default_branch) values ($1,'proj_1',$1,$2,$3,'main')`,
      [id, repos.mirrorPath(id), id === "repo_1" ? REMOTE : "https://forge.example/acme/other.git"],
    );
  }
  await db.rows(
    `insert into runtimes (id, name, status, token, capabilities, public_key, fingerprint, approval_state, legacy_unclaimed, machine_id)
     values ('rt_1','Studio','online','token',$1::jsonb,$2,$3,'approved',false,$4)`,
    [JSON.stringify({ adapters: ["scripted"] }), publicKey, fingerprint, MAC],
  );

  const vaultKey = await createVaultKey();
  /** Create the vault, wrapped for the runtime unless `wrapped` is false. */
  const createVault = async (wrapped = true) => {
    const saved = await saveVault(db, {
      recoveryWrap: await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey()),
      recipients: wrapped
        ? [{ kind: "runtime", id: "rt_1", fingerprint, envelope: await sealVaultKeyForRecipient(vaultKey, publicKey) }]
        : [],
    });
    assert.equal(saved.ok, true, saved.ok ? "" : saved.error);
  };
  const run = (type: string, payload: Record<string, unknown>) => commands.execute(parseCommand({ type, payload }));
  const saveFile = async (repoId: string, filePath: string, content = "TOKEN=super-secret-value\n", extra: Record<string, unknown> = {}) =>
    run("project.vault.file.save", {
      projectId: "proj_1",
      repoId,
      path: filePath,
      ciphertext: await encryptProjectVaultFile(vaultKey, Buffer.from(content), { projectId: "proj_1", repoId, path: filePath }),
      size: Buffer.byteLength(content),
      sha256: SHA,
      mode: 0o600,
      sourceMachineId: MAC,
      ...extra,
    });
  const source = new WorkstreamTurnSource(db, store, commands, repos, "http://127.0.0.1:0");
  const createTask = async (repoId = "repo_1") => {
    const result = await run("task.create", { projectId: "proj_1", repoId, title: "Add checkout", adapter: "scripted" });
    assert.equal(result.ok, true, result.error);
    return result.result as { workstreamId: string; runId: string; branch: string };
  };
  return {
    db,
    commands,
    repos,
    used,
    forge,
    vaultKey,
    secretKey,
    publicKey,
    fingerprint,
    createVault,
    run,
    saveFile,
    createTask,
    claim: (options: ClaimOptions = GIT_WORKER) => source.claimNext("rt_1", ["scripted"], options) as Promise<Lease | null>,
  };
}

const audit = async (db: Db) =>
  (await db.rows<Row>(`select action, subject_label, detail from settings_audit order by created_at asc, (action = 'project_vault.create') desc`)).filter((row) =>
    String(row.action).startsWith("project_vault."),
  );

test("a folder on some computer's disk is told apart from a git remote", () => {
  for (const local of ["/Users/me/code/app", "~/code/app", "~", "file:///Users/me/app", "./app", "../app", "C:\\code\\app", "D:/code/app", "\\\\nas\\code"]) {
    assert.equal(isLocalPath(local), true, local);
  }
  for (const remote of ["git@github.com:acme/app.git", "https://github.com/acme/app.git", "ssh://git@host/app.git", "acme/app", "", null]) {
    assert.equal(isLocalPath(remote), false, String(remote));
  }
});

test("a repository added from a checkout records where it is and clones nothing", async (t) => {
  const f = await fixture(t);
  const checkout = { path: "/Users/me/code/home-network", machineId: MAC };
  const created = await f.run("project.create", {
    name: "Home Network",
    repository: { remoteUrl: "git@forge.example:acme/home-network.git", defaultBranch: "trunk", localCheckout: checkout },
  });
  assert.equal(created.ok, true, created.error);
  assert.deepEqual(f.used, [], "the checkout's path is never opened and the forge repository is not cloned");
  const projectId = String(created.result?.projectId);
  const repoId = String(created.result?.repoId);
  const stored = await f.db.one<Row>(`select * from repo_local_sources where repo_id = $1`, [repoId]);
  assert.deepEqual([stored?.machine_id, stored?.path], [MAC, checkout.path]);
  const view = await loadProjectView(f.db, projectId);
  assert.deepEqual(view?.repositories?.[0]?.localSources, [
    { repoId, machineId: MAC, computerName: "Studio", path: checkout.path },
  ]);

  const added = await f.run("project.addRepository", {
    projectId,
    repository: { remoteUrl: "https://forge.example/acme/second.git", localCheckout: { path: "/Users/me/code/second", machineId: "mac-unknown" } },
  });
  assert.equal(added.ok, true, added.error);
  const second = (await loadProjectView(f.db, projectId))!.repositories![1]!;
  assert.deepEqual(second.localSources, [
    { repoId: second.id, machineId: "mac-unknown", computerName: null, path: "/Users/me/code/second" },
  ]);
  assert.deepEqual(f.used, []);

  // The same computer choosing another folder moves its row; a second computer adds one.
  const moved = await f.run("project.repository.linkCheckout", {
    projectId,
    repoId,
    localCheckout: { path: "/Volumes/Code/home-network", machineId: MAC },
  });
  assert.equal(moved.ok, true, moved.error);
  assert.deepEqual(
    (await f.db.rows<Row>(`select path from repo_local_sources where repo_id = $1`, [repoId])).map((row) => row.path),
    ["/Volumes/Code/home-network"],
  );
  const foreign = await f.run("project.repository.linkCheckout", { projectId: "proj_1", repoId, localCheckout: checkout });
  assert.deepEqual([foreign.ok, foreign.error], [false, "The repository does not belong to this project"]);

  const noRemote = await f.run("project.addRepository", { projectId, repository: { name: "scratch", localCheckout: checkout } });
  assert.equal(noRemote.ok, false);
  assert.match(noRemote.error ?? "", /has no remote, so no other computer could fetch it/);

  const removed = await f.run("project.removeRepository", { projectId, repoId });
  assert.equal(removed.ok, true, removed.error);
  assert.equal((await f.db.rows(`select 1 from repo_local_sources where repo_id = $1`, [repoId])).length, 0);
});

test("a path the control plane cannot see is refused before any clone; one it can see works as before", async (t) => {
  const f = await fixture(t);
  const missing = path.join(os.tmpdir(), "autopilot-no-such-checkout", "home-network");
  for (const repository of [{ remoteUrl: missing }, { sourcePath: missing, remoteUrl: REMOTE }, { remoteUrl: `file://${missing}` }]) {
    const refused = await f.run("project.create", { name: "Home Network", repository });
    assert.equal(refused.ok, false);
    assert.match(refused.error ?? "", /^That folder is on your Mac, not on the control plane: /);
    assert.match(refused.error ?? "", /Add the repository by its remote URL, or choose the folder in the app/);
  }
  const legacy = await f.run("project.create", { name: "Home Network", remoteUrl: missing });
  assert.match(legacy.error ?? "", /^That folder is on your Mac/);
  assert.deepEqual(f.used, [], "nothing was cloned");
  assert.equal((await f.db.rows(`select 1 from projects where slug = 'home-network'`)).length, 0);

  // A folder on the control plane's own disk reaches the mirror clone, as on a single-machine install.
  const local = await f.run("project.create", { name: "Local", remoteUrl: os.tmpdir() });
  assert.deepEqual(f.used, ["prepareMirror"]);
  assert.match(local.error ?? "", /Could not prepare repository/);
});

test("the vault stores ciphertext only, behind the same gate as a credential", async (t) => {
  const f = await fixture(t);
  const noVault = await f.saveFile("repo_1", ".env");
  assert.deepEqual([noVault.ok, noVault.error], [false, "Create the vault in the native app before attaching a credential"]);
  await f.createVault(false);
  const unwrapped = await f.saveFile("repo_1", ".env");
  assert.match(unwrapped.error ?? "", /The vault key is not wrapped for approved runtime rt_1/);
  await f.createVault();

  for (const [bad, reason] of [
    ["/etc/passwd", /not absolute/],
    ["../.env", /`\.\.` segments/],
    [".git/config", /inside \.git/],
    [".autopilot/attachments/a", /inside \.autopilot/],
  ] as const) {
    const refused = await f.saveFile("repo_1", bad);
    assert.equal(refused.ok, false, bad);
    assert.match(refused.error ?? "", reason);
  }
  assert.match((await f.saveFile("repo_1", ".env", "x", { sha256: "nope".repeat(16) })).error ?? "", /SHA-256/);
  assert.match((await f.saveFile("repo_1", ".env", "x", { projectId: "proj_other" })).error ?? "", /does not belong to this project/);
  assert.throws(() => parseCommand({ type: "project.vault.file.save", payload: { projectId: "proj_1", repoId: "repo_1", path: ".env", ciphertext: { v: 1, alg: "xchacha20poly1305-ietf", nonce: "n", ciphertext: "c" }, size: PROJECT_VAULT_MAX_FILE_BYTES + 1, sha256: SHA, mode: 0o600 } }));

  const saved = await f.saveFile("repo_1", ".env");
  assert.equal(saved.ok, true, saved.error);
  const file = saved.result?.file as Row;
  assert.deepEqual(
    [file.repoName, file.path, file.size, file.mode, file.sourceMachineId, file.sourceComputer],
    ["repo_1", ".env", 25, 0o600, MAC, "Studio"],
  );
  const row = await f.db.one<Row>(`select ciphertext::text as text from project_vault_files where id = $1`, [file.id]);
  assert.doesNotMatch(row!.text, /super-secret-value/);
  assert.doesNotMatch(JSON.stringify(saved), /super-secret-value|nonce/);

  const replaced = await f.saveFile("repo_1", ".env", "TOKEN=another-secret-value\n", { mode: 0o640 });
  assert.equal((replaced.result?.file as Row).id, file.id);
  assert.equal((replaced.result?.file as Row).mode, 0o640);
  assert.equal((await f.saveFile("repo_2", "apps/web/.env.local")).ok, true);

  const view = await getProjectVault(f.db, "proj_1");
  assert.deepEqual(view.files.map((entry) => [entry.repoId, entry.path]), [["repo_1", ".env"], ["repo_2", "apps/web/.env.local"]]);
  assert.doesNotMatch(JSON.stringify(view), /ciphertext/);

  const other = await f.run("project.vault.file.remove", { projectId: "proj_other", fileId: file.id });
  assert.equal(other.ok, false);
  const removed = await f.run("project.vault.file.remove", { projectId: "proj_1", fileId: file.id });
  assert.equal(removed.ok, true, removed.error);
  assert.deepEqual(
    (await audit(f.db)).map((entry) => [entry.action, entry.subject_label, entry.detail.path ?? null]),
    [
      ["project_vault.create", "Project vault", null],
      ["project_vault.file.save", "repo_1 · .env", ".env"],
      ["project_vault.file.replace", "repo_1 · .env", ".env"],
      ["project_vault.file.save", "repo_2 · apps/web/.env.local", "apps/web/.env.local"],
      ["project_vault.file.remove", "repo_1 · .env", ".env"],
    ],
  );
  assert.doesNotMatch(JSON.stringify(await audit(f.db)), /secret-value/);

  await f.run("project.removeRepository", { projectId: "proj_1", repoId: "repo_2" });
  assert.equal((await f.db.rows(`select 1 from project_vault_files`)).length, 0, "a removed repository takes its vault files with it");
});

test("a repository's vault is capped in files and in bytes, and a replacement counts once", async (t) => {
  const f = await fixture(t);
  await f.createVault();
  const big = "x".repeat(PROJECT_VAULT_MAX_FILE_BYTES);
  const fits = Math.floor(PROJECT_VAULT_MAX_TOTAL_BYTES / PROJECT_VAULT_MAX_FILE_BYTES);
  const ciphertext = JSON.stringify(await encryptProjectVaultFile(f.vaultKey, Buffer.from("x"), { projectId: "proj_1", repoId: "repo_1", path: "seed" }));
  const seed = (index: number, size: number) =>
    f.db.rows(
      `insert into project_vault_files (id, project_id, repo_id, rel_path, vault_id, ciphertext, size, sha256, mode)
       values ($1,'proj_1','repo_1',$2,'vault_install',$3::jsonb,$4,$5,384)`,
      [`pvf_seed_${index}`, `seed/${index}.env`, ciphertext, size, SHA],
    );
  for (let index = 0; index < fits - 1; index += 1) await seed(index, PROJECT_VAULT_MAX_FILE_BYTES);
  assert.equal((await f.saveFile("repo_1", "last.env", big)).ok, true);
  assert.equal((await f.saveFile("repo_1", "last.env", big)).ok, true, "replacing a file does not count it twice");
  assert.match((await f.saveFile("repo_1", "over.env", "x")).error ?? "", /at most 4 MB in total/);
  assert.equal((await f.saveFile("repo_2", ".env", "x")).ok, true, "the cap is per repository");

  await f.db.rows(`delete from project_vault_files where repo_id = 'repo_1'`);
  for (let index = 0; index < PROJECT_VAULT_MAX_FILES; index += 1) await seed(index, 1);
  assert.match((await f.saveFile("repo_1", "one-more.env", "x")).error ?? "", /at most 200 files/);
  assert.equal((await f.saveFile("repo_1", "seed/0.env", "y")).ok, true);
});

test("a vault rotation must re-encrypt every project vault file", async (t) => {
  const f = await fixture(t);
  await f.createVault();
  assert.equal((await f.saveFile("repo_1", ".env")).ok, true);
  assert.equal((await f.saveFile("repo_2", "config/key.pem", "-----BEGIN KEY-----\n")).ok, true);

  const rotation = await getVaultRotation(f.db);
  assert.deepEqual(
    rotation.projectFiles.map((file) => [file.projectId, file.repoId, file.path]),
    (await listRotationProjectFiles(f.db)).map((file) => [file.projectId, file.repoId, file.path]),
  );
  assert.equal(rotation.projectFiles.length, 2);

  const nextKey = await createVaultKey();
  const base = {
    recoveryWrap: await wrapVaultKeyForRecovery(nextKey, await createRecoveryKey()),
    recipients: [{ kind: "runtime", id: "rt_1", fingerprint: f.fingerprint, envelope: await sealVaultKeyForRecipient(nextKey, f.publicKey) }],
    credentials: [],
  };
  const rotated = await Promise.all(
    rotation.projectFiles.map(async (file) => ({
      id: file.id,
      ciphertext: await encryptProjectVaultFile(nextKey, await decryptProjectVaultFile(f.vaultKey, file.ciphertext, file), file),
    })),
  );
  const before = await f.db.rows<Row>(`select id, ciphertext::text as text from project_vault_files order by id`);
  for (const [projectFiles, reason] of [
    [undefined, /missing the project vault files/],
    [rotated.slice(1), /missing project vault file /],
    [[...rotated, { id: "pvf_ghost", ciphertext: rotated[0]!.ciphertext }], /unknown project vault file pvf_ghost/],
    [[rotated[0], rotated[0]], /duplicate rotated project vault file/],
    [[rotated[0], { id: rotated[1]!.id, ciphertext: { v: 1 } }], /not a valid ciphertext envelope/],
  ] as const) {
    const refused = await rotateVault(f.db, { ...base, projectFiles });
    assert.equal(refused.ok, false);
    if (!refused.ok) assert.match(refused.error, reason);
  }
  assert.deepEqual(await f.db.rows<Row>(`select id, ciphertext::text as text from project_vault_files order by id`), before);

  const done = await f.run("harness.vault.rotate", { ...base, projectFiles: rotated });
  assert.equal(done.ok, true, done.error);
  for (const file of (await getVaultRotation(f.db)).projectFiles) {
    await assert.rejects(decryptProjectVaultFile(f.vaultKey, file.ciphertext, file), "the old key no longer opens it");
    assert.ok((await decryptProjectVaultFile(nextKey, file.ciphertext, file)).length > 0);
  }
  const entry = await f.db.one<Row>(`select detail from settings_audit where action = 'vault.rotate'`);
  assert.equal(entry?.detail.projectFiles, 2);
});

test("a lease carries the workstream repository's vault files, only to a computer that can open the vault", async (t) => {
  const f = await fixture(t);
  await f.createVault();
  assert.equal((await f.saveFile("repo_1", ".env")).ok, true);
  assert.equal((await f.saveFile("repo_1", "apps/web/.env.local", "A=1\n", { mode: 0o644 })).ok, true);
  assert.equal((await f.saveFile("repo_2", ".env", "OTHER=1\n")).ok, true);
  const created = await f.createTask();

  await f.db.rows(`delete from credential_vault_recipients`);
  assert.equal(await f.claim(), null, "a runtime the vault is not wrapped for is not sent the run");
  const waiting = await f.db.one<Row>(`select status, waiting from runs where id = $1`, [created.runId]);
  assert.deepEqual([waiting?.status, waiting?.waiting], ["queued", PROJECT_VAULT_WAIT]);

  await f.createVault();
  const lease = (await f.claim())!;
  assert.equal(lease.runId, created.runId);
  assert.deepEqual(
    lease.projectFiles?.map((file) => [file.projectId, file.repoId, file.path, file.mode, file.sha256]),
    [
      ["proj_1", "repo_1", ".env", 0o600, SHA],
      ["proj_1", "repo_1", "apps/web/.env.local", 0o644, SHA],
    ],
  );
  const opened = await decryptProjectVaultFile(f.vaultKey, lease.projectFiles![0]!.ciphertext, lease.projectFiles![0]!);
  assert.equal(Buffer.from(opened).toString(), "TOKEN=super-secret-value\n");
  await assert.rejects(
    decryptProjectVaultFile(f.vaultKey, lease.projectFiles![0]!.ciphertext, { ...lease.projectFiles![0]!, path: "apps/web/.env.local" }),
    "a ciphertext does not open under another path",
  );
  assert.doesNotMatch(JSON.stringify(lease), /super-secret-value/);
  assert.equal((await f.db.one<Row>(`select waiting from runs where id = $1`, [created.runId]))?.waiting, null);
  assert.deepEqual(f.used, []);

  const plain = await f.createTask("repo_2");
  await f.db.rows(`delete from project_vault_files where repo_id = 'repo_2'`);
  const without = (await f.claim())!;
  assert.equal(without.runId, plain.runId);
  assert.equal("projectFiles" in without, false, "a repository with no vault files adds nothing to the lease");
});

test("a worker on the control plane's disk is never sent vault files", async (t) => {
  const f = await fixture(t, { benignGit: true });
  await f.createVault();
  assert.equal((await f.saveFile("repo_1", ".env")).ok, true);
  const created = await f.createTask();
  await f.db.rows(`update workstreams set workspace_mode = 'mirror', repo_ready = true where id = $1`, [created.workstreamId]);
  await f.db.rows(`delete from credential_vault_recipients`);

  const lease = (await f.claim({ transport: "shared" }))!;
  assert.equal(lease.runId, created.runId);
  assert.equal(lease.git, undefined);
  assert.equal("projectFiles" in lease, false);
});

test("the checkout's path is offered as a seed only to a worker on the same computer", async (t) => {
  const f = await fixture(t);
  await f.run("project.repository.linkCheckout", { projectId: "proj_1", repoId: "repo_1", localCheckout: { path: "/Users/me/code/app", machineId: MAC } });
  await f.run("project.repository.linkCheckout", { projectId: "proj_1", repoId: "repo_1", localCheckout: { path: "/home/other/app", machineId: "linux-2" } });
  await f.run("project.repository.linkCheckout", { projectId: "proj_1", repoId: "repo_2", localCheckout: { path: "/home/other/second", machineId: "linux-2" } });

  await f.createTask();
  const same = (await f.claim())!;
  assert.equal(same.git?.localSeed, "/Users/me/code/app");

  await f.createTask("repo_2");
  const elsewhere = (await f.claim())!;
  assert.equal(elsewhere.git?.repoId, "repo_2");
  assert.equal("localSeed" in elsewhere.git!, false);
  assert.deepEqual(f.used, [], "the control plane never opens a checkout's path");
});

test("a private repository is created for a checkout and its push credential is sealed to the asking device", async (t) => {
  const f = await fixture(t);
  const deviceSecret = randomBytes(32).toString("base64url");
  const registered = await registerClientDevice(f.db, { name: "MacBook", machineId: MAC, publicKey: await sealedBoxPublicKey(deviceSecret) });
  assert.equal(registered.ok, true);
  if (!registered.ok) return;
  const deviceId = registered.device.id;

  const pending = await f.run("forge.repository.create", { forge: "fake-forge", name: "home-network", deviceId });
  assert.equal(pending.ok, true, pending.error);
  assert.equal(pending.result?.access, null, "a device that is not approved is handed no credential");

  await approveClientDevice(f.db, deviceId);
  const created = await f.run("forge.repository.create", { forge: "fake-forge", owner: "acme", name: "home-network", deviceId });
  assert.equal(created.ok, true, created.error);
  const repository = created.result?.repository as Row;
  assert.deepEqual([repository.fullName, repository.private, repository.remoteUrl], ["acme/home-network", true, "https://forge.example/acme/home-network.git"]);
  assert.deepEqual(f.forge.created.at(-1), { owner: "acme", name: "home-network", visibility: "private" });
  assert.deepEqual(await openForgeGitAccess(created.result?.access as any, deviceSecret), { env: { FAKE_FORGE_TOKEN: "tok-123" }, config: [] });
  assert.doesNotMatch(JSON.stringify(created), /tok-123/);
  await assert.rejects(openForgeGitAccess(created.result?.access as any, f.secretKey));

  for (const other of [{ deviceId: "cdev_unknown" }, {}]) {
    const result = await f.run("forge.repository.create", { forge: "fake-forge", name: "x", ...other });
    assert.equal(result.result?.access, null);
  }
  assert.equal((await f.db.rows(`select 1 from repos where name = 'home-network'`)).length, 0, "nothing is linked to a project yet");

  f.forge.state.refuse = new RepositoryCatalogError("refused", "name already exists on this account");
  const refused = await f.run("forge.repository.create", { forge: "fake-forge", name: "home-network", deviceId });
  assert.deepEqual([refused.ok, refused.error], [false, "The repository was not created: name already exists on this account"]);
  const unknown = await f.run("forge.repository.create", { forge: "nowhere", name: "x" });
  assert.deepEqual([unknown.ok, unknown.error], [false, 'The forge "nowhere" cannot create repositories here.']);
});

test("the owners a repository can be created under are listed per forge, with the forge's reason when it cannot say", async (t) => {
  const f = await fixture(t);
  assert.deepEqual(await repositoryOwners(), {
    forges: [{ forge: "fake-forge", label: "Fake forge", owners: ["me", "acme"], error: null }],
  });
  f.forge.state.owners = new RepositoryCatalogError("no_connection", "Connect GitHub before choosing or creating a repository.");
  assert.deepEqual(await repositoryOwners(), {
    forges: [{ forge: "fake-forge", label: "Fake forge", owners: [], error: "Connect GitHub before choosing or creating a repository." }],
  });
});

test("the vault and owners routes need the operator and answer with metadata only", async (t) => {
  const f = await fixture(t);
  await f.createVault();
  await f.run("project.repository.linkCheckout", {
    projectId: "proj_1",
    repoId: "repo_1",
    localCheckout: { path: "/Users/me/checkout", machineId: MAC },
  });
  assert.equal((await f.saveFile("repo_1", ".env")).ok, true);

  const token = "o".repeat(32);
  const app = Fastify({ logger: false });
  t.after(() => app.close());
  registerAuth(app, { apiToken: token, workerToken: "w".repeat(32) });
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
  const get = (url: string, authorized = true) =>
    app.inject({ method: "GET", url, headers: authorized ? { authorization: `Bearer ${token}` } : {} });

  for (const url of ["/api/projects/proj_1/vault", "/api/forges/repository-owners"]) {
    assert.equal((await get(url, false)).statusCode, 401, url);
  }

  const vault = await get("/api/projects/proj_1/vault");
  assert.equal(vault.statusCode, 200);
  const body = vault.json().vault;
  assert.deepEqual(
    body.files.map((file: Row) => [file.repoId, file.path, file.size, file.mode, file.sourceComputer]),
    [["repo_1", ".env", 25, 0o600, "Studio"]],
  );
  assert.deepEqual(body.checkouts, [
    { repoId: "repo_1", machineId: MAC, computerName: "Studio", path: "/Users/me/checkout" },
  ]);
  assert.equal(vault.body.includes("ciphertext"), false);
  assert.equal((await get("/api/projects/proj_missing/vault")).statusCode, 404);

  const owners = await get("/api/forges/repository-owners");
  assert.equal(owners.statusCode, 200);
  assert.deepEqual(owners.json(), await repositoryOwners());
  assert.equal(owners.json().forges.length, 1);
});
