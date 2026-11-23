import type { Db } from "../db";

type Row = Record<string, any>;

/**
 * Switching repository: an engineering agent that finds its checkout is the
 * wrong repository of its project moves the work to the right one instead of
 * recording discovery as blocked.
 *
 * The agent asks with `autopilot repo switch <repo>`. The request is recorded
 * on the run and applied when the run ends: the wrong checkout is never pushed
 * and opens no pull request, its workstream is closed, and the same work
 * starts again in the chosen repository through the ordinary start path (the
 * project's autonomy, the ticket's harness and discovery all apply there).
 */

export const REPO_SWITCH_COMMAND = "autopilot repo switch";
export const REPO_SWITCH_REASON_MAX = 1000;

export interface ProjectRepo {
  id: string;
  name: string;
  remoteUrl: string | null;
}

/** What a run recorded with `autopilot repo switch`. */
export interface RepoSwitchRequest {
  repoId: string;
  repoName: string;
  fromRepoId: string | null;
  fromRepoName: string | null;
  reason: string;
  requestedAt: string;
}

/** The project's repositories, in the order the project lists them. */
export async function projectRepos(db: Db, projectId: string): Promise<ProjectRepo[]> {
  const rows = await db.rows<Row>(
    `select id, name, remote_url from repos where project_id = $1 order by sort_order asc, created_at asc`,
    [projectId],
  );
  return rows.map((row) => ({ id: String(row.id), name: String(row.name), remoteUrl: row.remote_url ? String(row.remote_url) : null }));
}

/** Only a project with another repository to move to offers the switch. */
export function repoSwitchOffered(repos: ProjectRepo[], currentRepoId: string | null | undefined): boolean {
  return repos.length > 1 && repos.some((repo) => repo.id !== currentRepoId);
}

/** The repository a request names, by id or (case-insensitively) by name. */
export function findProjectRepo(repos: ProjectRepo[], wanted: string): ProjectRepo | null {
  const key = wanted.trim();
  if (!key) return null;
  return repos.find((repo) => repo.id === key) ?? repos.find((repo) => repo.name.toLowerCase() === key.toLowerCase()) ?? null;
}

function repoLine(repo: ProjectRepo, current: boolean): string {
  return `- ${repo.name}${repo.remoteUrl ? ` (${repo.remoteUrl})` : ""}${current ? " — this checkout" : ""}`;
}

/**
 * The brief section that tells the agent which repository it is in, which
 * others the project has, and how to move. Empty when there is nowhere to go.
 */
export function repoSwitchPrompt(repos: ProjectRepo[], currentRepoId: string | null | undefined): string {
  if (!repoSwitchOffered(repos, currentRepoId)) return "";
  const lines = repos.map((repo) => repoLine(repo, repo.id === currentRepoId));
  return `\n\n## Repositories

This project has several repositories. This run's checkout is the one marked below.

${lines.join("\n")}

If the ticket targets another of these repositories, do not work around it and do not record discovery as blocked for it. Move the ticket instead:

    ${REPO_SWITCH_COMMAND} <repository name> --reason "<why this checkout is the wrong one>"

Then stop without changing anything: this run opens no pull request, its workstream is closed, and the ticket starts again in that repository. If the repository the ticket needs is not listed, record discovery as blocked and name it.`;
}

export type RepoSwitchCheck = { ok: true; request: RepoSwitchRequest } | { ok: false; error: string };

/**
 * Whether a run may move to the repository it asked for. Refuses a repository
 * outside the project, the one it is already in, a run whose work is already
 * published, a conflict-fix run (it exists to repair this branch) and a
 * second request.
 */
