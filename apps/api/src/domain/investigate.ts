/*
 * Investigation: an agent looks where the user's problem happens.
 *
 * `autopilot investigate targets|request|read|run|watch` reaches this module
 * through the run's token. A target is a computer (a runtime) or an app on one;
 * the user approves it once, with a reach (this computer, or every computer
 * the project uses), and later runs read inside it without asking. Every
 * command is checked against the permission rules (`checkInvestigation` in the
 * contracts: Claude Code's model) and runs through the worker on that
 * computer, outside any checkout (`investigate.exec`, the same request/result
 * transport as `workspace.exec`). Output is capped and redacted on the worker
 * and again here, and every command and its output is kept on the run as a
 * `tool.call`.
 *
 * Approvals are rows in `approvals` (`investigate_target`,
 * `investigate_command`), shown in the run's conversation beside the command.
 * No auto-approve setting decides them.
 *
 * Live systems (§3.1, step 4):
 *  - a live-system target is a database, API or deployment reached through
 *    a ready #398 grant. The grant's identity approval is the read approval,
 *    so the target needs no second one; each command carries the grant's
 *    ciphertext to the worker, which opens it into the target's variable.
 *    A write through it is an `access_write` approval bound to that exact
 *    command, used once; no rule, hook or mode covers it;
 *  - the Autopilot control plane is a built-in target, approved once, that
 *    answers its own reads (runtimes, recorded checkouts, failed tool calls)
 *    for the project, in-process, and any GET under `/api/` with the user's
 *    own access: the operator credential is added here, on the control
 *    plane, and never reaches the run;
 *  - a command run under one of the user's logins on a computer (`gcloud`,
 *    `aws`, `psql`, …) needs that login approved for the computer the first
 *    time (a `login` target, with a reach); later reads through it don't
 *    ask, and every write through it asks.
 */

import {
  CONTROL_PLANE_TARGET_NAME,
  CONTROL_PLANE_VIEWS,
  CONTROL_PLANE_VIEW_LABELS,
  INVESTIGATION_BEHAVIORS,
  INVESTIGATION_CREDENTIAL_ENV,
  INVESTIGATION_LOGINS,
  INVESTIGATION_MODE_KEY,
  INVESTIGATION_MODE_LABELS,
  INVESTIGATION_MODES,
  INVESTIGATION_REACHES,
  INVESTIGATION_RULE_LEVELS,
  capInvestigationOutput,
  checkInvestigation,
  controlPlaneReadSubjects,
  investigationDeclinedMessage,
  investigationHookDecision,
  investigationLoginQuestion,
  investigationLoginTargetName,
  investigationLogins,
  investigationReach,
  investigationRuleLabel,
  investigationTargetKind,
  investigationTargetPaths,
  isControlPlaneView,
  isCredentialCiphertext,
  isInvestigationEnvVar,
  parseInvestigationRule,
  projectInvestigationHook,
  projectInvestigationMode,
  redactSecrets,
  type InvestigationBehavior,
  type InvestigationCheck,
  type InvestigationMode,
  type InvestigationOp,
  type InvestigationReach,
  type InvestigationRule,
  type InvestigationRuleLevel,
  type InvestigationRuleView,
  type InvestigationTargetKind,
  type InvestigationTargetState,
  type InvestigationTargetView,
  type CredentialCiphertext,
} from "@autopilot/contracts";
import { authorizeWrite, grantRemainingStep, pickGrant, proposeAccess, requestWriteApproval } from "./access-grants";
import { loadGrantRow, mapGrant } from "./access-grant-store";
import { runtimeVaultAccess } from "./harness-credentials";
import { offeredCapabilities } from "./runtime-capabilities";
import type { Db } from "../db";
import { userMachine, userRuntime } from "./user-computer";

/** `defaultComputer`'s answer when the user's computer is known but runs no worker. */
const USER_COMPUTER_HAS_NO_WORKER = "\u0000user-computer-has-no-worker";
const NO_WORKER_ON_USER_COMPUTER =
  "The user's computer runs no Autopilot worker, so nothing can run there. Ask the user to start one on it (in the checkout: `AUTOPILOT_REMOTE_URL=<control plane> AUTOPILOT_REMOTE_WORKER=1 pnpm dev`) and approve it, or to name another computer with --computer.";
import { toIso } from "../db";
import { newId } from "./ids";
import { recordAudit, type AuditSubjectKind } from "./settings-audit";
import type { EventStore } from "./store";

type Row = Record<string, any>;

export type InvestigateResult<T = Record<string, unknown>> = ({ ok: true } & T) | { ok: false; error: string; needsYou?: string };

/** The run a tool call came from, already resolved from its token. */
export interface InvestigateRun {
  workstreamId: string;
  runId: string;
  taskId: string | null;
  projectId: string;
  /** The computer the run itself is on. */
  runtimeId: string | null;
}

/** What this module needs from the worker hub. */
export interface InvestigateHub {
  investigateUnavailable(runtimeId: string): string | null;
  investigateLiveUnavailable(runtimeId: string): string | null;
  onlineRuntimeIds(): Set<string>;
  investigateExec(input: {
    runtimeId: string;
    command: string;
    cwd?: string | null;
    timeoutMs: number;
    stream?: boolean;
    env?: Record<string, string>;
    credentials?: Array<{ envVar: string; ciphertext: CredentialCiphertext }>;
    requestId?: string;
    onProgress?: (line: string) => void;
  }): Promise<{ ok: boolean; detail: string; output?: string; exitCode?: number }>;
  stopInvestigation(runtimeId: string, requestId: string): boolean;
}

/** How long one command may run. */
const RUN_TIMEOUT_MS = 5 * 60_000;
/** How long the project's hook may take to decide. */
const HOOK_TIMEOUT_MS = 30_000;
const WATCH_DEFAULT_SECONDS = 10 * 60;
const WATCH_MAX_SECONDS = 60 * 60;
/** The lines a watch keeps in memory for `output`. */
const WATCH_LINES = 5_000;
const READ_DEFAULT_LINES = 400;

const text = (value: unknown, max: number): string => (typeof value === "string" ? value.trim().slice(0, max) : "");

/**
 * How a run asks for access to an environment no grant covers yet: it
 * proposes an agent identity of its own, which the user approves and sets up.
 */
export const PROPOSE_ACCESS_COMMAND =
  'autopilot investigate propose --environment "<org / project / environment>" --kind "<a database, an API, a cloud project>" --identity "<agent identity to create>" --setup <manual|pull_request|both> [--step "<owner>: <what they do>"]... [--found "<how access is managed today>"]';

/** The `runtime_id` the control-plane target keeps: it runs on no computer. */
export const CONTROL_PLANE_RUNTIME = "control-plane";
/** Makes a Postgres session read-only, so a read that slipped past the check still cannot write. */
export const READ_ONLY_POSTGRES = { PGOPTIONS: "-c default_transaction_read_only=on" };
/** How many failed tool calls the control plane answers. */
const TOOL_ERRORS_LIMIT = 50;
/** How long a read of the control plane's API may take. */
const CONTROL_PLANE_API_TIMEOUT_MS = 20_000;
/** How much of an API answer is read before the rest is dropped. */
const CONTROL_PLANE_API_MAX_BYTES = 512 * 1024;

/**
 * API paths a run never reads through the control plane, even with the
 * user's access: signing in, the worker's socket, git transfers, and the
 * endpoints that carry their own scoped tokens.
 */
const CONTROL_PLANE_API_REFUSED = ["/api/auth", "/api/worker", "/api/git", "/api/mcp", "/api/broker", "/api/agent/tools", "/api/planning/tools", "/api/voice/tools", "/api/hooks"];

/**
 * The API path (with its query) a control-plane read names: `/api/…`, or a
 * URL whose path is under `/api/` (the agent may have found the control
 * plane's address; it is always read from the control plane itself). Null
 * when the subject names no API path.
 */
export function controlPlaneApiPath(subject: string): string | null {
  const trimmed = subject.trim();
  if (!trimmed.startsWith("/") && !/^https?:\/\//i.test(trimmed)) return null;
  let url: URL;
  try {
    url = new URL(trimmed, "http://control-plane");
  } catch {
    return null;
  }
  if (!url.pathname.startsWith("/api/")) return null;
  return `${url.pathname}${url.search}`;
}

/** Why the control plane will not read an API path for a run; null when it will. */
export function controlPlaneApiRefusal(path: string): string | null {
  const pathname = path.split("?")[0] ?? "";
  const refused = CONTROL_PLANE_API_REFUSED.find((prefix) => pathname === prefix || pathname.startsWith(`${prefix}/`));
  return refused ? `${refused} is not read through the control plane: it signs in, streams or carries its own token.` : null;
}

/** One GET of the control plane's API, with the user's access. */
export type ControlPlaneApi = (path: string) => Promise<{ status: number; contentType: string; body: string; truncated: boolean }>;

/**
 * Reads the control plane's API at `baseUrl` as the operator: the token is
 * added here and the answer is capped; a stream is not read.
 */
export function controlPlaneApi(baseUrl: string, apiToken: string | null, fetcher: typeof fetch = fetch): ControlPlaneApi {
  const origin = baseUrl.replace(/\/+$/, "");
  return async (path) => {
    const response = await fetcher(`${origin}${path}`, {
      method: "GET",
      headers: { accept: "application/json", ...(apiToken ? { authorization: `Bearer ${apiToken}` } : {}) },
      signal: AbortSignal.timeout(CONTROL_PLANE_API_TIMEOUT_MS),
    });
    const contentType = response.headers.get("content-type") ?? "";
    if (contentType.includes("text/event-stream")) {
      await response.body?.cancel().catch(() => {});
      return { status: response.status, contentType, body: "", truncated: true };
    }
    const reader = response.body?.getReader();
    const chunks: Uint8Array[] = [];
    let size = 0;
    let truncated = false;
    while (reader) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      size += value.byteLength;
      if (size >= CONTROL_PLANE_API_MAX_BYTES) {
        truncated = true;
        await reader.cancel().catch(() => {});
        break;
      }
    }
    const raw = new TextDecoder().decode(Buffer.concat(chunks).subarray(0, CONTROL_PLANE_API_MAX_BYTES));
    // The operator token is never answered, even by a route that would echo it.
    const body = apiToken ? raw.split(apiToken).join("[redacted]") : raw;
    return { status: response.status, contentType, body, truncated };
  };
}

/** What an investigation read of an Autopilot control plane that wants a token is told. */
export const CONTROL_PLANE_AUTH_HINT = `This is an Autopilot control plane asking for the user's token. Read it with their access instead: \`autopilot investigate read --target "${CONTROL_PLANE_TARGET_NAME}" /api/…\` (request that target with \`autopilot investigate request --kind control-plane\` if it is not approved yet).`;

