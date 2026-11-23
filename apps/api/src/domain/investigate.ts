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
 * No auto-approve setting decides them. A write to a live system is not an
 * investigation command; it stays an `access_write` approval.
 */

import {
  INVESTIGATION_BEHAVIORS,
  INVESTIGATION_MODE_KEY,
  INVESTIGATION_MODE_LABELS,
  INVESTIGATION_MODES,
  INVESTIGATION_REACHES,
  INVESTIGATION_RULE_LEVELS,
  capInvestigationOutput,
  checkInvestigation,
  investigationDeclinedMessage,
  investigationHookDecision,
  investigationReach,
  investigationRuleLabel,
  investigationTargetPaths,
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
} from "@autopilot/contracts";
import type { Db } from "../db";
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
  onlineRuntimeIds(): Set<string>;
  investigateExec(input: {
    runtimeId: string;
    command: string;
    cwd?: string | null;
    timeoutMs: number;
    stream?: boolean;
    env?: Record<string, string>;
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

Find out where the app logs, keeps its data and listens before you request a target; the user approves it once. Reads inside an approved target never ask. Any other command asks the user beside it in this conversation unless a rule allows it, and a deny rule always wins: when you are told no, follow the user's instructions instead. To catch a failure as it happens, start a watch, ask the user to reproduce it now, then read the output. Never use investigate to write to a live system (a database, an API, a deployment).`;
}

interface TargetDetails {
  logs: string[];
  dataDir: string | null;
  process: string | null;
  port: number | null;
  cwd: string | null;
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

export class Investigations {
  private watches = new Map<string, Watch>();
  /** Runs already told that their project runs in bypass mode. */
  private bypassNoted = new Set<string>();

  constructor(
    private db: Db,
    private store: EventStore,
    private hub: () => InvestigateHub | null,
  ) {}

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
      return {
        id: String(row.id),
        projectId: String(row.project_id),
        projectName: projects.get(String(row.project_id)) ?? String(row.project_id),
        name: String(row.name),
        kind: (row.kind === "computer" ? "computer" : "app") as InvestigationTargetKind,
        runtimeId: String(row.runtime_id),
        computer: computers.get(String(row.runtime_id)) ?? String(row.runtime_id),
        scope: String(row.scope ?? ""),
        logs: details.logs,
        dataDir: details.dataDir,
        process: details.process,
        port: details.port,
        cwd: targetCwd(details),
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
    return {
      ok: true,
      mode: projectInvestigationMode(configuration),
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
        };
      }),
      targets: await this.targetViews(rows),
    };
  }

  /** An approved computer, by id or name. */
  private async resolveComputer(value: string, run: InvestigateRun): Promise<{ id: string; name: string } | { error: string }> {
    const rows = await this.db.rows<Row>(
      `select id, name from runtimes where approval_state = 'approved' and removed_at is null order by name asc`,
    );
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
    const name = text(body.name ?? body.target, 200);
    if (!name) return { ok: false, error: 'A target needs a name, such as "MyApp (dev build)".' };
    const scope = text(body.scope, 2000);
    if (!scope) return { ok: false, error: "Say what you want to investigate and why (--scope)." };
    const computer = await this.resolveComputer(text(body.computer, 200), run);
    if ("error" in computer) return { ok: false, error: computer.error };
    const kind: InvestigationTargetKind = body.kind === "computer" ? "computer" : "app";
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
      `select status, note, action from approvals where id = $1 and run_id = $2 and action in ('investigate_target', 'investigate_command')`,
      [approvalId, run.runId],
    );
    if (!approval) return { ok: false, error: "Unknown approval" };
    if (approval.status === "pending") return { ok: true, decision: "pending", message: "Waiting for the user's decision in Autopilot." };
    if (approval.status === "approved") return { ok: true, decision: "allow", message: approval.action === "investigate_target" ? "Target approved." : "Approved." };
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
    let runtimeId = String(approved[0]!.runtime_id);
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
    const check = checkInvestigation({ op, subject, rules, mode, scope: investigationTargetPaths(target.details), cwd: targetCwd(target.details), hook });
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
    const detail = [
      `${target.row.name} · ${target.computer} · ${target.projectName} · ${INVESTIGATION_MODE_LABELS[mode]}`,
      subject,
      ...check.parts.map((part) => `${part.decision === "allow" ? "Allow" : part.decision === "deny" ? "Deny" : "Ask"} ${part.text} · ${part.reason}`),
    ].join("\n");
    await this.insertApproval(run, approvalId, "investigate_command", op === "read" ? "Approve a read" : "Approve a command", detail, {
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
      approveLabel: "Yes",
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
            args: { op, target: String(target.row.name), computer: target.computer, [op.endsWith("read") ? "path" : "command"]: subject, decision, mode },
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
      await this.db.rows(`update investigation_targets set last_used_at = now(), last_used_for = $2 where id = $1`, [
        String(target.row.id),
        `${op}: ${subject}`.slice(0, 300),
      ]);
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
  ): Promise<{ go: true; mode: InvestigationMode; decision: InvestigationBehavior } | { go: false; result: InvestigateResult }> {
    const { check, mode } = await this.decide(run, target, op, subject, command);
    if (check.decision === "deny") {
      const why = check.parts.find((part) => part.decision === "deny");
      const message = `Denied: ${why?.text ?? subject} (${why?.reason ?? "a deny rule"}${why?.rule ? ` ${why.rule}` : ""}). No approval can allow it; the user changes the rule in Settings › Access if it should run.`;
      await this.record(run, target, op, subject, mode, "deny", { ok: false, output: message });
      return { go: false, result: { ok: true, decision: "deny", message } };
    }
    if (check.decision === "ask") {
      if (approvalId) {
        const state = await this.consumeApproval(run, approvalId, String(target.row.id), op, subject);
        if (state === "approved") return { go: true, mode, decision: "ask" };
        if (state === "pending") return { go: false, result: { ok: true, decision: "pending", approvalId, message: "Waiting for the user's decision in Autopilot." } };
        if (state === "denied") return { go: false, result: await this.status(run, approvalId) };
      }
      return { go: false, result: await this.ask(run, target, op, subject, check, mode) };
    }
    return { go: true, mode, decision: "allow" };
  }

  /** `investigate run`: a command on the target's computer. */
  async run(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const target = await this.resolveTarget(run, body);
    if ("error" in target) return { ok: false, error: target.error };
    const command = text(body.command, 8000);
    if (!command) return { ok: false, error: "Give the command to run after --." };
    const gate = await this.gate(run, target, "run", command, text(body.approvalId, 80), true);
    if (!gate.go) return gate.result;
    return this.execute(run, target, "run", command, command, gate.mode, gate.decision);
  }

  /** `investigate read`: a file's tail, a folder's listing or a local URL. */
  async read(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const target = await this.resolveTarget(run, body);
    if ("error" in target) return { ok: false, error: target.error };
    const subject = text(body.path, 2000);
    if (!subject) return { ok: false, error: "Give the path or URL to read." };
    const lines = Math.min(Math.max(Math.floor(Number(body.lines)) || READ_DEFAULT_LINES, 1), 5000);
    const gate = await this.gate(run, target, "read", subject, text(body.approvalId, 80), false);
    if (!gate.go) return gate.result;
    return this.execute(run, target, "read", subject, readCommand(subject, lines), gate.mode, gate.decision);
  }

  private async execute(run: InvestigateRun, target: ResolvedTarget, op: string, subject: string, command: string, mode: InvestigationMode, decision: InvestigationBehavior): Promise<InvestigateResult> {
    const hub = this.hub();
    if (!hub) return { ok: false, error: "No worker is connected to the control plane." };
    const answer = await hub.investigateExec({ runtimeId: target.runtimeId, command, cwd: targetCwd(target.details), timeoutMs: RUN_TIMEOUT_MS });
    const output = capInvestigationOutput(redactSecrets(answer.output ?? ""));
    const exit = typeof answer.exitCode === "number" ? { exitCode: answer.exitCode } : {};
    await this.record(run, target, op, subject, mode, decision, { ok: answer.ok, output: output || answer.detail, ...exit });
    return { ok: true, decision: "allow", ran: answer.ok, ...exit, output, detail: answer.detail };
  }

  /** `investigate watch`: stream a log or a command while the user reproduces the issue. */
  async watch(run: InvestigateRun, body: Record<string, unknown>): Promise<InvestigateResult> {
    const target = await this.resolveTarget(run, body);
    if ("error" in target) return { ok: false, error: target.error };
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
    const unavailable = hub.investigateUnavailable(target.runtimeId);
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
      if (decision === "approved") {
        await this.db.rows(
          `update investigation_targets set state = 'approved', reach = $2, approved_by = $3, approved_at = now(), revoked_at = null where id = $1`,
          [targetId, reach, actorId],
        );
      } else {
        await this.db.rows(`update investigation_targets set state = 'declined' where id = $1`, [targetId]);
      }
      await this.audit(decision === "approved" ? "investigation.target.approve" : "investigation.target.decline", "investigation_target", targetId, String(target.name), actorId, { reach });
      return { ok: true };
    }
    if (!options.remember || decision !== "approved") return { ok: true };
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
