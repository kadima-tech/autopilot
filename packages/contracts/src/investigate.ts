/*
 * Investigation: an agent looks where the user's problem happens.
 *
 * A target is a computer (a runtime) or an app on one (its logs, data
 * folder, process and port). The user approves a target once, with a reach:
 * this computer, or every computer the project uses. Later runs read inside
 * it without asking.
 *
 * Commands follow Claude Code's permission model:
 *  - rules are `allow`, `ask` or `deny` and name a tool with an optional
 *    pattern: `Run(git status)`, `Run(npm run test:*)` (a prefix ending where
 *    a word does), `Run(appctl clear-*)` (a glob), `Read(~/Library/Logs/**)`,
 *    `Fetch(domain:localhost)`. Deny beats ask, and ask beats allow;
 *  - reads inside the approved target, and a built-in set of read-only
 *    commands, never ask;
 *  - everything else asks, offering "don't ask again" for one command
 *    prefix, which writes an allow rule at the reach the user picks;
 *  - a compound command is checked part by part: in `a && b | c` every part
 *    must be allowed;
 *  - one mode per project: ask (the default), accept reads, or bypass;
 *  - a project hook decides before the defaults, like a PreToolUse hook.
 *
 * A write to a live system is not an investigation command: it is an
 * `access_write` approval and always asks (`accessApprovalCoveredByAutoApprove`).
 */

import { parseShell } from "./tool-approval";

/** The approval actions investigation adds to `approvals.action`. Never decided by auto-approve. */
export const INVESTIGATE_APPROVAL_ACTIONS = ["investigate_target", "investigate_command"] as const;
export type InvestigateApprovalAction = (typeof INVESTIGATE_APPROVAL_ACTIONS)[number];

export function isInvestigateApprovalAction(action: unknown): action is InvestigateApprovalAction {
  return INVESTIGATE_APPROVAL_ACTIONS.includes(action as InvestigateApprovalAction);
}

/* ------------------------------------------------------------------ */
/* Reach, levels and modes                                             */
/* ------------------------------------------------------------------ */

/** Where an approval applies: the computer it was asked for, or every computer the project uses. */
export type InvestigationReach = "computer" | "project";
export const INVESTIGATION_REACHES: readonly InvestigationReach[] = ["computer", "project"];
export const INVESTIGATION_REACH_LABELS: Record<InvestigationReach, string> = {
  computer: "This computer",
  project: "All my computers in this project",
};

export function investigationReach(value: unknown): InvestigationReach {
  return value === "project" ? "project" : "computer";
}

/** Who a rule belongs to, merged like Claude Code's user, project and local settings. */
export type InvestigationRuleLevel = "user" | "project" | "computer";
export const INVESTIGATION_RULE_LEVELS: readonly InvestigationRuleLevel[] = ["user", "project", "computer"];
export const INVESTIGATION_LEVEL_LABELS: Record<InvestigationRuleLevel, string> = {
  user: "User rule",
  project: "Project rule",
  computer: "Computer rule",
};

export type InvestigationBehavior = "allow" | "ask" | "deny";
export const INVESTIGATION_BEHAVIORS: readonly InvestigationBehavior[] = ["allow", "ask", "deny"];
export const INVESTIGATION_BEHAVIOR_LABELS: Record<InvestigationBehavior, string> = {
  allow: "Allow",
  ask: "Ask",
  deny: "Deny",
};

/** The project-wide default for commands no rule decides. Bypass is never the default. */
export type InvestigationMode = "ask" | "acceptReads" | "bypass";
export const INVESTIGATION_MODES: readonly InvestigationMode[] = ["ask", "acceptReads", "bypass"];
export const INVESTIGATION_MODE_LABELS: Record<InvestigationMode, string> = {
  ask: "Ask mode",
  acceptReads: "Accept reads mode",
  bypass: "Bypass mode",
};

/** The `project.configuration` key holding the mode. */
export const INVESTIGATION_MODE_KEY = "investigateMode";
/** The `project.configuration` key holding the project's pre-command hook. */
export const INVESTIGATION_HOOK_KEY = "investigateHook";

function configurationValue(configuration: unknown, key: string): unknown {
  if (!configuration || typeof configuration !== "object" || Array.isArray(configuration)) return undefined;
  return (configuration as Record<string, unknown>)[key];
}

export function projectInvestigationMode(configuration: unknown): InvestigationMode {
  const value = configurationValue(configuration, INVESTIGATION_MODE_KEY);
  return INVESTIGATION_MODES.includes(value as InvestigationMode) ? (value as InvestigationMode) : "ask";
}

