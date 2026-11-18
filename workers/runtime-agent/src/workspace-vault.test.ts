import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, realpathSync } from "node:fs";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  deriveWorkspacePassphrase,
  eraseWorkspace,
  GocryptfsDriver,
  SparsebundleDriver,
  openWorkspace,
  workspaceEncryptionMode,
  type VolumeDriver,
} from "./workspace-vault";

const KEY_A = Buffer.alloc(32, 1).toString("base64url");
const KEY_B = Buffer.alloc(32, 2).toString("base64url");

/**
 * A directory-backed driver: "ciphertext" is a directory holding the passphrase
 * check and the files, a mount is a copy-in/copy-out. It models what the real
 * drivers promise: a wrong passphrase cannot mount, and destroy removes it.
 */
class FakeDriver implements VolumeDriver {
  kind = "fake";
  mounted = new Map<string, string>();
  constructor(private isAvailable = true) {}
  async available() {
    return this.isAvailable;
  }
  exists(container: string) {
    return existsSync(path.join(container, "check"));
  }
  async create(container: string, passphrase: string) {
    await mkdir(path.join(container, "data"), { recursive: true });
    await writeFile(path.join(container, "check"), passphrase);
  }
  async mount(container: string, mountPoint: string, passphrase: string) {
    if ((await readFile(path.join(container, "check"), "utf8")) !== passphrase) throw new Error("wrong key");
    await mkdir(mountPoint, { recursive: true });
    this.mounted.set(mountPoint, container);
  }
  async unmount(mountPoint: string) {
    this.mounted.delete(mountPoint);
  }
  async destroy(container: string) {
    await rm(container, { recursive: true, force: true });
  }
}

async function dataDir(t: { after: (fn: () => Promise<void>) => void }) {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-workspace-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
}

test("the workspace key derives from the device key, deterministically and per key", () => {
  assert.equal(deriveWorkspacePassphrase(KEY_A), deriveWorkspacePassphrase(KEY_A));
  assert.notEqual(deriveWorkspacePassphrase(KEY_A), deriveWorkspacePassphrase(KEY_B));
  assert.notEqual(deriveWorkspacePassphrase(KEY_A), KEY_A);
  assert.throws(() => deriveWorkspacePassphrase(""));
});

test("the mode comes from the environment and rejects unknown values", () => {
  assert.equal(workspaceEncryptionMode({}), "auto");
  assert.equal(workspaceEncryptionMode({ AUTOPILOT_WORKSPACE_ENCRYPTION: "ON" }), "on");
  assert.throws(() => workspaceEncryptionMode({ AUTOPILOT_WORKSPACE_ENCRYPTION: "maybe" }));
});

test("a fresh worker is encrypted and reopens transparently with the same key", async (t) => {
  const dir = await dataDir(t);
  const driver = new FakeDriver();
  const first = await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver });
  assert.equal(first.encrypted, true);
  assert.equal(first.root, path.join(dir, "workspace"));
  await first.close();
  assert.equal(driver.mounted.size, 0);
  const again = await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver });
  assert.equal(again.encrypted, true);
});

test("a different device key cannot open the workspace and nothing falls back to plaintext", async (t) => {
  const dir = await dataDir(t);
  const driver = new FakeDriver();
  await (await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver })).close();
  await assert.rejects(openWorkspace({ dataDir: dir, secretKey: KEY_B, driver }), /unrecoverable[\s\S]*reset/);
  await assert.rejects(openWorkspace({ dataDir: dir, secretKey: KEY_B, driver, mode: "off" }), /will not bypass/);
});

test("reset after a lost key deletes the old data and starts a fresh workspace", async (t) => {
  const dir = await dataDir(t);
  const driver = new FakeDriver();
  await (await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver })).close();
  const reopened = await openWorkspace({ dataDir: dir, secretKey: KEY_B, driver, mode: "reset" });
  assert.equal(reopened.encrypted, true);
  await reopened.close();
  await openWorkspace({ dataDir: dir, secretKey: KEY_B, driver });
});

test("a revoked device's workspace is unmounted and deleted", async (t) => {
  const dir = await dataDir(t);
  const driver = new FakeDriver();
  await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver });
  await eraseWorkspace(dir, driver);
  assert.equal(driver.mounted.size, 0);
  assert.equal(driver.exists(path.join(dir, "workspace.vault")), false);
});

