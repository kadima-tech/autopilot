import { readdir, readFile, stat } from "node:fs/promises";
import path from "node:path";
import {
  COMMON_HARNESS_SETTINGS,
  HARNESS_CATALOG,
  REFRESH_TOKEN_REFUSAL,
  refreshTokenLoginFile,
  type HarnessCredentialSummary,
  type HarnessProfile,
  type HarnessSettingField,
} from "@autopilot/contracts";
import { credentialSummaries } from "./harness-credentials";
import type { Db } from "../db";
import { newId } from "./ids";

/**
 * Harness configuration profiles.
 *
 * A profile is a *snapshot* of a harness config directory plus the knowledge of
 * how to point the harness at it at run time. Importing ~/.claude-work, for
 * example, becomes: those files, delivered into a per-run directory, with
 * CLAUDE_CONFIG_DIR set to it.
 *
 * Snapshotting rather than referencing the source path is deliberate — a run
 * must not change behaviour because the user edited their live config mid-flight,
 * and the run's inputs stay reproducible after the fact.
 */

const MAX_FILE_BYTES = 512 * 1024;
const MAX_FILES = 400;
const MAX_TOTAL_BYTES = 8 * 1024 * 1024;

/**
 * What counts as *configuration*, per harness.
 *
 * An allowlist, not a denylist: a Claude config directory also holds session
 * transcripts, telemetry and — on real machines — credential files. Importing
 * "the directory" would quietly copy secrets into the control plane's database,
 * so only the surfaces that actually change harness behaviour are captured.
 */
const CONFIG_ALLOW: Record<string, { files: string[]; dirs: string[] }> = {
  claude: {
    files: ["settings.json", "settings.local.json", "CLAUDE.md", "AGENTS.md", "keybindings.json"],
    dirs: ["agents", "commands", "skills", "rules", "output-styles"],
  },
  opencode: {
    files: ["opencode.json", "opencode.jsonc", "AGENTS.md"],
    dirs: ["agent", "command", "skills"],
  },
  codex: { files: ["config.toml", "AGENTS.md"], dirs: ["prompts"] },
  antigravity: { files: ["settings.json", "config.json", "AGENTS.md"], dirs: ["skills", "agents"] },
  grok: { files: ["settings.json", "config.json", "AGENTS.md"], dirs: ["agents", "commands", "skills"] },
};

/** Never imported, whatever the allowlist says. Defence in depth. */
const SECRET_PATTERN = /(credential|secret|token|password|api[_-]?key|\.env$|\.pem$|\.key$|auth\.json|cookie)/i;

/** Text-ish files worth capturing; binaries and caches are noise. */
const TEXT_EXTENSIONS = new Set([
  "",
  ".json",
  ".jsonc",
  ".md",
  ".toml",
  ".yaml",
  ".yml",
  ".txt",
  ".conf",
  ".ini",
  ".sh",
  ".zsh",
  ".js",
  ".mjs",
  ".cjs",
  ".ts",
]);

const SKIP_DIRS = new Set([
  "node_modules",
  ".git",
  "cache",
  "downloads",
  "backups",
  "chrome",
  "paste-cache",
  "file-history",
  "projects",
  "sessions",
  "debug",
]);

interface Layout {
  configDirEnv: string | null;
  subdir: string | null;
}

/** How a harness is pointed at an alternate config directory. */
export const PROFILE_LAYOUT: Record<string, Layout> = {
  claude: { configDirEnv: "CLAUDE_CONFIG_DIR", subdir: null },
  opencode: { configDirEnv: "XDG_CONFIG_HOME", subdir: "opencode" },
  codex: { configDirEnv: "CODEX_HOME", subdir: null },
  antigravity: { configDirEnv: null, subdir: null },
  grok: { configDirEnv: null, subdir: null },
};

function shouldInclude(harnessId: string, relPath: string, name: string, isRoot: boolean): boolean {
  const allow = CONFIG_ALLOW[harnessId];
  if (!allow) return false;
  if (SECRET_PATTERN.test(relPath)) return false;

  const ext = path.extname(name).toLowerCase();
  if (!TEXT_EXTENSIONS.has(ext)) return false;

  if (isRoot) return allow.files.includes(name);
  const top = relPath.split(path.sep)[0];
  return allow.dirs.includes(top);
}

