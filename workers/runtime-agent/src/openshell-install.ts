import { execFile, spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { detectOpenShell } from "./openshell";

/**
 * Install NVIDIA OpenShell on the runtime host.
 *
 * The native app can already detect and use OpenShell, but until now the only
 * way to get it was to leave Autopilot and run the installer in a terminal.
 * Agents that need `bash` do not care that the fix is documented; the machine
 * either has a usable sandbox or it does not. This module closes that gap by
 * running the same official installer the documentation points at.
 *
 * It is deliberately not automatic: installing a system service is a user
 * action, never a side effect of a run or a probe. The control plane asks a
 * runtime to install only after someone presses the button.
 */

export const OPENSHELL_INSTALL_SCRIPT_URL =
  "https://raw.githubusercontent.com/NVIDIA/OpenShell/main/install.sh";

const INSTALL_TIMEOUT_MS = 15 * 60_000;
const MAX_OUTPUT = 64 * 1024;
const MAX_DETAIL = 2_000;

export interface OpenShellInstallOutcome {
  ok: boolean;
  detail: string;
}

export type OpenShellInstallRun = (
  scriptPath: string,
  env: NodeJS.ProcessEnv,
  timeoutMs: number,
  signal?: AbortSignal,
) => Promise<{ code: number; output: string; timedOut: boolean }>;

export interface OpenShellInstallOptions {
  platform?: NodeJS.Platform;
  arch?: string;
  signal?: AbortSignal;
  timeoutMs?: number;
  /** Test seams. Production uses the network download and a real `sh`. */
  download?: (url: string, signal?: AbortSignal) => Promise<string>;
  run?: OpenShellInstallRun;
}

/**
 * OpenShell publishes Linux (amd64/arm64) and Apple Silicon macOS builds.
 *
 * Rejecting unsupported hosts up front is better than downloading a script
 * that is guaranteed to fail halfway, and it gives the UI an exact reason.
 */
export function openshellPlatformSupport(
  platform: NodeJS.Platform = process.platform,
  arch: string = process.arch,
): OpenShellInstallOutcome {
  if (platform === "darwin") {
    if (arch === "arm64" || arch === "aarch64") return { ok: true, detail: "macOS on Apple Silicon" };
    return {
      ok: false,
      detail:
        "NVIDIA OpenShell publishes no Intel macOS build. Use a Linux host or an Apple Silicon Mac, " +
        "or point this runtime at a remote OpenShell gateway.",
    };
  }
  if (platform === "linux") {
    if (arch === "x64" || arch === "amd64" || arch === "arm64" || arch === "aarch64") {
      return { ok: true, detail: `Linux ${arch}` };
    }
    return {
      ok: false,
      detail: `NVIDIA OpenShell publishes no Linux build for ${arch}. Use an amd64 or arm64 host.`,
    };
  }
  return {
    ok: false,
    detail:
      `NVIDIA OpenShell is not supported on ${platform}. Install it on a Linux or Apple Silicon runtime, ` +
      "or point this runtime at a remote OpenShell gateway.",
  };
}

/**
 * The installer only needs the user's environment and toolchain. Passing the
 * runtime's whole environment would hand model API keys and tokens to a
 * downloaded shell script, so filter it to an explicit allowlist.
 */
export function sanitizeInstallEnv(env: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const safe: NodeJS.ProcessEnv = {};
  const exact = new Set([
    "HOME",
    "PATH",
    "SHELL",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LANGUAGE",
    "TERM",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "OPENSHELL_VERSION",
    "OPENSHELL_INSTALL_METHOD",
    "OPENSHELL_ACK_BREAKING_UPGRADE",
    "OPENSHELL_INSTALL_GATEWAY_TIMEOUT",
    "OPENSHELL_INSTALL_DOCKER_TIMEOUT",
    "OPENSHELL_TELEMETRY_ENABLED",
    // Corporate networks: both the download and the installer's own curl
    // calls need the proxy and custom CA settings.
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "CURL_CA_BUNDLE",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
  ]);

  for (const [key, value] of Object.entries(env)) {
    if (value === undefined) continue;
    if (!exact.has(key) && !key.startsWith("LC_")) continue;
    safe[key] = value;
  }
  safe.CI = "1";
  safe.NO_COLOR = "1";
  // Never let a credential prompt turn into a hung install on a headless host.
  safe.GIT_TERMINAL_PROMPT = "0";

  // Finder-launched desktop apps get a minimal PATH. The installer needs the
  // same locations detection probes, especially Homebrew on Apple Silicon.
  const home = safe.HOME ?? "";
  const prefixes = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/snap/bin",
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/sbin",
    home ? path.join(home, ".local/bin") : "",
    home ? path.join(home, ".cargo/bin") : "",
  ].filter(Boolean);
  const current = (safe.PATH ?? "").split(path.delimiter).filter(Boolean);
  safe.PATH = Array.from(new Set([...prefixes, ...current])).join(path.delimiter);
  return safe;
}

