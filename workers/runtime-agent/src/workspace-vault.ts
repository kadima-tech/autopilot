/*
 * Worker workspaces encrypted at rest.
 *
 * Everything a worker checks out (bare repository caches, worktrees, run
 * artifacts, delivered credentials, scratch turns) lives under one encrypted
 * volume in the worker's data directory:
 *
 *   <dataDir>/workspace.vault   the ciphertext at rest (macOS: an AES-256
 *                               sparsebundle; Linux: a gocryptfs directory)
 *   <dataDir>/workspace         where it is mounted while the worker runs
 *
 * The volume passphrase is derived (HKDF-SHA256) from the runtime's own X25519
 * device key, the key the control plane approves and revokes (`identity.ts`).
 * There is no second key store: the device key already lives in the OS secure
 * store, so an approved worker unlocks transparently at start, and a machine
 * without that key reads nothing.
 *
 * Losing the device key loses the data: there is no recovery key for a
 * checkout. That is intended and cheap, because a checkout is a cache of the
 * forge or control plane. Recovery is `recoverLockedWorkspace` (explicit
 * `AUTOPILOT_WORKSPACE_ENCRYPTION=reset`): the unreadable volume is deleted,
 * a fresh one is created for the new key, and the worker re-clones. Work not
 * yet pushed from that machine is lost. See docs/worker-encryption.md.
 *
 * Revocation: when the control plane refuses this runtime, `eraseWorkspace`
 * unmounts and deletes the volume.
 */

import { hkdfSync } from "node:crypto";
import { existsSync } from "node:fs";
import { cp, mkdir, readdir, rm } from "node:fs/promises";
import path from "node:path";
import { git } from "./adapters/shared";
import { run as runCommand } from "./identity";

export const WORKSPACE_KEY_INFO = "autopilot.workspace.at-rest.v1";

/** The directories a checkout keeps under the data directory; migrated into the volume. */
export const WORKSPACE_DIRS = ["repos", "worktrees", "scratch"] as const;

export type WorkspaceEncryptionMode =
  /** Encrypt a fresh data directory; leave an existing plaintext one alone, with a warning. */
  | "auto"
  /** Encrypt always; move an existing plaintext checkout into the volume. Fails when it cannot. */
  | "on"
  /** Plaintext, the explicit opt-out. An existing volume is never silently bypassed. */
  | "off"
  /** Delete an unreadable volume (lost key) and start a fresh one. */
  | "reset";

export function workspaceEncryptionMode(env: NodeJS.ProcessEnv = process.env): WorkspaceEncryptionMode {
  const value = env.AUTOPILOT_WORKSPACE_ENCRYPTION?.trim().toLowerCase() || "auto";
  if (value === "auto" || value === "on" || value === "off" || value === "reset") return value;
  throw new Error(`unknown AUTOPILOT_WORKSPACE_ENCRYPTION=${value}; use auto, on, off or reset`);
}

/** The volume passphrase for a device key (raw X25519 secret, base64url). */
export function deriveWorkspacePassphrase(secretKey: string): string {
  if (!secretKey) throw new Error("no device key to derive the workspace key from");
  const raw = hkdfSync("sha256", Buffer.from(secretKey, "base64url"), Buffer.alloc(0), WORKSPACE_KEY_INFO, 32);
  return Buffer.from(raw).toString("base64url");
}

/** One encrypted-volume implementation. The passphrase is only ever passed on stdin. */
export interface VolumeDriver {
  readonly kind: string;
  available(): Promise<boolean>;
  /** Ciphertext at `container` already exists. */
  exists(container: string): boolean;
  create(container: string, passphrase: string): Promise<void>;
  /** Throws when the passphrase is wrong. */
  mount(container: string, mountPoint: string, passphrase: string): Promise<void>;
  unmount(mountPoint: string): Promise<void>;
  /** Delete the ciphertext. */
  destroy(container: string): Promise<void>;
}

/** macOS: an AES-256 encrypted APFS sparsebundle. */
export class SparsebundleDriver implements VolumeDriver {
  readonly kind = "sparsebundle";

