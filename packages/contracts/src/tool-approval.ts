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
 * `DEFAULT_TOOL_APPROVAL_RULES`, the commands the project's playbook declares
 * (`commandApprovalRules`) and what the user chose to "always allow".
 *
 * Within one run a rule is decided once: a pending ask is shared, an approval
 * holds for the rest of the run and a denial is answered again without a new
 * ask, with `toolDenialMessage` naming the missing grant and where to give it.
 *
 * A project can also auto-approve: every tool call is allowed without asking,
 * and turning it on releases the calls already waiting.
 *
 * GitHub access is allowed by default (`bash:gh`), except the operations in
 * `GITHUB_INTERCEPTS` (`github-access.ts`): those carry an `intercept` and no
 * rule, and no rule or auto-approve allows them.
 */

import { githubIntercept, type GithubInterceptMatch } from "./github-access";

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
  /** An intercepted GitHub operation: refused for the platform, or always asked. */
  intercept: GithubInterceptMatch | null;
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
  ...["git rev-list", "git merge-base", "git merge-tree", "git cat-file", "git show-ref", "git describe", "git shortlog", "git range-diff"],
  // Standard git on the run's own branch: these move only the checked-out
  // branch and the worktree. Switching branches, branch/tag/ref edits, the
  // shared stash and worktrees still ask; pushes are intercepted (`github-access.ts`).
  ...["git add", "git rm", "git mv", "git commit", "git fetch", "git pull", "git merge", "git rebase", "git cherry-pick", "git revert", "git reset", "git restore"],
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
  // The run's own command: every verb checks the run's grants on the control plane.
  ...["autopilot", "sleep"],
  // GitHub, minus the intercepted operations, which no rule covers (`github-access.ts`).
  ...["gh", "git ls-remote"],
].map((words) => `bash:${words}`);

/** A shell command as the rules read it. */
export interface ShellCommand {
  /** The commands it runs, as word lists with quotes removed and leading `NAME=value` assignments dropped. */
  segments: string[][];
  /** Something no rule may cover: command or process substitution, a redirect to or from a file, an unclosed quote. */
  unsafe: boolean;
}

/** Longest first, so `&&` is never read as two `&`. */
const SHELL_OPERATORS = ["&>>", "<<<", "<<-", "&&", "||", ";;", "|&", "&>", "<<", "<(", ">(", ">>", ">|", ">&", "<&", "<>", ";", "|", "&", "<", ">", "(", ")"];
const WORD_END = /[\s;&|<>()]/;
/** Words that introduce a command without being one (`if`, `do`, …). */
const LEADING_KEYWORDS = new Set(["if", "then", "else", "elif", "while", "until", "do", "!", "{", "time"]);
/** Words that close a compound command and run nothing themselves. */
const CLOSING_KEYWORDS = new Set(["done", "fi", "esac", "}"]);
const ASSIGNMENT = /^[A-Za-z_][A-Za-z0-9_]*=/;
const SUBCOMMAND = /^[A-Za-z][\w:.-]*$/;

/**
 * Read a shell command the way the shell does, as far as a rule needs:
 * separators and redirects inside quotes are text, a heredoc's body is input
 * rather than commands, and `2>&1` or `>/dev/null` redirect nothing to a file.
 * Substitution is unsafe wherever the shell would expand it (unquoted, in
 * double quotes, in a heredoc with an unquoted delimiter).
 */
