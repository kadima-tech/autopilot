import type {
  HarnessCredentialStatus,
  HarnessInstance,
  HarnessProfile,
  HarnessUsage,
  HarnessUsageWindow,
} from "@autopilot/contracts";
import { credentialKeyForProfile } from "./harness-credentials";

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

/** What one runtime reported about decrypting one profile's credential. */
export interface CredentialReadinessReport {
  ready: boolean;
  detail?: string | null;
}

function normalizeKeyPart(value: string): string {
  return value.trim().toLowerCase().replace(/\s+/g, " ");
}

/**
 * The account/credential a reported allowance belongs to.
 *
 * A profile with a vault credential is the unit the scheduler serialises, so
 * several runtimes using it must present one window. A local sign-in is keyed
 * by the account the harness reports, not by the machine, for the same reason.
 */
export function usageKeyForInstance(
  instance: HarnessInstance,
  profile: HarnessProfile | undefined,
): string {
  if (profile?.credentials.length) return credentialKeyForProfile(profile.id) ?? `credential:${profile.id}`;
  const account = instance.account?.trim();
  if (account) return `account:${instance.harnessId}:${normalizeKeyPart(account)}`;
  const configPath = instance.configPath?.trim();
  if (configPath) return `config:${instance.harnessId}:${normalizeKeyPart(configPath)}`;
  return `runtime:${instance.runtimeId ?? "unknown"}`;
}

/**
 * Mark every instance with where its profile credential stands on its runtime,
 * and with the account/credential key its allowance belongs to.
 */
export function annotateCredentialReadiness(
  instances: HarnessInstance[],
  profiles: HarnessProfile[],
  reports: Map<string, Record<string, CredentialReadinessReport>>,
): HarnessInstance[] {
  const byId = new Map(profiles.map((profile) => [profile.id, profile]));
  return instances.map((instance) => {
    const profile = instance.profileId ? byId.get(instance.profileId) : undefined;
    if (!profile || profile.credentials.length === 0) {
      return { ...instance, credentialStatus: "none", credentialDetail: null, usageKey: usageKeyForInstance(instance, profile) };
    }
    const report = instance.runtimeId ? reports.get(instance.runtimeId)?.[profile.id] : undefined;
    const status: HarnessCredentialStatus = report ? (report.ready ? "ready" : "unreadable") : "unavailable";
    return {
      ...instance,
      credentialStatus: status,
      credentialDetail:
        report?.detail ??
        (status === "unavailable"
          ? "No approved runtime has checked this credential yet."
          : status === "ready"
            ? "A runtime decrypted this credential and will receive it for the run."
            : "A runtime could not decrypt this credential."),
      usageKey: usageKeyForInstance(instance, profile),
    };
  });
}

/** Roll per-runtime instance readiness up to the profile the user selects. */
export function annotateProfileCredentialStatus(
  profiles: HarnessProfile[],
  instances: HarnessInstance[],
): HarnessProfile[] {
  return profiles.map((profile) => {
    if (profile.credentials.length === 0) {
      return { ...profile, credentialStatus: "none", credentialDetail: null };
    }
    const mine = instances.filter((instance) => instance.profileId === profile.id);
    const ready = mine.find((instance) => instance.credentialStatus === "ready");
    if (ready) {
      return {
        ...profile,
        credentialStatus: "ready",
        credentialDetail: ready.credentialDetail ?? "A runtime decrypted this credential.",
      };
    }
    const unreadable = mine.find((instance) => instance.credentialStatus === "unreadable");
    if (unreadable) {
      return {
        ...profile,
        credentialStatus: "unreadable",
        credentialDetail: unreadable.credentialDetail ?? "A runtime could not decrypt this credential.",
      };
    }
    return {
      ...profile,
      credentialStatus: "unavailable",
      credentialDetail:
        "No approved runtime has checked this credential yet. Approve a runtime and rewrap the vault key for it.",
    };
  });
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