  private bundle(container: string): string {
    return `${container}.sparsebundle`;
  }

  async available(): Promise<boolean> {
    return runCommand("hdiutil", ["help"]).then(
      () => true,
      () => false,
    );
  }

  exists(container: string): boolean {
    return existsSync(this.bundle(container));
  }

  async create(container: string, passphrase: string): Promise<void> {
    await runCommand(
      "hdiutil",
      ["create", "-size", "512g", "-type", "SPARSEBUNDLE", "-fs", "APFS", "-encryption", "AES-256", "-stdinpass", "-volname", "autopilot-workspace", "-nospotlight", this.bundle(container)],
      passphrase,
    );
  }

  async mount(container: string, mountPoint: string, passphrase: string): Promise<void> {
    await mkdir(mountPoint, { recursive: true });
    await runCommand("hdiutil", ["attach", "-stdinpass", "-nobrowse", "-noautoopen", "-mountpoint", mountPoint, this.bundle(container)], passphrase);
  }

  async unmount(mountPoint: string): Promise<void> {
    await runCommand("hdiutil", ["detach", "-force", mountPoint]);
  }

  async destroy(container: string): Promise<void> {
    await rm(this.bundle(container), { recursive: true, force: true });
  }
}

/** Linux: a gocryptfs (FUSE) directory. */
export class GocryptfsDriver implements VolumeDriver {
  readonly kind = "gocryptfs";

  async available(): Promise<boolean> {
    return runCommand("gocryptfs", ["--version"]).then(
      () => true,
      () => false,
    );
  }

  exists(container: string): boolean {
    return existsSync(path.join(container, "gocryptfs.conf"));
  }

  async create(container: string, passphrase: string): Promise<void> {
    await mkdir(container, { recursive: true, mode: 0o700 });
    await runCommand("gocryptfs", ["-init", "-q", container], passphrase);
  }

  async mount(container: string, mountPoint: string, passphrase: string): Promise<void> {
    await mkdir(mountPoint, { recursive: true, mode: 0o700 });
    await runCommand("gocryptfs", ["-q", container, mountPoint], passphrase);
  }

  async unmount(mountPoint: string): Promise<void> {
    await runCommand("fusermount", ["-u", mountPoint]).catch(() => runCommand("fusermount3", ["-u", mountPoint]));
  }

  async destroy(container: string): Promise<void> {
    await rm(container, { recursive: true, force: true });
  }
}

export function platformVolumeDriver(platform: NodeJS.Platform = process.platform): VolumeDriver | null {
  if (platform === "darwin") return new SparsebundleDriver();
  if (platform === "linux") return new GocryptfsDriver();
  return null;
}

export interface OpenWorkspace {
  /** The directory a worker keeps its checkouts under. */
  root: string;
  encrypted: boolean;
  /** Unmount; the ciphertext stays. */
  close(): Promise<void>;
}

export interface OpenWorkspaceOptions {
  dataDir: string;
  /** Raw X25519 secret key of the runtime identity. */
  secretKey: string;
  mode?: WorkspaceEncryptionMode;
  driver?: VolumeDriver | null;
  log?: (line: string) => void;
}

function containerPath(dataDir: string): string {
  return path.join(dataDir, "workspace.vault");
}

function mountPath(dataDir: string): string {
  return path.join(dataDir, "workspace");
}

async function hasPlaintextCheckouts(dataDir: string): Promise<boolean> {
  for (const name of WORKSPACE_DIRS) {
    const entries = await readdir(path.join(dataDir, name)).catch(() => []);
    if (entries.length > 0) return true;
  }
  return false;
}

/** Move the plaintext checkouts into the volume and repair the worktree links the move broke. */
export async function migrateIntoVolume(dataDir: string, root: string): Promise<void> {
  for (const name of WORKSPACE_DIRS) {
    const from = path.join(dataDir, name);
    if (!existsSync(from)) continue;
    await cp(from, path.join(root, name), { recursive: true, force: false, errorOnExist: false, verbatimSymlinks: true });
  }
  const repos = path.join(root, "repos");
  const worktrees = path.join(root, "worktrees");
  const homes = (await readdir(worktrees).catch(() => [])).map((id) => path.join(worktrees, id, "home")).filter((dir) => existsSync(dir));
  for (const repo of (await readdir(repos).catch(() => [])).filter((name) => name.endsWith(".git"))) {
    await git(path.join(repos, repo), "worktree", "repair", ...homes).catch(() => undefined);
  }
  // Only after the copy and the repair: remove the plaintext.
  for (const name of WORKSPACE_DIRS) await rm(path.join(dataDir, name), { recursive: true, force: true });
}

