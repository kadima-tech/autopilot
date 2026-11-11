import { execFile } from "node:child_process";
import { access, constants, realpath } from "node:fs/promises";
import path from "node:path";
import { HARNESS_CATALOG, type DetectedHarness, type HarnessConfigCandidate, type HarnessSpec } from "@autopilot/contracts";
import { readdir, stat } from "node:fs/promises";

/**
 * Harness detection.
 *
 * The control plane must not assume which agent CLIs exist. Every runtime
 * probes its own machine and reports what is installed, what version, and —
 * importantly — what is installed but unusable. Detection is cheap, so it runs
 * on registration and periodically afterwards; a harness installed while the
 * runtime is up shows up without a restart.
 *
 * Probes are strictly read-only: a version flag, nothing that starts a session
 * or spends tokens.
 */

const PROBE_TIMEOUT_MS = 4000;
const CACHE_TTL_MS = 30_000;
const VERSION_RE = /\b(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)\b/;

let cache: { at: number; harnesses: DetectedHarness[] } | null = null;

/**
 * All installations of a binary, in PATH precedence order.
 *
 * One name on PATH is not one install: a stale npm shim can shadow a working
 * Homebrew cask, and the first match is then the broken one. Detection probes
 * every candidate and prefers a usable installation, while still reporting the
 * ones it passed over.
 */
async function whichAll(binary: string): Promise<string[]> {
  if (binary.includes(path.sep)) {
    return (await isExecutable(binary)) ? [binary] : [];
  }

  const dirs = (process.env.PATH ?? "").split(path.delimiter).filter(Boolean);
  // GUI-launched processes on macOS often inherit a shorter PATH than a login
  // shell, so the usual install locations are appended as a fallback.
  const extra = [
    path.dirname(process.execPath),
    "/opt/homebrew/bin",
    "/usr/local/bin",
    path.join(process.env.HOME ?? "", ".local/bin"),
  ];

  const found: string[] = [];
  const seen = new Set<string>();
  for (const dir of [...dirs, ...extra]) {
    const candidate = path.join(dir, binary);
    if (!(await isExecutable(candidate))) continue;
    // Symlink chains often collapse to the same file; probe each path once.
    const real = await realpath(candidate).catch(() => candidate);
    if (seen.has(real)) continue;
    seen.add(real);
    found.push(candidate);
  }
  return found;
}

