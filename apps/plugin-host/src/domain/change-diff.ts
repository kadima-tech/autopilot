import { providerForRemote } from "./providers/index";
import type { BranchComparison } from "./providers/types";

/**
 * What a change request changed, read from its forge. A change request number
 * reads the request itself (so it answers after the branch is gone, as a
 * merged one's is); without one the head branch is compared with the base.
 * Nodes that look at a change (review, technical debt) read it here.
 */
export async function readChangeDiff(input: {
  remoteUrl: string;
  number: number | null;
  base?: string | null;
  head?: string | null;
}): Promise<BranchComparison> {
  const provider = await providerForRemote(input.remoteUrl);
  return input.number != null && provider.changeRequestDiff
    ? provider.changeRequestDiff(input.remoteUrl, input.number)
    : provider.compare(input.remoteUrl, input.base?.trim() || "main", input.head?.trim() || "");
}
