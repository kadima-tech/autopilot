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

import { parseShell } from "./tool-approval";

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

/** The names a push to the default branch takes; the table cannot know a project's own base branch. */
const DEFAULT_BRANCH_PUSH_TARGETS = ["main", "master"].flatMap((name) => [name, `+${name}`, `refs/heads/${name}`, `*:${name}`, `*:refs/heads/${name}`]);
const PUSHED_BY_PLATFORM =
  "The platform pushes this run's branch when the run ends and records what it pushed; a push from the run would bypass that record.";
const PR_INSTEAD = "`autopilot pr open --title … --body …`; the platform opens the pull request when the run ends";
const REPO = "repos/[^/]+/[^/]+";

/** The intercepted GitHub operations, in the order they are checked. */
export const GITHUB_INTERCEPTS: readonly GithubIntercept[] = [
  // Pull requests: the platform opens, merges and checks out the workstream's.
  entry({
    operation: "gh pr create",
    words: ["gh", "pr", "create"],
    handling: "platform",
    why: "The platform opens the workstream's pull request and tracks it from then on.",
    instead: PR_INSTEAD,
    examples: ["gh pr create --title Fix --body Done", "gh pr create -R acme/app --fill"],
  }),
  entry({
    operation: "gh pr merge",
    words: ["gh", "pr", "merge"],
    handling: "platform",
    why: "Merging is the user's decision, taken with Merge pull request in Autopilot, which also records it.",
    instead: "say in your summary that the pull request is ready to merge",
    examples: ["gh pr merge 12 --squash"],
  }),
  entry({
    operation: "gh pr checkout",
    words: ["gh", "pr", "checkout"],
    handling: "platform",
    why: "The worktree's branch belongs to the platform; checking out another branch moves the run off it.",
    instead: "read the pull request with `gh pr view` or `gh pr diff`",
    examples: ["gh pr checkout 12"],
  }),
  entry({
    operation: "gh pr close",
    words: ["gh", "pr", "close"],
    handling: "approval",
    why: "Closing a pull request changes the state the platform tracks for its workstream.",
    examples: ["gh pr close 12 --delete-branch"],
  }),
  // Pushes: main only changes through the pull request, force and delete are
  // destructive, and any other push is the platform's.
  entry({
    operation: "git push to main",
    words: ["git", "push"],
    args: DEFAULT_BRANCH_PUSH_TARGETS,
    handling: "platform",
    why: "A workstream never changes main directly: main changes only through the workstream's pull request, which the user reviews and merges.",
    instead: "commit on this run's own branch (merging main into it is fine); the platform pushes that branch and opens the pull request",
    examples: [
      "git push origin main",
      "git push origin HEAD:main",
      "git push origin HEAD:refs/heads/master",
      "git push --force origin main",
      "git push origin +main",
      "git push origin --delete main",
      "git push origin :main",
    ],
  }),
  entry({
    operation: "git push --force",
    words: ["git", "push"],
    args: ["-f", "--force", "--force-with-lease", "--force-if-includes", "+*", "--mirror"],
    handling: "approval",
    why: "A force push rewrites published history, which cannot be undone from the run.",
    examples: ["git push --force origin feature", "git push -f", "git push origin +feature", "git push --force-with-lease=feature origin feature"],
  }),
  entry({
    operation: "git push --delete",
    words: ["git", "push"],
    args: ["-d", "--delete", ":*", "--prune"],
    handling: "approval",
    why: "Deleting a remote branch or tag is irreversible from the run.",
    examples: ["git push origin --delete old-branch", "git push origin :old-branch"],
  }),
  entry({
    operation: "git push",
    words: ["git", "push"],
    handling: "platform",
    why: PUSHED_BY_PLATFORM,
    instead: "leave the change in the working tree; the platform commits and pushes it",
    examples: ["git push", "git -C apps push origin HEAD", "bash -c 'git push origin HEAD'"],
  }),
  entry({
    operation: "gh repo sync",
    words: ["gh", "repo", "sync"],
    handling: "approval",
    why: "Syncing can reset a branch to another, discarding commits on it.",
    examples: ["gh repo sync acme/fork --force"],
  }),
  // Anything that deletes, in any gh command group.
  entry({
    operation: "gh … delete",
    words: ["gh", "*", "delete"],
    handling: "approval",
    why: "Deleting a repository, release, branch, issue, run, cache, label, key or gist is irreversible.",
    examples: ["gh repo delete acme/app --yes", "gh release delete v1.0", "gh issue delete 4", "gh run delete 99", "gh cache delete --all"],
  }),
  entry({
    operation: "gh … delete-asset",
    words: ["gh", "*", "delete-asset"],
    handling: "approval",
    why: "Deleting a release asset is irreversible.",
    examples: ["gh release delete-asset v1.0 app.zip"],
  }),
  // Repository settings, secrets, permissions and keys.
  entry({
    operation: "gh repo create",
    words: ["gh", "repo", "create"],
    handling: "approval",
    why: "Creating a repository publishes something new under the account, with a visibility the user should choose.",
    examples: ["gh repo create acme/x --private"],
  }),
  ...(["edit", "rename", "archive", "unarchive"] as const).map((verb) =>
    entry({
      operation: `gh repo ${verb}`,
      words: ["gh", "repo", verb],
      handling: "approval",
      why: "It changes the repository's settings, name or availability for everyone.",
      examples: [`gh repo ${verb} acme/app`],
    }),
  ),
  entry({
    operation: "gh repo deploy-key",
    words: ["gh", "repo", "deploy-key"],
    args: ["add", "delete"],
    handling: "approval",
    why: "A deploy key grants lasting access to the repository, and a deleted one breaks what used it.",
    examples: ["gh repo deploy-key add key.pub"],
  }),
  ...(["secret", "variable"] as const).map((group) =>
    entry({
      operation: `gh ${group} set`,
      words: ["gh", group, "set"],
      handling: "approval",
      why: "Secrets and variables configure what CI and deployments run with.",
      examples: [`gh ${group} set TOKEN --body x`],
    }),
  ),
  entry({
    operation: "gh secret remove",
    words: ["gh", "secret", "remove"],
    handling: "approval",
    why: "Secrets configure what CI and deployments run with, and a removed one cannot be read back.",
    examples: ["gh secret remove TOKEN"],
  }),
  ...(["ssh-key", "gpg-key"] as const).map((group) =>
    entry({
      operation: `gh ${group} add`,
      words: ["gh", group, "add"],
      handling: "approval",
      why: "A key added to the account grants lasting access as that account.",
      examples: [`gh ${group} add key.pub`],
    }),
  ),
  ...(["enable", "disable"] as const).map((verb) =>
    entry({
      operation: `gh workflow ${verb}`,
      words: ["gh", "workflow", verb],
      handling: "approval",
      why: "It changes which CI workflows run for everyone on the repository.",
      examples: [`gh workflow ${verb} ci.yml`],
    }),
  ),
  // The account and the machine's gh setup.
  entry({
    operation: "gh auth status",
    words: ["gh", "auth", "status"],
    handling: "allow",
    why: "Shows which account the run uses without printing the token.",
    examples: ["gh auth status"],
  }),
  entry({
    operation: "gh auth",
    words: ["gh", "auth"],
    handling: "approval",
    why: "It prints the credential or changes the machine's GitHub login, which the run must not do on its own.",
    examples: ["gh auth token", "gh auth login --with-token", "gh auth setup-git"],
  }),
  ...(["config", "alias", "extension"] as const).map((group) =>
    entry({
      operation: `gh ${group}`,
      words: ["gh", group],
      args: ["set", "delete", "import", "install", "upgrade", "remove", "clear-cache"],
      handling: "approval",
      why: "It changes the machine's gh setup, outside the worktree, or installs code that runs later.",
      examples: [`gh ${group} ${group === "extension" ? "install owner/gh-x" : "set editor vim"}`],
    }),
  ),
  // The REST and GraphQL API: the same operations, reached directly.
  entry({
    operation: "gh api: open a pull request",
    words: ["gh", "api"],
    methods: ["POST"],
    path: `^${REPO}/pulls/?$`,
    handling: "platform",
    why: "The platform opens the workstream's pull request and tracks it from then on.",
    instead: PR_INSTEAD,
    examples: ["gh api repos/acme/app/pulls -f title=Fix -f head=x -f base=main"],
  }),
  entry({
    operation: "gh api: merge a pull request",
    words: ["gh", "api"],
    methods: ["PUT"],
    path: `^${REPO}/pulls/[^/]+/merge$`,
    handling: "platform",
    why: "Merging is the user's decision, taken with Merge pull request in Autopilot, which also records it.",
    instead: "say in your summary that the pull request is ready to merge",
    examples: ["gh api -X PUT repos/acme/app/pulls/12/merge"],
  }),
  entry({
    operation: "gh api: write a ref",
    words: ["gh", "api"],
    methods: ["POST", "PATCH", "PUT"],
    path: `^${REPO}/(git/refs|merges)(/|$)`,
    handling: "platform",
    why: PUSHED_BY_PLATFORM,
    instead: "leave the change in the working tree; the platform commits and pushes it",
    examples: ["gh api -X PATCH repos/acme/app/git/refs/heads/main -f sha=abc -F force=true"],
  }),
  entry({
    operation: "gh api: delete",
    words: ["gh", "api"],
    methods: ["DELETE"],
    handling: "approval",
    why: "A DELETE through the API is irreversible.",
    examples: ["gh api -X DELETE repos/acme/app", "gh api --method=DELETE repos/acme/app/git/refs/heads/old"],
  }),
  entry({
    operation: "gh api: change settings, secrets or permissions",
    words: ["gh", "api"],
    methods: ["POST", "PUT", "PATCH"],
    // No lookaround: the Rust port compiles the same pattern.
    path: `^(${REPO}/?$|${REPO}/(transfer|collaborators|branches/.+/protection|rulesets|hooks|keys|environments|actions/(secrets|variables|permissions)|secrets|variables|invitations|pages)(/|$)|orgs/[^/]+/?$|orgs/[^/]+/(repos|members|memberships|outside_collaborators|teams|hooks|actions|secrets|variables|invitations|rulesets)(/|$)|user/(repos|keys|gpg_keys|ssh_signing_keys)/?$)`,
    handling: "approval",
    why: "It changes repository or account settings, secrets, permissions or access, or creates a repository.",
    examples: [
      "gh api -X PATCH repos/acme/app -f visibility=public",
      "gh api -X PUT repos/acme/app/collaborators/someone",
      "gh api -X PUT repos/acme/app/branches/main/protection --input p.json",
      "gh api user/repos -f name=x",
    ],
  }),
  entry({
    operation: "gh api graphql: mutation",
    words: ["gh", "api"],
    methods: ["MUTATION"],
    handling: "approval",
    why: "A GraphQL mutation can change anything the token can; the platform cannot tell which, so the user decides.",
    examples: ["gh api graphql -f query='mutation { deleteRef(input: {refId: \"x\"}) { clientMutationId } }'"],
  }),
];