export function checkRepoSwitch(
  input: { repo?: unknown; reason?: unknown },
  context: { repos: ProjectRepo[]; run: Row; ws: Row; now?: Date },
): RepoSwitchCheck {
  const { repos, run, ws } = context;
  const wanted = typeof input.repo === "string" ? input.repo : "";
  if (!wanted.trim()) return { ok: false, error: "Name the repository to move to." };
  if (run.repo_switch) return { ok: false, error: "This run already asked to switch repository. Stop now." };
  if (String(run.mode ?? "work") === "conflict_fix") {
    return { ok: false, error: "A conflict-fix run repairs this branch and cannot switch repository." };
  }
  if (ws.pr_url) {
    return { ok: false, error: "This workstream already has a pull request, so its repository is settled. Start a new ticket for the other repository." };
  }
  const target = findProjectRepo(repos, wanted);
  if (!target) {
    const names = repos.map((repo) => repo.name).join(", ") || "none";
    return {
      ok: false,
      error: `"${wanted.trim()}" is not a repository of this project (it has: ${names}). If the ticket needs a repository the project does not have, record discovery as blocked and name it.`,
    };
  }
  const current = repos.find((repo) => repo.id === ws.repo_id) ?? null;
  if (target.id === ws.repo_id) return { ok: false, error: `This run is already in ${target.name}.` };
  const reason = typeof input.reason === "string" ? input.reason.trim().slice(0, REPO_SWITCH_REASON_MAX) : "";
  return {
    ok: true,
    request: {
      repoId: target.id,
      repoName: target.name,
      fromRepoId: current?.id ?? null,
      fromRepoName: current?.name ?? null,
      reason,
      requestedAt: (context.now ?? new Date()).toISOString(),
    },
  };
}

/** The request stored on a run, or null when it made none. */
export function repoSwitchOf(run: Row | null | undefined): RepoSwitchRequest | null {
  let raw = run?.repo_switch;
  if (typeof raw === "string") {
    try {
      raw = JSON.parse(raw);
    } catch {
      return null;
    }
  }
  if (!raw || typeof raw !== "object" || !raw.repoId) return null;
  return {
    repoId: String(raw.repoId),
    repoName: String(raw.repoName ?? raw.repoId),
    fromRepoId: raw.fromRepoId ? String(raw.fromRepoId) : null,
    fromRepoName: raw.fromRepoName ? String(raw.fromRepoName) : null,
    reason: String(raw.reason ?? ""),
    requestedAt: String(raw.requestedAt ?? ""),
  };
}

export async function saveRepoSwitch(db: Db, runId: string, request: RepoSwitchRequest): Promise<void> {
  await db.rows(`update runs set repo_switch = $2::jsonb where id = $1`, [runId, JSON.stringify(request)]);
}

/** What the agent is told once the request is recorded. */
export function repoSwitchAccepted(request: RepoSwitchRequest): string {
  return `Recorded. When this run ends the ticket starts again in ${request.repoName}. Stop now: change nothing here, and do not open a pull request or record discovery.`;
}

/** The old workstream's account of the move; the new one's start message. */
export function repoSwitchMessage(request: RepoSwitchRequest, outcome: { workstreamId?: string; error?: string }): string {
  const from = request.fromRepoName ? ` from ${request.fromRepoName}` : "";
  const why = request.reason ? ` Reason: ${request.reason}` : "";
  if (outcome.error) {
    return `The agent asked to move this work${from} to ${request.repoName}, but it could not be started there: ${outcome.error}${why}`;
  }
  const where = outcome.workstreamId ? ` (${outcome.workstreamId})` : "";
  return `Moved${from} to ${request.repoName}: the agent found this checkout was the wrong repository. The work continues in a new workstream${where}; this one is closed without a pull request.${why}`;
}

/** The objective of the restarted work, telling the next run why it is there. */
export function repoSwitchObjective(objective: string, request: RepoSwitchRequest): string {
  const from = request.fromRepoName ?? "another repository";
  const why = request.reason ? ` because: ${request.reason}` : ".";
  return `${objective}\n\nThis work moved here from ${from}${why}`.trim();
}