/** Whether a read's output is an Autopilot control plane's "authentication required" answer. */
export function isControlPlaneAuthRequired(output: string): boolean {
  return /^x-autopilot-auth:\s*required/im.test(output);
}

/** A stable key for a target name, so a re-request finds the same target. */
export function investigationNameKey(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 120);
}

/** A path for `sh`: quoted, with a leading `~/` left for the shell to expand. */
export function shellPath(path: string): string {
  const quote = (value: string) => `'${value.replace(/'/g, `'\\''`)}'`;
  if (path === "~") return "~";
  if (path.startsWith("~/")) return `~/${quote(path.slice(2))}`;
  return quote(path);
}

function isUrl(subject: string): boolean {
  return /^[a-z][a-z0-9+.-]*:\/\//i.test(subject.trim());
}

/** The command a read runs: a folder is listed, a file's tail shown, a URL fetched. */
export function readCommand(subject: string, lines: number): string {
  if (isUrl(subject)) return `curl -sS -i --max-time 20 -- ${shellPath(subject.trim())}`;
  const path = shellPath(subject.trim());
  return `if [ -d ${path} ]; then ls -la ${path}; else tail -n ${lines} ${path}; fi`;
}

/** The command a watch of a log runs. */
export function watchLogCommand(path: string): string {
  return `tail -n 0 -F ${shellPath(path.trim())}`;
}

/**
 * The brief section that tells an engineering run how to look where the
 * user's problem happens, offered only when the run holds the tool.
 */
export function investigatePrompt(): string {
  return `\n\n## Investigate where it happens

When the problem shows up on the user's computer or in their running app, look there instead of guessing. \`autopilot investigate\` runs through the worker on that computer, outside any checkout:

    autopilot investigate targets
    autopilot investigate request --target "<app or computer>" --computer <id or name> --scope "<what and why>" [--log <path>]... [--data-dir <path>] [--process <name>] [--port <n>]
    autopilot investigate read --target "<target>" <file, folder or http://localhost URL>
    autopilot investigate run --target "<target>" -- <command>
    autopilot investigate watch --target "<target>" --log <path> --label "<what you watch>"
    autopilot investigate output <watchId>   ·   autopilot investigate stop <watchId>

"The user's computer" or "my computer" is the computer the user is working from: \`targets\` marks it \`user: true\` (and names it in \`userComputer\`), and a request that names no \`--computer\` goes there. The computer this run is on (\`current: true\`) is usually a different machine; use it only when the user means that one.

Find out where the app logs, keeps its data and listens before you request a target; the user approves it once. Reads inside an approved target never ask. Any other command asks the user beside it in this conversation unless a rule allows it, and a deny rule always wins: when you are told no, follow the user's instructions instead. To catch a failure as it happens, start a watch, ask the user to reproduce it now, then read the output.

Live systems. A database, an API or a deployment is a target through an approved environment grant: \`autopilot investigate request --kind system --target "<name>" --grant <grant id or environment> [--env DATABASE_URL] --scope "<what and why>"\`. The grant's credential is put in that variable (default \`${INVESTIGATION_CREDENTIAL_ENV}\`) for each command, e.g. \`autopilot investigate run --target "<name>" -- psql "$DATABASE_URL" -c "select …"\`. Read-only queries (\`select\`, \`show\`, \`explain\`, a GET) run without asking; anything else is a write, which the user approves each time. Commands that use the user's own logins on a computer (${INVESTIGATION_LOGINS.join(", ")}) ask the first time each login is used there; afterwards reads through it don't ask and writes always do. The Autopilot control plane is a target too: \`autopilot investigate request --kind control-plane --scope "<why>"\`, then \`autopilot investigate read --target "${CONTROL_PLANE_TARGET_NAME}" <${controlPlaneReadSubjects().join("|")}>\` lists the computers with their capabilities and worker version, where this project's repositories are checked out, and recent failed tool calls, or reads any GET of its API (\`/api/projects\`, \`/api/workstreams/<id>\`, …) with the user's own access.

When no grant covers the environment yet, propose an agent identity for it; the user approves it and finishes the setup, and the grant is kept for later runs. The user's own login is never used for a grant:

    ${PROPOSE_ACCESS_COMMAND}

### When you lack access, ask for it

Whenever something you need is out of reach (a computer or a file on it, a network address, an app's logs or data, a database, a cloud environment, a login, Autopilot's own runs), request it with the commands above instead of working around it. Do not substitute synthetic data, a guess or a different system for the real thing, and do not bypass authentication. Ask even when the computer is offline now: the request waits for the user. While an answer is pending, keep working on what does not depend on it, and say in your summary what you asked for and what still waits on it. Work without it only once the user declines or no request can reach it, and then say so.

Access the user approved is theirs to lend: a target's logins, a grant's credential and the control plane's API run with the user's credentials, added by the platform without you seeing them. Use them instead of stopping on a 401, and never ask the user to paste a token or password.`;
}

interface TargetDetails {
  logs: string[];
  dataDir: string | null;
  process: string | null;
  port: number | null;
  cwd: string | null;
  /** A live system: its grant, that grant's environment and the variable its credential is put in. */
  grantId: string | null;
  environment: string | null;
  envVar: string | null;
  /** A login target: which login. */
  login: string | null;
}

function parseObject(value: unknown): Record<string, any> {
  if (value && typeof value === "object" && !Array.isArray(value)) return value as Record<string, any>;
  if (typeof value === "string") {
    try {
      const parsed = JSON.parse(value);
      return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {};
    } catch {
      return {};
    }
  }
  return {};
}

function parseDetails(value: unknown): TargetDetails {
  const raw = parseObject(value);
  const logs = Array.isArray(raw.logs) ? raw.logs.filter((item: unknown): item is string => typeof item === "string" && item.trim() !== "") : [];
  const port = Number(raw.port);
  const textOrNull = (item: unknown) => (typeof item === "string" && item.trim() ? item.trim() : null);
  return {
    logs,
    dataDir: textOrNull(raw.dataDir),
    process: textOrNull(raw.process),
    port: Number.isInteger(port) && port > 0 && port < 65536 ? port : null,
    cwd: textOrNull(raw.cwd),
    grantId: textOrNull(raw.grantId),
    environment: textOrNull(raw.environment),
    envVar: textOrNull(raw.envVar),
    login: textOrNull(raw.login),
  };
}

/** Where relative paths resolve: what the agent named, else the first log's folder, else the data folder. */
export function targetCwd(details: Pick<TargetDetails, "cwd" | "logs" | "dataDir">): string | null {
  if (details.cwd) return details.cwd;
  const log = details.logs[0];
  if (log) {
    const head = log.includes("*") ? log.slice(0, log.indexOf("*")) : log;
    const cut = head.lastIndexOf("/");
    if (cut > 0) return head.slice(0, cut);
  }
  return details.dataDir;
}

interface Watch {
  id: string;
  requestId: string;
  run: InvestigateRun;
  targetId: string;
  target: string;
  runtimeId: string;
  computer: string;
  stream: string;
  startedAt: string;
  /** Lines kept in memory; `base` is the index of the first. */
  lines: string[];
  base: number;
  state: "watching" | "stopped";
  reason: string;
  stopRequested: string | null;
}

interface ResolvedTarget {
  row: Row;
  details: TargetDetails;
  runtimeId: string;
  computer: string;
  projectName: string;
}

/** What a run, watch or command on the control plane is told: it answers reads only. */
function controlPlaneReadsOnly(): string {
  return `The control plane answers reads: \`autopilot investigate read --target "${CONTROL_PLANE_TARGET_NAME}" <${controlPlaneReadSubjects().join("|")}>\`.`;
}


/** A line of a control-plane view: the facts that are known, joined. */
function line(...parts: Array<string | null | undefined | false>): string {
  return parts.filter((part): part is string => typeof part === "string" && part.trim() !== "").join(" · ");
}

export class Investigations {
  private watches = new Map<string, Watch>();
  /** Runs already told that their project runs in bypass mode. */
  private bypassNoted = new Set<string>();

  constructor(
    private db: Db,
    private store: EventStore,
    private hub: () => InvestigateHub | null,
  ) {}

  /** How the control plane reads its own API for a run, with the user's access. */
  private api: ControlPlaneApi | null = null;

  attachControlPlaneApi(api: ControlPlaneApi) {
    this.api = api;
  }

  /* ---------------------------------------------------------------- */
  /* Reading what exists                                               */
  /* ---------------------------------------------------------------- */

  private async names(table: "runtimes" | "projects", ids: string[]): Promise<Map<string, string>> {
    if (!ids.length) return new Map();
    const rows = await this.db.rows<Row>(`select id, name from ${table} where id = any($1)`, [ids]);
    return new Map(rows.map((row) => [String(row.id), String(row.name ?? row.id)]));
  }

  private async targetViews(rows: Row[]): Promise<InvestigationTargetView[]> {
    const computers = await this.names("runtimes", [...new Set(rows.map((row) => String(row.runtime_id)))]);
    const projects = await this.names("projects", [...new Set(rows.map((row) => String(row.project_id)))]);
    return rows.map((row) => {
      const details = parseDetails(row.details);
      const kind = investigationTargetKind(row.kind);
      return {
        id: String(row.id),
        projectId: String(row.project_id),
        projectName: projects.get(String(row.project_id)) ?? String(row.project_id),
        name: String(row.name),
        kind,
        runtimeId: String(row.runtime_id),
        computer: kind === "control_plane" ? "Control plane" : (computers.get(String(row.runtime_id)) ?? String(row.runtime_id)),
        scope: String(row.scope ?? ""),
        logs: details.logs,
        dataDir: details.dataDir,
        process: details.process,
        port: details.port,
        cwd: targetCwd(details),
        grantId: details.grantId,
        environment: details.environment,
        envVar: details.envVar,
        login: details.login,
        reach: investigationReach(row.reach),
        state: String(row.state) as InvestigationTargetState,
        approvedBy: row.approved_by ?? null,
        approvedAt: toIso(row.approved_at),
        lastUsedAt: toIso(row.last_used_at),
        lastUsedFor: row.last_used_for ?? null,
        createdAt: toIso(row.created_at) ?? "",
      };
    });
  }

  private async ruleViews(rows: Row[]): Promise<InvestigationRuleView[]> {
    const computers = await this.names("runtimes", [...new Set(rows.map((row) => row.runtime_id).filter(Boolean).map(String))]);
    const projects = await this.names("projects", [...new Set(rows.map((row) => row.project_id).filter(Boolean).map(String))]);
    return rows.map((row) => ({
      id: String(row.id),
      level: String(row.level) as InvestigationRuleLevel,
      behavior: String(row.behavior) as InvestigationBehavior,
      pattern: String(row.pattern),
      projectId: row.project_id ?? null,
      projectName: row.project_id ? (projects.get(String(row.project_id)) ?? String(row.project_id)) : null,
      runtimeId: row.runtime_id ?? null,
      computer: row.runtime_id ? (computers.get(String(row.runtime_id)) ?? String(row.runtime_id)) : null,
      createdBy: row.created_by ?? null,
      createdAt: toIso(row.created_at) ?? "",
    }));
  }

