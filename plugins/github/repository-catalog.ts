import type { Db } from "../../apps/plugin-host/src/db";
import {
  RepositoryCatalogError,
  type RepositoryCatalog,
  type RepositoryChoice,
} from "../../apps/plugin-host/src/domain/providers/types";
import {
  createGithubRepository,
  isGithubAuthError,
  listGithubRepositoryOwners,
  redactGithubSecrets,
  resolveGithubCredential,
  type GithubFetchLike,
  type GithubRepositorySummary,
} from "./github";
import { GithubOAuthService } from "./github-oauth";

const NO_CONNECTION = "Connect GitHub before choosing or creating a repository.";

function choice(repository: GithubRepositorySummary): RepositoryChoice {
  return {
    forge: "github",
    fullName: repository.fullName,
    owner: repository.owner,
    name: repository.name,
    private: repository.private,
    defaultBranch: repository.defaultBranch,
    description: repository.description,
    remoteUrl: `${repository.htmlUrl.replace(/\/+$/, "")}.git`,
  };
}

/** GitHub's answer as the catalog reports it: a named state, and the real reason. */
function catalogError(err: unknown): RepositoryCatalogError {
  if (err instanceof RepositoryCatalogError) return err;
  const message = redactGithubSecrets(err instanceof Error ? err.message : String(err));
  if (isGithubAuthError(err)) return new RepositoryCatalogError("needs_reauthorization", message);
  if (/^Connect GitHub|has no credential/i.test(message)) {
    return new RepositoryCatalogError("no_connection", NO_CONNECTION);
  }
  return new RepositoryCatalogError("refused", message);
}

/**
 * GitHub's repositories for the install's one connected account. Listing goes
 * through the same service the Projects repository dialog uses; creation uses
 * the same credential.
 */
export function githubRepositoryCatalog(
  db: Db,
  options: { fetchImpl?: GithubFetchLike; env?: NodeJS.ProcessEnv } = {},
): RepositoryCatalog {
  const oauth = new GithubOAuthService(db, options);
  const fetchImpl = (options.fetchImpl ?? globalThis.fetch) as unknown as GithubFetchLike;
  /** Run `task` with the install's GitHub credential, reporting failures as catalog errors. */
  const withCredential = async <T>(task: (config: { token: string; apiBaseUrl: string }) => Promise<T>): Promise<T> => {
    try {
      const config = await resolveGithubCredential(db, null, fetchImpl, { env: options.env ?? process.env });
      if (!config.token) throw new RepositoryCatalogError("no_connection", NO_CONNECTION);
      return await task({ token: config.token, apiBaseUrl: config.apiBaseUrl });
    } catch (err) {
      throw catalogError(err);
    }
  };
  return {
    async list(projectId, query) {
      try {
        const list = await oauth.listRepositories(projectId, query ? { query } : {});
        return { repositories: list.repositories.map(choice), truncated: list.truncated };
      } catch (err) {
        throw catalogError(err);
      }
    },
    owners() {
      return withCredential((config) => listGithubRepositoryOwners(config, fetchImpl));
    },
    create(input) {
      return withCredential(async (config) => choice(await createGithubRepository(config, fetchImpl, input)));
    },
  };
}
