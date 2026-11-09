import { execFile, execFileSync } from "node:child_process";
import { constants } from "node:fs";
import {
  access,
  chmod,
  copyFile,
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  readlink,
  realpath,
  rm,
  stat,
  symlink,
  writeFile,
} from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import type { DetectedSandbox } from "@autopilot/contracts";
import type { AdapterContext } from "./adapters/types";
import { spawnGrouped, terminateProcessGroup } from "./process-group";

/**
 * NVIDIA OpenShell integration.
 *
 * The problem this solves: every harness ships its own sandbox, and those
 * sandboxes are frequently the reason tool use fails. Codex's `workspace-write`
 * and DSH's permission mode both depend on kernel facilities that are absent or
 * blocked on ordinary developer machines, so an agent that needs `bash` dies
 * before it can do any work.
 *
 * OpenShell moves the boundary outside the agent: the harness runs as an
 * unprivileged process inside a Landlock/seccomp sandbox with a default-deny
 * network, and the harness itself can run with its internal sandbox disabled.
 * The agent gets a real shell; the machine still gets an enforced boundary.
 *
 * The CLI is the integration surface. A run is:
 *   create (detached, no-keep) -> upload worktree -> exec harness -> download -> delete
 * The platform still owns the commit: only the working tree is synced back, and
 * the host's `.git` is never overwritten.
 */

const PROBE_TIMEOUT_MS = 8_000;
const CLI_TIMEOUT_MS = 120_000;
const CREATE_TIMEOUT_MS = 15 * 60_000;
const TRANSFER_TIMEOUT_MS = 10 * 60_000;
const DELETE_TIMEOUT_MS = 60_000;
const CACHE_TTL_MS = 30_000;
const VERSION_RE = /\b(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)\b/;

const DEFAULT_HOSTS = [
  // Model APIs.
  "api.anthropic.com",
  "console.anthropic.com",
  "api.openai.com",
  "auth.openai.com",
  "chatgpt.com",
  "api.deepseek.com",
  "openrouter.ai",
  "generativelanguage.googleapis.com",
  "api.x.ai",
  "api.mistral.ai",
  "api.groq.com",
  "api.together.xyz",
  "huggingface.co",
  "cdn-lfs.huggingface.co",
  // Source hosting.
  "github.com",
  "api.github.com",
  "codeload.github.com",
  "objects.githubusercontent.com",
  "github-releases.githubusercontent.com",
  "raw.githubusercontent.com",
  // Package registries.
  "registry.npmjs.org",
  "registry.yarnpkg.com",
  "pypi.org",
  "files.pythonhosted.org",
  "proxy.golang.org",
  "sum.golang.org",
  "index.crates.io",
  "static.crates.io",
  "rubygems.org",
  "deb.debian.org",
  "archive.ubuntu.com",
  "security.ubuntu.com",
];

// The uploaded tree and the working directory used by every harness. Creating
// it before upload (in the sandbox's main process) makes the merge semantics
// deterministic: uploads into an existing directory extract its contents there.
const SANDBOX_WORKDIR = "/sandbox/workspace";
// A writable home inside the sandbox for harness state. It lives in /tmp, not
// in the uploaded worktree, so it cannot accidentally be synced back or
// committed with the repository.
const SANDBOX_HOME = "/tmp/autopilot-home";

let cache: { at: number; sandbox: DetectedSandbox } | null = null;
let verifiedBinary: string | null = null;
const activeSandboxes = new Set<string>();

export interface SandboxRunOptions {
  binary: string;
  args: string[];
  cwd: string;
  env: NodeJS.ProcessEnv;
  signal: AbortSignal;
  timeoutMs?: number;
  onLine?: (line: string) => void;
  onStderr?: (chunk: string) => void;
}

export interface SandboxRunResult {
  code: number;
  stderr: string;
  timedOut: boolean;
  aborted: boolean;
}

function nowIso(): string {
  return new Date().toISOString();
}

function executable(file: string): Promise<boolean> {
  return access(file, constants.X_OK)
    .then(() => true)
    .catch(() => false);
}

