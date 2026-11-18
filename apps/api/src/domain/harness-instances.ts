import {
  isConfiguredAccount,
  type HarnessCredentialStatus,
  type HarnessInstance,
  type HarnessProfile,
  type HarnessUsage,
  type HarnessUsageWindow,
} from "@autopilot/contracts";
import { credentialKeyForProfile } from "./harness-credentials";

/**
 * Merge two sources into the accounts clients list:
 *
 *  - the accounts the user set up (profiles with a stored credential), which
 *    are what a run can use,
 *  - the sign-ins and config folders a runtime reported, which are candidates
 *    to set up unless they are one of those accounts.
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

/** Mark an allowance from a runtime that is offline: the last report, no longer live. */
export function offlineUsage(usage: HarnessUsage): HarnessUsage {
  if (usage.status !== "ok") return usage;
  return {
    ...usage,
    stale: true,
    detail: usage.detail ?? "The runtime is offline; showing the last reported allowance.",
  };
}

/**
 * The better of two reports of one account's allowance: a live reading beats
 * a stale one, any reading beats none, and the newer of two alike wins.
 */
export function preferredUsage(a: HarnessUsage | undefined, b: HarnessUsage): HarnessUsage {
  if (!a) return b;
  const rank = (usage: HarnessUsage) => (usage.status === "ok" ? (usage.stale ? 2 : 3) : usage.status === "error" ? 1 : 0);
  if (rank(a) !== rank(b)) return rank(a) > rank(b) ? a : b;
  return (b.fetchedAt ?? "") > (a.fetchedAt ?? "") ? b : a;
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

/** A harness's accounts as clients see them: what a run can use, and what was only found. */
export interface BuiltInstances {
  /** One row per configured account, with the usage a machine reported for it when one did. */
  instances: HarnessInstance[];
  /** Sign-ins and config folders machines reported that are not configured accounts. */
  found: HarnessInstance[];
}

/**
 * Split what the machines reported from what the user set up.
 *
 * Only a configured account (`isConfiguredAccount`) is offered for a run: it
 * carries its own credential, so it works on every approved computer. What a
 * machine merely has (its default sign-in, a config folder, a folder imported
 * without a credential) is a candidate to set up and is listed separately.
 */
export function buildHarnessInstances(
  harness: HarnessRef,
  reported: unknown,
  profiles: HarnessProfile[],
  /** What runtimes read with each configured account's own credential, by profile id. */
  profileUsage: ReadonlyMap<string, HarnessUsage> = new Map(),
): BuiltInstances {
  const byPath = new Map<string, HarnessProfile>();
  for (const profile of profiles) {
    const key = pathKey(profile.sourcePath);
    if (key && !byPath.has(key)) byPath.set(key, profile);
  }

  const instances: HarnessInstance[] = [];
  const found: HarnessInstance[] = [];
  const seen = new Set<string>();
  const reportedFor = new Set<string>();
  for (const raw of Array.isArray(reported) ? reported : []) {
    const instance = safeInstance(raw, harness);
    if (!instance || seen.has(instance.id)) continue;
    seen.add(instance.id);
    const profile = instance.configPath ? byPath.get(pathKey(instance.configPath) ?? "") : undefined;
    const row = { ...instance, name: profile?.name ?? instance.name, profileId: profile?.id ?? null };
    if (profile && isConfiguredAccount(profile.account)) {
      reportedFor.add(profile.id);
      const own = profileUsage.get(profile.id);
      instances.push(own ? { ...row, usage: preferredUsage(row.usage, own) } : row);
    } else {
      found.push(row);
    }
  }

  // An account whose credential lives in the vault or with the broker has no
  // folder on a machine, so no machine reports it. It is never given another
  // sign-in's identity or allowance: that would label it as someone else's.
  for (const profile of profiles) {
    if (!isConfiguredAccount(profile.account) || reportedFor.has(profile.id)) continue;
    instances.push({
      id: `${harness.id}:profile:${profile.id}`,
      harnessId: harness.id,
      runtimeId: harness.runtimeId,
      name: profile.name,
      account: null,
      configPath: profile.sourcePath ?? null,
      profileId: profile.id,
      usage: profileUsage.get(profile.id) ?? unavailableUsage("No usage has been reported for this account yet."),
    });
  }

  const byName = (a: HarnessInstance, b: HarnessInstance) => a.name.localeCompare(b.name);
  // The machine's default sign-in leads the candidates, then its other folders.
  const rank = (instance: HarnessInstance) => (instance.configPath ? 1 : 0);
  return { instances: instances.sort(byName), found: found.sort((a, b) => rank(a) - rank(b) || byName(a, b)) };
}