/**
 * Download with curl rather than Node's fetch.
 *
 * The installer itself requires curl, so using it here adds no new dependency,
 * and curl honours the proxy environment many corporate hosts need. The script
 * is written to a file and executed separately, never piped straight into `sh`.
 */
function downloadInstaller(url: string, signal?: AbortSignal): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(
      "curl",
      // -q: ignore ~/.curlrc so a local config cannot change what is fetched.
      ["-q", "-fLsS", "--retry", "2", "--max-time", "60", url],
      { signal, timeout: 90_000, maxBuffer: 4 * 1024 * 1024, env: sanitizeInstallEnv(process.env) },
      (err, stdout, stderr) => {
        if (err) {
          const detail = String(stderr ?? "").trim() || err.message;
          reject(new Error(`Could not download the OpenShell installer from ${url}: ${detail}`));
          return;
        }
        const script = String(stdout ?? "");
        if (!script.startsWith("#!")) {
          reject(new Error(`The OpenShell installer at ${url} did not look like a shell script.`));
          return;
        }
        resolve(script);
      },
    );
  });
}

function killTree(child: ReturnType<typeof spawn>) {
  const pid = child.pid;
  try {
    // The installer starts package managers and services. Kill the process
    // group so a timeout does not leave `brew` or `apt` running behind us.
    if (process.platform !== "win32" && pid) process.kill(-pid, "SIGTERM");
    else child.kill("SIGTERM");
  } catch {
    /* already gone */
  }
  setTimeout(() => {
    if (child.exitCode !== null || child.signalCode !== null) return;
    try {
      if (process.platform !== "win32" && pid) process.kill(-pid, "SIGKILL");
      else child.kill("SIGKILL");
    } catch {
      /* already gone */
    }
  }, 5_000).unref?.();
}

function runInstallerScript(
  scriptPath: string,
  env: NodeJS.ProcessEnv,
  timeoutMs: number,
  signal?: AbortSignal,
): Promise<{ code: number; output: string; timedOut: boolean }> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      resolve({ code: 1, output: "", timedOut: false });
      return;
    }

    const child = spawn("sh", [scriptPath], {
      cwd: path.dirname(scriptPath),
      env,
      stdio: ["ignore", "pipe", "pipe"],
      detached: process.platform !== "win32",
    });
    let output = "";
    let timedOut = false;
    let settled = false;
    let timer: NodeJS.Timeout | undefined;

    const append = (chunk: Buffer) => {
      output += chunk.toString("utf8");
      if (output.length > MAX_OUTPUT) output = output.slice(-MAX_OUTPUT);
    };
    child.stdout?.on("data", append);
    child.stderr?.on("data", append);

    const onAbort = () => killTree(child);
    // A package manager must not outlive the runtime that started it. `exit`
    // cannot await, so send the same SIGTERM the timeout path uses.
    const onProcessExit = () => killTree(child);
    process.once("exit", onProcessExit);

    const cleanup = () => {
      if (timer) clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
      process.off("exit", onProcessExit);
    };

    const finish = (code: number) => {
      if (settled) return;
      settled = true;
      cleanup();
      resolve({ code, output, timedOut });
    };

    timer = setTimeout(() => {
      timedOut = true;
      killTree(child);
    }, timeoutMs);
    signal?.addEventListener("abort", onAbort, { once: true });

    child.on("error", (err) => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(err);
    });
    child.on("close", (code) => finish(code ?? 1));
  });
}

