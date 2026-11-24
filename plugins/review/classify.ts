import type { ReviewReason, ReviewRisk } from "./model";
import { pathMatches } from "./glob";
import { defaultReviewPolicy, parseReviewPolicy, type ReviewPolicy } from "./policy";
import { APPLICATION_REASON, DEFAULT_RISK_RULES, EMPTY_REASON, UNSAFE_PATH_REASON, type RiskRule } from "./rules";

const RANK: Record<ReviewRisk, number> = { low: 0, medium: 1, high: 2 };

export interface Classification {
  risk: ReviewRisk;
  reasons: ReviewReason[];
}

interface FileHit {
  path: string;
  risk: ReviewRisk;
  ruleId: string;
  reason: string;
}

/**
 * The risk of a change is the highest risk of its files. Project rules are
 * considered with the defaults. At the same risk, a project rule's wording
 * wins, then the earlier rule. An override replaces that result for the files
 * it matches; the last matching override wins, which is how a project lowers
 * a default.
 */
export function classifyChange(paths: readonly string[], policy: ReviewPolicy = defaultReviewPolicy()): Classification {
  const rules = parseReviewPolicy(policy);
  if (paths.length === 0) {
    const risk: ReviewRisk = rules.failClosed ? "high" : "medium";
    return { risk, reasons: [{ ruleId: "empty", risk, reason: EMPTY_REASON, paths: [] }] };
  }
  const hits = paths.map((path) => classifyPath(path, rules));
  const risk = hits.reduce<ReviewRisk>((max, hit) => (RANK[hit.risk] > RANK[max] ? hit.risk : max), "low");
  return { risk, reasons: group(hits) };
}

function classifyPath(path: string, policy: ReviewPolicy): FileHit {
  if (escapes(path)) {
    return { path, risk: "high", ruleId: "unsafe-path", reason: UNSAFE_PATH_REASON };
  }
  const override = [...policy.overrides].reverse().find((entry) => pathMatches(entry.pattern, path));
  if (override) return { path, risk: override.risk, ruleId: "override", reason: override.reason };
  const candidates = [
    ...policy.rules.map((rule, index) => ({ rule, project: true, index })),
    ...DEFAULT_RISK_RULES.map((rule, index) => ({ rule, project: false, index })),
  ].filter((entry) => entry.rule.patterns.some((pattern) => pathMatches(pattern, path)));
  const best = candidates.sort(byRank)[0]?.rule;
  if (!best) return { path, risk: "medium", ruleId: "application", reason: APPLICATION_REASON };
  return { path, risk: best.risk, ruleId: best.id, reason: best.reason };
}

function byRank(
  a: { rule: RiskRule; project: boolean; index: number },
  b: { rule: RiskRule; project: boolean; index: number },
): number {
  const byRisk = RANK[b.rule.risk] - RANK[a.rule.risk];
  if (byRisk !== 0) return byRisk;
  if (a.project !== b.project) return a.project ? -1 : 1;
  return a.index - b.index;
}

function group(hits: FileHit[]): ReviewReason[] {
  const groups = new Map<string, ReviewReason>();
  for (const hit of hits) {
    const key = `${hit.ruleId}\0${hit.risk}\0${hit.reason}`;
    const existing = groups.get(key);
    if (existing) {
      if (existing.paths.length < 200) existing.paths.push(hit.path);
      continue;
    }
    groups.set(key, { ruleId: hit.ruleId, risk: hit.risk, reason: hit.reason, paths: [hit.path] });
  }
  return [...groups.values()]
    .sort((a, b) => RANK[b.risk] - RANK[a.risk] || a.ruleId.localeCompare(b.ruleId))
    .slice(0, 50);
}

function escapes(path: string): boolean {
  return path
    .replace(/\\/g, "/")
    .split("/")
    .some((part) => part === "..");
}