  /** Settings › Access: every target and rule, the projects' modes and the computers a rule can name. */
  async overview(): Promise<{
    targets: InvestigationTargetView[];
    rules: InvestigationRuleView[];
    projects: Array<{ id: string; name: string; mode: InvestigationMode }>;
    computers: Array<{ runtimeId: string; name: string; online: boolean }>;
  }> {
    const targets = await this.db.rows<Row>(`select * from investigation_targets where state <> 'revoked' order by created_at desc`);
    const rules = await this.db.rows<Row>(`select * from investigation_rules order by created_at asc, id asc`);
    const projects = await this.db.rows<Row>(`select id, name, configuration from projects order by name asc`);
    const online = this.hub()?.onlineRuntimeIds() ?? new Set<string>();
    const computers = await this.db.rows<Row>(
      `select id, name from runtimes where approval_state = 'approved' and removed_at is null order by name asc`,
    );
    return {
      targets: await this.targetViews(targets),
      rules: await this.ruleViews(rules),
      projects: projects.map((row) => ({ id: String(row.id), name: String(row.name), mode: projectInvestigationMode(parseObject(row.configuration)) })),
      computers: computers.map((row) => ({ runtimeId: String(row.id), name: String(row.name ?? row.id), online: online.has(String(row.id)) })),
    };
  }

  /** The rules that apply to one project on one computer: user, project and computer rules merged. */
  async applicableRules(projectId: string, runtimeId: string): Promise<InvestigationRule[]> {
    const rows = await this.db.rows<Row>(
      `select behavior, pattern from investigation_rules
        where (project_id is null or project_id = $1) and (runtime_id is null or runtime_id = $2)
        order by created_at asc`,
      [projectId, runtimeId],
    );
    return rows
      .filter((row) => INVESTIGATION_BEHAVIORS.includes(row.behavior) && parseInvestigationRule(String(row.pattern)))
      .map((row) => ({ behavior: row.behavior as InvestigationBehavior, pattern: String(row.pattern) }));
  }

  private async project(projectId: string): Promise<{ name: string; configuration: Record<string, unknown> }> {
    const row = await this.db.one<Row>(`select name, configuration from projects where id = $1`, [projectId]);
    return { name: String(row?.name ?? projectId), configuration: parseObject(row?.configuration) };
  }

  /* ---------------------------------------------------------------- */
  /* The agent's tool                                                  */
  /* ---------------------------------------------------------------- */

  /** `investigate targets`: the project's targets and the computers it can use. */
  async targets(run: InvestigateRun): Promise<InvestigateResult> {
    const { configuration } = await this.project(run.projectId);
    const online = this.hub()?.onlineRuntimeIds() ?? new Set<string>();
    const runtimes = await this.db.rows<Row>(
      `select id, name, os, arch, capabilities from runtimes where approval_state = 'approved' and removed_at is null order by name asc`,
    );
    const rows = await this.db.rows<Row>(
      `select * from investigation_targets where project_id = $1 and state <> 'revoked' order by created_at asc`,
      [run.projectId],
    );
    const user = await userRuntime(this.db);
    return {
      ok: true,
      mode: projectInvestigationMode(configuration),
      userComputer: user ? { runtimeId: user.id, name: user.name } : null,
      computers: runtimes.map((row) => {
        const capabilities = parseObject(row.capabilities);
        return {
          runtimeId: String(row.id),
          name: String(row.name ?? row.id),
          os: row.os ?? null,
          arch: row.arch ?? null,
          online: online.has(String(row.id)),
          commit: typeof capabilities.commit === "string" ? capabilities.commit : null,
          current: String(row.id) === run.runtimeId,
          user: String(row.id) === user?.id,
        };
      }),
      targets: await this.targetViews(rows),
    };
  }

  /**
   * The computer a request means when it names none: the one the user is
   * working from (the app sent its machine with their last action), else the
   * one this run is on.
   */
  private async defaultComputer(run: InvestigateRun): Promise<string> {
    const user = await userRuntime(this.db);
    if (user) return user.id;
    // The user's computer is known but runs no worker: never quietly use another one.
    if (await userMachine(this.db)) return USER_COMPUTER_HAS_NO_WORKER;
    return run.runtimeId ?? "";
  }

  /** An approved computer, by id or name. */
  private async resolveComputer(value: string, run: InvestigateRun): Promise<{ id: string; name: string } | { error: string }> {
    const rows = await this.db.rows<Row>(
      `select id, name from runtimes where approval_state = 'approved' and removed_at is null order by name asc`,
    );
    if (value === USER_COMPUTER_HAS_NO_WORKER) {
      return { error: NO_WORKER_ON_USER_COMPUTER };
    }
    const wanted = value.trim().toLowerCase();
    if (!wanted) {
      if (rows.length === 1) return { id: String(rows[0]!.id), name: String(rows[0]!.name ?? rows[0]!.id) };
      const names = rows.map((row) => `${row.name} (${row.id})`).join(", ");
      return {
        error: `Name the computer with --computer: ${names || "no computer is approved yet"}. \`autopilot investigate targets\` lists them${run.runtimeId ? `; this run is on ${run.runtimeId}` : ""}.`,
      };
    }
    const found = rows.find((row) => String(row.id).toLowerCase() === wanted || String(row.name ?? "").toLowerCase() === wanted);
    if (!found) return { error: `No approved computer is called ${value}. \`autopilot investigate targets\` lists them.` };
    return { id: String(found.id), name: String(found.name ?? found.id) };
  }

  /** `investigate request`: propose a target; the user approves it once, with a reach. */
  async request(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const kindWanted = text(body.kind, 40).replace(/-/g, "_");
    if (kindWanted === "control_plane") return this.requestControlPlane(run, body);
    if (kindWanted === "system") return this.requestSystem(run, body);
    if (kindWanted === "login") {
      const login = text(body.login ?? body.target, 40).toLowerCase().replace(/ login$/, "");
      if (!INVESTIGATION_LOGINS.includes(login)) return { ok: false, error: `Name the login with --login: ${INVESTIGATION_LOGINS.join(", ")}.` };
      const computer = await this.resolveComputer(text(body.computer, 200) || (await this.defaultComputer(run)), run);
      if ("error" in computer) return { ok: false, error: computer.error };
      return this.requestLogin(run, login, computer, text(body.scope, 2000));
    }
    const name = text(body.name ?? body.target, 200);
    if (!name) return { ok: false, error: 'A target needs a name, such as "MyApp (dev build)".' };
    const scope = text(body.scope, 2000);
    if (!scope) return { ok: false, error: "Say what you want to investigate and why (--scope)." };
    const computer = await this.resolveComputer(text(body.computer, 200) || (await this.defaultComputer(run)), run);
    if ("error" in computer) return { ok: false, error: computer.error };
    const kind: InvestigationTargetKind = kindWanted === "computer" ? "computer" : "app";
    const logs = (Array.isArray(body.logs) ? body.logs : typeof body.logs === "string" ? [body.logs] : [])
      .map((item) => text(item, 1000))
      .filter(Boolean)
      .slice(0, 20);
    const details = parseDetails({ logs, dataDir: text(body.dataDir, 1000), process: text(body.process, 200), port: body.port, cwd: text(body.cwd, 1000) });
    const key = investigationNameKey(name);
    const existing = await this.db.rows<Row>(
      `select * from investigation_targets where project_id = $1 and name_key = $2 and state <> 'revoked' order by created_at desc`,
      [run.projectId, key],
    );
    const covering = existing.find((row) => row.state === "approved" && (row.reach === "project" || row.runtime_id === computer.id));
    if (covering) {
      return { ok: true, state: "approved", targetId: String(covering.id), message: `${name} on ${computer.name} is already approved; read and run against it.` };
    }
    const waiting = existing.find((row) => row.state === "awaiting_approval" && row.runtime_id === computer.id && row.approval_id);
    if (waiting) {
      return { ok: true, state: "pending", targetId: String(waiting.id), approvalId: String(waiting.approval_id), message: "Waiting for the user to approve this target." };
    }

    const targetId = newId("itg");
    const approvalId = newId("apv");
    const { name: project } = await this.project(run.projectId);
    await this.db.rows(
      `insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, approval_id, requested_by_run)
       values ($1,$2,$3,$4,$5,$6,$7,$8::jsonb,$9,$10)`,
      [targetId, run.projectId, name, key, kind, computer.id, scope, JSON.stringify(details), approvalId, run.runId],
    );
    const facts = [
      `${name} · ${computer.name} · ${project}`,
      scope,
      ...details.logs.map((log) => `Log: ${log}`),
      details.dataDir ? `Data folder: ${details.dataDir}` : "",
      details.process ? `Process: ${details.process}` : "",
      details.port ? `Port: ${details.port}` : "",
      "Approving keeps reads inside this target for later runs. Other commands still follow your rules.",
    ].filter(Boolean);
    await this.insertApproval(run, approvalId, "investigate_target", "Approve investigation target", facts.join("\n"), {
      targetId,
      target: name,
      kind,
      computerId: computer.id,
      computer: computer.name,
      project,
      scope,
      logs: details.logs,
      dataDir: details.dataDir,
      process: details.process,
      port: details.port,
      reaches: INVESTIGATION_REACHES,
      reach: "computer",
      approveLabel: "Approve",
      declineLabel: "Decline",
      alwaysAsk: true,
    });
    return { ok: true, state: "pending", targetId, approvalId, message: "Waiting for the user to approve this target in Autopilot." };
  }

  /** An approved or waiting target of this project by name key, and the newest of them. */
  private async liveTargets(projectId: string, key: string): Promise<Row[]> {
    return this.db.rows<Row>(
      `select * from investigation_targets where project_id = $1 and name_key = $2 and state <> 'revoked' order by created_at desc`,
      [projectId, key],
    );
  }