async function collect(
  harnessId: string,
  root: string,
  current = root,
  acc: Record<string, string> = {},
  budget = { files: 0, bytes: 0, skipped: 0 },
  depth = 0,
): Promise<{ files: Record<string, string>; skipped: number; bytes: number; truncated: boolean }> {
  if (depth > 3) return { files: acc, skipped: budget.skipped, bytes: budget.bytes, truncated: true };
  const entries = await readdir(current, { withFileTypes: true });
  for (const entry of entries) {
    if (budget.files >= MAX_FILES || budget.bytes >= MAX_TOTAL_BYTES) break;
    const full = path.join(current, entry.name);
    const rel = path.relative(root, full);

    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      const top = rel.split(path.sep)[0];
      // Only descend into allowlisted config dirs; everything else is state.
      if (depth > 0 && !(CONFIG_ALLOW[harnessId]?.dirs ?? []).includes(top)) continue;
      await collect(harnessId, root, full, acc, budget, depth + 1);
      continue;
    }
    if (!entry.isFile()) continue;
    if (!shouldInclude(harnessId, rel, entry.name, depth === 0)) continue;

    const info = await stat(full).catch(() => null);
    if (!info || info.size > MAX_FILE_BYTES) {
      budget.skipped += 1;
      continue;
    }

    const content = await readFile(full, "utf8").catch(() => null);
    if (content === null) {
      budget.skipped += 1;
      continue;
    }
    acc[rel] = content;
    budget.files += 1;
    budget.bytes += info.size;
  }
  return {
    files: acc,
    skipped: budget.skipped,
    bytes: budget.bytes,
    truncated: budget.files >= MAX_FILES || budget.bytes >= MAX_TOTAL_BYTES,
  };
}

/** The fields a harness accepts: common ones plus its own. */
export function settingFields(harnessId: string): HarnessSettingField[] {
  const spec = HARNESS_CATALOG.find((h) => h.id === harnessId);
  return [...COMMON_HARNESS_SETTINGS, ...(spec?.settings ?? [])];
}

/**
 * Approval fields that moved to the platform.
 *
 * They are no longer catalog fields, but a profile imported before the move
 * still carries them. Dropping them on save is the migration: rejecting them
 * would make every existing profile unsaveable.
 */
const REMOVED_SETTINGS = new Set(["approvalPolicy", "skipPermissions", "alwaysApprove"]);

/**
 * Removed values for a field that still exists.
 *
 * Claude's interactive presets (`manual`, `auto`) cannot work in a headless run
 * and are no longer offered. An old profile that carries one is migrated to the
 * field's non-interactive default instead of failing validation.
 */
const REMOVED_SETTING_VALUES: Record<string, Set<string>> = {
  permissionMode: new Set(["manual", "auto"]),
};

/**
 * Validate and coerce settings against the harness's own schema.
 *
 * Unknown keys are rejected rather than dropped: a typo in a settings key would
 * otherwise silently do nothing, which is the worst failure mode for a config
 * screen. The exception is keys that used to exist and were deliberately
 * removed — an old profile must still be saveable.
 */
export function resolveSettings(
  harnessId: string,
  input: Record<string, unknown> | undefined,
): { ok: true; settings: Record<string, unknown> } | { ok: false; error: string } {
  const fields = settingFields(harnessId);
  const known = new Map(fields.map((field) => [field.key, field]));
  const settings: Record<string, unknown> = {};

  for (const field of fields) {
    const raw = input?.[field.key];
    if (raw === undefined || raw === null || raw === "") {
      if (field.default !== undefined) settings[field.key] = field.default;
      continue;
    }
    if (field.type === "boolean") {
      settings[field.key] = raw === true || raw === "true";
      continue;
    }
    if (field.type === "number") {
      const num = Number(raw);
      if (Number.isNaN(num)) return { ok: false, error: `${field.label} must be a number` };
      settings[field.key] = num;
      continue;
    }
    const text = String(raw);
    if (field.type === "select" && field.options && !field.options.includes(text)) {
      if (REMOVED_SETTING_VALUES[field.key]?.has(text)) {
        if (field.default !== undefined) settings[field.key] = field.default;
        continue;
      }
      return { ok: false, error: `${field.label} must be one of: ${field.options.join(", ")}` };
    }
    settings[field.key] = text;
  }

  for (const key of Object.keys(input ?? {})) {
    if (REMOVED_SETTINGS.has(key)) continue;
    if (!known.has(key)) {
      return {
        ok: false,
        error: `Unknown setting "${key}" for this harness (known: ${fields.map((f) => f.key).join(", ")})`,
      };
    }
  }

  return { ok: true, settings };
}