/** Programs that run the command after them (`env FOO=1 gh …`, `timeout 30 git push`). */
const WRAPPERS = new Set(["env", "command", "exec", "nohup", "nice", "sudo", "timeout", "xargs", "stdbuf", "time"]);
const SHELLS = new Set(["bash", "sh", "zsh", "dash"]);
/** `git` options before the subcommand that take the next word as their value. */
const GIT_VALUE_OPTIONS = new Set(["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path", "--config-env"]);
/** `gh api` options that take the next word as their value. */
const GH_API_VALUE_OPTIONS = new Set([
  ...["-X", "--method", "-H", "--header", "-f", "--raw-field", "-F", "--field", "--input"],
  ...["-q", "--jq", "-t", "--template", "--hostname", "--cache", "-p", "--preview"],
]);
const GH_API_BODY_OPTIONS = new Set(["-f", "--raw-field", "-F", "--field", "--input"]);
const PROGRAM = /^[A-Za-z_./][\w./+-]*$/;
const DURATION = /^\d+(\.\d+)?[smhd]?$/;
const ASSIGNMENT = /^[A-Za-z_][A-Za-z0-9_]*=/;
const MAX_DEPTH = 4;

function basename(word: string): string {
  return word.slice(word.lastIndexOf("/") + 1);
}