test("auto leaves an existing plaintext checkout alone; on migrates it, keeping worktrees valid", async (t) => {
  const dir = await dataDir(t);
  const bare = path.join(dir, "repos", "r1.git");
  const home = path.join(dir, "worktrees", "ws_1", "home");
  const g = (cwd: string, ...args: string[]) =>
    execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@t", ...args], { cwd, stdio: "pipe" });
  const seed = path.join(dir, "seed");
  await mkdir(seed);
  g(seed, "init", "-q", "-b", "main");
  await writeFile(path.join(seed, "a.txt"), "hello");
  g(seed, "add", ".");
  g(seed, "commit", "-qm", "one");
  await mkdir(path.dirname(bare), { recursive: true });
  g(dir, "clone", "-q", "--bare", seed, bare);
  await mkdir(path.dirname(home), { recursive: true });
  g(bare, "worktree", "add", "-q", "-b", "work", home, "main");
  await writeFile(path.join(home, "secret.env"), "TOKEN=1");
  await rm(seed, { recursive: true });

  const driver = new FakeDriver();
  const lines: string[] = [];
  const kept = await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver, log: (l) => lines.push(l) });
  assert.equal(kept.encrypted, false);
  assert.match(lines.join("\n"), /AUTOPILOT_WORKSPACE_ENCRYPTION=on/);

  const moved = await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver, mode: "on" });
  assert.equal(moved.encrypted, true);
  assert.equal(existsSync(path.join(dir, "repos")), false, "plaintext is removed after migration");
  const newHome = path.join(moved.root, "worktrees", "ws_1", "home");
  assert.equal(await readFile(path.join(newHome, "secret.env"), "utf8"), "TOKEN=1");
  assert.match(g(newHome, "status", "--short").toString(), /secret\.env/);
  const common = realpathSync(path.resolve(newHome, g(newHome, "rev-parse", "--git-common-dir").toString().trim()));
  assert.equal(common.startsWith(realpathSync(path.join(moved.root, "repos"))), true);
});

test("without a volume tool: auto stores plaintext with a warning, on fails, an existing volume fails", async (t) => {
  const dir = await dataDir(t);
  const lines: string[] = [];
  const none = new FakeDriver(false);
  const plain = await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver: none, log: (l) => lines.push(l) });
  assert.equal(plain.encrypted, false);
  assert.match(lines.join("\n"), /hdiutil/);
  await assert.rejects(openWorkspace({ dataDir: dir, secretKey: KEY_A, driver: none, mode: "on" }), /needs hdiutil/);
  const unsupported = await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver: null });
  assert.equal(unsupported.encrypted, false);

  const driver = new FakeDriver();
  await (await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver })).close();
  await assert.rejects(openWorkspace({ dataDir: dir, secretKey: KEY_A, driver: none }), /needs hdiutil/);
});

test("off is plaintext", async (t) => {
  const dir = await dataDir(t);
  const ws = await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver: new FakeDriver(), mode: "off" });
  assert.deepEqual([ws.encrypted, ws.root], [false, dir]);
});

// The real volume tools, where this machine has one (macOS: hdiutil, Linux: gocryptfs).
const real = process.platform === "darwin" ? new SparsebundleDriver() : process.platform === "linux" ? new GocryptfsDriver() : null;

test("a real encrypted volume holds files only for the right key", { skip: real === null }, async (t) => {
  const driver = real as VolumeDriver;
  if (!(await driver.available())) return t.skip(`${driver.kind} is not installed`);
  const dir = await dataDir(t);
  const ws = await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver });
  t.after(() => eraseWorkspace(dir, driver));
  assert.equal(ws.encrypted, true);
  await writeFile(path.join(ws.root, "secret.txt"), "TOKEN-IN-THE-CLEAR");
  await ws.close();
  assert.equal(existsSync(path.join(ws.root, "secret.txt")), false, "unmounted: nothing readable");
  await assert.rejects(openWorkspace({ dataDir: dir, secretKey: KEY_B, driver }), /unrecoverable/);
  const back = await openWorkspace({ dataDir: dir, secretKey: KEY_A, driver });
  assert.equal(await readFile(path.join(back.root, "secret.txt"), "utf8"), "TOKEN-IN-THE-CLEAR");
  await back.close();
});