export interface ImportResult {
  ok: boolean;
  profile?: HarnessProfile;
  error?: string;
  skipped?: number;
  /** Hit a size/file cap; the snapshot may be incomplete. */
  truncated?: boolean;
}

export async function importProfile(
  db: Db,
  input: { harnessId: string; sourcePath: string; name?: string; settings?: Record<string, unknown> },
): Promise<ImportResult> {
  const spec = HARNESS_CATALOG.find((h) => h.id === input.harnessId);
  if (!spec) return { ok: false, error: `Unknown harness: ${input.harnessId}` };

  const layout = PROFILE_LAYOUT[input.harnessId] ?? { configDirEnv: null, subdir: null };
  const source = path.resolve(input.sourcePath);

  const info = await stat(source).catch(() => null);
  if (!info) return { ok: false, error: `No such file or directory: ${source}` };

  let files: Record<string, string> = {};
  let skipped = 0;
  let truncated = false;

  if (info.isDirectory()) {
    const collected = await collect(input.harnessId, source);
    files = collected.files;
    skipped = collected.skipped;
    truncated = collected.truncated;
  } else if (info.isFile()) {
    if (refreshTokenLoginFile(source)) {
      return { ok: false, error: REFRESH_TOKEN_REFUSAL };
    }
    if (SECRET_PATTERN.test(path.basename(source))) {
      return { ok: false, error: `${path.basename(source)} looks like a credential file and is not imported` };
    }
    if (info.size > MAX_FILE_BYTES) return { ok: false, error: `${source} is too large to import` };
    const content = await readFile(source, "utf8").catch(() => null);
    if (content === null) return { ok: false, error: `Could not read ${source} as text` };
    files[path.basename(source)] = content;
  } else {
    return { ok: false, error: `${source} is neither a file nor a directory` };
  }

  if (Object.keys(files).length === 0) {
    return {
      ok: false,
      error: `No configuration files found in ${source} — expected one of ${(CONFIG_ALLOW[input.harnessId]?.files ?? []).join(", ") || "the harness's config files"}`,
    };
  }

  const name = (input.name?.trim() || path.basename(source)).slice(0, 80);
  const resolved = resolveSettings(input.harnessId, input.settings);
  if (!resolved.ok) return { ok: false, error: resolved.error };

  const existing = await db.one<{ id: string }>(
    `select id from harness_profiles where harness_id = $1 and name = $2`,
    [input.harnessId, name],
  );

  const id = existing?.id ?? newId("prof");

  if (existing) {
    await db.rows(
      `update harness_profiles set source_path = $2, config_dir_env = $3, config = $4::jsonb, settings = $5::jsonb where id = $1`,
      [id, source, layout.configDirEnv, JSON.stringify({ files, subdir: layout.subdir, skipped }), JSON.stringify(resolved.settings)],
    );
  } else {
    await db.rows(
      `insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config, settings)
       values ($1,$2,$3,$4,$5,$6::jsonb,$7::jsonb)`,
      [id, input.harnessId, name, source, layout.configDirEnv, JSON.stringify({ files, subdir: layout.subdir, skipped }), JSON.stringify(resolved.settings)],
    );
  }

  const profile = await db.one<any>(`select * from harness_profiles where id = $1`, [id]);
  const credentials = (await credentialSummaries(db)).get(id) ?? [];
  return { ok: true, profile: mapProfile(profile, credentials), skipped, truncated };
}

function mapProfile(row: any, credentials: HarnessCredentialSummary[] = []): HarnessProfile {
  const config = typeof row.config === "string" ? JSON.parse(row.config) : (row.config ?? {});
  return {
    id: row.id,
    harnessId: row.harness_id,
    name: row.name,
    sourcePath: row.source_path ?? null,
    configDirEnv: row.config_dir_env ?? null,
    fileCount: Object.keys(config.files ?? {}).length,
    settings: typeof row.settings === "string" ? JSON.parse(row.settings) : (row.settings ?? {}),
    credentials,
    createdAt: new Date(row.created_at).toISOString(),
  };
}