/** One command as the table reads it, and the repository `gh`'s `--repo` named. */
interface ReadCommand {
  words: string[];
  repo: string | null;
}

/**
 * The commands a segment runs, as the intercept table reads them: wrappers
 * removed, a `sh -c` script read as its own commands, `git`'s global options
 * dropped and `gh`'s `--repo` removed (kept aside as `repo`).
 */
function commandsOf(words: string[], depth: number): ReadCommand[] {
  let rest = words;
  while (rest.length > 0 && WRAPPERS.has(basename(rest[0]!))) {
    rest = rest.slice(1);
    while (rest.length > 0 && (rest[0]!.startsWith("-") || ASSIGNMENT.test(rest[0]!) || DURATION.test(rest[0]!) || !PROGRAM.test(rest[0]!))) {
      rest = rest.slice(1);
    }
  }
  if (rest.length === 0) return [];
  const program = basename(rest[0]!);
  if (SHELLS.has(program) && depth < MAX_DEPTH) {
    const flag = rest.findIndex((word, index) => index > 0 && /^-[A-Za-z]*c[A-Za-z]*$/.test(word));
    const script = flag > 0 ? rest[flag + 1] : undefined;
    return script === undefined ? [] : parseShell(script).segments.flatMap((segment) => commandsOf(segment, depth + 1));
  }
  const args = rest.slice(1);
  if (program === "git") {
    let i = 0;
    while (i < args.length && args[i]!.startsWith("-")) i += GIT_VALUE_OPTIONS.has(args[i]!) ? 2 : 1;
    return [{ words: ["git", ...args.slice(i)], repo: null }];
  }
  if (program === "gh") {
    const kept: string[] = [];
    let repo: string | null = null;
    for (let i = 0; i < args.length; i += 1) {
      const word = args[i]!;
      if (word === "-R" || word === "--repo") {
        repo = args[i + 1] ?? null;
        i += 1;
      } else if (word.startsWith("--repo=")) repo = word.slice("--repo=".length);
      else if (/^-R./.test(word)) repo = word.slice(2);
      else kept.push(word);
    }
    return [{ words: ["gh", ...kept], repo }];
  }
  return [{ words: [program, ...args], repo: null }];
}

