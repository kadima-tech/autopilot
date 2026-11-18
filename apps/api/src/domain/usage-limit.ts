import type { HarnessUsageWindow } from "@autopilot/contracts";

/**
 * A run that stopped because its harness account hit a usage limit.
 *
 * This is policy on top of the shipped usage data and the failure text a
 * harness already reports; it does not collect usage or detect anything the
 * worker did not already surface. A limit pause is the only failure that is
 * resumed automatically: every other failure keeps its existing behaviour.
 * An account that is out of credit pauses too, but waits for a person.
 */

/** How many times one run may be continued automatically before a person must resume it. */
export const MAX_AUTO_CONTINUES = 3;

/** Slack added after a window's reset so the provider has really reopened it. */
export const RESET_GRACE_MS = 60_000;

/** When no reset time is known, wait this long before trying again (bounded by the cap). */
export const UNKNOWN_RESET_BACKOFF_MS = 30 * 60_000;

/** What ran out: a `window` reopens by itself at its reset, `credit` only when someone pays. */
export type Exhaustion = "window" | "credit";

export const CREDIT_LIMIT = "credit balance";

export interface UsageLimitHit {
  /** Which limit, e.g. "5-hour limit" or "weekly limit"; null when the harness did not say. */
  limit: string | null;
  exhaustion: Exhaustion;
  /** When the harness said the limit resets, if its message carried a time. */
  resetsAt: Date | null;
}

// A refused sign-in is the existing reconnect state; it is never a limit pause.
const REFUSED_CREDENTIAL = /\b401\b|unauthori[sz]ed|invalid[\s_-]*(api[\s_-]*key|token|credential)|not (logged|signed) in|please (run )?\/?log ?in|authentication[\s_-]*(failed|error|required)|credential.{0,20}(refused|expired|revoked)/i;

const USAGE_LIMIT =
  /usage limit|hit your (?:\w+ )?limit|reached your (?:\w+ )?limit|limit reached|(?:5|five)[\s-]?hour limit|weekly limit|out of (?:extra )?usage/i;

const CREDIT_EXHAUSTED =
  /credit balance is too low|insufficient[\s_-]*(?:quota|credits?|funds|balance)|exceeded your current quota|out of credits?|(?:spending|billing)(?: hard)? limit/i;

function limitLabel(text: string): string | null {
  if (/(?:5|five)[\s-]?hour/i.test(text)) return "5-hour limit";
  if (/week/i.test(text)) return "weekly limit";
  if (/session limit/i.test(text)) return "session limit";
  return null;
}

function parseReset(text: string, now: Date): Date | null {
  // Claude Code's "usage limit reached|<epoch seconds>".
  const epoch = text.match(/limit reached\|(\d{9,13})/i) ?? text.match(/\breset(?:s|ting)?(?: at)?[:\s]+(\d{10})\b/i);
  if (epoch) {
    const raw = Number(epoch[1]);
    const at = new Date(raw < 1e11 ? raw * 1000 : raw);
    if (!Number.isNaN(at.getTime())) return at;
  }
  const iso = text.match(/\b(\d{4}-\d{2}-\d{2}T[\d:.]+(?:Z|[+-]\d{2}:?\d{2}))\b/);
  if (iso) {
    const at = new Date(iso[1]);
    if (!Number.isNaN(at.getTime())) return at;
  }
  const relative = text.match(/\bin\s+(?:(\d+)\s*d(?:ays?)?)?\s*(?:(\d+)\s*h(?:ours?|rs?)?)?\s*(?:(\d+)\s*m(?:in(?:ute)?s?)?)?\b/i);
  if (relative && (relative[1] || relative[2] || relative[3])) {
    const ms = (Number(relative[1] ?? 0) * 24 * 60 + Number(relative[2] ?? 0) * 60 + Number(relative[3] ?? 0)) * 60_000;
    if (ms > 0) return new Date(now.getTime() + ms);
  }
  return null;
}

