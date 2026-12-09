/*
 * GitHub access for a worker: allowed by default, with a short list of
 * intercepted operations.
 *
 * A run holds its project's GitHub credential (the git credential helper and
 * `GH_TOKEN`). Everything it does with `gh` or `git ls-remote` runs without an
 * approval rule (`bash:gh` is a default rule), except the operations in
 * `GITHUB_INTERCEPTS`. The table is ordered and the first entry that matches a
 * command decides:
 *
 *   - `platform`: the platform performs and records this operation (it opens
 *     and merges pull requests and pushes the run's branch), so the call is
 *     refused and the agent is told the platform's way instead.
 *   - `approval`: destructive or irreversible, or a change to settings,
 *     secrets or permissions. It always asks the user, even when the project
 *     auto-approves, and "Always allow" cannot cover it.
 *   - `allow`: a carve-out from a broader entry below it.
 *
 * This reads the commands an agent asks to run; it is a guardrail, not a
 * boundary against a program that calls the API with the token itself.
 * See `docs/github-access.md`.
 */


export type GithubInterceptHandling = "platform" | "approval" | "allow";

export interface GithubIntercept {
  /** What the user and the agent read, such as `gh pr create`. */
  operation: string;
  /** Leading words after normalisation (`*` matches any one word). */
  words: string[];
  /**
   * Arguments after `words`, any of which makes the entry match: `--flag`
   * (also `--flag=value`), `-x` (also inside combined short flags), a
   * prefix ending in `*`, a suffix starting with `*` (`*:main`) or the exact
   * word. Empty: no argument is needed.
   */
  args: string[];
  /** `gh api` only: the HTTP methods it covers (`MUTATION` is a GraphQL mutation). Empty: every method. */
  methods: string[];
  /** `gh api` only: a regular expression the endpoint path must match. */
  path: string | null;
  handling: GithubInterceptHandling;
  /** Why it is on the list. */
  why: string;
  /** For `platform`: what the agent does instead. */
  instead: string | null;
  /** Commands it matches, kept as the table's own test cases. */
  examples: string[];
}

/** An intercepted command, as a tool approval carries it. */
export interface GithubInterceptMatch {
  operation: string;
  handling: Exclude<GithubInterceptHandling, "allow">;
  why: string;
  instead: string | null;
}

function entry(fields: Partial<GithubIntercept> & Pick<GithubIntercept, "operation" | "words" | "handling" | "why" | "examples">): GithubIntercept {
  return { args: [], methods: [], path: null, instead: null, ...fields };
}

/** One command as the table reads it, and the repository `gh`'s `--repo` named. */
interface ReadCommand {
  words: string[];
  repo: string | null;
}