/** The command a project runs before each investigation command, or null. */
export function projectInvestigationHook(configuration: unknown): string | null {
  const value = configurationValue(configuration, INVESTIGATION_HOOK_KEY);
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

/** What a hook's exit status means, like a PreToolUse hook: 0 allows, 2 denies, anything else asks. */
export function investigationHookDecision(exitCode: number | null): InvestigationBehavior {
  return exitCode === 0 ? "allow" : exitCode === 2 ? "deny" : "ask";
}

/* ------------------------------------------------------------------ */
/* Rules                                                               */
/* ------------------------------------------------------------------ */

export type InvestigationTool = "Run" | "Read" | "Fetch";

export interface InvestigationRule {
  behavior: InvestigationBehavior;
  /** `Run(git status)`, `Read(~/Library/Logs/**)`, `Fetch(domain:localhost)`, or a bare tool name. */
  pattern: string;
}

export interface ParsedInvestigationRule {
  tool: InvestigationTool;
  /** The text in parentheses; null for a bare tool, which matches every use. */
  specifier: string | null;
}

const RULE_PATTERN = /^(Run|Read|Fetch)(?:\((.*)\))?$/s;

/** A rule pattern as its parts, or null when it is not one. */
export function parseInvestigationRule(pattern: string): ParsedInvestigationRule | null {
  const match = RULE_PATTERN.exec(pattern.trim());
  if (!match) return null;
  const specifier = match[2]?.trim();
  return { tool: match[1] as InvestigationTool, specifier: specifier ? specifier : null };
}

/** A rule as the user reads it: the command or path without the tool. */
export function investigationRuleLabel(pattern: string): string {
  const parsed = parseInvestigationRule(pattern);
  if (!parsed) return pattern;
  if (!parsed.specifier) return parsed.tool === "Run" ? "any command" : parsed.tool === "Read" ? "any file" : "any URL";
  return parsed.tool === "Run" ? parsed.specifier.replace(/:\*$/, "") : parsed.specifier;
}

function escapeRegex(text: string): string {
  return text.replace(/[.+?^${}()|[\]\\]/g, "\\$&");
}

/** A command glob: `*` is any text. */
function commandGlob(glob: string): RegExp {
  return new RegExp(`^${glob.split("*").map(escapeRegex).join(".*")}$`, "s");
}

/** A path glob: `**` crosses directories, `*` stays inside one. */
function pathGlob(glob: string): RegExp {
  let source = "";
  for (let i = 0; i < glob.length; i += 1) {
    if (glob.startsWith("**", i)) {
      source += ".*";
      i += 1;
    } else if (glob[i] === "*") {
      source += "[^/]*";
    } else {
      source += escapeRegex(glob[i]!);
    }
  }
  return new RegExp(`^${source}$`, "s");
}

function runRuleMatches(specifier: string | null, words: readonly string[]): boolean {
  if (specifier === null) return true;
  if (specifier.endsWith(":*")) {
    // A prefix of the command, ending where a word does: `npm run test:*`
    // covers `npm run test:e2e`, `appctl restart:*` not `appctl restartall`.
    const prefix = specifier.slice(0, -2).trim().split(/\s+/).filter(Boolean).join(" ");
    const joined = words.join(" ");
    return prefix.length > 0 && joined.startsWith(prefix) && !/[A-Za-z0-9_-]/.test(joined.charAt(prefix.length));
  }
  return commandGlob(specifier).test(words.join(" "));
}

/** Normalise a path: `.` and `..` resolved, no trailing slash; relative paths join `cwd`. */
export function normalizeInvestigationPath(path: string, cwd: string | null = null): string {
  const raw = path.trim();
  const absolute = raw.startsWith("/") || raw.startsWith("~");
  const joined = absolute || !cwd ? raw : `${cwd.replace(/\/+$/, "")}/${raw}`;
  const leading = joined.startsWith("/") ? "/" : "";
  const out: string[] = [];
  for (const part of joined.split("/")) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (out.length > 0 && out[out.length - 1] !== "~" && out[out.length - 1] !== "..") out.pop();
      else out.push(part);
      continue;
    }
    out.push(part);
  }
  return `${leading}${out.join("/")}` || ".";
}

function pathRuleMatches(specifier: string | null, path: string): boolean {
  if (specifier === null) return true;
  const glob = normalizeInvestigationPath(specifier);
  if (pathGlob(glob).test(path)) return true;
  // A directory rule covers what is inside it.
  return !glob.includes("*") && (path === glob || path.startsWith(`${glob}/`));
}

