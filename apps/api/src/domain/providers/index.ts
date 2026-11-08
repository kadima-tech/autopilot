import { github } from "./github";
import { gitlab } from "./gitlab";
import { local } from "./local";
import { remoteHost, type ProviderStatus, type RepoProvider } from "./types";

export * from "./types";

/**
 * Provider registry.
 *
 * Detection is cached briefly because the UI asks often and each probe is an
 * authenticated round trip. Order matters only for auto-selection: real forges
 * before the local fallback.
 */
const registry = new Map<string, RepoProvider>([
  [github.id, github],
  [gitlab.id, gitlab],
  [local.id, local],
]);

let cache: { at: number; statuses: ProviderStatus[] } | null = null;
const CACHE_TTL_MS = 15_000;

export function getProvider(id: string): RepoProvider | null {
  return registry.get(id) ?? null;
}

export async function detectProviders(force = false): Promise<ProviderStatus[]> {
  if (!force && cache && Date.now() - cache.at < CACHE_TTL_MS) return cache.statuses;
  const statuses = await Promise.all(
    Array.from(registry.values()).map((provider) =>
      provider.detect().catch(
        (err): ProviderStatus => ({
          id: provider.id,
          label: provider.label,
          available: false,
          account: null,
          host: null,
          detail: err instanceof Error ? err.message : String(err),
          capabilities: { push: false, changeRequests: false },
        }),
      ),
    ),
  );
  cache = { at: Date.now(), statuses };
  return statuses;
}

/**
 * Which provider owns this remote. An explicit choice wins; otherwise the host
 * decides, falling back to the local mirror so a repo with no remote still has
 * a defined integration path.
 */
export async function providerForRemote(remoteUrl: string | null, explicit?: string | null): Promise<RepoProvider> {
  if (explicit) {
    const chosen = getProvider(explicit);
    if (chosen) return chosen;
  }
  const host = (remoteHost(remoteUrl) ?? "").toLowerCase();
  if (!host) return local;
  if (host === "github.com" || host.endsWith(".github.com") || host.includes("github")) return github;
  if (host.includes("gitlab")) return gitlab;
  return local;
}