/** Every command a shell command runs; with a substitution, also each `gh`/`git` run of words in it. */
function commandsIn(segments: readonly string[][], command: string, unsafe: boolean): ReadCommand[] {
  const commands = segments.flatMap((segment) => commandsOf(segment, 0));
  if (unsafe) commands.push(...substitutedCommands(command).flatMap((words) => commandsOf(words, 0)));
  return commands;
}

function argumentMatches(pattern: string, word: string): boolean {
  if (pattern.endsWith("*")) return word.startsWith(pattern.slice(0, -1));
  if (pattern.startsWith("*")) return word.endsWith(pattern.slice(1));
  if (pattern.startsWith("--")) return word === pattern || word.startsWith(`${pattern}=`);
  if (/^-[A-Za-z]$/.test(pattern)) return /^-[A-Za-z]+$/.test(word) && word.includes(pattern[1]!);
  return word === pattern;
}

/** The method and endpoint of a `gh api` call; a GraphQL call is `QUERY` or `MUTATION`. */
export function ghApiRequest(args: readonly string[]): { method: string; path: string } {
  let method: string | null = null;
  let path = "";
  let body = false;
  for (let i = 0; i < args.length; i += 1) {
    const word = args[i]!;
    const [name, inline] = word.startsWith("--") && word.includes("=") ? [word.slice(0, word.indexOf("=")), word.slice(word.indexOf("=") + 1)] : [word, null];
    if (name === "-X" || name === "--method") {
      method = (inline ?? args[i + 1] ?? "").toUpperCase();
      if (inline === null) i += 1;
    } else if (/^-X[A-Za-z]+$/.test(word)) {
      method = word.slice(2).toUpperCase();
    } else if (GH_API_VALUE_OPTIONS.has(name)) {
      if (GH_API_BODY_OPTIONS.has(name)) body = true;
      if (inline === null) i += 1;
    } else if (!word.startsWith("-") && !path) {
      path = word.replace(/^\/+/, "").replace(/\?.*$/, "");
    }
  }
  if (path === "graphql") {
    return { method: args.some((word) => /\bmutation\b/i.test(word)) ? "MUTATION" : "QUERY", path };
  }
  return { method: method ?? (body ? "POST" : "GET"), path };
}