function urlHost(url: string): string | null {
  const match = /^[a-z][a-z0-9+.-]*:\/\/(?:[^@/]*@)?(\[[^\]]+\]|[^:/?#]+)/i.exec(url.trim());
  return match ? match[1]!.toLowerCase() : null;
}

function fetchRuleMatches(specifier: string | null, url: string): boolean {
  if (specifier === null) return true;
  if (specifier.startsWith("domain:")) {
    const host = urlHost(url);
    return host !== null && host === specifier.slice("domain:".length).trim().toLowerCase();
  }
  return commandGlob(specifier).test(url);
}

/** Whether a path lies inside one of the target's paths (or a glob among them). */
export function pathInInvestigationScope(path: string, scope: readonly string[]): boolean {
  return scope.some((entry) => entry.trim() !== "" && pathRuleMatches(entry, path));
}

/* ------------------------------------------------------------------ */
/* Read-only commands                                                  */
/* ------------------------------------------------------------------ */

/** Commands that only read files; their arguments are paths, which must be in scope in ask mode. */
export const READ_ONLY_FILE_COMMANDS: readonly string[] = [
  "ls", "cat", "head", "tail", "wc", "grep", "egrep", "zgrep", "stat", "file", "du", "jq", "diff", "sort", "uniq", "cut",
];

/** Commands that only report on the system (processes, ports, versions); they read no project files. */
export const READ_ONLY_SYSTEM_COMMANDS: readonly string[] = [
  "ps", "pgrep", "lsof", "tr", "uptime", "whoami", "id", "uname", "sw_vers", "pwd", "which", "echo", "date", "hostname", "df",
  "netstat", "ss", "vm_stat", "log show", "launchctl list", "launchctl print", "systemctl status", "journalctl",
  "docker ps", "docker logs", "git status", "git log", "git diff", "git show",
];

/** Every built-in read-only command, as rule words. */
export const READ_ONLY_COMMANDS: readonly string[] = [...READ_ONLY_FILE_COMMANDS, ...READ_ONLY_SYSTEM_COMMANDS];

function startsWithWords(words: readonly string[], command: string): boolean {
  return command.split(" ").every((word, index) => words[index] === word);
}

function readOnlyKind(words: readonly string[]): "file" | "system" | null {
  if (READ_ONLY_SYSTEM_COMMANDS.some((command) => startsWithWords(words, command))) return "system";
  if (READ_ONLY_FILE_COMMANDS.some((command) => startsWithWords(words, command))) return "file";
  return null;
}

/** Flags of the file readers that take the next word as their value, not a file. */
const VALUE_FLAGS: Readonly<Record<string, readonly string[]>> = {
  head: ["-n", "-c"],
  tail: ["-n", "-c"],
  grep: ["-e", "-m", "-A", "-B", "-C", "-f"],
  egrep: ["-e", "-m", "-A", "-B", "-C", "-f"],
  zgrep: ["-e", "-m", "-A", "-B", "-C", "-f"],
  cut: ["-d", "-f", "-c", "-b"],
  sort: ["-k", "-t"],
  du: ["-d"],
  jq: ["--arg", "--argjson"],
};

/** Readers whose first plain argument is a pattern or filter, not a file. */
const PATTERN_FIRST = ["grep", "egrep", "zgrep", "jq"];

/**
 * The arguments of a file reader that name files: the words after the
 * program that are not a flag, a flag's value, a count, or a pattern.
 */
function fileArguments(words: readonly string[]): string[] {
  const program = words[0] ?? "";
  const valued = VALUE_FLAGS[program] ?? [];
  const out: string[] = [];
  let patternTaken = !PATTERN_FIRST.includes(program) || words.includes("-e");
  for (let i = 1; i < words.length; i += 1) {
    const word = words[i]!;
    if (valued.includes(word)) {
      i += program === "jq" ? 2 : 1;
      continue;
    }
    if (word.startsWith("-") || /^\d+$/.test(word)) continue;
    if (!patternTaken) {
      patternTaken = true;
      continue;
    }
    out.push(word);
  }
  return out;
}

/* ------------------------------------------------------------------ */
/* Live systems                                                        */
/* ------------------------------------------------------------------ */

/*
 * A live system is a database, an API or a deployment. A command reaches one
 * through a #398 grant (a live-system target, its credential in the
 * command's environment) or through one of the user's own logins on the
 * computer (`gcloud`, `aws`, `psql`, …). Reading it is retained; writing it
 * always asks, and no rule, hook or mode covers a write.
 *
 * Which commands only read is decided here, conservatively: a program this
 * module does not know, a query it cannot see (a file, standard input), or
 * one statement it cannot prove read-only makes the whole command a write.
 */

/** What a command does to a live system. */
export type LiveEffect = "read" | "write";

/** The login a program signs in with, by program name. */
export const INVESTIGATION_LOGIN_PROGRAMS: Readonly<Record<string, string>> = {
  gcloud: "gcloud",
  gsutil: "gcloud",
  bq: "gcloud",
  aws: "aws",
  kubectl: "kubectl",
  gh: "gh",
  az: "az",
  psql: "postgres",
  pg_dump: "postgres",
  pg_restore: "postgres",
  mysql: "mysql",
  mariadb: "mysql",
  mysqldump: "mysql",
  firebase: "firebase",
  doctl: "doctl",
  fly: "fly",
  flyctl: "fly",
  heroku: "heroku",
  vercel: "vercel",
};

/** Every login a command can run under, as `investigationLogin` names them. */
export const INVESTIGATION_LOGINS: readonly string[] = [...new Set(Object.values(INVESTIGATION_LOGIN_PROGRAMS))].sort();

/** The program a command runs, without its folder: `/usr/local/bin/psql` is `psql`. */
function programName(words: readonly string[]): string {
  const program = words[0] ?? "";
  return program.slice(program.lastIndexOf("/") + 1);
}

/** The login of the user's that one command of a compound uses, or null. */
export function investigationLogin(words: readonly string[]): string | null {
  return INVESTIGATION_LOGIN_PROGRAMS[programName(words)] ?? null;
}

/** The logins a whole command uses, each once, in order. */
export function investigationLogins(command: string): string[] {
  const out: string[] = [];
  for (const words of parseShell(command).segments) {
    const login = investigationLogin(words);
    if (login && !out.includes(login)) out.push(login);
  }
  return out;
}

/** Subcommands of the login CLIs that only read. */
export const LIVE_READ_VERBS: readonly string[] = [
  "list", "ls", "describe", "get", "show", "view", "read", "logs", "log", "tail", "status", "info", "version", "whoami",
  "top", "explain", "api-resources", "api-versions", "cluster-info", "can-i", "cat", "head", "du", "stat", "diff",
  "get-caller-identity", "get-iam-policy", "get-value", "print-access-token", "print-identity-token", "search", "query",
];

/** Subcommands of the login CLIs that change something; one of these anywhere makes it a write. */
export const LIVE_WRITE_VERBS: readonly string[] = [
  "create", "delete", "update", "deploy", "set", "unset", "add", "remove", "rm", "patch", "apply", "replace", "edit",
  "mv", "cp", "rsync", "sync", "run", "exec", "execute", "start", "stop", "restart", "reset", "scale", "undo", "pause",
  "label", "annotate", "taint", "drain", "cordon", "uncordon", "import", "export", "put", "post", "merge", "close",
  "reopen", "push", "enable", "disable", "invoke", "attach", "ssh", "scp", "login", "logout", "upload", "insert", "mk",
  "mb", "rb", "cancel", "approve", "comment", "review", "revoke", "grant", "resize", "promote", "failover", "restore",
  "migrate", "kill", "port-forward", "proxy", "cp-to", "rerun", "release", "destroy", "init", "connect", "load",
  "truncate", "copy", "move", "rename", "lock", "unlock", "archive", "unarchive", "transfer", "fork", "clone", "sign",
  "encrypt", "decrypt", "rotate", "suspend", "resume", "reboot", "terminate", "detach", "upgrade", "install", "uninstall",
];

/** AWS-style verbs carried as a prefix: `describe-instances` reads, `put-object` writes. */
export const LIVE_READ_PREFIXES: readonly string[] = ["describe-", "list-", "get-", "filter-", "lookup-", "search-", "batch-get-", "head-", "test-"];
export const LIVE_WRITE_PREFIXES: readonly string[] = [
  "create-", "delete-", "update-", "put-", "modify-", "start-", "stop-", "reboot-", "terminate-", "run-", "send-", "attach-",
  "detach-", "associate-", "disassociate-", "add-", "remove-", "set-", "reset-", "restore-", "copy-", "import-", "export-",
  "invoke-", "publish-", "register-", "deregister-", "enable-", "disable-", "tag-", "untag-", "cancel-", "accept-", "reject-",
  "revoke-", "authorize-", "replace-", "upload-", "batch-write-", "batch-delete-", "execute-", "promote-", "failover-",
];

/** The words of a command that are not flags (`--x`, `-x`, `--x=y`). */
function plainWords(words: readonly string[]): string[] {
  return words.slice(1).filter((word) => !word.startsWith("-"));
}

/** A login CLI's call: a read when it names a read verb and no write verb. */
function verbEffect(words: readonly string[]): LiveEffect {
  const plain = plainWords(words).map((word) => word.toLowerCase());
  const writes = plain.some((word) => LIVE_WRITE_VERBS.includes(word) || LIVE_WRITE_PREFIXES.some((prefix) => word.startsWith(prefix)));
  if (writes) return "write";
  const reads = plain.some((word) => LIVE_READ_VERBS.includes(word) || LIVE_READ_PREFIXES.some((prefix) => word.startsWith(prefix)));
  return reads ? "read" : "write";
}

/** The value a flag carries: `-c X`, `-cX`, `--command X` or `--command=X`; null when it is absent. */
function flagValues(words: readonly string[], short: readonly string[], long: readonly string[]): string[] | null {
  const out: string[] = [];
  let seen = false;
  for (let i = 1; i < words.length; i += 1) {
    const word = words[i]!;
    const longFlag = long.find((flag) => word === flag || word.startsWith(`${flag}=`));
    if (longFlag) {
      seen = true;
      if (word === longFlag) {
        out.push(words[i + 1] ?? "");
        i += 1;
      } else out.push(word.slice(longFlag.length + 1));
      continue;
    }
    const shortFlag = short.find((flag) => word.startsWith(flag));
    if (shortFlag) {
      seen = true;
      if (word === shortFlag) {
        out.push(words[i + 1] ?? "");
        i += 1;
      } else out.push(word.slice(shortFlag.length));
    }
  }
  return seen ? out : null;
}

/** SQL words that change data, schema, sessions or the server; one of them anywhere makes a write. */
export const SQL_WRITE_WORDS: readonly string[] = [
  "insert", "update", "delete", "merge", "upsert", "replace", "create", "alter", "drop", "truncate", "grant", "revoke",
  "copy", "call", "do", "vacuum", "analyze", "analyse", "reindex", "cluster", "refresh", "lock", "set", "reset", "comment",
  "into", "nextval", "setval", "pg_terminate_backend", "pg_cancel_backend", "pg_reload_conf", "pg_rotate_logfile",
  "lo_import", "lo_export", "lo_unlink", "pg_advisory_lock", "pg_advisory_xact_lock", "load", "handler", "rename",
  "discard", "listen", "notify", "prepare", "execute", "deallocate", "import", "export", "attach", "detach", "pragma",
  "kill", "flush", "purge", "install", "uninstall", "shutdown", "commit", "rollback", "savepoint", "release", "security",
  "dblink_exec", "pg_read_file", "pg_read_binary_file", "pg_ls_dir", "pg_sleep",
];

/** The statements SQL may begin with and still only read. */
export const SQL_READ_STARTS: readonly string[] = ["select", "show", "explain", "describe", "desc", "values", "table", "with"];

/** psql's meta-commands that only describe: `\d`, `\dt+`, `\l`, `\conninfo`. */
const PSQL_READ_META = /^\\(?:d[a-zA-Z]*\+?|l\+?|conninfo|x)(?:\s|$)/;

/**
 * Whether a query only reads: every statement starts like a read
 * (`select`, `show`, `explain` without `analyze`, `with`, …) and no word
 * that changes anything (`insert`, `set`, `into`, `nextval`, …) appears
 * outside a string literal or comment.
 */
export function sqlIsRead(sql: string): boolean {
  const trimmed = sql.trim();
  if (!trimmed) return false;
  if (trimmed.startsWith("\\")) return trimmed.split(/\n/).every((line) => !line.trim() || PSQL_READ_META.test(line.trim()));
  let bare = "";
  for (let i = 0; i < trimmed.length; i += 1) {
    const c = trimmed[i]!;
    if (c === "-" && trimmed[i + 1] === "-") {
      const end = trimmed.indexOf("\n", i);
      i = end < 0 ? trimmed.length : end;
      bare += " ";
      continue;
    }
    if (c === "/" && trimmed[i + 1] === "*") {
      const end = trimmed.indexOf("*/", i + 2);
      if (end < 0) return false;
      i = end + 1;
      bare += " ";
      continue;
    }
    if (c === "'" || c === '"' || c === "`") {
      // A literal or a quoted name: its text is never a keyword.
      let j = i + 1;
      for (; j < trimmed.length; j += 1) {
        if (trimmed[j] === c) {
          if (trimmed[j + 1] === c) j += 1;
          else break;
        }
      }
      if (j >= trimmed.length) return false;
      i = j;
      bare += " x ";
      continue;
    }
    // A dollar-quoted body can hold any statement.
    if (c === "$" && /^\$[A-Za-z_]*\$/.test(trimmed.slice(i))) return false;
    bare += c;
  }
  const statements = bare.split(";").map((statement) => statement.trim()).filter(Boolean);
  if (!statements.length) return false;
  return statements.every((statement) => {
    const words = statement.toLowerCase().match(/[a-z_][a-z0-9_]*/g) ?? [];
    if (!SQL_READ_STARTS.includes(words[0] ?? "")) return false;
    return !words.some((word) => SQL_WRITE_WORDS.includes(word));
  });
}

/** A query client's call: a read only when every query it is given inline reads. */
function sqlClientEffect(words: readonly string[], short: readonly string[], long: readonly string[]): LiveEffect {
  // A script file or standard input is a query this check cannot see.
  if (words.some((word) => word === "-f" || word === "--file" || word.startsWith("--file=") || word.startsWith("-f"))) return "write";
  const queries = flagValues(words, short, long);
  return queries && queries.length > 0 && queries.every(sqlIsRead) ? "read" : "write";
}

/** curl's flags that send a body. */
export const LIVE_HTTP_DATA_FLAGS: readonly string[] = ["-d", "--data", "--data-raw", "--data-binary", "--data-urlencode", "--data-ascii", "-F", "--form", "--form-string", "-T", "--upload-file", "--json"];
export const LIVE_READ_METHODS: readonly string[] = ["GET", "HEAD", "OPTIONS"];

/** An HTTP client's call: a read when it sends no body and uses GET, HEAD or OPTIONS. */
function httpEffect(words: readonly string[]): LiveEffect {
  const program = programName(words);
  if (program === "curl") {
    if (words.some((word) => LIVE_HTTP_DATA_FLAGS.some((flag) => word === flag || word.startsWith(`${flag}=`) || (flag.length === 2 && word.startsWith(flag) && word.length > 2)))) {
      return "write";
    }
    const methods = flagValues(words, ["-X"], ["--request"]) ?? [];
    return methods.every((method) => LIVE_READ_METHODS.includes(method.toUpperCase())) ? "read" : "write";
  }
  // wget
  if (words.some((word) => /^--(post-data|post-file|body-data|body-file)(=|$)/.test(word))) return "write";
  const methods = flagValues(words, [], ["--method"]) ?? [];
  return methods.every((method) => LIVE_READ_METHODS.includes(method.toUpperCase())) ? "read" : "write";
}

/** `gh api`: a read when it sends no fields and uses GET. */
function ghApiEffect(words: readonly string[]): LiveEffect {
  if (words.some((word) => /^(-f|-F|--field|--raw-field|--input)(=|$)/.test(word) || /^-[fF]./.test(word))) return "write";
  const methods = flagValues(words, ["-X"], ["--method"]) ?? [];
  return methods.every((method) => LIVE_READ_METHODS.includes(method.toUpperCase())) ? "read" : "write";
}

/**
 * What one command of a compound does to a live system, or null when it is
 * not a client this module knows (a local command). On a live-system target
 * the caller treats null as a write unless the command is a built-in
 * read-only one.
 */
export function liveCommandEffect(words: readonly string[]): LiveEffect | null {
  const program = programName(words);
  switch (program) {
    case "psql":
      return sqlClientEffect(words, ["-c"], ["--command"]);
    case "mysql":
    case "mariadb":
      return sqlClientEffect(words, ["-e"], ["--execute"]);
    case "pg_dump":
    case "mysqldump":
      return "read";
    case "pg_restore":
      return "write";
    case "curl":
    case "wget":
      return httpEffect(words);
    case "bq":
      if (plainWords(words)[0] === "query") {
        const sql = plainWords(words).slice(1);
        return sql.length === 1 && sqlIsRead(sql[0]!) && !words.includes("--destination_table") ? "read" : "write";
      }
      return verbEffect(words);
    case "gh":
      return plainWords(words)[0] === "api" ? ghApiEffect(words) : verbEffect(words);
    default:
      return INVESTIGATION_LOGIN_PROGRAMS[program] ? verbEffect(words) : null;
  }
}

/** The environment variable a live-system target's credential is in, unless the agent names one. */
export const INVESTIGATION_CREDENTIAL_ENV = "AUTOPILOT_ACCESS_CREDENTIAL";

/** Whether a name can be an environment variable a credential is put in. */
export function isInvestigationEnvVar(name: string): boolean {
  return /^[A-Z_][A-Z0-9_]{0,63}$/.test(name) && !["PATH", "HOME", "SHELL", "USER", "PWD"].includes(name);
}

/**
 * How a run asks for access to an environment no grant covers yet: it
 * proposes an agent identity of its own, which the user approves and sets up.
 */
export const PROPOSE_ACCESS_COMMAND =
  'autopilot investigate propose --environment "<org / project / environment>" --kind "<a database, an API, a cloud project>" --identity "<agent identity to create>" --setup <manual|pull_request|both> [--step "<owner>: <what they do>"]... [--found "<how access is managed today>"]';

/** The name of the built-in target that is the Autopilot control plane itself. */
export const CONTROL_PLANE_TARGET_NAME = "Autopilot control plane";

/** What the control plane answers: `investigate read --target "Autopilot control plane" <view>`. */
export const CONTROL_PLANE_VIEWS = ["runtimes", "checkouts", "tool-errors"] as const;
export type ControlPlaneView = (typeof CONTROL_PLANE_VIEWS)[number];

export const CONTROL_PLANE_VIEW_LABELS: Record<ControlPlaneView, string> = {
  runtimes: "Computers with their capabilities and worker version",
  checkouts: "Where this project's repositories are checked out",
  "tool-errors": "Recent failed tool calls in this project",
};

export function isControlPlaneView(value: unknown): value is ControlPlaneView {
  return CONTROL_PLANE_VIEWS.includes(value as ControlPlaneView);
}

/** The reason a live write gives, beside the command. */
export const LIVE_WRITE_REASON = "Writes to a live system: always asks";
/** The reason a live read gives: retained with the grant or login. */
export const LIVE_READ_REASON = "Reads a live system through approved access";

/* ------------------------------------------------------------------ */
/* The decision                                                        */
/* ------------------------------------------------------------------ */

export type InvestigationOp = "run" | "read" | "watch";

export interface InvestigationCheckInput {
  op: InvestigationOp;
  /** `run`/`watch`: the command. `read`: a path or a URL. */
  subject: string;
  rules: readonly InvestigationRule[];
  mode: InvestigationMode;
  /** The approved target's paths (logs, data folder); empty when it has none. */
  scope: readonly string[];
  /** Where relative paths resolve: the target's working folder. */
  cwd?: string | null;
  /** What the project's pre-command hook answered, when it has one. */
  hook?: InvestigationBehavior | null;
  /**
   * The target is a live system reached through a grant: a URL read is a
   * read of it, and every command that is not a known read (or a built-in
   * read-only one) writes to it.
   */
  liveSystem?: boolean;
}

export interface InvestigationPart {
  /** The part as written: one command of a compound, or the path read. */
  text: string;
  decision: InvestigationBehavior;
  /** Why, in a few words. */
  reason: string;
  /** The rule that decided it, when one did. */
  rule: string | null;
  /** Present when the part writes to a live system: it always asks, and nothing remembers it. */
  write?: true;
}

export interface InvestigationCheck {
  decision: InvestigationBehavior;
  parts: InvestigationPart[];
  /**
   * The allow rule "Yes, and don't ask again" writes; null when no single
   * rule can cover what asks (several programs, a substitution or redirect,
   * or an explicit ask rule, which an allow rule cannot outrank).
   */
  prefix: string | null;
  /** Whether a part writes to a live system: the approval is one write, never retained. */
  write: boolean;
}

const BEHAVIOR_RANK: Record<InvestigationBehavior, number> = { allow: 0, ask: 1, deny: 2 };

interface Matched {
  behavior: InvestigationBehavior;
  pattern: string;
}

/** The rule that decides, by deny > ask > allow. */
function decidingRule(rules: readonly InvestigationRule[], matches: (rule: ParsedInvestigationRule) => boolean): Matched | null {
  let found: Matched | null = null;
  for (const rule of rules) {
    const parsed = parseInvestigationRule(rule.pattern);
    if (!parsed || !matches(parsed)) continue;
    if (!found || BEHAVIOR_RANK[rule.behavior] > BEHAVIOR_RANK[found.behavior]) found = { behavior: rule.behavior, pattern: rule.pattern };
  }
  return found;
}

function ruleReason(behavior: InvestigationBehavior): string {
  return `${INVESTIGATION_BEHAVIOR_LABELS[behavior]} rule`;
}

/** The program plus its subcommand when there is one: what "don't ask again" covers. */
export function investigationCommandPrefix(words: readonly string[]): string {
  const [program, next] = words;
  return next && /^[A-Za-z][\w:.-]*$/.test(next) ? `${program} ${next}` : String(program ?? "");
}

function checkPath(input: InvestigationCheckInput, raw: string): InvestigationPart {
  const url = urlHost(raw) !== null;
  const path = url ? raw.trim() : normalizeInvestigationPath(raw, input.cwd ?? null);
  const rule = decidingRule(input.rules, (parsed) =>
    url ? parsed.tool === "Fetch" && fetchRuleMatches(parsed.specifier, path) : parsed.tool === "Read" && pathRuleMatches(parsed.specifier, path),
  );
  if (rule) return { text: raw, decision: rule.behavior, reason: ruleReason(rule.behavior), rule: rule.pattern };
  if (url && input.liveSystem) return { text: raw, decision: "allow", reason: LIVE_READ_REASON, rule: null };
  if (input.mode === "bypass") return { text: raw, decision: "allow", reason: INVESTIGATION_MODE_LABELS.bypass, rule: null };
  if (!url && pathInInvestigationScope(path, input.scope)) return { text: raw, decision: "allow", reason: "Read inside the target", rule: null };
  if (input.mode === "acceptReads") return { text: raw, decision: "allow", reason: INVESTIGATION_MODE_LABELS.acceptReads, rule: null };
  return { text: raw, decision: "ask", reason: url ? "Not covered by a rule" : "Outside the approved target", rule: null };
}

/**
 * What a command of a compound does to a live system, or null when it
 * reaches none: on a live-system target anything but a built-in read-only
 * command reaches it; elsewhere only a command run under one of the user's
 * logins does.
 */
function liveEffectOf(input: InvestigationCheckInput, words: readonly string[]): LiveEffect | null {
  if (investigationLogin(words)) return liveCommandEffect(words) ?? "write";
  if (!input.liveSystem) return null;
  if (readOnlyKind(words)) return null;
  return liveCommandEffect(words) ?? "write";
}

function checkCommand(input: InvestigationCheckInput, words: readonly string[]): InvestigationPart {
  const text = words.join(" ");
  const live = liveEffectOf(input, words);
  const kind = readOnlyKind(words);
  const files = kind === "file" ? fileArguments(words) : [];
  const fileParts = files.map((file) => checkPath(input, file));
  const rule = decidingRule(input.rules, (parsed) => parsed.tool === "Run" && runRuleMatches(parsed.specifier, words));
  // A denied file read denies the command that reads it.
  const deniedFile = fileParts.find((part) => part.decision === "deny");
  if (rule?.behavior === "deny") return { text, decision: "deny", reason: ruleReason("deny"), rule: rule.pattern };
  if (deniedFile) return { text, decision: "deny", reason: `Reads ${deniedFile.text}, which a deny rule blocks`, rule: deniedFile.rule };
  if (input.hook === "deny") return { text, decision: "deny", reason: "The project's hook denied it", rule: null };
  // No allow rule, hook or mode covers a write to a live system.
  if (live === "write") return { text, decision: "ask", reason: LIVE_WRITE_REASON, rule: null, write: true };
  if (rule?.behavior === "ask") return { text, decision: "ask", reason: ruleReason("ask"), rule: rule.pattern };
  if (input.hook === "allow") return { text, decision: "allow", reason: "The project's hook allowed it", rule: null };
  if (rule?.behavior === "allow") return { text, decision: "allow", reason: ruleReason("allow"), rule: rule.pattern };
  if (input.mode === "bypass") return { text, decision: "allow", reason: INVESTIGATION_MODE_LABELS.bypass, rule: null };
  if (input.hook === "ask") return { text, decision: "ask", reason: "The project's hook asks", rule: null };
  if (live === "read") return { text, decision: "allow", reason: LIVE_READ_REASON, rule: null };
  if (kind === "system") return { text, decision: "allow", reason: "Read-only command", rule: null };
  if (kind === "file") {
    const outside = fileParts.find((part) => part.decision !== "allow");
    if (!outside) {
      return { text, decision: "allow", reason: files.length ? "Read-only command inside the target" : "Read-only command", rule: null };
    }
    return { text, decision: "ask", reason: `Reads ${outside.text}, outside the approved target`, rule: null };
  }
  return { text, decision: "ask", reason: "Not covered by a rule", rule: null };
}

/** The rule that allows reading the folder a path is in. */
function folderReadRule(path: string): string {
  const cut = path.lastIndexOf("/");
  return cut < 0 ? `Read(${path})` : `Read(${path.slice(0, cut)}/**)`;
}

/** Decide one investigation call. */
export function checkInvestigation(input: InvestigationCheckInput): InvestigationCheck {
  if (input.op === "read") {
    const part = checkPath(input, input.subject);
    const host = urlHost(input.subject);
    const prefix =
      part.decision === "ask" && part.rule === null
        ? host !== null
          ? `Fetch(domain:${host})`
          : folderReadRule(normalizeInvestigationPath(input.subject, input.cwd ?? null))
        : null;
    return { decision: part.decision, parts: [part], prefix, write: false };
  }
  const parsed = parseShell(input.subject);
  if (parsed.segments.length === 0) {
    return { decision: "ask", parts: [{ text: input.subject.trim(), decision: "ask", reason: "Nothing to run", rule: null }], prefix: null, write: false };
  }
  const parts = parsed.segments.map((words) => checkCommand(input, words));
  const reachesLive = parsed.segments.some((words) => liveEffectOf(input, words) !== null);
  if (parsed.unsafe && !parts.some((part) => part.decision === "deny")) {
    // What a substitution runs cannot be checked, so against a live system it counts as a write.
    if (reachesLive) parts.push({ text: input.subject.trim(), decision: "ask", reason: `${LIVE_WRITE_REASON} (uses substitution or a file redirect)`, rule: null, write: true });
    else if (input.mode !== "bypass") parts.push({ text: input.subject.trim(), decision: "ask", reason: "Uses substitution or a file redirect", rule: null });
  }
  const write = parts.some((part) => part.write === true);
  const decision = parts.reduce<InvestigationBehavior>((acc, part) => (BEHAVIOR_RANK[part.decision] > BEHAVIOR_RANK[acc] ? part.decision : acc), "allow");
  const explicitAsk = parts.some((part) => part.decision === "ask" && part.rule !== null);
  // One rule per approval: a file reader outside the target offers its
  // folder, any other command its program and subcommand.
  const offers = new Set<string>();
  parsed.segments.forEach((words, index) => {
    if (parts[index]!.decision !== "ask") return;
    if (readOnlyKind(words) === "file") {
      for (const file of fileArguments(words)) {
        if (checkPath(input, file).decision === "ask") offers.add(folderReadRule(normalizeInvestigationPath(file, input.cwd ?? null)));
      }
    } else {
      offers.add(`Run(${investigationCommandPrefix(words)}:*)`);
    }
  });
  const prefix = decision === "ask" && !write && !parsed.unsafe && !explicitAsk && offers.size === 1 ? [...offers][0]! : null;
  return { decision, parts, prefix, write };
}

/* ------------------------------------------------------------------ */
/* Output                                                              */
/* ------------------------------------------------------------------ */

/** The most of a command's output kept on the run: its tail. */
export const INVESTIGATION_OUTPUT_LIMIT = 16_000;
export const REDACTED = "[redacted]";

const SECRET_PATTERNS: readonly RegExp[] = [
  /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----/g,
  /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b/g,
  /\bgithub_pat_[A-Za-z0-9_]{20,}\b/g,
  /\bglpat-[A-Za-z0-9_-]{20,}\b/g,
  /\bsk-[A-Za-z0-9_-]{20,}\b/g,
  /\bxox[abprs]-[A-Za-z0-9-]{10,}\b/g,
  /\bAKIA[0-9A-Z]{16}\b/g,
  /\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b/g,
];

/** `token=…`, `password: …`: the name stays, the value goes. */
const SECRET_ASSIGNMENT =
  /\b((?:[A-Za-z0-9_]*(?:password|passwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key)[A-Za-z0-9_]*)["']?\s*[=:]\s*["']?)([^\s"',;]{4,})/gi;
const BEARER = /\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}/g;