  /**
   * `investigate request --kind system`: a database, an API or a deployment,
   * reached through a ready #398 grant. The grant's identity approval is the
   * read approval, so the target is approved at once (reach: every computer
   * of the project); without a ready grant the agent is told the exact step.
   */
  private async requestSystem(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const name = text(body.name ?? body.target, 200);
    if (!name) return { ok: false, error: 'A live-system target needs a name, such as "Production database".' };
    const scope = text(body.scope, 2000);
    if (!scope) return { ok: false, error: "Say what you want to investigate and why (--scope)." };
    // --grant is a grant id or its environment's name.
    const ctx = { db: this.db, store: this.store };
    const named = text(body.grantId ?? body.grant, 200);
    const row =
      (named ? await pickGrant(ctx, run, { grantId: named }) : null) ??
      (await pickGrant(ctx, run, { environment: body.environment ?? body.grant }));
    if (!row) {
      return {
        ok: false,
        error: `No environment grant of this project matches --grant. Propose an agent identity for it first, then request the system again once the user has set it up; the user's own login is never used for a grant:\n  ${PROPOSE_ACCESS_COMMAND}`,
        needsYou: "Propose an agent identity for this environment",
      };
    }
    const grant = mapGrant(row);
    if (grant.state !== "ready") {
      const remaining = grantRemainingStep(grant);
      return { ok: false, error: `${grant.stateLabel}. Remaining: ${remaining}`, needsYou: remaining };
    }
    const envVar = text(body.envVar ?? body.env, 64) || INVESTIGATION_CREDENTIAL_ENV;
    if (!isInvestigationEnvVar(envVar)) return { ok: false, error: `--env names the variable the credential is put in, in capitals, such as DATABASE_URL (not ${envVar}).` };
    const computer = await this.resolveComputer(text(body.computer, 200) || (await this.defaultComputer(run)), run);
    if ("error" in computer) return { ok: false, error: computer.error };
    const key = investigationNameKey(name);
    const details = { ...parseDetails({}), grantId: grant.id, environment: grant.environment, envVar };
    const existing = (await this.liveTargets(run.projectId, key)).find((candidate) => candidate.state === "approved" && candidate.kind === "system");
    if (existing) {
      await this.db.rows(`update investigation_targets set details = $2::jsonb, scope = $3 where id = $1`, [String(existing.id), JSON.stringify(details), scope]);
      return { ok: true, state: "approved", targetId: String(existing.id), message: `${name} is approved through ${grant.environment}; read and run against it.` };
    }
    const targetId = newId("itg");
    await this.db.rows(
      `insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, reach, state, requested_by_run, approved_by, approved_at)
       values ($1,$2,$3,$4,'system',$5,$6,$7::jsonb,'project','approved',$8,$9,now())`,
      [targetId, run.projectId, name, key, computer.id, scope, JSON.stringify(details), run.runId, grant.approvedBy ?? "grant"],
    );
    await this.audit("investigation.target.approve", "investigation_target", targetId, name, grant.approvedBy ?? "grant", { reach: "project", grantId: grant.id });
    await this.store.append(
      run.workstreamId,
      [{ type: "run.progress", payload: { runId: run.runId, message: `Live system ${name} · through ${grant.environment} (${grant.identity}) · reads retained with the grant, every write asks.` } }],
      "system",
    );
    return {
      ok: true,
      state: "approved",
      targetId,
      message: `${name} is approved through the grant for ${grant.environment}. Each command gets its credential in $${envVar}; read-only queries run without asking, writes ask the user each time.`,
    };
  }

  /**
   * `investigate propose`: an agent identity for an environment no grant
   * covers yet (#398). The user approves the identity and finishes its setup
   * in Autopilot; nothing waits here, since setup can take a person's time.
   * The answer names what remains and how to reach the system once ready.
   */
  async propose(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const proposed = await proposeAccess({ db: this.db, store: this.store }, run, {
      environment: body.environment,
      kind: body.kind,
      identity: body.identity,
      setupMode: body.setupMode,
      steps: body.steps,
      discovery: body.discovery,
    });
    if (!proposed.ok) return { ok: false, error: proposed.error };
    const { grant, approvalId } = proposed;
    const reach = `autopilot investigate request --kind system --target "<name>" --grant ${grant.id} --scope "<what and why>"`;
    const message =
      grant.state === "ready"
        ? `${grant.identity} for ${grant.environment} is already set up. Reach it with: ${reach}`
        : `${approvalId ? "Asked the user to approve" : "Already proposed:"} ${grant.identity} for ${grant.environment} (${grant.id}, ${grant.stateLabel}). Remaining: ${grantRemainingStep(grant)}. Once the user has set it up, reach it with: ${reach}`;
    // No `state`/`decision` keys: the command must not wait on this answer.
    return { ok: true, grantId: grant.id, grantState: grant.state, ...(approvalId ? { proposalId: approvalId } : {}), message };
  }

  /** `investigate request --kind control-plane`: the Autopilot control plane, approved once. */
  private async requestControlPlane(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const scope = text(body.scope, 2000);
    if (!scope) return { ok: false, error: "Say what you want to look at in the control plane and why (--scope)." };
    const name = CONTROL_PLANE_TARGET_NAME;
    const key = investigationNameKey(name);
    const existing = await this.liveTargets(run.projectId, key);
    const approved = existing.find((row) => row.state === "approved");
    if (approved) return { ok: true, state: "approved", targetId: String(approved.id), message: `${name} is approved; read ${controlPlaneReadSubjects().join(", ")}.` };
    const waiting = existing.find((row) => row.state === "awaiting_approval" && row.approval_id);
    if (waiting) return { ok: true, state: "pending", targetId: String(waiting.id), approvalId: String(waiting.approval_id), message: "Waiting for the user to approve this target." };
    const targetId = newId("itg");
    const approvalId = newId("apv");
    const { name: project } = await this.project(run.projectId);
    await this.db.rows(
      `insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, reach, approval_id, requested_by_run)
       values ($1,$2,$3,$4,'control_plane',$5,$6,'{}'::jsonb,'project',$7,$8)`,
      [targetId, run.projectId, name, key, CONTROL_PLANE_RUNTIME, scope, approvalId, run.runId],
    );
    const facts = [
      `${name} · ${project}`,
      scope,
      ...CONTROL_PLANE_VIEWS.map((view) => `Reads: ${CONTROL_PLANE_VIEW_LABELS[view]}`),
      "Approving keeps these reads for later runs in this project. The control plane changes nothing through them, and your token is never shown to the agent.",
    ];
    await this.insertApproval(run, approvalId, "investigate_target", "Approve investigation target", facts.join("\n"), {
      targetId,
      target: name,
      kind: "control_plane",
      computer: "Control plane",
      project,
      scope,
      reaches: [],
      reach: "project",
      approveLabel: "Approve",
      declineLabel: "Decline",
      alwaysAsk: true,
    });
    return { ok: true, state: "pending", targetId, approvalId, message: "Waiting for the user to approve the control plane as a target in Autopilot." };
  }

  /**
   * The first use of one of the user's logins on a computer asks: a `login`
   * target, approved with a reach. Later reads through it don't ask.
   */
  private async requestLogin(run: InvestigateRun, login: string, computer: { id: string; name: string }, why: string): Promise<InvestigateResult> {
    const name = investigationLoginTargetName(login);
    const key = investigationNameKey(name);
    const existing = await this.liveTargets(run.projectId, key);
    const covering = existing.find((row) => row.state === "approved" && (row.reach === "project" || row.runtime_id === computer.id));
    if (covering) return { ok: true, state: "approved", targetId: String(covering.id), message: `Your ${login} login on ${computer.name} is approved.` };
    const waiting = existing.find((row) => row.state === "awaiting_approval" && row.runtime_id === computer.id && row.approval_id);
    if (waiting) {
      return { ok: true, state: "pending", targetId: String(waiting.id), approvalId: String(waiting.approval_id), message: `Waiting for the user to approve using their ${login} login on ${computer.name}.` };
    }
    const targetId = newId("itg");
    const approvalId = newId("apv");
    const { name: project } = await this.project(run.projectId);
    const scope = why || `Commands that use ${login}`;
    await this.db.rows(
      `insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, approval_id, requested_by_run)
       values ($1,$2,$3,$4,'login',$5,$6,$7::jsonb,$8,$9)`,
      [targetId, run.projectId, name, key, computer.id, scope, JSON.stringify({ login }), approvalId, run.runId],
    );
    const question = investigationLoginQuestion(login, computer.name);
    const facts = [
      `${name} · ${computer.name} · ${project}`,
      scope,
      `${question}. Commands run through the worker on ${computer.name} under that login; it is never copied or stored.`,
      "Approving lets later reads through it run without asking. Every write through it still asks.",
    ];
    await this.insertApproval(run, approvalId, "investigate_target", question, facts.join("\n"), {
      targetId,
      target: name,
      kind: "login",
      login,
      computerId: computer.id,
      computer: computer.name,
      project,
      scope,
      reaches: INVESTIGATION_REACHES,
      reach: "computer",
      approveLabel: "Allow this login",
      declineLabel: "Decline",
      alwaysAsk: true,
    });
    return { ok: true, state: "pending", targetId, approvalId, message: `This is the first use of the user's ${login} login on ${computer.name}; waiting for their approval in Autopilot.` };
  }

  private async insertApproval(run: InvestigateRun, approvalId: string, action: string, title: string, detail: string, scope: Record<string, unknown>): Promise<void> {
    await this.db.rows(
      `insert into approvals (id, workstream_id, task_id, run_id, action, scope, status)
       values ($1,$2,$3,$4,$5,$6::jsonb,'pending')`,
      [approvalId, run.workstreamId, run.taskId, run.runId, action, JSON.stringify(scope)],
    );
    await this.store.append(
      run.workstreamId,
      [{ type: "approval.requested", payload: { approvalId, runId: run.runId, action, title, detail, severity: "normal", scope } }],
      "worker",
    );
  }

  /** `investigate status`: the decision on an approval this run asked for. */
  async status(run: InvestigateRun, approvalId: string): Promise<InvestigateResult> {
    const approval = await this.db.one<Row>(
      `select status, note, action from approvals where id = $1 and run_id = $2 and action in ('investigate_target', 'investigate_command', 'access_write')`,
      [approvalId, run.runId],
    );
    if (!approval) return { ok: false, error: "Unknown approval" };
    if (approval.status === "pending") return { ok: true, decision: "pending", message: "Waiting for the user's decision in Autopilot." };
    if (approval.status === "approved") {
      const message = approval.action === "investigate_target" ? "Target approved." : approval.action === "access_write" ? "Write approved: run the same command again with --approval to perform it once." : "Approved.";
      return { ok: true, decision: "allow", message };
    }
    return { ok: true, decision: "deny", ...(approval.note ? { note: String(approval.note) } : {}), message: investigationDeclinedMessage(approval.note) };
  }

