import path from "node:path";
import type { LineRange, ToolEdit } from "@autopilot/contracts";

type Emit = (type: string, payload: Record<string, unknown>) => void;

export interface ToolCallRef {
  /** The harness's own id for the call, when its stream has one. */
  callId?: string;
  name?: string;
  args?: unknown;
}

export interface ToolCallResult {
  ok?: boolean;
  output?: unknown;
  exitCode?: unknown;
  /** The harness's own measurement; without it the time between the two events is used. */
  durationMs?: unknown;
  range?: LineRange;
  edit?: ToolEdit;
}

/** A tool event from a stream whose shape is not pinned. */
export type LooseToolEvent = Record<string, any>;

/**
 * How every harness adapter reports tool calls.
 *
 * The rule is the same for all of them: `started` emits the call when the
 * stream announces it, `completed` emits its result under the same `callId`,
 * and the chat projection folds the pair into one entry. A harness that only
 * reports finished calls sends `completed` alone. Output is not cut here; the
 * event cap bounds it.
 */
export class ToolCalls {
  /** Calls seen, counting a started and completed pair once. */
  count = 0;
  private readonly open = new Map<string, { name: string; args: Record<string, unknown>; at: number }>();

  constructor(
    private readonly emit: Emit,
    private readonly now: () => number = Date.now,
  ) {}

  /** The call a result belongs to, while it is still running. */
  pending(callId: string | undefined): { name: string; args: Record<string, unknown> } | undefined {
    return callId ? this.open.get(callId) : undefined;
  }

  started(call: ToolCallRef, at?: number): void {
    this.count += 1;
    const name = call.name ?? "tool";
    const args = asRecord(call.args);
    const payload: Record<string, unknown> = { name, args, ok: true, output: "" };
    if (call.callId) {
      this.open.set(call.callId, { name, args, at: at ?? this.now() });
      payload.callId = call.callId;
      payload.phase = "started";
    }
    this.emit("tool.call", payload);
  }

  completed(call: ToolCallRef, result: ToolCallResult, at?: number): void {
    const open = call.callId ? this.open.get(call.callId) : undefined;
    if (open) this.open.delete(call.callId!);
    else this.count += 1;
    const name = open?.name ?? call.name ?? "tool";
    const args = open?.args ?? asRecord(call.args);
    const output = resultText(result.output);
    const payload: Record<string, unknown> = {
      name,
      // The started event already carries them.
      args: open ? {} : args,
      ok: result.ok !== false,
      output,
      phase: "completed",
    };
    if (call.callId) payload.callId = call.callId;
    const durationMs = finite(result.durationMs) ?? (open ? Math.max(0, (at ?? this.now()) - open.at) : undefined);
    if (durationMs !== undefined) payload.durationMs = Math.round(durationMs);
    const exitCode = finite(result.exitCode);
    if (exitCode !== undefined) payload.exitCode = exitCode;
    const range = result.range ?? (payload.ok && READ_TOOL.test(name) ? readRange(args, output) : undefined);
    if (range) payload.range = range;
    if (result.edit) payload.edit = result.edit;
    this.emit("tool.call", payload);
  }

  /**
   * Report a tool event by the aliases harness streams use for its parts. A
   * result, or a terminal status, makes it a completed call; an id alone makes
   * it a started one.
   */
  observe(event: LooseToolEvent): void {
    const callId = [event.callId, event.call_id, event.tool_call_id, event.toolCallId, event.id].find(
      (value) => typeof value === "string" && value,
    );
    const call: ToolCallRef = {
      callId,
      name: String(event.tool?.name ?? event.tool ?? event.name ?? event.call?.tool ?? event.message?.tool ?? "tool"),
      args: event.arguments ?? event.input ?? event.tool?.input ?? event.call?.arguments,
    };
    const output = event.output ?? event.result;
    const status = String(event.status ?? "");
    if (output === undefined && !TERMINAL_STATUS.test(status)) {
      this.started(call);
      return;
    }
    this.completed(call, {
      ok: !FAILED_STATUS.test(status),
      output,
      exitCode: event.exitCode ?? event.exit_code,
      durationMs: event.durationMs ?? event.duration_ms,
    });
  }
}

const READ_TOOL = /^read(_?file)?$/i;
const FAILED_STATUS = /^(error|failed)$/i;
const TERMINAL_STATUS = /^(error|failed|completed|complete|success|done)$/i;

function finite(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

/** Tool arguments must be an object: the event contract rejects scalars. */
export function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}