/** Every install of a binary, in PATH precedence order (mirrors harness detection). */
async function whichAll(binary: string): Promise<string[]> {
  if (binary.includes(path.sep)) return (await executable(binary)) ? [binary] : [];

  const dirs = (process.env.PATH ?? "").split(path.delimiter).filter(Boolean);
  const extra = [
    path.dirname(process.execPath),
    "/opt/homebrew/bin",
    "/usr/local/bin",
    // The installer can use the OpenShell snap on Linux; /snap/bin is not in
    // every service's PATH, so probe it explicitly the way the harness
    // catalogue probes bundled CLI locations.
    "/snap/bin",
    path.join(process.env.HOME ?? "", ".local/bin"),
    path.join(process.env.HOME ?? "", ".cargo/bin"),
  ];

  const found: string[] = [];
  const seen = new Set<string>();
  for (const dir of [...dirs, ...extra]) {
    const candidate = path.join(dir, binary);
    if (!(await executable(candidate))) continue;
    const real = await realpathSafe(candidate);
    if (seen.has(real)) continue;
    seen.add(real);
    found.push(candidate);
  }
  return found;
}

async function realpathSafe(file: string): Promise<string> {
  try {
    return await realpath(file);
  } catch {
    return file;
  }
}

function probe(binary: string, args: string[], timeout = PROBE_TIMEOUT_MS): Promise<{
  code: number;
  stdout: string;
  stderr: string;
}> {
  return new Promise((resolve) => {
    execFile(
      binary,
      args,
      { timeout, killSignal: "SIGKILL", env: { ...process.env, NO_COLOR: "1", CI: "1" }, maxBuffer: 4 * 1024 * 1024 },
      (err, stdout, stderr) => {
        const raw = err ? Number((err as NodeJS.ErrnoException & { code?: number | string }).code ?? 1) : 0;
        resolve({
          code: Number.isNaN(raw) ? 1 : raw,
          stdout: String(stdout ?? ""),
          stderr: String(stderr ?? "") + (err && !String(stderr ?? "").trim() ? `\n${err.message}` : ""),
        });
      },
    );
  });
}