  /** The approved target a call names, on the computer it runs on. */
  private async resolveTarget(run: InvestigateRun, body: Record<string, unknown>): Promise<ResolvedTarget | { error: string }> {
    const wanted = text(body.target, 200);
    if (!wanted) return { error: "Name the target with --target. `autopilot investigate targets` lists them; `investigate request` proposes one." };
    const rows = await this.db.rows<Row>(
      `select * from investigation_targets where project_id = $1 and (id = $2 or name_key = $3) and state <> 'revoked' order by created_at desc`,
      [run.projectId, wanted, investigationNameKey(wanted)],
    );
    const approved = rows.filter((row) => row.state === "approved");
    if (!approved.length) {
      const waiting = rows.find((row) => row.state === "awaiting_approval");
      return {
        error: waiting
          ? `${wanted} is waiting for the user's approval.`
          : `No approved target is called ${wanted} in this project. Propose it with \`autopilot investigate request\`.`,
      };
    }
    const computerWanted = text(body.computer, 200);
    const kind = investigationTargetKind(approved[0]!.kind);
    if (kind === "control_plane") {
      const { name: projectName } = await this.project(run.projectId);
      return { row: approved[0]!, details: parseDetails(approved[0]!.details), runtimeId: CONTROL_PLANE_RUNTIME, computer: "Control plane", projectName };
    }
    // A live system is reached from the user's computer (their logins are there), unless the agent names one.
    const reachFrom = kind === "system" && !computerWanted ? await this.defaultComputer(run) : "";
    if (reachFrom === USER_COMPUTER_HAS_NO_WORKER) return { error: NO_WORKER_ON_USER_COMPUTER };
    let runtimeId = reachFrom || String(approved[0]!.runtime_id);
    if (computerWanted) {
      const computer = await this.resolveComputer(computerWanted, run);
      if ("error" in computer) return { error: computer.error };
      runtimeId = computer.id;
    }
    const row = approved.find((candidate) => candidate.runtime_id === runtimeId) ?? approved.find((candidate) => candidate.reach === "project");
    const names = await this.names("runtimes", [runtimeId, ...approved.map((candidate) => String(candidate.runtime_id))]);
    if (!row) {
      return {
        error: `${wanted} is approved for ${approved.map((candidate) => names.get(String(candidate.runtime_id))).join(", ")} only. Request it for ${names.get(runtimeId) ?? runtimeId} with \`autopilot investigate request\`.`,
      };
    }
    const { name: projectName } = await this.project(run.projectId);
    return { row, details: parseDetails(row.details), runtimeId, computer: names.get(runtimeId) ?? runtimeId, projectName };
  }

  /** Decide a call: the rules that apply, the project's mode and, for a command, its hook. */
  private async decide(run: InvestigateRun, target: ResolvedTarget, op: InvestigationOp, subject: string, command: boolean): Promise<{ check: InvestigationCheck; mode: InvestigationMode }> {
    const { configuration } = await this.project(run.projectId);
    const mode = projectInvestigationMode(configuration);
    const rules = await this.applicableRules(run.projectId, target.runtimeId);
    const hookCommand = command ? projectInvestigationHook(configuration) : null;
    let hook: InvestigationBehavior | null = null;
    if (hookCommand) {
      const answer = await this.hub()?.investigateExec({
        runtimeId: target.runtimeId,
        command: hookCommand,
        cwd: targetCwd(target.details),
        timeoutMs: HOOK_TIMEOUT_MS,
        env: { AUTOPILOT_INVESTIGATE_COMMAND: subject, AUTOPILOT_INVESTIGATE_TARGET: String(target.row.name) },
      });
      hook = investigationHookDecision(typeof answer?.exitCode === "number" ? answer.exitCode : null);
    }
    const liveSystem = investigationTargetKind(target.row.kind) === "system";
    const check = checkInvestigation({ op, subject, rules, mode, scope: investigationTargetPaths(target.details), cwd: targetCwd(target.details), hook, liveSystem });
    return { check, mode };
  }

  /** An approval this run holds for exactly this call, used once. */
  private async consumeApproval(run: InvestigateRun, approvalId: string, targetId: string, op: string, subject: string): Promise<"approved" | "pending" | "denied" | "missing"> {
    const approval = await this.db.one<Row>(
      `select status, scope from approvals where id = $1 and run_id = $2 and action = 'investigate_command'`,
      [approvalId, run.runId],
    );
    if (!approval) return "missing";
    const scope = parseObject(approval.scope);
    if (scope.targetId !== targetId || scope.command !== subject || (scope.op ?? "run") !== op || scope.used === true) return "missing";
    if (approval.status !== "approved") return approval.status === "pending" ? "pending" : "denied";
    await this.db.rows(`update approvals set scope = scope || '{"used": true}'::jsonb where id = $1`, [approvalId]);
    return "approved";
  }

  /** Ask the user about one call, beside the command in the run's conversation. */
  private async ask(run: InvestigateRun, target: ResolvedTarget, op: InvestigationOp, subject: string, check: InvestigationCheck, mode: InvestigationMode): Promise<InvestigateResult> {
    const same = await this.db.rows<Row>(
      `select id, scope from approvals where run_id = $1 and action = 'investigate_command' and status = 'pending'`,
      [run.runId],
    );
    const waiting = same.find((row) => {
      const scope = parseObject(row.scope);
      return scope.command === subject && scope.targetId === String(target.row.id) && (scope.op ?? "run") === op;
    });
    if (waiting) return { ok: true, decision: "pending", approvalId: String(waiting.id), message: "Waiting for the user's decision in Autopilot." };
    const approvalId = newId("apv");
    const logins = investigationLogins(subject);
    const detail = [
      `${target.row.name} · ${target.computer} · ${target.projectName} · ${INVESTIGATION_MODE_LABELS[mode]}`,
      subject,
      ...check.parts.map((part) => `${part.decision === "allow" ? "Allow" : part.decision === "deny" ? "Deny" : "Ask"} ${part.text} · ${part.reason}`),
    ].join("\n");
    const title = check.write ? `Approve one write${logins.length ? ` · your ${logins.join(", ")} login` : ""}` : op === "read" ? "Approve a read" : "Approve a command";
    await this.insertApproval(run, approvalId, "investigate_command", title, detail, {
      targetId: String(target.row.id),
      target: String(target.row.name),
      computerId: target.runtimeId,
      computer: target.computer,
      project: target.projectName,
      mode,
      modeLabel: INVESTIGATION_MODE_LABELS[mode],
      op,
      command: subject,
      parts: check.parts,
      prefix: check.prefix,
      prefixLabel: check.prefix ? investigationRuleLabel(check.prefix) : null,
      reaches: INVESTIGATION_REACHES,
      reach: "computer",
      ...(check.write ? { write: true } : {}),
      ...(logins.length ? { logins } : {}),
      approveLabel: check.write ? "Yes, this one write" : "Yes",
      declineLabel: "No, tell the agent what to do instead",
      alwaysAsk: true,
    });
    return { ok: true, decision: "pending", approvalId, parts: check.parts, prefix: check.prefix, message: "This needs the user's decision in Autopilot." };
  }

  /** Keep a call on the run, and when the target was last used and for what. */
  private async record(
    run: InvestigateRun,
    target: ResolvedTarget,
    op: string,
    subject: string,
    mode: InvestigationMode,
    decision: InvestigationBehavior,
    outcome: { ok: boolean; output: string; exitCode?: number },
  ): Promise<void> {
    if (mode === "bypass" && !this.bypassNoted.has(run.runId)) {
      this.bypassNoted.add(run.runId);
      await this.store.append(
        run.workstreamId,
        [{ type: "run.progress", payload: { runId: run.runId, message: "Investigation on this project runs in bypass mode: commands run without asking unless a deny rule blocks them." } }],
        "system",
      );
    }
    await this.store.append(
      run.workstreamId,
      [
        {
          type: "tool.call",
          payload: {
            runId: run.runId,
            name: "investigate",
            args: {
              op,
              target: String(target.row.name),
              computer: target.computer,
              [op.endsWith("read") ? "path" : "command"]: subject,
              decision,
              mode,
              // Which access it ran under: the user's logins, or a grant's environment.
              ...(op.endsWith("read") ? {} : investigationLogins(subject).length ? { logins: investigationLogins(subject) } : {}),
              ...(target.details.environment ? { grant: target.details.environment } : {}),
            },
            ok: outcome.ok,
            output: capInvestigationOutput(redactSecrets(outcome.output)),
            callId: newId("call"),
            phase: "completed",
            ...(typeof outcome.exitCode === "number" ? { exitCode: outcome.exitCode } : {}),
          },
        },
      ],
      "system",
    );
    if (decision !== "deny") {
      const usedFor = `${op}: ${subject}`.slice(0, 300);
      await this.db.rows(`update investigation_targets set last_used_at = now(), last_used_for = $2 where id = $1`, [String(target.row.id), usedFor]);
      // Each login the command ran under shows when it was last used, and for what.
      const logins = op.endsWith("read") ? [] : investigationLogins(subject).map((login) => investigationNameKey(investigationLoginTargetName(login)));
      if (logins.length && investigationTargetKind(target.row.kind) !== "system") {
        await this.db.rows(
          `update investigation_targets set last_used_at = now(), last_used_for = $4
            where project_id = $1 and kind = 'login' and state = 'approved' and name_key = any($2) and (reach = 'project' or runtime_id = $3)`,
          [run.projectId, logins, target.runtimeId, usedFor],
        );
      }
    }
  }

  /** The gate every call goes through: allowed, asked, or refused. */
  private async gate(
    run: InvestigateRun,
    target: ResolvedTarget,
    op: InvestigationOp,
    subject: string,
    approvalId: string,
    command: boolean,
  ): Promise<{ go: true; mode: InvestigationMode; decision: InvestigationBehavior; write: boolean } | { go: false; result: InvestigateResult }> {
    const { check, mode } = await this.decide(run, target, op, subject, command);
    if (check.decision === "deny") {
      const why = check.parts.find((part) => part.decision === "deny");
      const message = `Denied: ${why?.text ?? subject} (${why?.reason ?? "a deny rule"}${why?.rule ? ` ${why.rule}` : ""}). No approval can allow it; the user changes the rule in Settings › Access if it should run.`;
      await this.record(run, target, op, subject, mode, "deny", { ok: false, output: message });
      return { go: false, result: { ok: true, decision: "deny", message } };
    }
    const system = investigationTargetKind(target.row.kind) === "system";
    // The first use of each of the user's logins on this computer asks; a grant is its own identity.
    if (command && !system) {
      for (const login of investigationLogins(subject)) {
        const asked = await this.requestLogin(run, login, { id: target.runtimeId, name: target.computer }, "");
        if (asked.ok && asked.state === "approved") continue;
        if (!asked.ok) return { go: false, result: asked };
        return { go: false, result: { ok: true, decision: "pending", approvalId: asked.approvalId, login, message: asked.message } };
      }
    }
    if (check.decision === "ask" && check.write && system) {
      return this.liveWriteGate(run, target, op, subject, approvalId, check, mode);
    }
    if (check.decision === "ask") {
      if (approvalId) {
        const state = await this.consumeApproval(run, approvalId, String(target.row.id), op, subject);
        if (state === "approved") return { go: true, mode, decision: "ask", write: check.write };
        if (state === "pending") return { go: false, result: { ok: true, decision: "pending", approvalId, message: "Waiting for the user's decision in Autopilot." } };
        if (state === "denied") return { go: false, result: await this.status(run, approvalId) };
      }
      return { go: false, result: await this.ask(run, target, op, subject, check, mode) };
    }
    return { go: true, mode, decision: "allow", write: false };
  }

