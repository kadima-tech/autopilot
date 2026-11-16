/*
 * Tool approvals.
 *
 * A harness running headless has nobody to ask before a shell command, so its
 * own prompt either denies the call or stalls. Autopilot answers instead: a
 * request that matches an approval rule is allowed at once, and anything else
 * becomes an `approval.requested` the user decides from the app.
 *
 * A rule is `bash:<words>` (a command whose leading words match) or
 * `tool:<Name>` (every call of one tool). Rules come from
 * `DEFAULT_TOOL_APPROVAL_RULES` plus what the user chose to "always allow".
 *
 * A project can also auto-approve: every tool call is allowed without asking,
 * and turning it on releases the calls already waiting.
 */

export type ToolApprovalDecision = "allow" | "deny" | "pending";

/** The parsed request: what to show the user and the rule "always allow" would store. */
export interface ToolApprovalSubject {
  tool: string;
  /** One-line description for the approval title. */
  summary: string;
  /** The full command or input shown as the approval detail. */
  detail: string;
  /** The rule that "always allow" stores; null when no rule can be safe (e.g. a redirect). */
  rule: string | null;
  /** Shell command segments; empty for non-shell tools. */
  segments: string[][];
  /** The command does something no rule may cover (substitution, redirect to a file). */
  unsafe: boolean;
}

/** The `project.configuration` key that switches auto-approve on. */
export const AUTO_APPROVE_TOOLS_KEY = "autoApproveTools";

/** Whether a project allows every tool call without asking; off unless explicitly on. */
export function projectAutoApprovesTools(configuration: unknown): boolean {
  if (!configuration || typeof configuration !== "object" || Array.isArray(configuration)) return false;
  return (configuration as Record<string, unknown>)[AUTO_APPROVE_TOOLS_KEY] === true;
}

const SHELL_TOOLS = new Set(["Bash", "bash", "shell", "Shell"]);

/** Checks and read-only commands every coding run needs; nothing here writes outside the worktree. */
export const DEFAULT_TOOL_APPROVAL_RULES: readonly string[] = [
  // No `rg` (`--pre` runs a program) and no `find` (`-exec`, `-delete`).
  ...["ls", "pwd", "cat", "head", "tail", "wc", "grep", "which", "echo", "true", "cd", "diff", "file", "stat"],
  ...["git status", "git diff", "git log", "git show", "git blame", "git rev-parse", "git ls-files", "git grep"],
  ...["test", "typecheck", "lint", "build", "check"].flatMap((script) => [
    `pnpm ${script}`,
    `pnpm run ${script}`,
    `npm ${script}`,
    `npm run ${script}`,
    `yarn ${script}`,
    `bun run ${script}`,
  ]),
  // Installing dependencies writes only to the worktree and the package cache; a run cannot work without it.
  ...["pnpm install", "pnpm i", "pnpm fetch", "npm install", "npm ci", "yarn install", "bun install", "cargo fetch"],
  ...["pnpm native:test", "pnpm native:build", "pnpm native:clippy", "bun test"],
  ...["pnpm exec tsc", "pnpm exec vitest", "npx tsc", "npx vitest", "tsc", "vitest", "tsx --test"],
  ...["cargo test", "cargo check", "cargo build", "cargo clippy", "cargo fmt"],
  ...["go test", "go build", "go vet", "make test", "make check", "pytest", "python -m pytest", "ruff check"],
].map((words) => `bash:${words}`);

const SEPARATORS = /&&|\|\||[;|&\n]/;
/** Redirections that only discard or merge output. */
const HARMLESS_REDIRECT = /(?:\d?>&\d|\d?>\s*\/dev\/null)/g;

/** Split a shell command into word lists, one per `&&`/`||`/`;`/`|`/`&` segment. */
export function shellSegments(command: string): string[][] {
  return command
    .replace(HARMLESS_REDIRECT, " ")
    .split(SEPARATORS)
    .map((segment) => segment.trim().split(/\s+/).filter(Boolean))
    .filter((words) => words.length > 0);
}

function unsafeShell(command: string): boolean {
  if (/\$\(|`|<\(|>\(/.test(command)) return true;
  return /[<>]/.test(command.replace(HARMLESS_REDIRECT, ""));
}

/** The rule "always allow" proposes: the program plus its subcommand when there is one. */
function shellRule(segments: string[][]): string | null {
  const uncovered = new Set(
    segments
      .filter((words) => !DEFAULT_TOOL_APPROVAL_RULES.some((rule) => shellRuleMatches(rule, words)))
      .map((words) => {
        const [program, next] = words;
        return next && /^[A-Za-z][\w:.-]*$/.test(next) ? `${program} ${next}` : String(program);
      }),
  );
  // One rule per approval: a compound of several unknown programs is decided once.
  return uncovered.size === 1 ? `bash:${[...uncovered][0]}` : null;
}

function text(value: unknown): string {
  return typeof value === "string" ? value : value === undefined ? "" : JSON.stringify(value);
}

export function toolApprovalSubject(tool: string, input: Record<string, unknown>): ToolApprovalSubject {
  if (SHELL_TOOLS.has(tool)) {
    const command = text(input.command).trim();
    const segments = shellSegments(command);
    const unsafe = unsafeShell(command);
    const description = text(input.description).trim();
    return {
      tool,
      summary: `Run \`${command.length > 80 ? `${command.slice(0, 77)}…` : command}\``,
      detail: (description ? `${description}\n\n${command}` : command).slice(0, 4000),
      rule: unsafe ? null : shellRule(segments),
      segments,
      unsafe,
    };
  }
  const target = text(input.url ?? input.query ?? input.file_path ?? "").trim();
  return {
    tool,
    summary: target ? `Use ${tool} on ${target.slice(0, 80)}` : `Use ${tool}`,
    detail: JSON.stringify(input, null, 2).slice(0, 4000),
    rule: `tool:${tool}`,
    segments: [],
    unsafe: false,
  };
}

function shellRuleMatches(rule: string, words: string[]): boolean {
  if (!rule.startsWith("bash:")) return false;
  const expected = rule.slice("bash:".length).split(/\s+/);
  return expected.every((word, index) => words[index] === word);
}

/** Whether `rules` cover the whole request; a shell command needs every segment covered. */
export function toolApprovalAllowed(subject: ToolApprovalSubject, rules: readonly string[]): boolean {
  if (!SHELL_TOOLS.has(subject.tool)) return rules.includes(`tool:${subject.tool}`);
  if (subject.unsafe || subject.segments.length === 0) return false;
  return subject.segments.every((words) => rules.some((rule) => shellRuleMatches(rule, words)));
}

/** A rule as the user reads it on an "Always allow" button. */
export function toolApprovalRuleLabel(rule: string): string {
  return rule.replace(/^(bash|tool):/, "");
}
