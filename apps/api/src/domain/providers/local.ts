import {
  remoteHost,
  type BranchComparison,
  type ChangeRequest,
  type ChangeRequestInput,
  type ChangeRequestStatus,
  type MergeChangeRequestInput,
  type MergeChangeRequestResult,
  type ProviderStatus,
  type RepoProvider,
} from "./types";

/**
 * The local mirror, as a provider.
 *
 * Integration without a forge is a fast-forward of `base_branch` inside the
 * bare mirror — the behaviour the platform already had. Modelling it as a
 * provider keeps "no remote configured" from becoming a special case in the
 * command pipeline: the UI can always ask "where does this change go?" and get
 * an honest answer.
 */
class LocalProvider implements RepoProvider {
  id = "local";
  label = "Local mirror";

  async detect(): Promise<ProviderStatus> {
    return {
      id: this.id,
      label: this.label,
      available: true,
      account: null,
      host: remoteHost(null),
      detail: "integrates by fast-forward; no remote or review step",
      capabilities: { push: false, changeRequests: false },
    };
  }

  async push(): Promise<void> {
    throw new Error("the local mirror has no remote to push to");
  }

  async createChangeRequest(_input: ChangeRequestInput): Promise<ChangeRequest> {
    throw new Error("the local mirror has no change requests — use Integrate to fast-forward into the base branch");
  }

  async getChangeRequest(_repo: { slug: string; remoteUrl: string | null }, _number: number): Promise<ChangeRequestStatus> {
    throw new Error("the local mirror has no change requests — there is no pull request to read");
  }

  async markChangeRequestReady(_input: { repo: { slug: string; remoteUrl: string | null }; number: number }): Promise<ChangeRequestStatus> {
    throw new Error("the local mirror has no drafts — there is no pull request to mark ready");
  }

  async mergeChangeRequest(_input: MergeChangeRequestInput): Promise<MergeChangeRequestResult> {
    throw new Error("the local mirror cannot merge a pull request — use Integrate to fast-forward into the base branch");
  }

  async commentOnChangeRequest(): Promise<void> {
    throw new Error("the local mirror has no change request to comment on");
  }

  async compare(): Promise<BranchComparison> {
    throw new Error("the local mirror has no forge to compare branches on");
  }
}

export const local = new LocalProvider();
