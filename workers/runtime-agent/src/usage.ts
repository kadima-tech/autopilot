import path from "node:path";
import {
  type DetectedHarness,
  type HarnessConfigCandidate,
  type HarnessInstance,
  type HarnessUsage,
} from "@autopilot/contracts";
import { configLayout } from "./harnesses";
import { workerHarness } from "./harness-modules";
import { emptyUsage } from "./harness-modules/usage-kit";
import { homeDir, samePath } from "./util/paths";

// Parsers live in their harness's module; re-exported for the existing tests.
export { emptyUsage } from "./harness-modules/usage-kit";

/**
 * Harness accounts and their allowances.
 *
 * The platform already detects *that* a harness is installed. This module goes
 * one level deeper: it finds each identity the harness can run as (Claude Code
 * keeps one config directory per account, for example) and reads the allowance
 * that identity's own sign-in already knows about.
 *
 * Probes are read-only. The only network calls are to the provider's usage
 * endpoint, using the token the harness itself stored; tokens are never logged
 * or returned to the control plane. Nothing here refreshes or rewrites a
 * credential — that is the harness's job, and doing it here would race it.
 */

const USAGE_CACHE_MS = 5 * 60_000;

const usageCache = new Map<string, { at: number; usage: HarnessUsage }>();

/**
 * One allowance read through the shared cache. Successful reads are stable for
 * the provider's cooldown window; a missing sign-in should recover quickly
 * once the user logs in, not in five minutes. A failed refresh keeps the last
 * good numbers, clearly marked stale — blanking a meter is worse than showing
 * yesterday's value with a warning.
 */
export async function cachedUsage(cacheKey: string, probe: () => Promise<HarnessUsage>): Promise<HarnessUsage> {
  const cached = usageCache.get(cacheKey);
  const ttl = cached?.usage.status === "ok" ? USAGE_CACHE_MS : 60_000;
  if (cached && Date.now() - cached.at < ttl) return cached.usage;

  let usage: HarnessUsage;
  try {
    usage = await probe();
  } catch (err) {
    usage = emptyUsage(
      `Usage probe failed: ${err instanceof Error ? err.message : String(err)}`,
      "error",
    );
  }

  if (cached && usage.status !== "ok") {
    usage = { ...cached.usage, stale: true, detail: usage.detail };
  }

  usageCache.set(cacheKey, { at: Date.now(), usage });
  return usage;
}

/** Drop a cached allowance, so the next read asks the provider again. */
export function forgetUsage(cacheKey: string): void {
  usageCache.delete(cacheKey);
}

export const NO_USAGE_SOURCE = "No usage source for this harness yet.";

function usageFor(instance: HarnessInstance): Promise<HarnessUsage> {
  return cachedUsage(`${instance.harnessId}:${instance.configPath ?? instance.id}`, async () => {
    const probe = workerHarness(instance.harnessId)?.usage;
    return probe ? await probe(instance) : emptyUsage(NO_USAGE_SOURCE);
  });
}

/* ------------------------------------------------------------------ */
/* Instance discovery                                                  */
/* ------------------------------------------------------------------ */

async function accountFor(harnessId: string, configPath: string | null): Promise<string | null> {
  const dir =
    configPath ??
    (() => {
      const layout = configLayout(harnessId);
      return layout.dirs.length > 0 ? path.join(homeDir(), layout.dirs[0]) : null;
    })();
  if (!dir) return null;
  return (await workerHarness(harnessId)?.account?.(dir)) ?? null;
}

function variantName(defaultPath: string | null, configPath: string | null): string {
  if (!configPath) return "Default";
  if (defaultPath && samePath(configPath, defaultPath)) return "Default";
  const base = path.basename(configPath);
  const defaultBase = defaultPath ? path.basename(defaultPath) : "";
  if (defaultBase && base.startsWith(`${defaultBase}-`)) return base.slice(defaultBase.length + 1);
  return base;
}

async function makeInstance(
  runtimeId: string,
  harness: DetectedHarness,
  configPath: string | null,
  defaultPath: string | null,
): Promise<HarnessInstance> {
  return {
    id: `${runtimeId}:${harness.id}:${configPath ?? "default"}`,
    harnessId: harness.id,
    runtimeId,
    name: variantName(defaultPath, configPath),
    account: await accountFor(harness.id, configPath),
    configPath,
    profileId: null,
    usage: emptyUsage("Usage not refreshed yet."),
  };
}

/**
 * One instance per config directory the harness can run as, plus the ambient
 * config when nothing was discovered. Distinguishing these is the whole point:
 * two Claude accounts are two rows, not one row called "Claude Code".
 */
export async function detectInstances(
  harnesses: DetectedHarness[],
  candidates: HarnessConfigCandidate[],
  runtimeId: string,
): Promise<HarnessInstance[]> {
  const instances: HarnessInstance[] = [];

  for (const harness of harnesses) {
    if (!harness.installed) continue;
    const layout = configLayout(harness.id);
    const defaultPath = layout.dirs.length > 0 ? path.join(homeDir(), layout.dirs[0]) : null;
    const dirs = candidates.filter(
      (candidate) => candidate.harnessId === harness.id && candidate.kind === "dir",
    );

    if (dirs.length === 0) {
      const ambient = workerHarness(harness.id)?.ambientInstance?.(runtimeId);
      if (ambient) {
        instances.push(ambient);
        continue;
      }
      instances.push(await makeInstance(runtimeId, harness, defaultPath, defaultPath));
      continue;
    }

    // A machine may only have variant directories (~/.claude-work) and no
    // default one. The ambient config still exists as a runnable identity, so
    // keep a row for it instead of letting the first variant masquerade as the
    // default in a settings-only profile.
    const hasDefault = dirs.some(
      (candidate) => defaultPath !== null && samePath(candidate.path, defaultPath),
    );
    if (defaultPath !== null && !hasDefault) {
      instances.push(await makeInstance(runtimeId, harness, defaultPath, defaultPath));
    }

    for (const candidate of dirs) {
      instances.push(await makeInstance(runtimeId, harness, candidate.path, defaultPath));
    }
  }

  return instances;
}

export async function attachUsage(instances: HarnessInstance[]): Promise<HarnessInstance[]> {
  return Promise.all(
    instances.map(async (instance) => ({ ...instance, usage: await usageFor(instance) })),
  );
}

/** Change signature of one allowance: ignores probe timestamps but moves when a meter does. */
export function usageSignature(usage: HarnessUsage): string {
  const windows = usage.windows
    .map(
      (window) =>
        `${window.key}:${window.usedPercent ?? ""}:${window.remaining ?? ""}:${window.limit ?? ""}:` +
        `${window.resetsAt ?? ""}:${window.unlimited ? "unlimited" : ""}`,
    )
    .join(",");
  return [
    usage.status,
    usage.subscription ?? "",
    usage.plan ?? "",
    usage.allowance,
    usage.stale ? "stale" : "",
    usage.detail ?? "",
    windows,
  ].join(":");
}

/** Change signature that ignores probe timestamps but moves when a meter does. */
export function instanceSignature(instances: HarnessInstance[]): string {
  return instances
    .map((instance) => [instance.id, instance.name, instance.account ?? "", usageSignature(instance.usage)].join(":"))
    .sort()
    .join("|");
}