async function isExecutable(file: string): Promise<boolean> {
  try {
    await access(file, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

function runProbe(binary: string, args: string[]): Promise<{ code: number; stdout: string; stderr: string }> {
  return new Promise((resolve) => {
    execFile(
      binary,
      args,
      { timeout: PROBE_TIMEOUT_MS, killSignal: "SIGKILL", env: { ...process.env, NO_COLOR: "1", CI: "1" } },
      (err, stdout, stderr) => {
        const code = err ? Number((err as NodeJS.ErrnoException & { code?: number }).code ?? 1) : 0;
        const message = err ? String((err as Error).message ?? err) : "";
        resolve({ code: Number.isNaN(code) ? 1 : code, stdout: `${stdout ?? ""}${message}`, stderr: stderr ?? "" });
      },
    );
  });
}

function firstVersion(text: string): string | null {
  return VERSION_RE.exec(text)?.[1] ?? null;
}

async function detectOne(spec: HarnessSpec): Promise<DetectedHarness> {
  const checkedAt = new Date().toISOString();
  const base = {
    id: spec.id,
    name: spec.name,
    adapter: spec.adapter,
    homepage: spec.homepage,
    checkedAt,
  };

  const candidates: string[] = [];
  const seen = new Set<string>();

  // Locations the harness may live in without being linked onto PATH, such as
  // a CLI bundled inside a .app.
  for (const raw of spec.extraPaths ?? []) {
    const expanded = raw.startsWith("~") ? path.join(process.env.HOME ?? "", raw.slice(1)) : raw;
    if (await isExecutable(expanded)) candidates.push(expanded);
  }

  for (const name of spec.binaries) {
    for (const candidate of await whichAll(name)) {
      const real = await realpath(candidate).catch(() => candidate);
      if (seen.has(real)) continue;
      seen.add(real);
      candidates.push(candidate);
    }
  }

  if (candidates.length === 0) {
    return {
      ...base,
      installed: false,
      status: "missing",
      path: null,
      others: [],
      version: null,
      detail: "not on PATH",
    };
  }

  // Probe every installation and take the first that actually works.
  let firstFailure: { path: string; detail: string; version: string | null } | null = null;
  for (const candidate of candidates) {
    const probe = await runProbe(candidate, spec.versionArgs);
    if (probe.code === 0) {
      const version = firstVersion(`${probe.stdout}\n${probe.stderr}`);
      const others = candidates.filter((other) => other !== candidate);
      return {
        ...base,
        installed: true,
        status: "ready",
        path: candidate,
        others,
        version,
        detail: version ? `v${version}` : "ready",
      };
    }
    if (!firstFailure) {
      const reason = (probe.stderr || probe.stdout).split("\n").find((line) => line.trim()) ?? `exit ${probe.code}`;
      firstFailure = {
        path: candidate,
        detail: reason.trim().slice(0, 300),
        version: firstVersion(`${probe.stdout}\n${probe.stderr}`),
      };
    }
  }

  // Present but nothing usable: report the first failure, since that is the one
  // the user's shell would run.
  const failure = firstFailure ?? { path: candidates[0], detail: "could not be started", version: null };
  return {
    ...base,
    installed: true,
    status: "broken",
    path: failure.path,
    others: candidates.filter((other) => other !== failure.path),
    version: failure.version,
    detail: failure.detail,
  };
}

export async function detectHarnesses(force = false): Promise<DetectedHarness[]> {
  if (!force && cache && Date.now() - cache.at < CACHE_TTL_MS) return cache.harnesses;
  const harnesses = await Promise.all(HARNESS_CATALOG.map(detectOne));
  cache = { at: Date.now(), harnesses };
  return harnesses;
}

/** Cheap change signature so the runtime only re-registers when something moved. */
export function harnessSignature(harnesses: DetectedHarness[]): string {
  return harnesses
    .map((h) => {
      const models = h.models
        ? `${h.models.status}:${h.models.stale ? "stale" : ""}:${h.models.checkedAt ?? ""}:${h.models.models
            .map((model) => `${model.id}${model.default ? "*" : ""}`)
            .join(",")}`
        : "no-models";
      return `${h.id}:${h.status}:${h.version ?? ""}:${h.path ?? ""}:${models}`;
    })
    .sort()
    .join("|");
}

/** Adapters this machine can actually drive right now. */
export function usableAdapters(harnesses: DetectedHarness[]): string[] {
  return harnesses.filter((h) => h.installed && h.status === "ready" && h.adapter).map((h) => h.adapter as string);
}

/* ------------------------------------------------------------------ */
/* Harness configuration                                               */
/* ------------------------------------------------------------------ */

/**
 * Where each harness keeps configuration, and how it is told to use a
 * different one. `CLAUDE_CONFIG_DIR` is the reason this feature exists: Claude
 * Code already supports several identities as separate config dirs, so
 * "import a config" is a copy plus an env var, not a schema of Claude's
 * settings.
 */
const CONFIG_LAYOUT: Record<string, { dirs: string[]; files?: string[]; configDirEnv: string | null; subdir: string | null }> = {
  claude: {
    // ~/.claude plus any ~/.claude-<name> variant (personal, work, …).
    dirs: [".claude"],
    files: [".claude.json"],
    configDirEnv: "CLAUDE_CONFIG_DIR",
    subdir: null,
  },
  opencode: { dirs: [".config/opencode"], configDirEnv: "XDG_CONFIG_HOME", subdir: "opencode" },
  codex: { dirs: [".codex"], configDirEnv: "CODEX_HOME", subdir: null },
  antigravity: { dirs: [".antigravity", ".config/antigravity"], configDirEnv: null, subdir: null },
  grok: { dirs: [".grok"], configDirEnv: null, subdir: null },
};

export function configLayout(harnessId: string) {
  return CONFIG_LAYOUT[harnessId] ?? { dirs: [], files: [], configDirEnv: null, subdir: null };
}

async function countEntries(dir: string): Promise<number> {
  try {
    const entries = await readdir(dir);
    return entries.filter((name) => !name.startsWith(".") || name === ".claude.json").length;
  } catch {
    return 0;
  }
}

/**
 * Find importable config locations. Discovery is deliberately directory-based
 * rather than registry-based: whatever the user has on disk is what can be
 * imported, including the ~/.claude-work / ~/.claude-personal convention Claude
 * Code users already rely on.
 */
export async function detectConfigCandidates(): Promise<HarnessConfigCandidate[]> {
  const home = process.env.HOME ?? "";
  if (!home) return [];

  const candidates: HarnessConfigCandidate[] = [];
  for (const spec of HARNESS_CATALOG) {
    const layout = configLayout(spec.id);
    if (layout.dirs.length === 0) continue;

    for (const dir of layout.dirs) {
      const base = path.join(home, dir);
      const parent = path.dirname(base);
      const baseName = path.basename(base);
      const prefix = `${baseName}-`;

      // Variants in the same parent directory: ~/.claude-work, ~/.claude-personal.
      // The variant scan does not require the default directory to exist — a
      // machine may only ever have used a second Claude account.
      let variants: string[] = [];
      try {
        variants = (await readdir(parent)).filter((name) => name.startsWith(prefix));
      } catch {
        /* ignore */
      }

      const names: string[] = [];
      try {
        if ((await stat(base)).isDirectory()) names.push(baseName);
      } catch {
        /* ignore */
      }
      for (const name of variants) {
        const full = path.join(parent, name);
        try {
          if ((await stat(full)).isDirectory()) names.push(name);
        } catch {
          /* ignore */
        }
      }

      // Default first, then variants alphabetically so the sidebar is stable.
      names.sort((a, b) => (a === baseName ? -1 : b === baseName ? 1 : a.localeCompare(b)));

      for (const name of names) {
        const full = path.join(parent, name);
        candidates.push({
          harnessId: spec.id,
          path: full,
          // "Default" / "work" reads better than ".claude" / ".claude-work",
          // and it matches the instance name the sidebar uses.
          label: name === baseName ? "Default" : name.slice(prefix.length) || name,
          kind: "dir",
          files: await countEntries(full),
          alreadyImported: false,
        });
      }
    }

    for (const file of layout.files ?? []) {
      const full = path.join(home, file);
      try {
        if (!(await stat(full)).isFile()) continue;
      } catch {
        continue;
      }
      candidates.push({
        harnessId: spec.id,
        path: full,
        label: file,
        kind: "file",
        files: 1,
        alreadyImported: false,
      });
    }
  }
  return candidates;
}

/* ------------------------------------------------------------------ */
/* Verified binaries                                                   */
/* ------------------------------------------------------------------ */

/**
 * The exact executables detection proved work, per harness.
 *
 * Adapters must not resolve `binary` through PATH again: PATH can contain a
 * broken install that shadows the working one (an npm shim ahead of a Homebrew
 * cask), and detection already picked the one that answers `--version`. Spawning
 * the bare name would throw that choice away.
 */
const verified = new Map<string, string>();

export function recordVerifiedBinaries(harnesses: DetectedHarness[]): void {
  verified.clear();
  for (const harness of harnesses) {
    if (harness.status === "ready" && harness.path) verified.set(harness.id, harness.path);
  }
}

export function harnessBinary(harnessId: string, fallback: string): string {
  const override = process.env[`AUTOPILOT_${harnessId.toUpperCase().replace(/-/g, "_")}_BIN`];
  if (override) return override;
  return verified.get(harnessId) ?? fallback;
}