function tail(text: string, lines = 8): string {
  return text
    .replace(/\u001b\[[0-9;]*m/g, "")
    .split("\n")
    .map((line) => line.trimEnd())
    .filter(Boolean)
    .slice(-lines)
    .join("\n")
    .slice(-MAX_DETAIL);
}

async function installOnce(options: OpenShellInstallOptions): Promise<OpenShellInstallOutcome> {
  const support = openshellPlatformSupport(options.platform, options.arch);
  if (!support.ok) return support;

  const current = await detectOpenShell(true);
  if (current.status === "ready") {
    return {
      ok: true,
      detail: `OpenShell ${current.version ? `v${current.version} ` : ""}is already installed and its gateway is reachable.`,
    };
  }

  if (options.signal?.aborted) return { ok: false, detail: "The OpenShell installation was cancelled." };

  const timeoutMs = options.timeoutMs ?? INSTALL_TIMEOUT_MS;
  const download = options.download ?? downloadInstaller;
  const run = options.run ?? runInstallerScript;
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-openshell-install-"));

  try {
    const script = await download(OPENSHELL_INSTALL_SCRIPT_URL, options.signal);
    const scriptPath = path.join(dir, "install.sh");
    // Download and execute as separate steps so a truncated download is
    // rejected before `sh` ever sees it. The installer itself verifies the
    // release checksums it downloads.
    await writeFile(scriptPath, script, { mode: 0o700 });
    const result = await run(scriptPath, sanitizeInstallEnv(process.env), timeoutMs, options.signal);

    if (options.signal?.aborted) {
      return { ok: false, detail: "The OpenShell installation was cancelled." };
    }
    if (result.timedOut) {
      return {
        ok: false,
        detail: `The OpenShell installer did not finish within ${Math.round(timeoutMs / 60_000)} minutes. ${
          tail(result.output) || "It was stopped; rerun the install to try again."
        }`,
      };
    }
    if (result.code !== 0) {
      return {
        ok: false,
        detail: `The OpenShell installer exited with code ${result.code}. ${
          tail(result.output) || "It produced no output."
        }`,
      };
    }

    const detected = await detectOpenShell(true);
    if (detected.status === "ready") {
      return {
        ok: true,
        detail: `OpenShell ${detected.version ? `v${detected.version} ` : ""}is installed and its gateway is reachable.`,
      };
    }
    return {
      ok: false,
      detail: `The installer finished, but OpenShell is still ${detected.status}: ${detected.detail}`,
    };
  } finally {
    await rm(dir, { recursive: true, force: true }).catch(() => undefined);
  }
}

let inFlight: Promise<OpenShellInstallOutcome> | null = null;

/**
 * Install OpenShell, sharing one attempt across concurrent requests.
 *
 * Two clicks (or two clients) must not start two package managers on the same
 * machine. The outcome is returned to every caller; the lock clears when the
 * attempt finishes, so a failed install can be retried immediately.
 */
export function installOpenShell(options: OpenShellInstallOptions = {}): Promise<OpenShellInstallOutcome> {
  if (inFlight) return inFlight;

  const attempt = installOnce(options).catch((err) => ({
    ok: false,
    detail: err instanceof Error ? err.message : String(err),
  }));
  inFlight = attempt;
  void attempt.finally(() => {
    if (inFlight === attempt) inFlight = null;
  });
  return attempt;
}