function firstLine(text: string): string | null {
  const line = text
    .replace(/\u001b\[[0-9;]*m/g, "")
    .split("\n")
    .map((part) => part.trim())
    .find(Boolean);
  return line ? line.slice(0, 300) : null;
}

/**
 * Is there a usable OpenShell CLI *and gateway* on this machine?
 *
 * `openshell --version` only proves the CLI is installed. A CLI with no gateway
 * cannot create a sandbox, so it is reported `broken` rather than `ready` — the
 * same rule harness detection uses for a binary that cannot start.
 */
export async function detectOpenShell(force = false): Promise<DetectedSandbox> {
  if (!force && cache && Date.now() - cache.at < CACHE_TTL_MS) return cache.sandbox;

  const base: DetectedSandbox = {
    id: "openshell",
    name: "NVIDIA OpenShell",
    installed: false,
    status: "missing",
    path: null,
    version: null,
    gateway: null,
    detail: "not on PATH",
    homepage: "https://github.com/NVIDIA/OpenShell",
    checkedAt: nowIso(),
  };

  const override = process.env.AUTOPILOT_OPENSHELL_BIN;
  let candidates: string[] = [];
  if (override) {
    if (await executable(override)) candidates = [override];
  } else {
    candidates = await whichAll("openshell");
  }
  if (candidates.length === 0) {
    cache = { at: Date.now(), sandbox: base };
    return base;
  }

  const binary = candidates[0];
  const versionProbe = await probe(binary, ["--version"]);
  if (versionProbe.code !== 0) {
    const detail = firstLine(versionProbe.stderr || versionProbe.stdout) ?? `exit ${versionProbe.code}`;
    const broken: DetectedSandbox = {
      ...base,
      installed: true,
      status: "broken",
      path: binary,
      detail: `installed but could not start: ${detail}`,
    };
    verifiedBinary = null;
    cache = { at: Date.now(), sandbox: broken };
    return broken;
  }

  const version = VERSION_RE.exec(`${versionProbe.stdout}\n${versionProbe.stderr}`)?.[1] ?? null;
  const statusProbe = await probe(binary, ["status"], PROBE_TIMEOUT_MS);
  const statusText = `${statusProbe.stdout}\n${statusProbe.stderr}`;
  const gateway = firstLine(statusText);
  const gatewayLooksDown = /no gateway|no (active|selected|reachable) gateway|not (running|reachable|connected)|unreachable/i.test(
    statusText,
  );

  if (statusProbe.code !== 0 || gatewayLooksDown) {
    const detail = gateway ?? `openshell status exited ${statusProbe.code}`;
    const broken: DetectedSandbox = {
      ...base,
      installed: true,
      status: "broken",
      path: binary,
      version,
      gateway,
      detail: `gateway unavailable: ${detail}`,
    };
    verifiedBinary = null;
    cache = { at: Date.now(), sandbox: broken };
    return broken;
  }

  const ready: DetectedSandbox = {
    ...base,
    installed: true,
    status: "ready",
    path: binary,
    version,
    gateway,
    detail: version ? `v${version}` : "ready",
  };
  verifiedBinary = binary;
  cache = { at: Date.now(), sandbox: ready };
  return ready;
}

/** The executable detection proved works; adapters must not resolve it through PATH again. */
export function openShellBinary(): string {
  const override = process.env.AUTOPILOT_OPENSHELL_BIN;
  if (override) return override;
  return verifiedBinary ?? "openshell";
}

/** Cheap change signature so the runtime only re-registers when something moved. */
export function sandboxSignature(sandbox: DetectedSandbox | null): string {
  return sandbox ? `${sandbox.status}:${sandbox.version ?? ""}:${sandbox.path ?? ""}` : "none";
}

function settingText(ctx: AdapterContext, key: string): string | undefined {
  const value = ctx.profile?.settings?.[key];
  if (value === undefined || value === null) return undefined;
  const text = String(value).trim();
  return text || undefined;
}

function settingFlag(ctx: AdapterContext, key: string): boolean {
  const value = ctx.profile?.settings?.[key];
  return value === true || value === "true" || value === 1 || value === "1";
}

/** Enabled per harness profile, or fleet-wide through the environment. */
export function openshellEnabled(ctx: AdapterContext): boolean {
  if (settingFlag(ctx, "openshell")) return true;
  return /^(1|true|yes|on)$/i.test(process.env.AUTOPILOT_OPENSHELL ?? "");
}

function sandboxImage(ctx: AdapterContext): string {
  const image = settingText(ctx, "openshellImage") ?? process.env.AUTOPILOT_OPENSHELL_IMAGE;
  if (!image) {
    throw new Error(
      "OpenShell is enabled but no sandbox image is configured. Set the profile's \"OpenShell image\" " +
        "setting (or AUTOPILOT_OPENSHELL_IMAGE) to an OCI image that contains this harness and its tools.",
    );
  }
  return image;
}

function yamlHost(host: string): string | null {
  const clean = host.trim();
  if (!clean || !/^[A-Za-z0-9*._-]+$/.test(clean)) return null;
  return clean;
}

/**
 * Build the policy used for one run.
 *
 * OpenShell's default policy denies all network access, which is correct for a
 * generic agent but useless for a coding harness: it cannot reach its model or
 * its package registry. The generated policy therefore allows a small,
 * explicit set of model/source/registry hosts. Anything else is a deliberate
 * profile setting or a checked-in policy file, not a silent "allow all".
 */
async function policyFor(ctx: AdapterContext): Promise<string> {
  const explicit = settingText(ctx, "openshellPolicy") ?? process.env.AUTOPILOT_OPENSHELL_POLICY;
  if (explicit) {
    const file = path.isAbsolute(explicit) ? explicit : path.join(ctx.worktree, explicit);
    return readFile(file, "utf8");
  }

  const extra = (settingText(ctx, "openshellAllowHosts") ?? process.env.AUTOPILOT_OPENSHELL_ALLOW_HOSTS ?? "")
    .split(",")
    .map(yamlHost)
    .filter((host): host is string => Boolean(host));

  const hosts = Array.from(new Set([...DEFAULT_HOSTS, ...extra])).sort();
  const endpoints = hosts.map((host) => `      - host: ${host}\n        port: 443`).join("\n");

  const policy = [
    "# Generated by Autopilot for a single run. Override with the",
    "# profile's \"OpenShell policy file\" setting (or AUTOPILOT_OPENSHELL_POLICY).",
    "version: 1",
    "",
    "process:",
    '  run_as_user: "1000"',
    '  run_as_group: "1000"',
    "",
    "filesystem_policy:",
    "  include_workdir: true",
    "  read_only:",
    "    - /usr",
    "    - /lib",
    "    - /lib64",
    "    - /bin",
    "    - /sbin",
    "    - /etc",
    "    - /opt",
    "    - /app",
    "    - /workspace",
    "    - /proc",
    "    - /sys",
    "    - /dev/urandom",
    "    - /dev/random",
    "    - /dev/zero",
    "    - /dev/fd",
    "    - /dev/tty",
    "    - /dev/pts",
    "  read_write:",
    "    - /tmp",
    "    - /var/tmp",
    "    - /home",
    "    - /root",
    "    - /sandbox",
    "    - /dev/null",
    "    - /dev/shm",
    "",
    "landlock:",
    "  compatibility: best_effort",
    "",
    "network_policies:",
    "  autopilot_egress:",
    "    endpoints:",
    endpoints,
    "    binaries:",
    '      - path: "/**"',
    "",
  ].join("\n");

  return policy;
}

function sandboxName(runId: string): string {
  const slug = runId
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 40);
  return `autopilot-${slug || "run"}-${Math.random().toString(36).slice(2, 6)}`;
}

