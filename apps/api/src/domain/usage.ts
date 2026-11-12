import type {
  RunStatus,
  UsageHarnessRow,
  UsageReport,
  UsageRunRow,
  UsageTaskRow,
  UsageTotals,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";

type Row = Record<string, any>;

export interface UsageQuery {
  /** Restrict to one project; absent aggregates every project. */
  projectId?: string;
  /** Recorded runs at or after this instant. */
  since?: Date;
  /** Recorded runs at or before this instant; defaults to now. */
  until?: Date;
}

/**
 * Parse a numeric database value. Postgres returns `bigint`/`numeric` as
 * strings over the wire, and "not recorded" is null — never zero.
 */
function numberOrNull(value: unknown): number | null {
  if (value === null || value === undefined || value === "") return null;
  const parsed = typeof value === "number" ? value : Number(value);
  return Number.isFinite(parsed) ? parsed : null;
}

function sumOrNull(values: Array<number | null>): number | null {
  let total: number | null = null;
  for (const value of values) {
    if (value === null) continue;
    total = (total ?? 0) + value;
  }
  return total;
}

/** The run's duration: recorded by the worker, else derived from its timestamps. */
function durationOf(row: Row): number | null {
  const recorded = numberOrNull(row.duration_ms);
  if (recorded !== null) return Math.max(0, recorded);
  const start = row.started_at ? Date.parse(String(row.started_at)) : Number.NaN;
  const end = row.finished_at ? Date.parse(String(row.finished_at)) : Number.NaN;
  if (Number.isFinite(start) && Number.isFinite(end) && end >= start) return end - start;
  return null;
}

function usageSource(row: Row): UsageRunRow["source"] {
  if (row.usage_source === "harness" || row.usage_source === "platform") return row.usage_source;
  if (row.usage_source === "unavailable") return "unavailable";
  // Legacy rows have no recorded source. Infer only what the stored values
  // prove: a duration can be derived, tokens/cost cannot be invented.
  return durationOf(row) !== null ? "platform" : "unavailable";
}

function usageRow(row: Row): UsageRunRow {
  const inputTokens = numberOrNull(row.input_tokens);
  const outputTokens = numberOrNull(row.output_tokens);
  const costUsd = numberOrNull(row.cost_usd);
  return {
    runId: String(row.id),
    taskId: String(row.task_id),
    workstreamId: String(row.workstream_id),
    title: String(row.workstream_title ?? ""),
    harness: String(row.adapter ?? ""),
    model: row.model ?? null,
    status: String(row.status ?? "") as RunStatus,
    inputTokens,
    outputTokens,
    costUsd,
    durationMs: durationOf(row),
    source: usageSource(row),
    detail: row.usage_detail ?? null,
    startedAt: toIso(row.started_at),
    finishedAt: toIso(row.finished_at),
  };
}

function hasMeteredValue(row: UsageRunRow): boolean {
  return row.inputTokens !== null || row.outputTokens !== null || row.costUsd !== null;
}

function totalsOf(runs: UsageRunRow[]): UsageTotals {
  return {
    inputTokens: sumOrNull(runs.map((run) => run.inputTokens)),
    outputTokens: sumOrNull(runs.map((run) => run.outputTokens)),
    costUsd: sumOrNull(runs.map((run) => run.costUsd)),
    durationMs: sumOrNull(runs.map((run) => run.durationMs)),
    runs: runs.length,
    measuredRuns: runs.filter(hasMeteredValue).length,
    unavailableRuns: runs.filter((run) => !hasMeteredValue(run)).length,
  };
}

function latestRun(runs: UsageRunRow[]): UsageRunRow | undefined {
  return [...runs].sort((left, right) => {
    const at = (run: UsageRunRow) => Date.parse(run.finishedAt ?? run.startedAt ?? "");
    return (Number.isFinite(at(right)) ? at(right) : 0) - (Number.isFinite(at(left)) ? at(left) : 0);
  })[0];
}

function byTask(runs: UsageRunRow[]): UsageTaskRow[] {
  const groups = new Map<string, UsageRunRow[]>();
  for (const run of runs) {
    const group = groups.get(run.taskId) ?? [];
    group.push(run);
    groups.set(run.taskId, group);
  }
  return [...groups.entries()]
    .map(([taskId, group]) => {
      const newest = latestRun(group);
      return {
        taskId,
        workstreamId: newest?.workstreamId ?? "",
        title: newest?.title ?? "",
        harness: newest?.harness ?? "",
        model: newest?.model ?? null,
        runs: group.length,
        inputTokens: sumOrNull(group.map((run) => run.inputTokens)),
        outputTokens: sumOrNull(group.map((run) => run.outputTokens)),
        costUsd: sumOrNull(group.map((run) => run.costUsd)),
        durationMs: sumOrNull(group.map((run) => run.durationMs)),
        unavailableRuns: group.filter((run) => !hasMeteredValue(run)).length,
        lastRunAt: newest?.finishedAt ?? newest?.startedAt ?? null,
      };
    })
    .sort(byMostUsage);
}

function byHarness(runs: UsageRunRow[]): UsageHarnessRow[] {
  const groups = new Map<string, UsageRunRow[]>();
  for (const run of runs) {
    const key = `${run.harness}\u0000${run.model ?? ""}`;
    const group = groups.get(key) ?? [];
    group.push(run);
    groups.set(key, group);
  }
  return [...groups.entries()]
    .map(([, group]) => {
      const first = group[0]!;
      return {
        harness: first.harness,
        model: first.model,
        runs: group.length,
        inputTokens: sumOrNull(group.map((run) => run.inputTokens)),
        outputTokens: sumOrNull(group.map((run) => run.outputTokens)),
        costUsd: sumOrNull(group.map((run) => run.costUsd)),
        durationMs: sumOrNull(group.map((run) => run.durationMs)),
        unavailableRuns: group.filter((run) => !hasMeteredValue(run)).length,
      };
    })
    .sort(byMostUsage);
}

function byMostUsage(
  left: { inputTokens: number | null; outputTokens: number | null; runs: number },
  right: { inputTokens: number | null; outputTokens: number | null; runs: number },
): number {
  const tokens = (row: typeof left) => (row.inputTokens ?? 0) + (row.outputTokens ?? 0);
  return tokens(right) - tokens(left) || right.runs - left.runs;
}

function newestTimestamp(runs: UsageRunRow[]): string | null {
  let newest: number | null = null;
  let iso: string | null = null;
  for (const run of runs) {
    for (const value of [run.finishedAt, run.startedAt]) {
      if (!value) continue;
      const parsed = Date.parse(value);
      if (!Number.isFinite(parsed)) continue;
      if (newest === null || parsed > newest) {
        newest = parsed;
        iso = value;
      }
    }
  }
  return iso;
}

/**
 * Load recorded run consumption for a project and period.
 *
 * The report is built from persisted `runs` rows (joined to their workstream
 * for project attribution), so it is project-scoped and survives a restart.
 * Nothing is estimated from the UI: a run that reported no tokens or cost is
 * counted in `unavailableRuns` and contributes no number to the sums.
 */
export async function loadUsageReport(db: Db, query: UsageQuery = {}): Promise<UsageReport> {
  const until = query.until ?? new Date();
  const params: unknown[] = [];
  const where: string[] = [];
  if (query.projectId) {
    params.push(query.projectId);
    where.push(`w.project_id = $${params.length}`);
  }
  if (query.since) {
    params.push(query.since.toISOString());
    where.push(`coalesce(r.finished_at, r.started_at, r.created_at) >= $${params.length}::timestamptz`);
  }
  params.push(until.toISOString());
  where.push(`coalesce(r.finished_at, r.started_at, r.created_at) <= $${params.length}::timestamptz`);

  const rows = await db.rows<Row>(
    `select r.*, w.project_id as project_id, w.title as workstream_title
       from runs r
       join workstreams w on w.id = r.workstream_id
      where ${where.length ? where.join(" and ") : "true"}
      order by coalesce(r.finished_at, r.started_at, r.created_at) desc`,
    params,
  );
  const runs = rows.map(usageRow);
  const updated = rows
    .map((row) => toIso(row.usage_recorded_at) ?? toIso(row.finished_at) ?? toIso(row.started_at))
    .filter((value): value is string => Boolean(value))
    .sort()
    .at(-1);

  return {
    projectId: query.projectId ?? null,
    since: query.since ? query.since.toISOString() : null,
    until: until.toISOString(),
    totals: totalsOf(runs),
    runs,
    byTask: byTask(runs),
    byHarness: byHarness(runs),
    updatedAt: updated ?? newestTimestamp(runs),
  };
}