/**
 * Redact secrets from command output: values the caller knows to be secret
 * (at least 6 characters), common token formats, and the values of
 * secret-named assignments.
 */
export function redactSecrets(text: string, known: readonly string[] = []): string {
  let out = text;
  for (const value of [...known].filter((value) => value.length >= 6).sort((a, b) => b.length - a.length)) {
    out = out.split(value).join(REDACTED);
  }
  for (const pattern of SECRET_PATTERNS) out = out.replace(pattern, REDACTED);
  out = out.replace(BEARER, (_, scheme: string) => `${scheme} ${REDACTED}`);
  out = out.replace(SECRET_ASSIGNMENT, (_, name: string) => `${name}${REDACTED}`);
  return out;
}

/** The tail of `text` within `limit` characters, marked when cut. */
export function capInvestigationOutput(text: string, limit = INVESTIGATION_OUTPUT_LIMIT): string {
  if (text.length <= limit) return text;
  return `[… ${text.length - limit} earlier characters not kept]\n${text.slice(text.length - limit)}`;
}

/* ------------------------------------------------------------------ */
/* Read models                                                         */
/* ------------------------------------------------------------------ */

/**
 * A computer, an app on one, a live system reached through a #398 grant,
 * the Autopilot control plane itself, or one of the user's logins on a
 * computer (`gcloud`, `aws`, …), approved on first use.
 */
