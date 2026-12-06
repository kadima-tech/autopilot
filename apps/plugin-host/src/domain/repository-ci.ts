import type { CiObservation } from "@autopilot/contracts";
import type { Db } from "../db";
import { CiStore } from "./ci-store";
import {
  CiError,
  ciProviders,
  getProvider,
  latestCommitRuns,
  mergeRuns,
  parseRepoSlug,
  providerForRemote,
  rollupStatus,
  type CiCheckStatus,
  type CiRun,
  type CiRunDetail,
  type CiScope,
  type RepoProvider,
} from "./providers";
import { parseStoredChange } from "./views";

type Row = Record<string, any>;

/** A provider a repository's CI can be assigned to. */
export interface CiProviderChoice {
  id: string;
  label: string;
  /** What the target is called there and a starting value (the repository's own slug). */
  defaultTarget: string;
}

/** Why there are no results, or `ok`. Results are never carried alongside a failure. */
export type CiState = "ok" | "unconfigured" | "connection_required" | "denied" | "error";

interface CiSourceView {
  provider: string;
  label: string;
  target: string;
  assigned: boolean;
}

interface CiBase {
  state: CiState;
  repository: string;
  /** Where the code is hosted, independent of where CI runs. */
  host: string | null;
  source: CiSourceView | null;
  /** When the provider last answered; null when it did not. */
  verifiedAt: string | null;
  message: string | null;
}

/** A workstream's CI: the runs of the branch it builds against and of its change request. Never the default branch's. */
export interface BranchCiView extends CiBase {
  providers: CiProviderChoice[];
  branch: string;
  /** The change request the runs include, when the workstream has one. */
  change: number | null;
  /**
   * The commits whose runs were looked up by commit, not taken from the
   * branch's history: the head the workstream pushed and its change
   * request's head. Every run of these is in `runs`.
   */
  commits: string[];
  runs: CiRun[];
}

/** One repository's default-branch CI, for the project that owns it. */
export interface DefaultBranchCiView extends CiBase {
  repositoryId: string;
  branch: string;
  scope: CiScope | null;
}

/** A workstream's CI in one word for the selector, with when it was read. */
export interface CiSummary {
  workstreamId: string;
  state: CiState;
  /** The newest commit's runs rolled up; null when nothing was read or nothing ran. */
  status: CiCheckStatus | null;
  conclusion: string | null;
  verifiedAt: string | null;
  /** Why there is no state, when one could not be read. */
  message?: string | null;
}

/** How long a summary is reused before the provider is asked again. */
const SUMMARY_TTL_MS = 60_000;
/** The most workstreams one summary read covers. */
export const SUMMARY_LIMIT = 50;

const UNCONFIGURED = "CI is not configured for this repository. Choose a provider and target in CI source.";

/**
 * The commits a workstream's CI is about: the head it pushed and the head of
 * its change request (as last synced, unless `changeHead` gives it). Either
 * may be unknown.
 */
export function workstreamCommits(ws: Row, changeHead = storedChangeHead(ws)): string[] {
  const pushed = typeof ws.head_sha === "string" ? ws.head_sha.trim() : "";
  return [...new Set([changeHead.trim(), pushed].filter(Boolean))];
}

/** The head of the workstream's change request as the sync last stored it, or "". */
function storedChangeHead(ws: Row): string {
  return parseStoredChange(ws.pr_status)?.headSha?.trim() ?? "";
}

/** A provider's refusal as the state a client names. */
function failureState(err: unknown): { state: CiState; message: string } {
  const message = err instanceof Error ? err.message : String(err);
  if (!(err instanceof CiError)) return { state: "error", message };
  const state: CiState = err.failure === "no_connection" ? "connection_required" : err.failure === "denied" ? "denied" : "error";
  return { state, message };
}

/**
 * A repository's live CI, read through whichever registered provider it is
 * assigned to. With no assignment the provider that hosts the code is used
 * when it reports CI. Nothing here names a provider, and nothing here
 * re-runs, cancels or merges.
 */
export class RepositoryCi {
  private readonly cache = new Map<string, { at: number; summary: CiSummary }>();

  constructor(
    private readonly db: Db,
    private readonly store = new CiStore(),
    /** Told each reading of a workstream's CI, and why it failed, to record it (`ciObserver`). */
    private readonly observed?: (workstreamId: string, reading: CiObservation, message?: string | null) => Promise<void>,
  ) {}

