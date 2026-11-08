export const MAX_UPDATE_COMMITS = 20;

export interface UpdateCommit {
  sha: string;
  subject: string;
  date: string;
}

export interface UpdateStatus {
  behind: boolean;
  currentSha: string;
  remoteSha: string;
  commits: UpdateCommit[];
  error?: string;
}

export function normalizeSha(sha: string): string {
  return sha.trim().toLowerCase();
}

/**
 * `git log --format=%H%x00%cI%x00%s` emits one NUL-delimited record per line.
 * Keeping this pure means the comparison rules can be tested without a repo.
 */
export function parseCommitLog(output: string): UpdateCommit[] {
  return output
    .split("\n")
    .map((line) => line.replace(/\r$/, ""))
    .filter((line) => line.trim() !== "")
    .map((line) => {
      const [sha = "", date = "", subject = ""] = line.split("\u0000");
      return { sha: sha.trim(), subject, date: date.trim() };
    })
    .filter((commit) => commit.sha !== "");
}

/**
 * A running process is behind when it is on a different commit and the remote
 * has commits the local HEAD does not. A preview instance that is ahead of
 * origin/main therefore stays quiet instead of offering a downgrade.
 */
export function compareUpdates(
  currentSha: string,
  remoteSha: string,
  commits: readonly UpdateCommit[],
  limit = MAX_UPDATE_COMMITS,
): UpdateStatus {
  const current = currentSha.trim();
  const remote = remoteSha.trim();
  const visible = commits.slice(0, Math.max(0, Math.floor(limit)));
  const behind =
    normalizeSha(current) !== "" &&
    normalizeSha(remote) !== "" &&
    normalizeSha(current) !== normalizeSha(remote) &&
    visible.length > 0;

  return {
    behind,
    currentSha: current,
    remoteSha: remote,
    commits: visible,
  };
}

export function updateError(currentSha: string, error: string, remoteSha = ""): UpdateStatus {
  return {
    behind: false,
    currentSha: currentSha.trim(),
    remoteSha: remoteSha.trim(),
    commits: [],
    error,
  };
}