function entryMatches(rule: GithubIntercept, words: string[]): boolean {
  if (words.length < rule.words.length) return false;
  if (!rule.words.every((word, index) => word === "*" || words[index] === word)) return false;
  const rest = words.slice(rule.words.length);
  if (rule.args.length > 0 && !rest.some((word) => rule.args.some((pattern) => argumentMatches(pattern, word)))) return false;
  if (rule.methods.length > 0 || rule.path !== null) {
    const request = ghApiRequest(rest);
    if (rule.methods.length > 0 && !rule.methods.includes(request.method)) return false;
    if (rule.path !== null && !new RegExp(rule.path).test(request.path)) return false;
  }
  return true;
}

/** The first table entry that decides one command, or null when GitHub access allows it. */
function interceptOf(words: string[]): GithubInterceptMatch | null {
  const rule = GITHUB_INTERCEPTS.find((candidate) => entryMatches(candidate, words));
  if (!rule || rule.handling === "allow") return null;
  return { operation: rule.operation, handling: rule.handling, why: rule.why, instead: rule.instead };
}

/**
 * `gh` and `git` invocations hidden where the shell parser does not look
 * (inside a substitution): every run of words from one to the next.
 */
function substitutedCommands(command: string): string[][] {
  const tokens = command.split(/[\s;&|()`'"<>]+/).filter(Boolean);
  const starts = tokens.flatMap((token, index) => (["gh", "git"].includes(basename(token)) ? [index] : []));
  return starts.map((start, n) => tokens.slice(start, starts[n + 1] ?? tokens.length));
}

/**
 * Whether a shell command is an intercepted GitHub operation. `platform`
 * wins over `approval`, so a compound with both is refused outright.
 * A command with a substitution is also read word by word, so a call cannot
 * hide inside `$(…)`.
 */
export function githubIntercept(segments: readonly string[][], command = "", unsafe = false): GithubInterceptMatch | null {
  const found = commandsIn(segments, command, unsafe)
    .map(({ words }) => interceptOf(words))
    .filter((match): match is GithubInterceptMatch => match !== null);
  return found.find((match) => match.handling === "platform") ?? found[0] ?? null;
}

/** What the run is told when a platform-tracked operation is refused. */
export function githubPlatformMessage(match: GithubInterceptMatch): string {
  return [
    `Autopilot does not let a run perform \`${match.operation}\`: ${match.why}`,
    match.instead ? `Instead: ${match.instead}.` : "",
    "Do not retry it another way.",
  ]
    .filter(Boolean)
    .join(" ");
}

/** The reach line on an approval-gated GitHub operation's approval. */
export function githubApprovalReach(match: GithubInterceptMatch): string {
  return `This GitHub operation always asks (${match.why}) Approve allows this one call; Always allow and auto-approve do not apply.`;
}

/*
 * Repositories outside the project.
 *
 * The run's GitHub sign-in reaches every repository the connection can, so a
 * run may read a sibling repository (to follow its conventions, say). It works
 * only in the project's own repositories: a command that would change another
 * one (a branch, commit, push, tag, release or pull request) is refused. Only
 * the repositories a command names are known; one it reaches through a clone's
 * remote or the current directory is left to the table above.
 */

const OWNER_NAME = "([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\\.git)?/?";
/** A github.com clone URL: HTTPS (with or without a user), `git@github.com:` or `ssh://`. */
const GITHUB_URL = new RegExp(`^(?:(?:https?|git|ssh)://(?:[^@/]+@)?github\\.com(?::\\d+)?/|git@github\\.com:)${OWNER_NAME}$`, "i");
/** What `gh --repo` accepts: `owner/name`, `github.com/owner/name` or a URL. */
const GH_REPO_OPTION = new RegExp(`^(?:github\\.com/)?${OWNER_NAME}$`, "i");
/** `gh` groups and verbs that only read. */
const GH_READS = new Set(["view", "list", "diff", "checks", "status", "clone", "download", "watch", "browse", "get", "check", "verify", "search"]);
/** `gh` groups whose writes are not work in the repository: an issue and its comments. */
const GH_NOT_REPOSITORY_WORK = new Set(["issue"]);
/** `gh repo` verbs that change the repository they are given as an argument. */
const GH_REPO_VERBS_WITH_ARGUMENT = new Set(["edit", "archive", "unarchive", "delete", "sync"]);
const API_WRITE_METHODS = new Set(["POST", "PUT", "PATCH", "DELETE"]);
const API_REPOSITORY = /^repos\/([^/]+)\/([^/]+)(?:\/(.*))?$/;
const GRAPHQL_REPOSITORY = /repositoryNameWithOwner\s*:\s*\\?"([^"\\\s]+)\\?"/g;