async function runCli(
  args: string[],
  options: { timeoutMs?: number; ignoreFailure?: boolean; env?: NodeJS.ProcessEnv } = {},
): Promise<{ code: number; stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    execFile(
      openShellBinary(),
      args,
      {
        timeout: options.timeoutMs ?? CLI_TIMEOUT_MS,
        killSignal: "SIGTERM",
        maxBuffer: 32 * 1024 * 1024,
        env: { ...process.env, NO_COLOR: "1", CI: "1", ...(options.env ?? {}) },
      },
      (err, stdout, stderr) => {
        const code = err ? Number((err as NodeJS.ErrnoException & { code?: number | string }).code ?? 1) : 0;
        const result = { code: Number.isNaN(code) ? 1 : code, stdout: String(stdout ?? ""), stderr: String(stderr ?? "") };
        if (result.code !== 0 && !options.ignoreFailure) {
          const detail = (result.stderr || result.stdout).split("\n").filter(Boolean).slice(-6).join("\n");
          reject(new Error(`openshell ${args.slice(0, 3).join(" ")} failed (${result.code}): ${detail || "no output"}`));
          return;
        }
        resolve(result);
      },
    );
  });
}

function spawnStreaming(binary: string, args: string[], options: {
  cwd: string;
  env: NodeJS.ProcessEnv;
  signal: AbortSignal;
  timeoutMs: number;
  onLine?: (line: string) => void;
  onStderr?: (chunk: string) => void;
}): Promise<SandboxRunResult> {
  return new Promise((resolve, reject) => {
    if (options.signal.aborted) {
      resolve({ code: 1, stderr: "cancelled by user", timedOut: false, aborted: true });
      return;
    }
    const child = spawnGrouped(binary, args, {
      cwd: options.cwd,
      env: options.env,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stderr = "";
    let buffer = "";
    let timedOut = false;
    let settled = false;
    let drainTimer: NodeJS.Timeout | null = null;
    let hardStopTimer: NodeJS.Timeout | null = null;

    const finish = (code: number | null) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (drainTimer) clearTimeout(drainTimer);
      if (hardStopTimer) clearTimeout(hardStopTimer);
      options.signal.removeEventListener("abort", abort);
      if (buffer.trim()) options.onLine?.(buffer);
      resolve({ code: code ?? 1, stderr, timedOut, aborted: options.signal.aborted });
    };

    const stop = () => {
      terminateProcessGroup(child);
      if (hardStopTimer) return;
      hardStopTimer = setTimeout(() => {
        child.stdout?.destroy();
        child.stderr?.destroy();
        finish(null);
      }, 5_000);
      hardStopTimer.unref?.();
    };

    const timer = setTimeout(() => {
      timedOut = true;
      stop();
    }, options.timeoutMs);

    const abort = () => stop();
    options.signal.addEventListener("abort", abort, { once: true });

    child.stdout?.on("data", (chunk: Buffer) => {
      buffer += chunk.toString("utf8");
      const lines = buffer.split("\n");
      buffer = lines.pop() ?? "";
      for (const line of lines) if (line.trim()) options.onLine?.(line);
    });
    child.stderr?.on("data", (chunk: Buffer) => {
      const text = chunk.toString("utf8");
      stderr += text;
      options.onStderr?.(text);
    });

    child.on("error", (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (drainTimer) clearTimeout(drainTimer);
      if (hardStopTimer) clearTimeout(hardStopTimer);
      options.signal.removeEventListener("abort", abort);
      reject(err);
    });
    // A local CLI helper can outlive `sandbox exec` and keep the pipes open.
    // Reap the group on exit and bound the time spent draining its output.
    child.on("exit", (code) => {
      terminateProcessGroup(child, 1_500);
      drainTimer = setTimeout(() => {
        child.stdout?.destroy();
        child.stderr?.destroy();
        finish(code);
      }, 3_000);
      drainTimer.unref?.();
    });
    child.on("close", (code) => finish(code));
  });
}

/* ------------------------------------------------------------------ */
/* Filesystem sync                                                     */
/* ------------------------------------------------------------------ */

async function copyFileInto(src: string, dest: string, mode?: number): Promise<void> {
  // Remove first: `copyFile` would otherwise follow an existing symlink at the
  // destination and write through to the host path it points at.
  await rm(dest, { recursive: true, force: true });
  await mkdir(path.dirname(dest), { recursive: true });
  await copyFile(src, dest);
  if (mode !== undefined) await chmod(dest, mode).catch(() => undefined);
}

/**
 * Copy the worktree into the sandbox upload directory.
 *
 * Symlinks are preserved when they stay inside the tree (node_modules, monorepo
 * packages) and dereferenced when they point outside it. The harness adapters
 * deliberately symlink credential files from the real home into the per-run
 * home; a dangling link inside the sandbox would lose the login, so those
 * become real files in the throwaway upload directory.
 */
async function copyTree(src: string, dest: string, root = src, dereferenceExternal = false): Promise<void> {
  const info = await lstat(src).catch(() => null);
  if (!info) return;

  if (info.isSymbolicLink()) {
    const link = await readlink(src);
    const target = path.resolve(path.dirname(src), link);
    const inside = target === root || target.startsWith(root + path.sep);
    // Repository symlinks stay symlinks: a checked-in link to ~/.ssh must not be
    // turned into an upload of the host's private key. Only the per-run harness
    // state directory opts into dereferencing, and only because its symlinks are
    // created by the adapters to carry credentials into the sandbox.
    if (inside || !dereferenceExternal) {
      await rm(dest, { recursive: true, force: true });
      await symlink(link, dest).catch(() => undefined);
      return;
    }
    const targetInfo = await stat(target).catch(() => null);
    if (!targetInfo) return;
    if (targetInfo.isDirectory()) {
      await copyTree(target, dest, target, true);
      return;
    }
    if (targetInfo.isFile()) {
      await copyFileInto(target, dest, targetInfo.mode);
    }
    return;
  }

  if (info.isDirectory()) {
    const current = await lstat(dest).catch(() => null);
    if (current && !current.isDirectory()) await rm(dest, { recursive: true, force: true });
    await mkdir(dest, { recursive: true });
    for (const entry of await readdir(src)) {
      await copyTree(path.join(src, entry), path.join(dest, entry), root, dereferenceExternal);
    }
    return;
  }

  if (info.isFile()) {
    await copyFileInto(src, dest, info.mode);
  }
}

/**
 * Make the uploaded tree a self-contained git repository.
 *
 * Autopilot runs agents in `git worktree` checkouts, so the worktree's `.git` is
 * a *file* pointing at the shared object store outside the worktree. Uploading
 * that pointer would leave the harness with a broken repository. Replace it
 * with a private repository, then carry the per-run harness state (credential
 * links, imported config, session homes) into `.git/autopilot` where the
 * adapters expect it.
 */
async function prepareSandboxRepo(upload: string, gitDir: string): Promise<void> {
  const dotGit = path.join(upload, ".git");
  const info = await lstat(dotGit).catch(() => null);

  if (!info || info.isFile()) {
    await rm(dotGit, { recursive: true, force: true });
    await runGit(["init", "-q"], upload);
    await runGit(["add", "-A"], upload).catch(() => undefined);
    await runGit(
      ["-c", "user.email=agent@localhost", "-c", "user.name=Autopilot", "commit", "-q", "-m", "autopilot sandbox baseline"],
      upload,
    ).catch(() => undefined);
  }

  const state = path.join(gitDir, "autopilot");
  const stateInfo = await stat(state).catch(() => null);
  if (stateInfo?.isDirectory()) {
    await copyTree(state, path.join(dotGit, "autopilot"), state, true);
  }
}

/**
 * Mirror the sandbox's working tree back onto the host worktree.
 *
 * `.git` is deliberately skipped: the platform owns the repository and the
 * commit. A harness may run git inside the sandbox, but those objects must not
 * overwrite the host's index or refs. Everything else is a true mirror, so a
 * file the agent deleted is deleted here too.
 */
async function syncTree(src: string, dest: string): Promise<void> {
  const entries = await readdir(src, { withFileTypes: true });
  const names = new Set(entries.map((entry) => entry.name));

  for (const entry of await readdir(dest, { withFileTypes: true })) {
    if (entry.name === ".git") continue;
    if (!names.has(entry.name)) await rm(path.join(dest, entry.name), { recursive: true, force: true });
  }

  for (const entry of entries) {
    if (entry.name === ".git") continue;
    await syncEntry(path.join(src, entry.name), path.join(dest, entry.name));
  }
}

async function syncEntry(src: string, dest: string): Promise<void> {
  const source = await lstat(src).catch(() => null);
  if (!source) return;
  const target = await lstat(dest).catch(() => null);

  if (source.isDirectory()) {
    if (!target || !target.isDirectory()) {
      await rm(dest, { recursive: true, force: true });
      await mkdir(dest, { recursive: true });
    }
    await syncTree(src, dest);
    return;
  }

  if (source.isSymbolicLink()) {
    if (target) await rm(dest, { recursive: true, force: true });
    await symlink(await readlink(src), dest).catch(() => undefined);
    return;
  }

  if (source.isFile()) {
    // Replace rather than write through: the destination could be a symlink or
    // a hard link, and neither should be allowed to mutate a host file outside
    // the worktree.
    await rm(dest, { recursive: true, force: true });
    await copyFile(src, dest);
    await chmod(dest, source.mode).catch(() => undefined);
  }
}

/* ------------------------------------------------------------------ */
/* Run                                                                 */
/* ------------------------------------------------------------------ */

function replaceAll(value: string, from: string, to: string): string {
  if (!from || from === "/") return value;
  return value.split(from).join(to);
}

function translatePath(value: string, ctx: AdapterContext, gitDir: string): string {
  let next = replaceAll(value, gitDir, `${SANDBOX_WORKDIR}/.git`);
  next = replaceAll(next, ctx.worktree, SANDBOX_WORKDIR);
  const home = process.env.HOME;
  if (home) {
    if (next === home) next = SANDBOX_HOME;
    else if (next.startsWith(home + path.sep)) next = `${SANDBOX_HOME}${next.slice(home.length)}`;
  }
  return next;
}

interface SandboxEnv {
  key: string;
  value: string;
  fromEnv: boolean;
}

function sandboxEnv(ctx: AdapterContext, env: NodeJS.ProcessEnv, gitDir: string): SandboxEnv[] {
  const values = new Map<string, SandboxEnv>();
  const put = (key: string, value: string | undefined) => {
    if (!value) return;
    values.set(key, {
      key,
      value,
      // Credentials must not appear in the CLI's argv. `--env-from` makes the
      // CLI read them from its own environment, which we populate below.
      fromEnv: /(API_KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL)/i.test(key) || value.includes("\n"),
    });
  };

  put("HOME", SANDBOX_HOME);
  put("USER", "sandbox");
  put("LOGNAME", "sandbox");
  put("TMPDIR", "/tmp");
  put("CI", env.CI ?? "1");
  put("NO_COLOR", env.NO_COLOR ?? "1");
  // The sandbox home is empty, so give git an identity for any in-sandbox
  // commits/diffs the harness makes. The platform still owns the final commit.
  put("GIT_AUTHOR_NAME", "Autopilot");
  put("GIT_AUTHOR_EMAIL", "agent@localhost");
  put("GIT_COMMITTER_NAME", "Autopilot");
  put("GIT_COMMITTER_EMAIL", "agent@localhost");
  for (const key of ["LANG", "LC_ALL", "LC_CTYPE", "TZ", "TERM", "NO_COLOR", "CI"]) {
    put(key, env[key]);
  }

  for (const [key, value] of Object.entries(env)) {
    if (!value || key.startsWith("OPENSHELL_")) continue;
    if (key === "HOME" || key === "PATH" || key === "TMPDIR") continue;
    const changed = value !== process.env[key];
    const interesting =
      changed || /(API_KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL|CONFIG|_HOME$|BASE_URL|MODEL|EFFORT|PROFILE)/i.test(key);
    if (!interesting) continue;
    put(key, translatePath(value, ctx, gitDir));
    if (values.size >= 120) break;
  }

  return Array.from(values.values());
}

async function locateDownloadedWorkspace(dir: string): Promise<string> {
  for (const name of ["workspace", "sandbox"]) {
    const candidate = path.join(dir, name);
    const info = await stat(candidate).catch(() => null);
    if (info?.isDirectory()) return candidate;
  }

  const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
  const directories = entries.filter((entry) => entry.isDirectory());
  if (directories.length === 1) return path.join(dir, directories[0].name);
  return dir;
}

/**
 * Run one harness command inside a fresh OpenShell sandbox.
 *
 * The contract is intentionally the same as the local `runHarness` helper:
 * newline-delimited stdout, a stderr tail, and the child's exit status. That is
 * what lets adapters switch backends without changing their event parsers.
 */
export async function runHarnessInOpenShell(
  ctx: AdapterContext,
  options: SandboxRunOptions,
): Promise<SandboxRunResult> {
  if (options.signal.aborted) throw new Error("cancelled by user");

  const sandbox = await detectOpenShell();
  if (sandbox.status !== "ready") {
    throw new Error(`OpenShell is enabled but not usable on this runtime: ${sandbox.detail}`);
  }

  const image = sandboxImage(ctx);
  const timeoutMs = options.timeoutMs ?? Number(process.env.AUTOPILOT_HARNESS_TIMEOUT_MS ?? 20 * 60 * 1000);
  const name = sandboxName(ctx.runId);
  const staging = await mkdtemp(path.join(os.tmpdir(), "autopilot-openshell-"));
  const upload = path.join(staging, "workspace");
  const download = path.join(staging, "download");
  activeSandboxes.add(name);

  const gitDir = await runGit(["rev-parse", "--absolute-git-dir"], ctx.worktree).catch(() => path.join(ctx.worktree, ".git"));

  let created = false;
  try {
    const policy = await policyFor(ctx);
    await copyTree(ctx.worktree, upload);
    await prepareSandboxRepo(upload, gitDir);
    await mkdir(download, { recursive: true });
    await writeFile(path.join(staging, "policy.yaml"), policy, "utf8");
    if (options.signal.aborted) throw new Error("cancelled by user");

    ctx.emit("run.progress", {
      message: `Creating OpenShell sandbox (${image})`,
    });

    const env = sandboxEnv(ctx, options.env, gitDir);
    const secretEnv: NodeJS.ProcessEnv = {};
    for (const entry of env) if (entry.fromEnv) secretEnv[entry.key] = entry.value;

    // Environment is set on the sandbox, not on `exec`: `sandbox exec` has no
    // `--env-from`, and putting a token in argv would leak it to every local
    // process. `create` supports both forms, and exec inherits the sandbox env.
    const create = [
      "sandbox",
      "create",
      "--name",
      name,
      "--from",
      image,
      "--policy",
      path.join(staging, "policy.yaml"),
      "--label",
      `autopilot.run=${replaceAll(ctx.runId, "_", "-")}`,
    ];
    for (const entry of env) {
      if (entry.fromEnv) create.push("--env-from", entry.key);
      else create.push("--env", `${entry.key}=${entry.value}`);
    }
    create.push(
      "--detach",
      "--no-keep",
      "--",
      "/bin/sh",
      "-c",
      "mkdir -p /sandbox/workspace /tmp/autopilot-home; while :; do sleep 3600; done",
    );

    // Attempt cleanup even if create fails halfway: deletion of a name that was
    // never created is an idempotent no-op, and a partially provisioned sandbox
    // would otherwise leak until `--no-keep` could reap it.
    created = true;
    await runCli(create, { timeoutMs: CREATE_TIMEOUT_MS, env: secretEnv });

    ctx.emit("run.progress", { message: "Uploading worktree to OpenShell (/sandbox/workspace)" });
    await runCli(
      ["sandbox", "upload", name, upload, SANDBOX_WORKDIR, "--no-git-ignore"],
      { timeoutMs: TRANSFER_TIMEOUT_MS },
    );
    if (options.signal.aborted) throw new Error("cancelled by user");

    const args = options.args.map((arg) => translatePath(arg, ctx, gitDir));
    const sandboxBinary = path.basename(options.binary);
    const command = [
      "sandbox",
      "exec",
      "-n",
      name,
      "--workdir",
      SANDBOX_WORKDIR,
      "--no-login-shell",
      "--timeout",
      String(Math.max(1, Math.ceil(timeoutMs / 1000))),
      "--",
      sandboxBinary,
      ...args,
    ];

    ctx.emit("run.progress", {
      message: `Running ${sandboxBinary} inside OpenShell (Landlock + default-deny egress)`,
    });

    const result = await spawnStreaming(openShellBinary(), command, {
      cwd: ctx.worktree,
      env: { ...process.env, ...secretEnv, NO_COLOR: "1", CI: "1" },
      signal: options.signal,
      timeoutMs,
      onLine: options.onLine,
      onStderr: options.onStderr,
    });

    let syncError: string | null = null;
    try {
      ctx.emit("run.progress", { message: "Downloading changes from OpenShell" });
      await runCli(["sandbox", "download", name, SANDBOX_WORKDIR, download], { timeoutMs: TRANSFER_TIMEOUT_MS });
      const downloaded = await locateDownloadedWorkspace(download);
      // A failed/partial transfer must not be mirrored over the host worktree.
      // The baseline `.git` is our sentinel that this is the tree we uploaded.
      const sentinel = await stat(path.join(downloaded, ".git")).catch(() => null);
      if (!sentinel?.isDirectory()) {
        throw new Error("OpenShell download did not contain the workspace repository; refusing to mirror it back");
      }
      await syncTree(downloaded, ctx.worktree);
      ctx.emit("run.progress", { message: "OpenShell changes synced back" });
    } catch (err) {
      syncError = err instanceof Error ? err.message : String(err);
      ctx.log(`openshell: could not sync changes back: ${syncError}`);
    }

    if (syncError && result.code === 0) {
      throw new Error(`OpenShell run finished but its changes could not be synced back: ${syncError}`);
    }
    return result;
  } finally {
    if (created) {
      const deleted = await runCli(["sandbox", "delete", name], {
        timeoutMs: DELETE_TIMEOUT_MS,
        ignoreFailure: true,
      }).catch(() => null);
      if (!deleted || deleted.code !== 0) ctx.log(`openshell: sandbox ${name} may need manual deletion`);
      else activeSandboxes.delete(name);
    } else {
      activeSandboxes.delete(name);
    }
    await rm(staging, { recursive: true, force: true }).catch(() => undefined);
  }
}

function runGit(args: string[], cwd: string): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile("git", args, { cwd, timeout: 60_000 }, (err, stdout) => {
      if (err) reject(err);
      else resolve(String(stdout ?? "").trim());
    });
  });
}

/**
 * `SIGINT` exits the worker immediately, so async `finally` blocks do not get a
 * chance to delete a sandbox. Reap synchronously on process exit; a sandbox left
 * behind would keep a container and its credentials around indefinitely.
 */
process.once("exit", () => {
  for (const name of activeSandboxes) {
    try {
      execFileSync(openShellBinary(), ["sandbox", "delete", name], {
        timeout: DELETE_TIMEOUT_MS,
        stdio: "ignore",
        env: { ...process.env, NO_COLOR: "1" },
      });
    } catch {
      /* Best effort; the operator can still delete it by name. */
    }
  }
});
