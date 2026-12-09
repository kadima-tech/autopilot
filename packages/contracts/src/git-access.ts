import { openSealedValue, sealBytesForRecipient, type SealedBoxEnvelope } from "./harness-credentials";

/** One git configuration entry passed through `GIT_CONFIG_KEY_<n>` / `GIT_CONFIG_VALUE_<n>`. */
export type GitConfigEntry = [key: string, value: string];

const CONFIG_KEY = /^GIT_CONFIG_KEY_(\d+)$/;

function configCount(env: Record<string, string | undefined>): number {
  return Number.parseInt(env.GIT_CONFIG_COUNT ?? "0", 10) || 0;
}

/**
 * Environment that adds `entries` to git's configuration for one command.
 *
 * Entries go after any `GIT_CONFIG_*` entries `base` already holds, so a
 * caller's own per-command configuration is kept. Nothing is written to a
 * config file. The result holds only the variables to add, not `base`.
 */
export function gitConfigEnv(entries: GitConfigEntry[], base: Record<string, string | undefined> = {}): Record<string, string> {
  const start = configCount(base);
  const env: Record<string, string> = { GIT_CONFIG_COUNT: String(start + entries.length) };
  entries.forEach(([key, value], index) => {
    env[`GIT_CONFIG_KEY_${start + index}`] = key;
    env[`GIT_CONFIG_VALUE_${start + index}`] = value;
  });
  return env;
}

/**
 * Split an environment into its `GIT_CONFIG_*` entries, in order, and the
 * other variables, so the entries can be re-added after another process's own.
 */
export function splitGitConfigEnv(env: Record<string, string | undefined>): { env: Record<string, string>; config: GitConfigEntry[] } {
  const rest: Record<string, string> = {};
  const indexed: Array<[number, GitConfigEntry]> = [];
  for (const [name, value] of Object.entries(env)) {
    if (value === undefined || name === "GIT_CONFIG_COUNT" || name.startsWith("GIT_CONFIG_VALUE_")) continue;
    const key = CONFIG_KEY.exec(name);
    if (key) indexed.push([Number(key[1]), [value, env[`GIT_CONFIG_VALUE_${key[1]}`] ?? ""]]);
    else rest[name] = value;
  }
  indexed.sort((a, b) => a[0] - b[0]);
  return { env: rest, config: indexed.map(([, entry]) => entry) };
}

/**
 * What a worker needs to reach a forge with git: the forge's credential as
 * environment variables and git configuration (credential helpers, URL
 * rewrites). It travels sealed to the runtime's key (`LeaseGitForge.access`).
 */
export interface ForgeGitAccess {
  env: Record<string, string>;
  config: GitConfigEntry[];
}

/** Seal a forge credential to one runtime public key; only that runtime can open it. */
export function sealForgeGitAccess(access: ForgeGitAccess, recipientPublicKey: string): Promise<SealedBoxEnvelope> {
  return sealBytesForRecipient(new TextEncoder().encode(JSON.stringify(access)), recipientPublicKey);
}

/** Open a sealed forge credential with the runtime's secret key. */
export async function openForgeGitAccess(envelope: SealedBoxEnvelope, recipientSecretKey: Uint8Array | string): Promise<ForgeGitAccess> {
  const parsed = JSON.parse(new TextDecoder().decode(await openSealedValue(envelope, recipientSecretKey))) as Partial<ForgeGitAccess>;
  const env: Record<string, string> = {};
  for (const [name, value] of Object.entries(parsed.env ?? {})) if (typeof value === "string") env[name] = value;
  const config = (Array.isArray(parsed.config) ? parsed.config : []).filter(
    (entry): entry is GitConfigEntry => Array.isArray(entry) && typeof entry[0] === "string" && typeof entry[1] === "string",
  );
  return { env, config };
}

/** The environment a git command needs to use `access`, added after `base`'s own configuration. */
export function forgeGitAccessEnv(access: ForgeGitAccess, base: Record<string, string | undefined> = {}): Record<string, string> {
  return { ...access.env, ...gitConfigEnv(access.config, base) };
}

/**
 * Derive a human name from a remote URL.
 *
 * `git@github.com:acme/notes.git` and `https://github.com/acme/notes` both
 * become "notes"; the project name is only a last-resort fallback.
 */
export function repositoryNameFromRemote(remoteUrl: string | null | undefined): string | null {
  const raw = (remoteUrl ?? "").trim();
  if (!raw) return null;
  const cleaned = raw.replace(/\/+$/, "").replace(/\.git$/i, "");
  const parts = cleaned.split(/[\\/:]/).filter(Boolean);
  return parts.at(-1) ?? null;
}

/** The advisory lock both control-plane processes hold while writing a mirror; `$1` is the mirror's directory name. */
export const MIRROR_LOCK_KEY = "hashtextextended('autopilot-mirror:' || $1, 0)";

/**
 * Rejects every ref update except the lease's push ref, and every deletion.
 *
 * Git's own `receive.hideRefs` also refuses hidden refs, but the workstream
 * branch must stay advertised so a push sends only new objects, so the branch
 * itself is guarded here.
 */
export const GIT_PRE_RECEIVE_HOOK = `#!/bin/sh
# Installed by Autopilot for pushes through /api/git.
if [ -z "$AUTOPILOT_PUSH_REF" ]; then
  echo "autopilot: this repository accepts pushes only through a lease" >&2
  exit 1
fi
status=0
while read -r old new ref; do
  if [ "$ref" != "$AUTOPILOT_PUSH_REF" ]; then
    echo "autopilot: this lease may push only $AUTOPILOT_PUSH_REF, not $ref" >&2
    status=1
  fi
  case "$new" in
    *[!0]*) ;;
    *) echo "autopilot: deleting $ref is not allowed" >&2; status=1 ;;
  esac
done
exit $status
`;