export type InvestigationTargetKind = "computer" | "app" | "system" | "control_plane" | "login";
export const INVESTIGATION_TARGET_KINDS: readonly InvestigationTargetKind[] = ["computer", "app", "system", "control_plane", "login"];
export const INVESTIGATION_TARGET_KIND_LABELS: Record<InvestigationTargetKind, string> = {
  computer: "Computer",
  app: "App",
  system: "Live system",
  control_plane: "Control plane",
  login: "Your login",
};

export function investigationTargetKind(value: unknown): InvestigationTargetKind {
  return INVESTIGATION_TARGET_KINDS.includes(value as InvestigationTargetKind) ? (value as InvestigationTargetKind) : "app";
}

/** The name a login target has: "gcloud login". */
export function investigationLoginTargetName(login: string): string {
  return `${login} login`;
}

/** What a login approval asks, in one line. */
export function investigationLoginQuestion(login: string, computer: string): string {
  return `Let agents use your ${login} login on ${computer}`;
}
export type InvestigationTargetState = "awaiting_approval" | "approved" | "declined" | "revoked";

export const INVESTIGATION_TARGET_STATE_LABELS: Record<InvestigationTargetState, string> = {
  awaiting_approval: "Awaiting approval",
  approved: "Reads retained",
  declined: "Declined",
  revoked: "Revoked",
};