/** `owner/name` (lower case) of the github.com repository a clone URL points at, or null. */
export function githubRepositoryOfRemote(remoteUrl: string | null | undefined): string | null {
  const match = GITHUB_URL.exec((remoteUrl ?? "").trim());
  return match ? `${match[1]}/${match[2]}`.toLowerCase() : null;
}

function githubRepositoryOfOption(value: string): string | null {
  const match = GH_REPO_OPTION.exec(value.trim());
  return match ? `${match[1]}/${match[2]}`.toLowerCase() : githubRepositoryOfRemote(value);
}

/** The repositories one command changes, as far as it names them. */
function repositoryWritesOf({ words, repo }: ReadCommand): string[] {
  const [program, group, verb] = words;
  if (program === "git") {
    if (group !== "push") return [];
    return words.slice(2).flatMap((word) => githubRepositoryOfRemote(word.replace(/^--repo=/, "")) ?? []);
  }
  if (program !== "gh" || !group) return [];
  if (group === "api") {
    const rest = words.slice(2);
    const request = ghApiRequest(rest);
    if (request.method === "MUTATION") {
      return [...rest.join(" ").matchAll(GRAPHQL_REPOSITORY)].flatMap((match) => githubRepositoryOfOption(match[1]!) ?? []);
    }
    const target = API_REPOSITORY.exec(request.path);
    if (!target || !API_WRITE_METHODS.has(request.method) || /^issues(\/|$)/.test(target[3] ?? "")) return [];
    return [`${target[1]}/${target[2]}`].flatMap((named) => githubRepositoryOfOption(named) ?? []);
  }
  if (GH_READS.has(group) || GH_NOT_REPOSITORY_WORK.has(group) || (verb !== undefined && GH_READS.has(verb))) return [];
  const named = (repo === null ? [] : [repo]).flatMap((option) => githubRepositoryOfOption(option) ?? []);
  if (group === "repo" && verb !== undefined && GH_REPO_VERBS_WITH_ARGUMENT.has(verb)) {
    named.push(...words.slice(3).flatMap((word) => (word.startsWith("-") ? [] : (githubRepositoryOfOption(word) ?? []))));
  }
  return named;
}

/**
 * The GitHub repositories (`owner/name`, lower case) a shell command would
 * change: a push to a named URL, a write through `gh api` (an issue aside), a
 * mutation naming `repositoryNameWithOwner`, or a `gh` command that is not a
 * read given `--repo` (or, for `gh repo edit` and the like, the repository).
 */
export function githubRepositoryWrites(segments: readonly string[][], command = "", unsafe = false): string[] {
  return [...new Set(commandsIn(segments, command, unsafe).flatMap(repositoryWritesOf))];
}

/** The first repository in `writes` that is none of the project's (`linkedRemotes`, its repositories' remote URLs), or null. */
export function unlinkedGithubRepository(writes: readonly string[], linkedRemotes: readonly (string | null | undefined)[]): string | null {
  const linked = new Set(linkedRemotes.flatMap((remote) => githubRepositoryOfRemote(remote) ?? []));
  return writes.find((repository) => !linked.has(repository)) ?? null;
}

/** What the run is told when it would change a repository outside the project. */
export function githubUnlinkedRepositoryMessage(repository: string): string {
  return [
    `Autopilot does not let a run change \`${repository}\`: it is not one of this project's repositories.`,
    "A run may read any repository its GitHub sign-in reaches (clone it, `gh api` reads, `gh … view`),",
    "but it creates branches, commits, pushes, tags, releases and pull requests only in the project's own repositories.",
    "Do not retry it another way; if the work belongs in that repository, say so in your summary so the user can link it to the project.",
  ].join(" ");
}