/** Whether a failure message is a usage-limit stop, and what it says about the reset. */
export function detectUsageLimit(error: string | null | undefined, now = new Date()): UsageLimitHit | null {
  const text = (error ?? "").trim();
  if (!text || REFUSED_CREDENTIAL.test(text)) return null;
  const limit = limitLabel(text);
  // A named window outranks credit wording: the provider said what the run is waiting on.
  if (!limit && CREDIT_EXHAUSTED.test(text)) return { limit: CREDIT_LIMIT, exhaustion: "credit", resetsAt: null };
  if (!USAGE_LIMIT.test(text)) return null;
  return { limit, exhaustion: "window", resetsAt: parseReset(text, now) };
}

/**
 * The window a paused run is waiting on, from the usage the account reported.
 *
 * A window at 100% that resets in the future; with several, the latest reset,
 * because the run can only go on once every exhausted window has cleared.
 */
export function exhaustedWindow(windows: HarnessUsageWindow[], now = new Date()): HarnessUsageWindow | null {
  let found: HarnessUsageWindow | null = null;
  for (const window of windows) {
    if (window.usedPercent === null || window.usedPercent < 100 || !window.resetsAt) continue;
    const at = Date.parse(window.resetsAt);
    if (!Number.isFinite(at) || at <= now.getTime()) continue;
    if (!found || at > Date.parse(found.resetsAt!)) found = window;
  }
  return found;
}

export interface PausePlan {
  limit: string;
  exhaustion: Exhaustion;
  /** When the run is continued. Null only when the run will not continue by itself. */
  resumeAt: Date;
  /** When the limit resets, if the harness or the usage data said so. */
  resetAt: Date | null;
}

/** Combine what the failure said with the account's reported windows into one plan. */
export function planPause(hit: UsageLimitHit, windows: HarnessUsageWindow[], now = new Date()): PausePlan {
  const window = exhaustedWindow(windows, now);
  const said = hit.resetsAt && hit.resetsAt.getTime() > now.getTime() ? hit.resetsAt : null;
  const reported = window ? new Date(window.resetsAt!) : null;
  const reset = said && reported ? (said > reported ? said : reported) : (said ?? reported);
  if (hit.exhaustion === "credit" && !window) {
    return { limit: CREDIT_LIMIT, exhaustion: "credit", resumeAt: new Date(now.getTime() + UNKNOWN_RESET_BACKOFF_MS), resetAt: null };
  }
  return {
    limit: (hit.exhaustion === "window" ? hit.limit : null) ?? window?.label ?? "usage limit",
    exhaustion: "window",
    resumeAt: reset ? new Date(reset.getTime() + RESET_GRACE_MS) : new Date(now.getTime() + UNKNOWN_RESET_BACKOFF_MS),
    resetAt: reset,
  };
}

/** Why a paused run waits for a person; null when it continues by itself. */
export type PauseHold = "credit" | "capped" | "off";

export interface PauseFacts {
  plan: PausePlan;
  continues: number;
  /** The project's auto-continue setting. */
  autoContinue: boolean;
  /** The run is known to pay with an API key, not a sign-in. */
  apiCredits: boolean;
}

export function pauseHold(facts: PauseFacts): PauseHold | null {
  if (facts.plan.exhaustion === "credit") return "credit";
  if (facts.continues >= MAX_AUTO_CONTINUES) return "capped";
  return facts.autoContinue ? null : "off";
}

const clock = (at: Date) => at.toISOString().replace("T", " ").replace(/:\d{2}\.\d{3}Z$/, " UTC");

/** What a paused run shows: what ran out, then what happens next and why. */
export function pauseReason(facts: PauseFacts): string {
  const { plan } = facts;
  const hold = pauseHold(facts);
  const when =
    plan.exhaustion === "credit"
      ? "it does not reset by itself"
      : plan.resetAt
        ? `resets ${clock(plan.resetAt)}`
        : "its reset time is not known";
  const next =
    hold === null
      ? `Continues automatically at ${clock(plan.resumeAt)} (continue ${facts.continues + 1} of ${MAX_AUTO_CONTINUES}).`
      : hold === "credit"
        ? facts.apiCredits
          ? "This run is billed to API credits and the account is out of credit, so it waits for you to resume it."
          : "The account is out of credit, so it waits for you to resume it."
        : hold === "capped"
          ? `It was already continued ${MAX_AUTO_CONTINUES} times, so it waits for you to resume it.`
          : "Automatic continue is off for this project, so it waits for you to resume it.";
  return `Paused on the ${plan.limit} (${when}). ${next}`;
}
