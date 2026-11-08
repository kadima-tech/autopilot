import type {
  HarnessInstance,
  HarnessProfile,
  HarnessUsage,
  HarnessUsageWindow,
} from "@autopilot/contracts";

/**
 * Merge three sources of truth into the rows the sidebar renders:
 *
 *  - instances reported by a runtime (one per config directory / account),
 *  - profiles the user imported (a profile names and snapshots an instance),
 *  - the installed harness itself, so an older runtime that predates instance
 *    reporting still gets a row instead of disappearing.
 *
 * Kept pure and separate from SQL so the merge is testable without a database.
 */

function numberOrNull(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function windowOf(value: unknown): HarnessUsageWindow | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  const row = value as Record<string, unknown>;
  const key = typeof row.key === "string" && row.key ? row.key : null;
  const label = typeof row.label === "string" && row.label ? row.label : key;
  if (!key || !label) return null;

  const rawPercent = numberOrNull(row.usedPercent);
  return {
    key,
    label,
    usedPercent: rawPercent === null ? null : Math.min(100, Math.max(0, rawPercent)),
    resetsAt: typeof row.resetsAt === "string" ? row.resetsAt : null,
    windowSeconds: numberOrNull(row.windowSeconds),
    remaining: numberOrNull(row.remaining),
    limit: numberOrNull(row.limit),
    unit: typeof row.unit === "string" ? row.unit : null,
    ...(row.unlimited === true ? { unlimited: true } : {}),
  };
}

const ALLOWANCES: HarnessUsage["allowance"][] = ["windowed", "weekly", "total", "unknown"];
const STATUSES: HarnessUsage["status"][] = ["ok", "unavailable", "error"];

export function unavailableUsage(detail: string): HarnessUsage {
  return {
    status: "unavailable",
    allowance: "unknown",
    subscription: null,
    plan: null,
    windows: [],
    stale: false,
    detail,
    fetchedAt: null,
  };
}

/** Defensive coercion: runtime capabilities are JSON from another process. */
export function safeUsage(value: unknown): HarnessUsage {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return unavailableUsage("No usage was reported by the runtime.");
  }
  const row = value as Record<string, unknown>;
  const status = STATUSES.includes(row.status as HarnessUsage["status"])
    ? (row.status as HarnessUsage["status"])
    : "unavailable";
  const allowance = ALLOWANCES.includes(row.allowance as HarnessUsage["allowance"])
    ? (row.allowance as HarnessUsage["allowance"])
    : "unknown";
  const windows = Array.isArray(row.windows)
    ? row.windows.map(windowOf).filter((window): window is HarnessUsageWindow => window !== null)
    : [];
  return {
    status,
    allowance,
    subscription: typeof row.subscription === "string" ? row.subscription : null,
    plan: typeof row.plan === "string" ? row.plan : null,
    windows,
    stale: row.stale === true,
    detail: typeof row.detail === "string" ? row.detail : null,
    fetchedAt: typeof row.fetchedAt === "string" ? row.fetchedAt : null,
  };
}

function pathKey(value: string | null | undefined): string | null {
  if (!value) return null;
  const slashed = value.replace(/\\/g, "/").replace(/\/+$/, "");
  if (!slashed) return null;
  return process.platform === "linux" ? slashed : slashed.toLowerCase();
}

interface HarnessRef {
  id: string;
  name: string;
  installed: boolean;
  runtimeId: string | null;
}

function safeInstance(value: unknown, harness: HarnessRef): HarnessInstance | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  const row = value as Record<string, unknown>;
  if (row.harnessId !== harness.id) return null;
  const id = typeof row.id === "string" && row.id ? row.id : null;
  if (!id) return null;
  return {
    id,
    harnessId: harness.id,
    runtimeId: typeof row.runtimeId === "string" ? row.runtimeId : harness.runtimeId,
    name: typeof row.name === "string" && row.name ? row.name : "Default",
    account: typeof row.account === "string" ? row.account : null,
    configPath: typeof row.configPath === "string" ? row.configPath : null,
    profileId: typeof row.profileId === "string" ? row.profileId : null,
    usage: safeUsage(row.usage),
  };
}

export function buildHarnessInstances(
  harness: HarnessRef,
  reported: unknown,
  profiles: HarnessProfile[],
): HarnessInstance[] {
  const instances: HarnessInstance[] = [];
  const seen = new Set<string>();
  const usedProfiles = new Set<string>();

  const byPath = new Map<string, HarnessProfile>();
  for (const profile of profiles) {
    const key = pathKey(profile.sourcePath);
    if (key && !byPath.has(key)) byPath.set(key, profile);
  }

  const push = (instance: HarnessInstance) => {
    if (seen.has(instance.id)) return;
    seen.add(instance.id);
    instances.push(instance);
  };

  // Reported rows are kept separately from what is displayed: a settings-only
  // profile still inherits the ambient account's plan even when the ambient row
  // itself is not shown.
  const reportedRows: HarnessInstance[] = [];
  for (const raw of Array.isArray(reported) ? reported : []) {
    const instance = safeInstance(raw, harness);
    if (!instance) continue;
    const profile = instance.configPath ? byPath.get(pathKey(instance.configPath) ?? "") : undefined;
    if (profile) usedProfiles.add(profile.id);
    reportedRows.push({
      ...instance,
      name: profile?.name ?? instance.name,
      profileId: profile?.id ?? instance.profileId ?? null,
    });
  }

  if (profiles.length === 0) {
    // Nothing has been imported yet, so every detected config is the user's
    // actual configuration and is worth a row (including the allowance).
    for (const instance of reportedRows) push(instance);
  } else {
    // Once at least one instance is enabled, only enabled instances are
    // relevant. Discovered-but-unimported directories move to the import list.
    for (const instance of reportedRows) {
      if (instance.profileId) push(instance);
    }
  }

  // Older runtimes do not report instances at all. Keep the ambient row
  // visible (and visibly lacking data) rather than dropping the harness from
  // the UI; settings-only profiles below can then inherit from it.
  if (instances.length === 0 && profiles.length === 0 && harness.installed) {
    push({
      id: `${harness.id}:ambient`,
      harnessId: harness.id,
      runtimeId: harness.runtimeId,
      name: "Default",
      account: null,
      configPath: null,
      profileId: null,
      usage: unavailableUsage("This runtime has not reported account details yet."),
    });
  }

  // A profile is a named configuration, but not every profile has a matching
  // runtime report: settings-only profiles use the ambient account, and a
  // profile imported while the runtime was offline has no usage yet.
  for (const profile of profiles) {
    if (usedProfiles.has(profile.id)) continue;
    const key = pathKey(profile.sourcePath);
    const source =
      // Runtime reports put the ambient/default instance first, before variants.
      profile.sourcePath === null
        ? reportedRows[0]
        : key
          ? reportedRows.find((instance) => pathKey(instance.configPath) === key)
          : undefined;
    push({
      id: `${harness.id}:profile:${profile.id}`,
      harnessId: harness.id,
      runtimeId: source?.runtimeId ?? harness.runtimeId,
      name: profile.name,
      account: source?.account ?? null,
      configPath: profile.sourcePath ?? null,
      profileId: profile.id,
      usage: source
        ? { ...source.usage, detail: source.usage.detail ?? "Inherited from the matching configuration." }
        : unavailableUsage("No usage has been reported for this configuration yet."),
    });
  }

  const rank = (instance: HarnessInstance) =>
    instance.name === "Default" ? 0 : instance.profileId ? 1 : 2;
  return instances.sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name));
}
