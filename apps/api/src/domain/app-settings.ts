import {
  effectiveProjectConfiguration,
  parseHarnessDefaults,
  type AppSettings,
  type EffectiveHarnessSettings,
  type HarnessSettings,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { defaultHarnessFallbackOrder } from "./chat/specs";
import { installJevView, saveInstallJevApiKey } from "./jev-routing";

export const DEFAULT_APP_SETTINGS: AppSettings = { autoUpdate: true };

function parseValue(value: unknown): unknown {
  if (typeof value !== "string") return value;
  try {
    return JSON.parse(value);
  } catch {
    return value;
  }
}

export async function loadAppSettings(db: Db): Promise<AppSettings> {
  const rows = await db.rows<{ key: string; value: unknown }>(`select key, value from app_settings`);
  const settings: AppSettings = { ...DEFAULT_APP_SETTINGS };

  for (const row of rows) {
    const value = parseValue(row.value);
    if (row.key === "autoUpdate" && typeof value === "boolean") settings.autoUpdate = value;
    if (row.key === "harnessDefaults") {
      const parsed = parseHarnessDefaults(value);
      if (parsed.ok) settings.harnessDefaults = parsed.value;
    }
    if (row.key === "harnessFallbackOrder") {
      const order = harnessOrder(value);
      if (order?.length) settings.harnessFallbackOrder = order;
    }
  }

  return settings;
}

/** The settings as a client reads them: the stored preferences and whether an install-wide Jev key is available. */
export async function appSettingsView(db: Db): Promise<AppSettings> {
  return { ...(await loadAppSettings(db)), jev: await installJevView(db) };
}

function harnessOrder(value: unknown): string[] | null {
  if (!Array.isArray(value) || !value.every((entry) => typeof entry === "string")) return null;
  return [...new Set(value.map((entry: string) => entry.trim()).filter(Boolean))];
}

/** The install's harness defaults every project inherits. */
export async function loadHarnessDefaults(db: Db): Promise<HarnessSettings> {
  return (await loadAppSettings(db)).harnessDefaults ?? {};
}

/**
 * A project's configuration with its harness settings resolved against the
 * global defaults. Every surface that reads a project's harness setup goes
 * through here, so no reader sees the stored overrides alone.
 */
export async function effectiveConfiguration(db: Db, stored: unknown): Promise<Record<string, unknown>> {
  return effectiveProjectConfiguration(await loadHarnessDefaults(db), stored).configuration;
}

/** As `effectiveConfiguration`, with where each harness setting came from. */
export async function effectiveConfigurationWithSources(db: Db, stored: unknown): Promise<EffectiveHarnessSettings> {
  return effectiveProjectConfiguration(await loadHarnessDefaults(db), stored);
}

/** The global order chat surfaces fall back through; an empty saved list means the default. */
export async function loadHarnessFallbackOrder(db: Db): Promise<string[]> {
  return (await loadAppSettings(db)).harnessFallbackOrder ?? defaultHarnessFallbackOrder();
}

export interface SaveSettingsResult {
  ok: boolean;
  settings?: AppSettings;
  error?: string;
}

export async function saveAppSettings(
  db: Db,
  input: (Partial<Omit<AppSettings, "jev">> & { jevApiKey?: string | null }) | undefined,
): Promise<SaveSettingsResult> {
  if (!input || typeof input !== "object" || Array.isArray(input)) {
    return { ok: false, error: "Settings must be an object" };
  }
  const { jevApiKey, ...patch } = input;
  if (jevApiKey !== undefined) {
    if (jevApiKey !== null && typeof jevApiKey !== "string") return { ok: false, error: "jevApiKey must be text" };
    const saved = await saveInstallJevApiKey(db, jevApiKey);
    if (!saved.ok) return saved;
    if (Object.keys(patch).length === 0) return { ok: true, settings: await appSettingsView(db) };
  }

  const entries = Object.entries(patch);
  if (entries.length === 0) return { ok: false, error: "No settings provided" };

  for (const [key, value] of entries) {
    if (key === "autoUpdate") {
      if (typeof value !== "boolean") return { ok: false, error: "autoUpdate must be true or false" };
      continue;
    }
    if (key === "harnessFallbackOrder") {
      if (!harnessOrder(value)) return { ok: false, error: "harnessFallbackOrder must be a list of harness ids" };
      continue;
    }
    if (key === "harnessDefaults") {
      const parsed = parseHarnessDefaults(value);
      if (!parsed.ok) return { ok: false, error: parsed.error };
      continue;
    }
    return { ok: false, error: `Unknown setting "${key}"` };
  }

  for (const [key, value] of entries) {
    await db.rows(
      `insert into app_settings (key, value, updated_at)
       values ($1,$2::jsonb,now())
       on conflict (key) do update set value = excluded.value, updated_at = now()`,
      [
        key,
        JSON.stringify(
          key === "harnessFallbackOrder"
            ? harnessOrder(value)
            : key === "harnessDefaults"
              ? (parseHarnessDefaults(value) as { value: HarnessSettings }).value
              : value,
        ),
      ],
    );
  }

  return { ok: true, settings: await appSettingsView(db) };
}

export type UpdateAction = "none" | "manual" | "wait" | "apply";

export interface UpdateDecision {
  action: UpdateAction;
  /** The update is available and would apply, but an active run is blocking it. */
  waitingForRun: boolean;
}

/**
 * Decides what an update poll should do.
 *
 * Automatic updates are opt-out, but the safety rule is not: an active run
 * always wins and the poll reports that it is waiting rather than queueing a
 * restart. The caller can try again on a later tick.
 */
export function resolveUpdateAction(input: {
  autoUpdate: boolean;
  behind: boolean;
  activeRuns: number;
}): UpdateDecision {
  if (!input.behind) return { action: "none", waitingForRun: false };
  if (!input.autoUpdate) return { action: "manual", waitingForRun: false };
  if (input.activeRuns > 0) return { action: "wait", waitingForRun: true };
  return { action: "apply", waitingForRun: false };
}