  /**
   * A write through a live-system target's grant: an `access_write` approval
   * bound to this target and exact command, used once. Nothing earlier
   * covers it, and an approval for another command does not.
   */
  private async liveWriteGate(
    run: InvestigateRun,
    target: ResolvedTarget,
    op: InvestigationOp,
    subject: string,
    approvalId: string,
    check: InvestigationCheck,
    mode: InvestigationMode,
  ): Promise<{ go: true; mode: InvestigationMode; decision: InvestigationBehavior; write: boolean } | { go: false; result: InvestigateResult }> {
    const targetId = String(target.row.id);
    const bound = (scope: Record<string, any>) => scope.targetId === targetId && scope.command === subject && (scope.op ?? "run") === op;
    if (approvalId) {
      const approval = await this.db.one<Row>(`select status, scope from approvals where id = $1 and run_id = $2 and action = 'access_write'`, [approvalId, run.runId]);
      if (approval && bound(parseObject(approval.scope))) {
        if (approval.status === "pending") return { go: false, result: { ok: true, decision: "pending", approvalId, message: "Waiting for the user's decision on this write in Autopilot." } };
        if (approval.status !== "approved") return { go: false, result: await this.status(run, approvalId) };
        const authorized = await authorizeWrite({ db: this.db, store: this.store }, run, approvalId);
        if (!authorized.ok) return { go: false, result: { ok: false, error: authorized.error } };
        return { go: true, mode, decision: "ask", write: true };
      }
    }
    const waiting = (await this.db.rows<Row>(`select id, scope from approvals where run_id = $1 and action = 'access_write' and status = 'pending'`, [run.runId])).find((row) =>
      bound(parseObject(row.scope)),
    );
    if (waiting) return { go: false, result: { ok: true, decision: "pending", approvalId: String(waiting.id), message: "Waiting for the user's decision on this write in Autopilot." } };
    const row = target.details.grantId ? await loadGrantRow(this.db, target.details.grantId) : null;
    if (!row) return { go: false, result: { ok: false, error: `The grant behind ${target.row.name} no longer exists.` } };
    const grant = mapGrant(row);
    if (grant.state !== "ready") return { go: false, result: { ok: false, error: `${grant.stateLabel}. A write needs a ready grant.`, needsYou: grantRemainingStep(grant) } };
    const id = await requestWriteApproval({ db: this.db, store: this.store }, run, grant, `${target.row.name} · ${target.computer}`, subject, {
      targetId,
      op,
      command: subject,
      computerId: target.runtimeId,
      computer: target.computer,
      investigation: true,
      parts: check.parts,
    });
    return {
      go: false,
      result: { ok: true, decision: "pending", approvalId: id, write: true, parts: check.parts, message: "This writes to a live system, so the user approves it once in Autopilot. Run the same command with --approval <id> after they do." },
    };
  }

  /**
   * What a command on this target runs with: for a live system, its grant's
   * credential (checked on every call, so a revoked grant stops the next
   * command) and, for a read, a read-only Postgres session.
   */
  private async execOptions(target: ResolvedTarget, write: boolean): Promise<{ credentials?: Array<{ envVar: string; ciphertext: CredentialCiphertext }>; env?: Record<string, string> } | { error: string; needsYou?: string }> {
    if (investigationTargetKind(target.row.kind) !== "system") return {};
    const row = target.details.grantId ? await loadGrantRow(this.db, target.details.grantId) : null;
    if (!row || String(row.project_id) !== String(target.row.project_id)) return { error: `The grant behind ${target.row.name} no longer exists.` };
    const grant = mapGrant(row);
    if (grant.state !== "ready") {
      const remaining = grantRemainingStep(grant);
      return { error: `${grant.environment}: ${grant.stateLabel}. Remaining: ${remaining}`, needsYou: remaining };
    }
    if (!isCredentialCiphertext(row.ciphertext)) return { error: "The grant's credential is not in the vault", needsYou: "Store the issued credential in the vault" };
    const access = await runtimeVaultAccess(this.db, target.runtimeId, String(row.vault_id ?? ""));
    if (!access.ok) return { error: access.error, needsYou: "Approve this computer for the vault" };
    await this.db.rows(`update access_grants set last_used_at = now() where id = $1`, [grant.id]);
    return {
      credentials: [{ envVar: target.details.envVar ?? INVESTIGATION_CREDENTIAL_ENV, ciphertext: row.ciphertext }],
      ...(write ? {} : { env: READ_ONLY_POSTGRES }),
    };
  }

  /** `investigate run`: a command on the target's computer. */
  async run(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const target = await this.resolveTarget(run, body);
    if ("error" in target) return { ok: false, error: target.error };
    if (investigationTargetKind(target.row.kind) === "control_plane") return { ok: false, error: controlPlaneReadsOnly() };
    const command = text(body.command, 8000);
    if (!command) return { ok: false, error: "Give the command to run after --." };
    const gate = await this.gate(run, target, "run", command, text(body.approvalId, 80), true);
    if (!gate.go) return gate.result;
    return this.execute(run, target, "run", command, command, gate.mode, gate.decision, gate.write);
  }

  /** `investigate read`: a file's tail, a folder's listing or a local URL. */
  async read(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const target = await this.resolveTarget(run, body);
    if ("error" in target) return { ok: false, error: target.error };
    const subject = text(body.path, 2000);
    if (investigationTargetKind(target.row.kind) === "control_plane") return this.controlPlaneRead(run, target, subject);
    if (!subject) return { ok: false, error: "Give the path or URL to read." };
    const lines = Math.min(Math.max(Math.floor(Number(body.lines)) || READ_DEFAULT_LINES, 1), 5000);
    const gate = await this.gate(run, target, "read", subject, text(body.approvalId, 80), false);
    if (!gate.go) return gate.result;
    return this.execute(run, target, "read", subject, readCommand(subject, lines), gate.mode, gate.decision, gate.write);
  }

  private async execute(
    run: InvestigateRun,
    target: ResolvedTarget,
    op: string,
    subject: string,
    command: string,
    mode: InvestigationMode,
    decision: InvestigationBehavior,
    write: boolean,
  ): Promise<InvestigateResult> {
    const hub = this.hub();
    if (!hub) return { ok: false, error: "No worker is connected to the control plane." };
    const options = await this.execOptions(target, write);
    if ("error" in options) return { ok: false, error: options.error, ...(options.needsYou ? { needsYou: options.needsYou } : {}) };
    const answer = await hub.investigateExec({ runtimeId: target.runtimeId, command, cwd: targetCwd(target.details), timeoutMs: RUN_TIMEOUT_MS, ...options });
    const output = capInvestigationOutput(redactSecrets(answer.output ?? ""));
    const exit = typeof answer.exitCode === "number" ? { exitCode: answer.exitCode } : {};
    await this.record(run, target, op, subject, mode, decision, { ok: answer.ok, output: output || answer.detail, ...exit });
    const hint = isControlPlaneAuthRequired(output) ? { hint: CONTROL_PLANE_AUTH_HINT } : {};
    return { ok: true, decision: "allow", ran: answer.ok, ...exit, output, detail: answer.detail, ...hint };
  }

  /** `investigate watch`: stream a log or a command while the user reproduces the issue. */
  async watch(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const target = await this.resolveTarget(run, body);
    if ("error" in target) return { ok: false, error: target.error };
    if (investigationTargetKind(target.row.kind) === "control_plane") return { ok: false, error: controlPlaneReadsOnly() };
    const path = text(body.path, 2000);
    const given = text(body.command, 8000);
    if (!path && !given) return { ok: false, error: "Watch a log with --log <path>, or a command after --." };
    // Watching a log is a read of it; a command is checked as one.
    const op: InvestigationOp = path ? "read" : "run";
    const subject = path || given;
    const gate = await this.gate(run, target, op, subject, text(body.approvalId, 80), !path);
    if (!gate.go) return gate.result;
    const hub = this.hub();
    if (!hub) return { ok: false, error: "No worker is connected to the control plane." };
    const options = await this.execOptions(target, gate.write);
    if ("error" in options) return { ok: false, error: options.error, ...(options.needsYou ? { needsYou: options.needsYou } : {}) };
    const unavailable = options.credentials ? hub.investigateLiveUnavailable(target.runtimeId) : hub.investigateUnavailable(target.runtimeId);
    if (unavailable) return { ok: false, error: unavailable };
    const seconds = Math.min(Math.max(Math.floor(Number(body.seconds)) || WATCH_DEFAULT_SECONDS, 5), WATCH_MAX_SECONDS);
    const stream = text(body.label, 120) || (path ? `${String(target.row.name)} log` : given.slice(0, 80));
    const watch: Watch = {
      id: newId("iwt"),
      requestId: newId("req"),
      run,
      targetId: String(target.row.id),
      target: String(target.row.name),
      runtimeId: target.runtimeId,
      computer: target.computer,
      stream,
      startedAt: new Date().toISOString(),
      lines: [],
      base: 0,
      state: "watching",
      reason: "",
      stopRequested: null,
    };
    this.watches.set(watch.id, watch);
    await this.store.append(
      run.workstreamId,
      [{ type: "investigate.watch.started", payload: { runId: run.runId, watchId: watch.id, targetId: watch.targetId, target: watch.target, computer: watch.computer, stream } }],
      "system",
    );
    const finish = (detail: string, ok: boolean) => this.finishWatch(watch, target, subject, gate.mode, gate.decision, op, detail, ok);
    void hub
      .investigateExec({
        runtimeId: target.runtimeId,
        command: path ? watchLogCommand(path) : given,
        cwd: targetCwd(target.details),
        timeoutMs: seconds * 1000,
        stream: true,
        requestId: watch.requestId,
        ...options,
        onProgress: (line) => {
          watch.lines.push(redactSecrets(line));
          if (watch.lines.length > WATCH_LINES) {
            const drop = watch.lines.length - WATCH_LINES;
            watch.lines.splice(0, drop);
            watch.base += drop;
          }
        },
      })
      .then((answer) => finish(answer.detail, answer.ok))
      .catch((err) => finish(err instanceof Error ? err.message : String(err), false));
    return {
      ok: true,
      decision: "allow",
      watchId: watch.id,
      message: `Watching ${stream} on ${target.computer} for up to ${Math.max(1, Math.round(seconds / 60))} min. Ask the user to reproduce it now; read lines with \`autopilot investigate output ${watch.id}\` and end it with \`autopilot investigate stop ${watch.id}\`.`,
    };
  }

