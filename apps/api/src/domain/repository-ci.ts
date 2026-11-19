import type { Db } from "../db";
import {
  CiError,
  ciProviders,
  getProvider,
  parseRepoSlug,
  providerForRemote,
  type CiRunLogs,
  type CiScope,
} from "./providers";

type Row = Record<string, any>;

/** A provider a repository's CI can be assigned to. */
export interface CiProviderChoice {
  id: string;
  label: string;
  /** What the target is called there and a starting value (the repository's own slug). */
  defaultTarget: string;
}

export interface RepositoryCiView {
  /** `ok` has results; the others say why there are none. Results are never carried alongside a failure. */
  state: "ok" | "unconfigured" | "connection_required" | "denied" | "error";
  repository: string;
  /** Where the code is hosted, independent of where CI runs. */
  host: string | null;
  source: { provider: string; label: string; target: string; assigned: boolean } | null;
  providers: CiProviderChoice[];
  /** When the provider last answered; null when it did not. */
  verifiedAt: string | null;
  scopes: CiScope[];
  /** Scopes the provider would not let us read. */
  denied: string[];
  message: string | null;
}

/**
 * A repository's live CI, read through whichever registered provider it is
 * assigned to. With no assignment the provider that hosts the code is used
 * when it reports CI. Nothing here names a provider.
 */
export class RepositoryCi {
  constructor(private readonly db: Db) {}

  private async repoOf(workstreamId: string): Promise<Row> {
    const ws = await this.db.one<Row>(`select repo_id from workstreams where id = $1`, [workstreamId]);
    if (!ws) throw new Error("unknown workstream");
    const repo = ws.repo_id ? await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]) : null;
    if (!repo) throw new Error("This workstream has no repository.");
    return repo;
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
  private async resolve(repo: Row) {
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

  async view(workstreamId: string): Promise<RepositoryCiView> {
    const repo = await this.repoOf(workstreamId);
    const hosting = repo.remote_url ? await providerForRemote(String(repo.remote_url), repo.provider ?? null) : null;
    const base = {
      repository: String(repo.name),
      host: hosting?.label ?? null,
      providers: this.choices(repo),
      verifiedAt: null,
      scopes: [] as CiScope[],
      denied: [] as string[],
    };
    const chosen = await this.resolve(repo);
    if (!chosen?.provider.ci) {
      return {
        ...base,
        state: "unconfigured",
        source: null,
        message: "No CI source is assigned. Choose a provider and target in CI source.",
      };
    }
    const source = {
      provider: chosen.provider.id,
      label: chosen.provider.ciLabel ?? chosen.provider.label,
      target: chosen.target,
      assigned: chosen.assigned,
    };
    try {
      const snapshot = await chosen.provider.ci.snapshot(chosen.target, String(repo.default_branch ?? "main"));
      return {
        ...base,
        state: "ok",
        source,
        verifiedAt: new Date().toISOString(),
        scopes: snapshot.scopes,
        denied: snapshot.denied,
        message: null,
      };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      const state =
        err instanceof CiError ? (err.failure === "no_connection" ? "connection_required" : err.failure === "refused" ? "error" : "denied") : "error";
      return { ...base, state, source, message };
    }
  }

  /** Save where the repository's CI lives; a null provider goes back to the code host's own. */
  async assign(workstreamId: string, provider: string | null, target: string | null): Promise<void> {
    const repo = await this.repoOf(workstreamId);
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

  async logs(workstreamId: string, runId: string): Promise<CiRunLogs> {
    const chosen = await this.resolve(await this.repoOf(workstreamId));
    if (!chosen?.provider.ci) throw new CiError("refused", "No CI source is assigned.");
    return chosen.provider.ci.logs(chosen.target, runId);
  }
}
