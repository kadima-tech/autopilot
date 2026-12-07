import type { AgentExtension, PluginTool } from "@autopilot/plugin-api";
import {
  RepositoryCatalogError,
  type RepositoryCatalog,
  type RepositoryChoice,
} from "../../apps/plugin-host/src/domain/providers/types";

/** What the search tool answers: a named state, never a thrown error the agent has to parse. */
export type RepositorySearchResult =
  | { state: "ok"; forge: "github"; repositories: RepositoryChoice[]; truncated: boolean }
  | { state: "no_matches"; forge: "github"; query: string }
  | { state: "no_connection" | "needs_reauthorization" | "refused"; forge: "github"; message: string };

const MAX_CANDIDATES = 20;

/** Repositories the project's connected GitHub account can already reach, filtered by a query. */
export async function searchRepositories(
  catalog: RepositoryCatalog,
  projectId: string,
  query: string,
): Promise<RepositorySearchResult> {
  try {
    const list = await catalog.list(projectId, query || undefined);
    if (!list.repositories.length) return { state: "no_matches", forge: "github", query };
    return {
      state: "ok",
      forge: "github",
      repositories: list.repositories.slice(0, MAX_CANDIDATES),
      truncated: list.truncated || list.repositories.length > MAX_CANDIDATES,
    };
  } catch (err) {
    if (err instanceof RepositoryCatalogError) return { state: err.state, forge: "github", message: err.message };
    throw err;
  }
}

export function repositorySearchTool(catalog: () => RepositoryCatalog): PluginTool {
  return {
    id: "repository.search",
    name: "Find repositories",
    description: "Search the repositories the project's connected GitHub account can already reach.",
    usage:
      'autopilot tool autopilot.github.repository.search \'{"query":"billing"}\' — returns candidates, or a state: no_connection, needs_reauthorization, no_matches, refused. Then propose one with planning action add_repository (forge, fullName) or a new one with create_repository (forge, owner, name, visibility). The user always approves the exact repository first.',
    permission: "planning:read",
    parameters: [{ name: "query", type: "string", description: "Part of the repository name or description. Empty lists everything reachable.", required: false }],
    roles: ["pm"],
    async handler(input, context) {
      const query = typeof (input as { query?: unknown } | null)?.query === "string" ? String((input as { query: string }).query).trim() : "";
      return searchRepositories(catalog(), context.projectId, query);
    },
  };
}

export const REPOSITORY_PM_INSTRUCTIONS: AgentExtension = {
  role: "pm",
  instructions:
    "When the project needs a repository, find one first with the autopilot.github.repository.search tool, and offer the relevant candidates. To link one, propose a planning action of kind add_repository; to make a new one, propose create_repository with owner, name and visibility. Nothing is linked or created until the user approves that exact action, even when tool auto-approve is on. If the user denies it, report that and propose again only if asked.",
};