/** A tool result as text: harnesses send a string, content blocks or a structured value. */
export function resultText(value: unknown): string {
  if (value === undefined || value === null) return "";
  if (typeof value === "string") return value;
  if (Array.isArray(value)) {
    return value
      .map((part) => (typeof part === "string" ? part : typeof part?.text === "string" ? part.text : ""))
      .filter(Boolean)
      .join("\n");
  }
  return typeof value === "object" ? JSON.stringify(value) : String(value);
}

const NUMBERED_LINE = /^\s*(\d+)(?:→|\||:|\t)/;

/**
 * The lines a file read returned. Read tools number their output, so the
 * first and last numbered lines are what was actually returned; without
 * numbering, the 1-based `offset` and `limit` the call asked for.
 */
export function readRange(args: Record<string, unknown>, output: string): LineRange | undefined {
  const lines = output.split("\n");
  const numbered = NUMBERED_LINE.test(lines.find((line) => line.trim()) ?? "");
  const numbers = numbered ? lines.map((line) => NUMBERED_LINE.exec(line)?.[1]).filter(Boolean).map(Number) : [];
  if (numbers.length > 0) {
    const start = numbers[0]!;
    const end = numbers[numbers.length - 1]!;
    if (end >= start) return { start, end };
  }
  const offset = finite(args.offset);
  const limit = finite(args.limit);
  if (offset === undefined && limit === undefined) return undefined;
  const start = Math.max(1, offset ?? 1);
  const returned = output ? lines.length : undefined;
  const count = limit !== undefined && returned !== undefined ? Math.min(limit, returned) : (limit ?? returned);
  return count === undefined ? undefined : { start, end: start + Math.max(1, count) - 1 };
}

function countChanges(diff: string): { additions: number; deletions: number } {
  let additions = 0;
  let deletions = 0;
  let inHunk = false;
  for (const line of diff.split("\n")) {
    if (line.startsWith("@@")) inHunk = true;
    // File headers also start with + and -; only hunk lines are changes.
    else if (!inHunk) continue;
    else if (line.startsWith("+")) additions += 1;
    else if (line.startsWith("-")) deletions += 1;
  }
  return { additions, deletions };
}

/** A file as `file.changed` names it: relative to the worktree when it is inside it. */
export function worktreePath(worktree: string, file: string): string {
  if (!worktree || !path.isAbsolute(file)) return file;
  const relative = path.relative(worktree, file);
  return relative && !relative.startsWith("..") && !path.isAbsolute(relative) ? relative : file;
}

/** A file edit from the unified diff a harness reports for it. */
export function editFromDiff(file: string, diff: string): ToolEdit {
  return { path: file, ...countChanges(diff), diff };
}

export interface PatchHunk {
  oldStart: number;
  oldLines: number;
  newStart: number;
  newLines: number;
  lines: string[];
}

/** A file edit from structured hunks, each line already prefixed with ` `, `+` or `-`. */
export function editFromHunks(file: string, hunks: PatchHunk[]): ToolEdit {
  const body = hunks.flatMap((hunk) => [
    `@@ -${hunk.oldStart},${hunk.oldLines} +${hunk.newStart},${hunk.newLines} @@`,
    ...hunk.lines,
  ]);
  return editFromDiff(file, [`--- a/${file}`, `+++ b/${file}`, ...body].join("\n"));
}

/**
 * A file edit from the text it replaced and the text it wrote, when the
 * harness reports no diff. Where in the file the text sits is unknown, so the
 * hunk has no line numbers.
 */
export function editFromStrings(file: string, before: string, after: string): ToolEdit {
  const removed = before === "" ? [] : before.split("\n");
  const added = after === "" ? [] : after.split("\n");
  let head = 0;
  while (head < removed.length && head < added.length && removed[head] === added[head]) head += 1;
  let tail = 0;
  while (
    tail < removed.length - head &&
    tail < added.length - head &&
    removed[removed.length - 1 - tail] === added[added.length - 1 - tail]
  ) {
    tail += 1;
  }
  const body = [
    ...removed.slice(0, head).map((line) => ` ${line}`),
    ...removed.slice(head, removed.length - tail).map((line) => `-${line}`),
    ...added.slice(head, added.length - tail).map((line) => `+${line}`),
    ...removed.slice(removed.length - tail).map((line) => ` ${line}`),
  ];
  return editFromDiff(file, [`--- a/${file}`, `+++ b/${file}`, "@@", ...body].join("\n"));
}