  private async workstream(workstreamId: string): Promise<{ ws: Row; repo: Row }> {
    const ws = await this.db.one<Row>(`select id, repo_id, branch, pr_number, pr_status, head_sha from workstreams where id = $1`, [
      workstreamId,
    ]);
    if (!ws) throw new Error("unknown workstream");
    const repo = ws.repo_id ? await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]) : null;
    if (!repo) throw new Error("This workstream has no repository.");
    return { ws, repo };
  }

  private choices(repo: Row): CiProviderChoice[] {
    const slug = parseRepoSlug(repo.remote_url ?? null) ?? "";
    return ciProviders().map((provider) => ({
      id: provider.id,
      label: provider.ciLabel ?? provider.label,
      defaultTarget: provider.ci?.defaultTarget?.(slug) ?? slug,
    }));
  }

  /** The assigned provider and target, else the host's own. */
  private async resolve(repo: Row): Promise<{ provider: RepoProvider; target: string; assigned: boolean } | null> {
    const slug = parseRepoSlug(repo.remote_url ?? null);
    if (repo.ci_provider && repo.ci_target) {
      const provider = getProvider(String(repo.ci_provider));
      if (provider?.ci) return { provider, target: String(repo.ci_target), assigned: true };
    }
    if (!repo.remote_url || !slug) return null;
    const hosting = await providerForRemote(String(repo.remote_url), repo.provider ?? null);
    if (!hosting.ci) return null;
    return { provider: hosting, target: hosting.ci.defaultTarget?.(slug) ?? slug, assigned: false };
  }

  /**
   * The head of the workstream's change request: as stored, else asked of the
   * forge, so a change request the sync has not recorded a head for is still
   * looked up by commit. A forge that cannot answer leaves it unknown.
   */
  private async changeHead(ws: Row, repo: Row, change: number | null): Promise<string> {
    const stored = storedChangeHead(ws);
    if (stored || change == null || !repo.remote_url) return stored;
    const slug = parseRepoSlug(String(repo.remote_url));
    if (!slug) return "";
    const remoteUrl = String(repo.remote_url);
    try {
      const forge = await providerForRemote(remoteUrl, repo.provider ?? null);
      return await this.store.changeHead({ provider: forge.id, target: slug }, change, async () =>
        ((await forge.getChangeRequest({ slug, remoteUrl }, change)).headSha ?? "").trim(),
      );
    } catch {
      return "";
    }
  }

  /**
   * Read through the repository's CI source. `read` gets the provider and
   * target; the answer is `ok` with what it returned, or the state that says
   * why there is none.
   */
  private async read<T>(
    repo: Row,
    read: (chosen: { provider: RepoProvider; target: string }) => Promise<T>,
  ): Promise<CiBase & { result: T | null }> {
    const hosting = repo.remote_url ? await providerForRemote(String(repo.remote_url), repo.provider ?? null) : null;
    const base = { repository: String(repo.name), host: hosting?.label ?? null, verifiedAt: null, result: null };
    const chosen = await this.resolve(repo);
    if (!chosen?.provider.ci) return { ...base, state: "unconfigured", source: null, message: UNCONFIGURED };
    const source = {
      provider: chosen.provider.id,
      label: chosen.provider.ciLabel ?? chosen.provider.label,
      target: chosen.target,
      assigned: chosen.assigned,
    };
    try {
      const result = await read(chosen);
      return { ...base, state: "ok", source, verifiedAt: new Date().toISOString(), message: null, result };
    } catch (err) {
      return { ...base, ...failureState(err), source };
    }
  }

  /**
   * The runs of the workstream's branch and its change request, newest first.
   * The branch's history is a window; the commits the workstream is about (its
   * pushed head, its change request's head) are looked up by commit, from the
   * store or else the provider, so their runs are never missing because they
   * fell outside the window or were filed under another branch.
   */
  async view(workstreamId: string): Promise<BranchCiView> {
    const { ws, repo } = await this.workstream(workstreamId);
    const branch = String(ws.branch ?? "");
    const change = ws.pr_number == null ? null : Number(ws.pr_number);
    const commits = workstreamCommits(ws, await this.changeHead(ws, repo, change));
    const { result, ...read } = await this.read(repo, async ({ provider, target }) => {
      // A workstream with no branch yet has no history of its own; asking a provider for "" would answer every branch's.
      if (!branch && commits.length === 0) return [];
      const ci = provider.ci!;
      const place = { provider: provider.id, target };
      const history = branch ? await ci.runs(target, branch, change) : [];
      this.store.observe(place, history);
      const own = await Promise.all(commits.map((sha) => this.store.commitRuns(place, sha, () => ci.commitRuns(target, sha))));
      // The live history comes first, so a run it lists is shown as it is now.
      return mergeRuns([history, ...own]);
    });
    const view: BranchCiView = { ...read, providers: this.choices(repo), branch, change, commits, runs: result ?? [] };
    this.remember(workstreamId, view);
    return view;
  }

  private remember(workstreamId: string, view: BranchCiView): void {
    const latest = latestCommitRuns(view.runs);
    const status = latest.length ? rollupStatus(latest) : null;
    const failed = latest.find((run) => run.status === status && run.conclusion);
    const conclusion = failed?.conclusion ?? null;
    this.cache.set(workstreamId, {
      at: Date.now(),
      summary: { workstreamId, state: view.state, status, conclusion, verifiedAt: view.verifiedAt, message: view.message },
    });
    void this.observed?.(workstreamId, { state: view.state, status, conclusion, verifiedAt: view.verifiedAt ?? null }, view.message).catch(() => undefined);
  }

  /**
   * Each workstream's CI in one word, for the selector. A summary read in the
   * last minute is reused; a workstream that cannot be read says so.
   */
  async summaries(workstreamIds: string[]): Promise<CiSummary[]> {
    const ids = [...new Set(workstreamIds.map((id) => id.trim()).filter(Boolean))].slice(0, SUMMARY_LIMIT);
    return Promise.all(
      ids.map(async (id) => {
        const cached = this.cache.get(id);
        if (cached && Date.now() - cached.at < SUMMARY_TTL_MS) return cached.summary;
        try {
          await this.view(id);
          return this.cache.get(id)!.summary;
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          await this.observed?.(id, { state: "error", status: null, conclusion: null, verifiedAt: null }, message).catch(() => undefined);
          return { workstreamId: id, state: "error" as const, status: null, conclusion: null, verifiedAt: null, message };
        }
      }),
    );
  }

  /** One run's jobs, steps and logs, through the repository's CI source. */
  async run(workstreamId: string, runId: string): Promise<CiRunDetail> {
    const chosen = await this.resolve((await this.workstream(workstreamId)).repo);
    const ci = chosen?.provider.ci;
    if (!chosen || !ci) throw new CiError("refused", "No CI source is assigned.");
    return this.store.run({ provider: chosen.provider.id, target: chosen.target }, runId, () => ci.run(chosen.target, runId));
  }

  /** The default branch's CI of every repository a project owns: where the default branch's CI is shown. */
  async project(projectId: string): Promise<DefaultBranchCiView[]> {
    const repos = await this.db.rows<Row>(`select * from repos where project_id = $1 order by created_at, name`, [projectId]);
    return Promise.all(
      repos.map(async (repo) => {
        const branch = String(repo.default_branch ?? "main");
        const { result, ...read } = await this.read(repo, ({ provider, target }) => provider.ci!.head(target, branch));
        return { ...read, repositoryId: String(repo.id), branch, scope: result };
      }),
    );
  }

  /** Save where the repository's CI lives; a null provider goes back to the code host's own. */
  async assign(workstreamId: string, provider: string | null, target: string | null): Promise<void> {
    const { repo } = await this.workstream(workstreamId);
    this.cache.clear();
    this.store.clear();
    if (!provider) {
      await this.db.rows(`update repos set ci_provider = null, ci_target = null, updated_at = now() where id = $1`, [repo.id]);
      return;
    }
    if (!getProvider(provider)?.ci) throw new Error("That provider does not report CI.");
    const trimmed = (target ?? "").trim();
    if (!trimmed) throw new Error("Enter the CI target for that provider.");
    await this.db.rows(`update repos set ci_provider = $2, ci_target = $3, updated_at = now() where id = $1`, [
      repo.id,
      provider,
      trimmed,
    ]);
  }
}
