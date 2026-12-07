import { execFile } from "node:child_process";
import { promisify } from "node:util";
import {
  sealForgeGitAccess,
  splitGitConfigEnv,
  type RepositoryOwnersView,
  type SealedBoxEnvelope,
} from "@autopilot/contracts";
import { local } from "./local";
import { remoteHost, type ProviderStatus, type RepoProvider } from "./types";

export * from "./ci";
export * from "./types";

/**
 * Forge registry.
 *
 * A plugin registers each forge; `local` is the platform's own fallback, so
 * a repository with no remote, or one on a forge nobody provides, still has a
 * defined integration path. Order matters only for auto-selection: forges in
 * registration order, the local fallback last.
 */
let forges: RepoProvider[] = [];

let cache: { at: number; statuses: ProviderStatus[] } | null = null;
const CACHE_TTL_MS = 15_000;

/** Replace the forges in effect. Called whenever the plugins in effect change. */
export function setForges(next: RepoProvider[]): void {
  forges = next.filter((forge) => forge.id !== local.id);
  cache = null;
}

function registry(): RepoProvider[] {
  return [...forges, local];
}

/** The forges in effect, in registration order, without the local fallback. */
export function forgesInEffect(): RepoProvider[] {
  return [...forges];
}

export function getProvider(id: string): RepoProvider | null {
  return registry().find((provider) => provider.id === id) ?? null;
}

export async function detectProviders(force = false): Promise<ProviderStatus[]> {
  if (!force && cache && Date.now() - cache.at < CACHE_TTL_MS) return cache.statuses;
  const statuses = await Promise.all(
    registry().map((provider) =>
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
 * Which provider owns this remote. An explicit choice wins; otherwise the
 * first forge that recognises the host does, falling back to the local mirror.
 */
export async function providerForRemote(remoteUrl: string | null, explicit?: string | null): Promise<RepoProvider> {
  if (explicit) {
    const chosen = getProvider(explicit);
    if (chosen) return chosen;
  }
  const host = (remoteHost(remoteUrl) ?? "").toLowerCase();
  if (!host) return local;
  return forges.find((forge) => forge.remoteHostsContaining?.some((part) => host.includes(part))) ?? local;
}

/** The environment git needs to reach `remoteUrl`: its forge's credential, or nothing. */
export async function forgeGitEnv(remoteUrl: string | null): Promise<NodeJS.ProcessEnv> {
  const provider = await providerForRemote(remoteUrl);
  return (await provider.gitEnv?.(remoteUrl)) ?? {};
}

/** The registered providers that report CI, in registration order. */
export function ciProviders(): RepoProvider[] {
  return registry().filter((provider) => provider.ci);
}

/**
 * The forge's git credential for `remoteUrl`, sealed to one approved public
 * key so it never crosses a connection in the clear. Null without a key or a
 * credential.
 */
export async function sealedForgeAccess(remoteUrl: string, publicKey: string | null): Promise<SealedBoxEnvelope | null> {
  const access = splitGitConfigEnv(await forgeGitEnv(remoteUrl).catch(() => ({})));
  const hasCredential = Object.keys(access.env).length > 0 || access.config.length > 0;
  return hasCredential && publicKey ? sealForgeGitAccess(access, publicKey).catch(() => null) : null;
}

/** The commit `branch` points at on `remoteUrl`, read with the forge's credential; null when the remote has no such branch. */
export async function forgeBranchTip(remoteUrl: string, branch: string, timeoutMs = 60_000): Promise<string | null> {
  const { stdout } = await promisify(execFile)("git", ["ls-remote", "--heads", remoteUrl, `refs/heads/${branch}`], {
    env: { ...process.env, ...(await forgeGitEnv(remoteUrl)), GIT_TERMINAL_PROMPT: "0" },
    timeout: timeoutMs,
  });
  return stdout.trim().split(/\s+/)[0] || null;
}

/** Every forge that can create a repository, with the owners its connected account can create one under. */
export async function repositoryOwners(): Promise<RepositoryOwnersView> {
  const creating = forges.filter((forge) => forge.repositories?.owners);
  return {
    forges: await Promise.all(
      creating.map(async (forge) => {
        try {
          return { forge: forge.id, label: forge.label, owners: await forge.repositories!.owners!(), error: null };
        } catch (err) {
          return { forge: forge.id, label: forge.label, owners: [], error: err instanceof Error ? err.message : String(err) };
        }
      }),
    ),
  };
}