  private async finishWatch(watch: Watch, target: ResolvedTarget, subject: string, mode: InvestigationMode, decision: InvestigationBehavior, op: string, detail: string, ok: boolean): Promise<void> {
    if (watch.state === "stopped") return;
    watch.state = "stopped";
    watch.reason = watch.stopRequested ?? (ok ? "The command ended" : detail || "Ended");
    await this.store.append(
      watch.run.workstreamId,
      [{ type: "investigate.watch.stopped", payload: { runId: watch.run.runId, watchId: watch.id, stream: watch.stream, reason: watch.reason } }],
      "system",
    );
    await this.record(watch.run, target, `watch ${op}`, subject, mode, decision, { ok, output: watch.lines.join("\n") || detail });
  }

  /* ---------------------------------------------------------------- */
  /* The control plane                                                 */
  /* ---------------------------------------------------------------- */

  /**
   * `investigate read --target "Autopilot control plane" <view>`: answered
   * here from the control plane's own records, scoped to the run's project
   * (computers are the user's, shared by every project). Read only.
   */
  private async controlPlaneRead(run: InvestigateRun, target: ResolvedTarget, subject: string): Promise<InvestigateResult> {
    const apiPath = controlPlaneApiPath(subject);
    if (apiPath) return this.controlPlaneApiRead(run, target, apiPath);
    const view = subject.toLowerCase();
    if (!isControlPlaneView(view) || view === "api") return { ok: false, error: `Read one of ${controlPlaneReadSubjects().join(", ")} from the control plane.` };
    const answer =
      view === "runtimes" ? await this.controlPlaneRuntimes() : view === "checkouts" ? await this.controlPlaneCheckouts(run.projectId) : await this.controlPlaneToolErrors(run.projectId);
    const output = capInvestigationOutput(redactSecrets(answer.lines.join("\n")));
    await this.record(run, target, "read", view, projectInvestigationMode((await this.project(run.projectId)).configuration), "allow", { ok: true, output });
    return { ok: true, decision: "allow", view, output, [view === "tool-errors" ? "toolErrors" : view]: answer.items };
  }

  /**
   * `investigate read --target "Autopilot control plane" /api/…`: a GET of
   * the control plane's API with the user's own access. Read only; the
   * operator credential is added by \`controlPlaneApi\` and never answered.
   */
  private async controlPlaneApiRead(run: InvestigateRun, target: ResolvedTarget, path: string): Promise<InvestigateResult> {
    const refusal = controlPlaneApiRefusal(path);
    if (refusal) return { ok: false, error: refusal };
    if (!this.api) return { ok: false, error: "This control plane cannot read its own API." };
    let output: string;
    let status = 0;
    let ok = false;
    try {
      const answer = await this.api(path);
      status = answer.status;
      ok = answer.status >= 200 && answer.status < 400;
      const body = answer.contentType.includes("text/event-stream") ? "(a stream; read a view or a non-streaming path instead)" : answer.body;
      output = capInvestigationOutput(redactSecrets(`HTTP ${answer.status} ${answer.contentType}\n${body}${answer.truncated ? "\n…(cut)" : ""}`));
    } catch (err) {
      output = `GET ${path} failed: ${err instanceof Error ? err.message : String(err)}`;
    }
    await this.record(run, target, "read", `GET ${path}`, projectInvestigationMode((await this.project(run.projectId)).configuration), "allow", { ok, output });
    return { ok: true, decision: "allow", view: "api", path, status, ran: ok, output };
  }

  /** Every approved computer: online or not, what it can run and the worker it runs. */
  async controlPlaneRuntimes(): Promise<{ items: Array<Record<string, unknown>>; lines: string[] }> {
    const online = this.hub()?.onlineRuntimeIds() ?? new Set<string>();
    const rows = await this.db.rows<Row>(
      `select id, name, host, os, arch, status, last_seen, capabilities, approval_state, machine_id, max_concurrent from runtimes where removed_at is null order by name asc`,
    );
    const items = rows.map((row) => {
      const caps = offeredCapabilities(row.capabilities);
      const harnesses = (Array.isArray(caps.harnesses) ? caps.harnesses : []).map((harness: Record<string, any>) => ({
        id: String(harness?.id ?? ""),
        installed: harness?.installed === true,
        status: harness?.status ?? null,
        version: harness?.version ?? null,
      }));
      return {
        runtimeId: String(row.id),
        name: String(row.name ?? row.id),
        host: row.host ?? null,
        os: row.os ?? null,
        arch: row.arch ?? null,
        machineId: row.machine_id ?? null,
        approval: String(row.approval_state ?? ""),
        online: online.has(String(row.id)),
        lastSeen: toIso(row.last_seen),
        worker: {
          commit: typeof caps.commit === "string" ? caps.commit : null,
          protocol: typeof caps.protocol === "number" ? caps.protocol : 1,
          updateNote: typeof caps.updateNote === "string" ? caps.updateNote : null,
        },
        capabilities: {
          adapters: Array.isArray(caps.adapters) ? caps.adapters : [],
          harnesses,
          workspaces: Array.isArray(caps.workspaces) ? caps.workspaces : ["shared"],
          investigate: caps.investigate === true,
          investigateLive: caps.investigateLive === true,
          checkoutOnDemand: caps.checkoutOnDemand === true,
          maxConcurrent: row.max_concurrent ?? caps.maxConcurrent ?? null,
        },
      };
    });
    const lines = items.length
      ? items.map((item) =>
          line(
            `${item.name} (${item.runtimeId})`,
            item.online ? "online" : `offline${item.lastSeen ? `, last seen ${item.lastSeen}` : ""}`,
            item.approval !== "approved" && `approval ${item.approval}`,
            [item.os, item.arch].filter(Boolean).join("/"),
            `worker ${item.worker.commit ? item.worker.commit.slice(0, 12) : "commit unknown"}, protocol ${item.worker.protocol}`,
            item.worker.updateNote && `update: ${item.worker.updateNote}`,
            item.capabilities.harnesses.length
              ? `harnesses ${item.capabilities.harnesses.map((harness) => `${harness.id}${harness.installed ? (harness.version ? ` ${harness.version}` : "") : " (not installed)"}`).join(", ")}`
              : "no harnesses reported",
            `workspaces ${(item.capabilities.workspaces as string[]).join(", ")}`,
            item.capabilities.investigate ? (item.capabilities.investigateLive ? "investigates, incl. live systems" : "investigates") : "cannot investigate",
          ),
        )
      : ["No computers are registered."];
    return { items, lines };
  }

  /** Where each of the project's repositories is checked out, and which have no recorded checkout. */
  async controlPlaneCheckouts(projectId: string): Promise<{ items: Array<Record<string, unknown>>; lines: string[] }> {
    const repos = await this.db.rows<Row>(`select id, name, remote_url, source_path, default_branch from repos where project_id = $1 order by sort_order asc, name asc`, [projectId]);
    const sources = repos.length
      ? await this.db.rows<Row>(
          `select s.repo_id, s.machine_id, s.path, s.updated_at, r.id as runtime_id, r.name as runtime_name
             from repo_local_sources s left join runtimes r on r.machine_id = s.machine_id and r.removed_at is null
            where s.repo_id = any($1) order by s.updated_at desc`,
          [repos.map((repo) => String(repo.id))],
        )
      : [];
    const items = repos.map((repo) => ({
      repoId: String(repo.id),
      name: String(repo.name),
      remote: repo.remote_url ?? null,
      defaultBranch: String(repo.default_branch ?? "main"),
      sourcePath: repo.source_path ?? null,
      checkouts: sources
        .filter((source) => String(source.repo_id) === String(repo.id))
        .map((source) => ({
          machineId: String(source.machine_id),
          runtimeId: source.runtime_id ? String(source.runtime_id) : null,
          computer: source.runtime_name ? String(source.runtime_name) : null,
          path: String(source.path),
          updatedAt: toIso(source.updated_at),
        })),
    }));
    const lines = items.length
      ? items.flatMap((repo) => [
          line(`${repo.name} (${repo.repoId})`, repo.remote, repo.sourcePath && `source ${repo.sourcePath}`),
          ...(repo.checkouts.length
            ? repo.checkouts.map((checkout) => `  ${line(checkout.computer ?? `machine ${checkout.machineId}`, checkout.path, checkout.updatedAt && `recorded ${checkout.updatedAt}`)}`)
            : ["  No checkout is recorded on any computer."]),
        ])
      : ["This project has no repositories."];
    return { items, lines };
  }

  /** The project's most recent failed tool calls, from every surface: runs, the PM, design and canvas chats. */
  async controlPlaneToolErrors(projectId: string): Promise<{ items: Array<Record<string, unknown>>; lines: string[] }> {
    const rows = await this.db.rows<Row>(
      `select e.seq, e.created_at, e.workstream_id, e.run_id, e.chat_surface, e.chat_id, e.payload, w.title as workstream_title
         from events e
         left join workstreams w on w.id = e.workstream_id
        where e.type = 'tool.call' and e.payload->>'ok' = 'false'
          and (w.project_id = $1
               or (e.chat_surface = 'planning' and e.chat_id in (select id from planning_conversations where project_id = $1))
               or (e.chat_surface = 'design' and e.chat_id in (select id from design_reviews where project_id = $1)))
        order by e.seq desc limit ${TOOL_ERRORS_LIMIT}`,
      [projectId],
    );
    const items = rows.map((row) => {
      const payload = parseObject(row.payload);
      const error = typeof payload.error === "string" && payload.error ? payload.error : typeof payload.output === "string" ? payload.output : "";
      return {
        at: toIso(row.created_at),
        surface: row.workstream_id ? "workstream" : String(row.chat_surface ?? ""),
        workstreamId: row.workstream_id ?? null,
        workstream: row.workstream_title ?? null,
        chatId: row.chat_id ?? null,
        runId: row.run_id ?? payload.runId ?? null,
        tool: String(payload.name ?? payload.tool ?? "tool"),
        args: capInvestigationOutput(redactSecrets(JSON.stringify(payload.args ?? payload.input ?? {})), 600),
        error: capInvestigationOutput(redactSecrets(error), 2000),
      };
    });
    const lines = items.length
      ? items.map((item) => line(item.at, item.surface, item.workstream ?? item.chatId, item.tool, item.args !== "{}" && item.args, item.error.replace(/\s+/g, " ").slice(0, 400)))
      : ["No failed tool calls are recorded in this project."];
    return { items, lines };
  }