export interface InvestigationTargetView {
  id: string;
  projectId: string;
  projectName: string;
  name: string;
  kind: InvestigationTargetKind;
  /** The computer it was asked for. */
  runtimeId: string;
  computer: string;
  /** What and why, in the agent's words. */
  scope: string;
  logs: string[];
  dataDir: string | null;
  process: string | null;
  port: number | null;
  /** Where relative paths resolve. */
  cwd: string | null;
  /** A live system: the grant its credential comes from, that grant's environment, and the variable it is in. */
  grantId: string | null;
  environment: string | null;
  envVar: string | null;
  /** A login target: which login (`gcloud`, `aws`, …). */
  login: string | null;
  reach: InvestigationReach;
  state: InvestigationTargetState;
  approvedBy: string | null;
  approvedAt: string | null;
  lastUsedAt: string | null;
  lastUsedFor: string | null;
  createdAt: string;
}

/** The paths reads stay inside: the target's logs and data folder. */
export function investigationTargetPaths(target: Pick<InvestigationTargetView, "logs" | "dataDir">): string[] {
  return [...target.logs, ...(target.dataDir ? [target.dataDir] : [])].filter((path) => path.trim());
}

export interface InvestigationRuleView {
  id: string;
  level: InvestigationRuleLevel;
  behavior: InvestigationBehavior;
  pattern: string;
  /** Null: every project (a user or computer rule). */
  projectId: string | null;
  projectName: string | null;
  /** Null: every computer the rule's project uses. */
  runtimeId: string | null;
  computer: string | null;
  createdBy: string | null;
  createdAt: string;
}

/** A rule's reach. */
export function investigationRuleReach(rule: Pick<InvestigationRuleView, "runtimeId">): InvestigationReach {
  return rule.runtimeId ? "computer" : "project";
}

/** "User rule · This computer", as Settings → Access shows it. */
export function investigationRuleLine(rule: Pick<InvestigationRuleView, "level" | "runtimeId">): string {
  return `${INVESTIGATION_LEVEL_LABELS[rule.level]} · ${INVESTIGATION_REACH_LABELS[investigationRuleReach(rule)]}`;
}

/** What the agent is told when the user says no, with their instructions. */
export function investigationDeclinedMessage(note: string | null | undefined): string {
  const text = note?.trim();
  return text
    ? `The user declined this and said what to do instead: ${text}`
    : "The user declined this. Do not retry it; continue with what is approved, or ask the user what to do instead.";
}

/** The watching bar's label. */
export function investigationWatchLabel(stream: string, computer: string): string {
  return `The agent is watching · ${stream} · ${computer}`;
}

/** The line a stopped watch leaves in the conversation. */
export function investigationWatchStoppedLabel(stream: string, reason: string): string {
  return [`Watching stopped · ${stream}`, reason.trim()].filter(Boolean).join(" · ");
}
