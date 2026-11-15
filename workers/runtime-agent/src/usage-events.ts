import type { ReportedRunUsage } from "@autopilot/contracts";

/**
 * Read the consumption a harness reported in one stream event.
 *
 * Every harness has its own event shape, but they share the vocabulary the
 * providers use (`input_tokens`, `output_tokens`, `total_cost_usd`, …) and put
 * it either at the top level or under `usage`. Reading that vocabulary here
 * keeps each adapter's parser about its own event names and means a harness
 * that starts reporting usage needs no adapter change.
 *
 * The result is partial: only fields the event actually carried are present.
 */
export function reportedUsageFromEvent(value: unknown): ReportedRunUsage | null {
  if (!isRecord(value)) return null;

  const candidates: Record<string, unknown>[] = [value];
  for (const nested of [value.usage, value.result?.usage, value.data?.usage, value.response?.usage, value.message?.usage]) {
    if (isRecord(nested)) candidates.push(nested);
  }

  const first = (...keys: string[]): number | null => {
    for (const candidate of candidates) {
      for (const key of keys) {
        const parsed = readNumber(candidate[key]);
        if (parsed !== null) return parsed;
      }
    }
    return null;
  };

  let inputTokens = first("input_tokens", "inputTokens", "prompt_tokens", "promptTokens");
  // Providers report cached input separately; those tokens were still consumed,
  // so they count towards the input total. The result event is authoritative
  // and arrives last, which is why merging keeps the latest reading.
  // Cache writes and cache reads are separate counts, so both are added.
  for (const cacheTokens of [
    first("cache_creation_input_tokens", "cacheCreationInputTokens"),
    first("cache_read_input_tokens", "cacheReadInputTokens"),
  ]) {
    if (cacheTokens !== null) inputTokens = (inputTokens ?? 0) + cacheTokens;
  }
  const outputTokens = first("output_tokens", "outputTokens", "completion_tokens", "completionTokens");
  const costUsd = first("total_cost_usd", "totalCostUsd", "cost_usd", "costUsd");
  const durationMs = first("duration_ms", "durationMs");
  const detail = candidates
    .map((candidate) => candidate.detail)
    .find((entry): entry is string => typeof entry === "string" && entry.trim() !== "") ?? null;

  if (inputTokens === null && outputTokens === null && costUsd === null && durationMs === null) return null;
  return { inputTokens, outputTokens, costUsd, durationMs, ...(detail ? { detail } : {}) };
}

/** Keep the latest reported value for each field; never turn a null into a zero. */
export function mergeReportedUsage(
  current: ReportedRunUsage,
  next: ReportedRunUsage,
): ReportedRunUsage {
  const pick = <T>(before: T | null | undefined, after: T | null | undefined): T | null | undefined =>
    after === null || after === undefined ? before : after;
  return {
    inputTokens: pick(current.inputTokens, next.inputTokens),
    outputTokens: pick(current.outputTokens, next.outputTokens),
    costUsd: pick(current.costUsd, next.costUsd),
    durationMs: pick(current.durationMs, next.durationMs),
    detail: next.detail?.trim() || current.detail || null,
  };
}

/**
 * Finish a reading for the `complete` message: fill in the runner's own
 * duration and say plainly when the harness reported no meters at all.
 */
export function reportableUsage(current: ReportedRunUsage, durationMs: number): ReportedRunUsage {
  const hasMeter = current.inputTokens != null || current.outputTokens != null || current.costUsd != null;
  return {
    ...current,
    durationMs: current.durationMs ?? Math.max(0, Math.round(durationMs)),
    detail:
      current.detail?.trim() ||
      (hasMeter ? null : "This harness did not report token usage or cost for this run."),
  };
}

function isRecord(value: unknown): value is Record<string, any> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function readNumber(value: unknown): number | null {
  if (typeof value === "number") return Number.isFinite(value) && value >= 0 ? value : null;
  if (typeof value === "string" && value.trim() !== "") {
    const parsed = Number(value);
    return Number.isFinite(parsed) && parsed >= 0 ? parsed : null;
  }
  return null;
}
