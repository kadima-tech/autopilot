import type { Db } from "../db";
import { forgeRefused } from "./git-errors";
import { providerForRemote } from "./providers";

/**
 * Turn a refused git operation into the forge's existing reconnect state.
 *
 * The run still fails; this only makes the failure actionable: the provider
 * writes its persisted `needs_reauth` marker and returns a message naming the
 * account and scope to fix. Null means this was not a credential refusal, or
 * the provider cannot name the fix, so the run keeps git's own message.
 */
export async function noteForgeAuthFailure(input: {
  db: Db;
  projectId: string;
  remoteUrl: string | null;
  error: string;
}): Promise<string | null> {
  if (!input.remoteUrl || !forgeRefused(input.error)) return null;
  const provider = await providerForRemote(input.remoteUrl).catch(() => null);
  if (!provider?.gitAuthFailure) return null;
  return provider
    .gitAuthFailure({ db: input.db, projectId: input.projectId, remoteUrl: input.remoteUrl, error: input.error })
    .catch(() => null);
}