/**
 * Unlock (creating or migrating when needed) the encrypted workspace.
 *
 * Fails closed: an existing volume that cannot be unlocked never falls back to
 * plaintext, and `on` never falls back either. `auto` keeps an existing
 * plaintext checkout as it is, with a warning that names the opt-in.
 */
export async function openWorkspace(options: OpenWorkspaceOptions): Promise<OpenWorkspace> {
  const { dataDir, secretKey } = options;
  const mode = options.mode ?? "auto";
  const log = options.log ?? (() => undefined);
  const driver = options.driver === undefined ? platformVolumeDriver() : options.driver;
  const plain: OpenWorkspace = { root: dataDir, encrypted: false, close: async () => undefined };
  const container = driver ? containerPath(dataDir) : "";
  const volumeExists = driver ? driver.exists(container) : false;

  if (mode === "off") {
    if (volumeExists) {
      throw new Error(
        `an encrypted workspace exists in ${dataDir}; AUTOPILOT_WORKSPACE_ENCRYPTION=off will not bypass it. Remove it deliberately to go back to plaintext.`,
      );
    }
    log("workspace encryption is off: checkouts are stored unencrypted");
    return plain;
  }

  const legacy = !volumeExists && (await hasPlaintextCheckouts(dataDir));
  if (mode === "auto" && legacy) {
    log("this worker has unencrypted checkouts; set AUTOPILOT_WORKSPACE_ENCRYPTION=on to migrate them into an encrypted workspace");
    return plain;
  }
  if (!driver || !(await driver.available())) {
    if (mode === "auto" && !volumeExists) {
      log("no encrypted-volume tool is available (macOS: hdiutil; Linux: gocryptfs); checkouts are stored unencrypted");
      return plain;
    }
    throw new Error("an encrypted workspace needs hdiutil (macOS) or gocryptfs (Linux); install it or set AUTOPILOT_WORKSPACE_ENCRYPTION=off");
  }

  const passphrase = deriveWorkspacePassphrase(secretKey);
  const mountPoint = mountPath(dataDir);
  await mkdir(dataDir, { recursive: true });

  if (volumeExists) {
    try {
      await driver.mount(container, mountPoint, passphrase);
    } catch {
      if (mode !== "reset") {
        throw new Error(
          "the encrypted workspace cannot be unlocked with this device's key (the key was lost or replaced); the data is unrecoverable. " +
            "Start with AUTOPILOT_WORKSPACE_ENCRYPTION=reset to delete it and re-clone; unpushed work on this machine is lost.",
        );
      }
      log("resetting the encrypted workspace: its data is deleted and re-cloned");
      await driver.destroy(container);
      await driver.create(container, passphrase);
      await driver.mount(container, mountPoint, passphrase);
    }
  } else {
    await driver.create(container, passphrase);
    await driver.mount(container, mountPoint, passphrase);
    if (legacy) {
      log("migrating unencrypted checkouts into the encrypted workspace");
      await migrateIntoVolume(dataDir, mountPoint);
    }
  }
  log(`checkouts are encrypted at rest (${driver.kind}); unlocked with this device's key`);
  return { root: mountPoint, encrypted: true, close: () => driver.unmount(mountPoint) };
}

/** Revocation: unmount and delete the volume so the ciphertext is gone from this machine. */
export async function eraseWorkspace(dataDir: string, driver: VolumeDriver | null = platformVolumeDriver()): Promise<void> {
  if (!driver) return;
  await driver.unmount(mountPath(dataDir)).catch(() => undefined);
  await driver.destroy(containerPath(dataDir));
}