  /** `investigate output`: the lines a watch has seen since `since`. */
  output(run: InvestigateRun, body: Record<string, unknown>): InvestigateResult {
    const watch = this.watches.get(text(body.watchId, 80));
    if (!watch || watch.run.workstreamId !== run.workstreamId) return { ok: false, error: "Unknown watch" };
    const since = Math.max(Math.floor(Number(body.since)) || 0, watch.base);
    return { ok: true, lines: watch.lines.slice(since - watch.base), next: watch.base + watch.lines.length, state: watch.state, reason: watch.reason };
  }

  /** Stop a watch: the agent's `investigate stop`, or the user's Stop on the watching bar. */
  async stopWatch(watchId: string, by: "user" | "agent", workstreamId?: string): Promise<InvestigateResult> {
    const watch = this.watches.get(watchId);
    if (!watch || (workstreamId && watch.run.workstreamId !== workstreamId)) return { ok: false, error: "Unknown watch" };
    if (watch.state === "stopped") return { ok: true, state: "stopped", message: "Already stopped." };
    watch.stopRequested = by === "user" ? "Stopped by the user" : "Stopped by the agent";
    const sent = this.hub()?.stopInvestigation(watch.runtimeId, watch.requestId) ?? false;
    if (!sent) {
      // The computer is gone: nothing will answer, so the watch ends here.
      watch.state = "stopped";
      watch.reason = watch.stopRequested;
      await this.store.append(
        watch.run.workstreamId,
        [{ type: "investigate.watch.stopped", payload: { runId: watch.run.runId, watchId: watch.id, stream: watch.stream, reason: watch.reason } }],
        "system",
      );
    }
    return { ok: true, state: "stopped", message: watch.stopRequested };
  }

  /** The watches running on a workstream now, for the watching bar. A watch whose run ended is stopped. */
  async activeWatches(workstreamId: string): Promise<Array<{ id: string; runId: string; targetId: string; target: string; computer: string; stream: string; startedAt: string }>> {
    const out = [];
    for (const watch of [...this.watches.values()]) {
      if (watch.run.workstreamId !== workstreamId || watch.state !== "watching") continue;
      const run = await this.db.one<Row>(`select status from runs where id = $1`, [watch.run.runId]);
      if (run && run.status !== "leased" && run.status !== "running") {
        await this.stopWatch(watch.id, "agent");
        continue;
      }
      out.push({ id: watch.id, runId: watch.run.runId, targetId: watch.targetId, target: watch.target, computer: watch.computer, stream: watch.stream, startedAt: watch.startedAt });
    }
    return out;
  }

  /* ---------------------------------------------------------------- */
  /* Decisions                                                         */
  /* ---------------------------------------------------------------- */

  /**
   * The user decided an investigation approval: a target is approved with
   * its reach (or declined); "Yes, and don't ask again" writes an allow rule
   * for the command's prefix at the reach the user picked. Returns the rule
   * written, if any. Called before the approval row is updated, so a
   * refusal leaves it pending.
   */
  async resolveApproval(
    approval: Row,
    decision: "approved" | "denied",
    actorId: string,
    options: { reach?: InvestigationReach; remember?: boolean },
  ): Promise<InvestigateResult<{ rule?: string }>> {
    const scope = parseObject(approval.scope);
    const reach = investigationReach(options.reach);
    if (approval.action === "investigate_target") {
      const targetId = String(scope.targetId ?? "");
      const target = await this.db.one<Row>(`select * from investigation_targets where id = $1`, [targetId]);
      if (!target) return { ok: false, error: "The target no longer exists" };
      // The control plane runs on no computer: its approval covers the project.
      const targetReach = target.kind === "control_plane" || target.kind === "system" ? "project" : reach;
      if (decision === "approved") {
        await this.db.rows(
          `update investigation_targets set state = 'approved', reach = $2, approved_by = $3, approved_at = now(), revoked_at = null where id = $1`,
          [targetId, targetReach, actorId],
        );
      } else {
        await this.db.rows(`update investigation_targets set state = 'declined' where id = $1`, [targetId]);
      }
      await this.audit(decision === "approved" ? "investigation.target.approve" : "investigation.target.decline", "investigation_target", targetId, String(target.name), actorId, { reach: targetReach });
      return { ok: true };
    }
    if (!options.remember || decision !== "approved") return { ok: true };
    if (scope.write === true) return { ok: false, error: "A write to a live system is approved once and never remembered" };
    const prefix = typeof scope.prefix === "string" ? scope.prefix : "";
    if (!prefix || !parseInvestigationRule(prefix)) return { ok: false, error: "This approval cannot be remembered" };
    const ws = await this.db.one<Row>(`select project_id from workstreams where id = $1`, [approval.workstream_id]);
    if (!ws?.project_id) return { ok: false, error: "Unknown workstream" };
    const runtimeId = String(scope.computerId ?? "") || null;
    const id = newId("irl");
    await this.db.rows(
      `insert into investigation_rules (id, level, behavior, pattern, project_id, runtime_id, origin_runtime_id, source, created_by)
       values ($1, 'user', 'allow', $2, $3, $4, $5, $6, $7)`,
      [id, prefix, String(ws.project_id), reach === "computer" ? runtimeId : null, runtimeId, String(approval.id), actorId],
    );
    await this.audit("investigation.rule.add", "investigation_rule", id, `allow ${prefix}`, actorId, { reach, from: String(approval.id) });
    return { ok: true, rule: prefix };
  }

  private async audit(action: string, subjectKind: AuditSubjectKind, subjectId: string, subjectLabel: string, actorId: string, detail: Record<string, unknown>): Promise<void> {
    await recordAudit(this.db, { action, subjectKind, subjectId, subjectLabel, actorId, detail }).catch(() => undefined);
  }

  /* ---------------------------------------------------------------- */
  /* Settings › Access                                                 */
  /* ---------------------------------------------------------------- */

  async setTargetReach(id: string, reach: unknown, actorId: string): Promise<InvestigateResult> {
    if (!INVESTIGATION_REACHES.includes(reach as InvestigationReach)) return { ok: false, error: "Reach is computer or project" };
    const row = await this.db.one<Row>(`select name, state from investigation_targets where id = $1`, [id]);
    if (!row || row.state === "revoked") return { ok: false, error: "Unknown target" };
    await this.db.rows(`update investigation_targets set reach = $2 where id = $1`, [id, reach]);
    await this.audit("investigation.target.reach", "investigation_target", id, String(row.name), actorId, { reach });
    return { ok: true };
  }

  /** Revoke a target: the next read asks for approval again, including in a running run. */
  async revokeTarget(id: string, actorId: string): Promise<InvestigateResult> {
    const row = await this.db.one<Row>(`select name from investigation_targets where id = $1`, [id]);
    if (!row) return { ok: false, error: "Unknown target" };
    await this.db.rows(`update investigation_targets set state = 'revoked', revoked_at = now() where id = $1`, [id]);
    await this.audit("investigation.target.revoke", "investigation_target", id, String(row.name), actorId, {});
    return { ok: true };
  }

  async addRule(body: Record<string, unknown>, actorId: string): Promise<InvestigateResult<{ id?: string }>> {
    const level = body.level as InvestigationRuleLevel;
    const behavior = body.behavior as InvestigationBehavior;
    const pattern = text(body.pattern, 2000);
    if (!INVESTIGATION_RULE_LEVELS.includes(level)) return { ok: false, error: "Level is user, project or computer" };
    if (!INVESTIGATION_BEHAVIORS.includes(behavior)) return { ok: false, error: "Behavior is allow, ask or deny" };
    if (!parseInvestigationRule(pattern)) return { ok: false, error: "A rule is Run(…), Read(…) or Fetch(…), such as Run(git status) or Read(~/Library/Logs/**)" };
    const projectId = text(body.projectId, 80) || null;
    const runtimeId = text(body.runtimeId, 80) || null;
    if (level === "project" && !projectId) return { ok: false, error: "A project rule names its project" };
    if (level === "computer" && !runtimeId) return { ok: false, error: "A computer rule names its computer" };
    const id = newId("irl");
    await this.db.rows(
      `insert into investigation_rules (id, level, behavior, pattern, project_id, runtime_id, origin_runtime_id, source, created_by)
       values ($1,$2,$3,$4,$5,$6,$6,'settings',$7)`,
      [id, level, behavior, pattern, projectId, runtimeId, actorId],
    );
    await this.audit("investigation.rule.add", "investigation_rule", id, `${behavior} ${pattern}`, actorId, { level, projectId, runtimeId });
    return { ok: true, id };
  }

  /** Narrow a rule to the computer it was written for, or widen it to every computer of its project. */
  async setRuleReach(id: string, reach: unknown, actorId: string): Promise<InvestigateResult> {
    if (!INVESTIGATION_REACHES.includes(reach as InvestigationReach)) return { ok: false, error: "Reach is computer or project" };
    const row = await this.db.one<Row>(`select * from investigation_rules where id = $1`, [id]);
    if (!row) return { ok: false, error: "Unknown rule" };
    if (reach === "computer" && !row.origin_runtime_id && !row.runtime_id) {
      return { ok: false, error: "This rule was not written for one computer; add a rule for the computer instead" };
    }
    if (reach === "project" && row.level === "computer") return { ok: false, error: "A computer rule stays on its computer" };
    await this.db.rows(`update investigation_rules set runtime_id = $2 where id = $1`, [id, reach === "computer" ? (row.runtime_id ?? row.origin_runtime_id) : null]);
    await this.audit("investigation.rule.reach", "investigation_rule", id, `${row.behavior} ${row.pattern}`, actorId, { reach });
    return { ok: true };
  }

  async revokeRule(id: string, actorId: string): Promise<InvestigateResult> {
    const row = await this.db.one<Row>(`select * from investigation_rules where id = $1`, [id]);
    if (!row) return { ok: false, error: "Unknown rule" };
    await this.db.rows(`delete from investigation_rules where id = $1`, [id]);
    await this.audit("investigation.rule.revoke", "investigation_rule", id, `${row.behavior} ${row.pattern}`, actorId, { level: row.level });
    return { ok: true };
  }

  async setMode(projectId: string, mode: unknown, actorId: string): Promise<InvestigateResult> {
    if (!INVESTIGATION_MODES.includes(mode as InvestigationMode)) return { ok: false, error: "Mode is ask, acceptReads or bypass" };
    const row = await this.db.one<Row>(`select name, configuration from projects where id = $1`, [projectId]);
    if (!row) return { ok: false, error: "Unknown project" };
    const next = { ...parseObject(row.configuration), [INVESTIGATION_MODE_KEY]: mode };
    await this.db.rows(`update projects set configuration = $2::jsonb, updated_at = now() where id = $1`, [projectId, JSON.stringify(next)]);
    await this.audit("investigation.mode", "project", projectId, String(row.name), actorId, { mode });
    return { ok: true };
  }
}