/**
 * A profile with no files: use the machine's ambient config, but with explicit
 * settings. Useful when the point is "run Claude with bypassPermissions", not
 * "run Claude with a different account".
 */
export async function createProfile(
  db: Db,
  input: { harnessId: string; name: string; settings?: Record<string, unknown> },
): Promise<ImportResult> {
  const spec = HARNESS_CATALOG.find((h) => h.id === input.harnessId);
  if (!spec) return { ok: false, error: `Unknown harness: ${input.harnessId}` };

  const resolved = resolveSettings(input.harnessId, input.settings);
  if (!resolved.ok) return { ok: false, error: resolved.error };

  const name = input.name.trim().slice(0, 80);
  if (!name) return { ok: false, error: "A profile name is required" };

  const existing = await db.one<{ id: string }>(
    `select id from harness_profiles where harness_id = $1 and name = $2`,
    [input.harnessId, name],
  );
  if (existing) return { ok: false, error: `A profile named "${name}" already exists for ${spec.name}` };

  const layout = PROFILE_LAYOUT[input.harnessId] ?? { configDirEnv: null, subdir: null };
  const id = newId("prof");
  await db.rows(
    `insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config, settings)
     values ($1,$2,$3,null,$4,$5::jsonb,$6::jsonb)`,
    [id, input.harnessId, name, layout.configDirEnv, JSON.stringify({ files: {}, subdir: layout.subdir }), JSON.stringify(resolved.settings)],
  );
  const row = await db.one<any>(`select * from harness_profiles where id = $1`, [id]);
  return { ok: true, profile: mapProfile(row) };
}

export async function updateSettings(
  db: Db,
  profileId: string,
  settings: Record<string, unknown>,
): Promise<ImportResult> {
  const row = await db.one<any>(`select * from harness_profiles where id = $1`, [profileId]);
  if (!row) return { ok: false, error: "Unknown profile" };

  const resolved = resolveSettings(row.harness_id, settings);
  if (!resolved.ok) return { ok: false, error: resolved.error };

  await db.rows(`update harness_profiles set settings = $2::jsonb where id = $1`, [
    profileId,
    JSON.stringify(resolved.settings),
  ]);
  const updated = await db.one<any>(`select * from harness_profiles where id = $1`, [profileId]);
  const credentials = (await credentialSummaries(db)).get(profileId) ?? [];
  return { ok: true, profile: mapProfile(updated, credentials) };
}

export async function listProfiles(db: Db): Promise<HarnessProfile[]> {
  const [rows, credentials] = await Promise.all([
    db.rows<any>(`select * from harness_profiles order by created_at asc`),
    credentialSummaries(db),
  ]);
  return rows.map((row) => mapProfile(row, credentials.get(row.id) ?? []));
}

export async function deleteProfile(db: Db, profileId: string): Promise<boolean> {
  const row = await db.one<{ id: string }>(`select id from harness_profiles where id = $1`, [profileId]);
  if (!row) return false;
  await db.rows(`delete from harness_profiles where id = $1`, [profileId]);
  return true;
}

/** What the worker needs to materialise this profile for a run. */
export async function profilePayload(
  db: Db,
  profileId: string,
): Promise<{
  configDirEnv: string | null;
  subdir: string | null;
  files: Record<string, string>;
  settings: Record<string, unknown>;
  harnessId: string;
  /** Live config directory the snapshot came from; credentials are linked from here. */
  sourcePath: string | null;
} | null> {
  const row = await db.one<any>(`select * from harness_profiles where id = $1`, [profileId]);
  if (!row) return null;
  const config = typeof row.config === "string" ? JSON.parse(row.config) : (row.config ?? {});
  return {
    configDirEnv: row.config_dir_env ?? null,
    subdir: config.subdir ?? null,
    files: config.files ?? {},
    settings: typeof row.settings === "string" ? JSON.parse(row.settings) : (row.settings ?? {}),
    harnessId: row.harness_id,
    sourcePath: row.source_path ?? null,
  };
}