export function parseShell(command: string): ShellCommand {
  const segments: string[][] = [];
  const heredocs: Array<{ delimiter: string; literal: boolean; tabs: boolean }> = [];
  let words: string[] = [];
  let unsafe = false;

  const endSegment = () => {
    let rest = words;
    words = [];
    while (rest.length > 0 && LEADING_KEYWORDS.has(rest[0]!)) rest = rest.slice(1);
    while (rest.length > 0 && ASSIGNMENT.test(rest[0]!)) rest = rest.slice(1);
    // `for x in …` only binds a name; its body is its own segment.
    if (rest.length === 0 || CLOSING_KEYWORDS.has(rest[0]!) || rest[0] === "for") return;
    segments.push(rest);
  };

  const readWord = (start: number): { text: string; quoted: boolean; end: number } => {
    let text = "";
    let quoted = false;
    let j = start;
    while (j < command.length) {
      const c = command[j]!;
      if (c === "\\") {
        if (command[j + 1] !== "\n") text += command[j + 1] ?? "";
        j += 2;
        continue;
      }
      if (c === "'") {
        quoted = true;
        const close = command.indexOf("'", j + 1);
        if (close < 0) {
          unsafe = true;
          text += command.slice(j + 1);
          j = command.length;
          continue;
        }
        text += command.slice(j + 1, close);
        j = close + 1;
        continue;
      }
      if (c === '"') {
        quoted = true;
        j += 1;
        let closed = false;
        while (j < command.length) {
          const d = command[j]!;
          if (d === "\\" && j + 1 < command.length) {
            const next = command[j + 1]!;
            if (next !== "\n") text += '"\\$`'.includes(next) ? next : d + next;
            j += 2;
            continue;
          }
          if (d === '"') {
            closed = true;
            j += 1;
            break;
          }
          if (d === "`" || (d === "$" && command[j + 1] === "(")) unsafe = true;
          text += d;
          j += 1;
        }
        if (!closed) unsafe = true;
        continue;
      }
      if (c === "`" || (c === "$" && command[j + 1] === "(")) unsafe = true;
      if (WORD_END.test(c)) break;
      text += c;
      j += 1;
    }
    return { text, quoted, end: j };
  };

  const readTarget = (at: number) => {
    let j = at;
    while (command[j] === " " || command[j] === "\t") j += 1;
    return readWord(j);
  };

  /** Skip the bodies of the heredocs opened on the line that just ended. */
  const skipHeredocs = (from: number): number => {
    let j = from;
    for (const doc of heredocs.splice(0)) {
      while (j < command.length) {
        const newline = command.indexOf("\n", j);
        const line = command.slice(j, newline < 0 ? command.length : newline);
        j = newline < 0 ? command.length : newline + 1;
        if ((doc.tabs ? line.replace(/^\t+/, "") : line) === doc.delimiter) break;
        if (!doc.literal && /\$\(|`/.test(line)) unsafe = true;
      }
    }
    return j;
  };

  const operator = (op: string, at: number): number => {
    switch (op) {
      case "<(":
      case ">(":
        unsafe = true;
        endSegment();
        return at;
      case "<<":
      case "<<-": {
        const delimiter = readTarget(at);
        heredocs.push({ delimiter: delimiter.text, literal: delimiter.quoted, tabs: op === "<<-" });
        return delimiter.end;
      }
      case "<<<":
        return readTarget(at).end;
      case ">&":
      case "<&": {
        const target = readTarget(at);
        if (!/^(\d+|-)$/.test(target.text)) unsafe = true;
        return target.end;
      }
      case ">":
      case ">>":
      case ">|":
      case "&>":
      case "&>>":
      case "<":
      case "<>": {
        const target = readTarget(at);
        if (target.text !== "/dev/null") unsafe = true;
        return target.end;
      }
      default:
        endSegment();
        return at;
    }
  };

  let i = 0;
  while (i < command.length) {
    const c = command[i]!;
    if (c === "\n") {
      endSegment();
      i = skipHeredocs(i + 1);
      continue;
    }
    if (/\s/.test(c)) {
      i += 1;
      continue;
    }
    if (c === "#") {
      const newline = command.indexOf("\n", i);
      i = newline < 0 ? command.length : newline;
      continue;
    }
    const op = SHELL_OPERATORS.find((candidate) => command.startsWith(candidate, i));
    if (op) {
      i = operator(op, i + op.length);
      continue;
    }
    const word = readWord(i);
    const end = Math.max(word.end, i + 1);
    // `2>file`: digits right before a redirect name a file descriptor.
    const descriptor = !word.quoted && /^\d+$/.test(word.text) && /[<>]/.test(command[word.end] ?? "");
    if (!descriptor && (word.text || word.quoted)) words.push(word.text);
    i = end;
  }
  endSegment();
  return { segments, unsafe };
}

/** The program plus its subcommand when there is one: what one rule covers. */
function commandRule(words: string[]): string {
  const [program, next] = words;
  return next && SUBCOMMAND.test(next) ? `${program} ${next}` : String(program);
}

/** The rule "always allow" proposes: the program plus its subcommand when there is one. */
function shellRule(segments: string[][]): string | null {
  const uncovered = new Set(
    segments.filter((words) => !DEFAULT_TOOL_APPROVAL_RULES.some((rule) => shellRuleMatches(rule, words))).map(commandRule),
  );
  // One rule per approval: a compound of several unknown programs is decided once.
  return uncovered.size === 1 ? `bash:${[...uncovered][0]}` : null;
}

/**
 * The rules a declared command grants, such as a playbook entry the operator
 * wrote: its program and subcommand, as "always allow" would store them. A
 * command no rule can cover grants nothing.
 */
export function commandApprovalRules(command: string): string[] {
  const parsed = parseShell(command);
  if (parsed.unsafe) return [];
  return [...new Set(parsed.segments.map((words) => `bash:${commandRule(words)}`))];
}

function text(value: unknown): string {
  return typeof value === "string" ? value : value === undefined ? "" : JSON.stringify(value);
}

export function toolApprovalSubject(tool: string, input: Record<string, unknown>): ToolApprovalSubject {
  if (SHELL_TOOLS.has(tool)) {
    const command = text(input.command).trim();
    const { segments, unsafe } = parseShell(command);
    const description = text(input.description).trim();
    const intercept = githubIntercept(segments, command, unsafe);
    return {
      tool,
      summary: `Run \`${command.length > 80 ? `${command.slice(0, 77)}…` : command}\``,
      detail: (description ? `${description}\n\n${command}` : command).slice(0, 4000),
      rule: unsafe || intercept ? null : shellRule(segments),
      segments,
      unsafe,
      intercept,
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
    intercept: null,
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
  if (subject.intercept || subject.unsafe || subject.segments.length === 0) return false;
  return subject.segments.every((words) => rules.some((rule) => shellRuleMatches(rule, words)));
}

/** A rule as the user reads it on an "Always allow" button. */
export function toolApprovalRuleLabel(rule: string): string {
  return rule.replace(/^(bash|tool):/, "");
}

/** Where a missing grant is given: the one place, named the same in every message. */
function grantPlace(rule: string): string {
  return `choose "Always allow ${toolApprovalRuleLabel(rule)}" on its approval in the run's activity; every later run of this project then has it`;
}

/** How far a decision on a tool approval reaches, shown on the approval itself. */
export function toolApprovalReach(rule: string | null): string {
  return rule
    ? `Approve allows \`${toolApprovalRuleLabel(rule)}\` for the rest of this run. Always allow keeps it for every run of this project.`
    : "No rule can cover this command (it uses substitution, a file redirect or several programs), so approving allows this one call.";
}

/**
 * What the run is told when a tool call is denied: the missing grant, its
 * scope and where to give it. `repeated` is a call the run already had denied,
 * answered without asking the user again.
 */
export function toolDenialMessage(rule: string | null, options: { note?: string | null; repeated?: boolean } = {}): string {
  const note = options.note?.trim();
  return [
    options.repeated ? "Already denied earlier in this run; Autopilot did not ask again." : "The user denied this in Autopilot.",
    note ? `Their note: ${note}` : "",
    rule
      ? `Missing grant: \`${toolApprovalRuleLabel(rule)}\` for this project. To allow it, ${grantPlace(rule)}.`
      : "Missing grant: this exact command; no rule can cover it, so only a one-off approval in the run's activity allows it.",
    "Do not retry it in this run; find another way or say what still needs to run.",
  ]
    .filter(Boolean)
    .join(" ");
}
