import type { RepoManager } from "./repo-manager";

/** Enough of RepoManager to create and prepare a task; nothing touches git or the disk. */
export function fakeRepos(root = "/tmp/autopilot-test"): RepoManager {
  return {
    prepareMirror: async () => `${root}/repo.git`,
    createBranch: async () => {},
    homePath: (workstreamId: string) => `${root}/${workstreamId}`,
    fetchBase: async () => ({ ref: "refs/heads/main" }),
  } as unknown as RepoManager;
}
