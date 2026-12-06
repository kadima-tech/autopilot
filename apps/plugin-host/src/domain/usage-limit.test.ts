import assert from "node:assert/strict";
import test from "node:test";
import type { HarnessUsageWindow } from "@autopilot/contracts";
import {
  CREDIT_LIMIT,
  detectUsageLimit,
  exhaustedWindow,
  MAX_AUTO_CONTINUES,
  pauseHold,
  pauseReason,
  planPause,
  RESET_GRACE_MS,
  UNKNOWN_RESET_BACKOFF_MS,
  type PauseFacts,
  type UsageLimitHit,
} from "./usage-limit";

const now = new Date("2026-11-18T10:00:00.000Z");
const window = (key: string, usedPercent: number, resetsAt: string | null): HarnessUsageWindow => ({
  key,
  label: key,
  usedPercent,
  resetsAt,
  windowSeconds: null,
  remaining: null,
  limit: null,
  unit: null,
});

const unnamed: UsageLimitHit = { limit: null, exhaustion: "window", resetsAt: null };

test("a usage-limit failure is recognised, with its limit and reset when the message has them", () => {
  const epoch = Math.floor(Date.parse("2026-11-18T12:00:00Z") / 1000);
  const hit = detectUsageLimit(`Claude AI usage limit reached|${epoch}`, now)!;
  assert.equal(hit.resetsAt?.toISOString(), "2026-11-18T12:00:00.000Z");
  assert.equal(detectUsageLimit("You've hit your 5-hour limit", now)?.limit, "5-hour limit");
  assert.equal(detectUsageLimit("You've hit your usage limit. Weekly limit resets in 2h 30m", now)?.resetsAt?.toISOString(), "2026-11-18T12:30:00.000Z");
  assert.equal(detectUsageLimit("usage limit reached, resets 2026-11-19T01:00:00Z", now)?.resetsAt?.toISOString(), "2026-11-19T01:00:00.000Z");
});

test("other failures, and a refused credential, are not usage-limit pauses", () => {
  assert.equal(detectUsageLimit("Command failed: tests exited 1", now), null);
  assert.equal(detectUsageLimit(undefined, now), null);
  assert.equal(detectUsageLimit("401 Unauthorized: usage limit lookup failed", now), null);
  assert.equal(detectUsageLimit("Not logged in · Please run /login (usage limit)", now), null);
});

test("the pause waits for the latest exhausted window, plus a grace", () => {
  const windows = [window("5h", 100, "2026-11-18T12:00:00Z"), window("week", 100, "2026-11-20T00:00:00Z"), window("old", 100, "2026-11-18T09:00:00Z"), window("ok", 40, "2026-11-18T13:00:00Z")];
  assert.equal(exhaustedWindow(windows, now)?.key, "week");
  const plan = planPause(unnamed, windows, now);
  assert.equal(plan.limit, "week");
  assert.equal(plan.resumeAt.getTime(), Date.parse("2026-11-20T00:00:00Z") + RESET_GRACE_MS);
});

test("with no reset known the wait is a fixed backoff, never zero", () => {
  const plan = planPause(unnamed, [], now);
  assert.equal(plan.resetAt, null);
  assert.equal(plan.resumeAt.getTime(), now.getTime() + UNKNOWN_RESET_BACKOFF_MS);
  assert.ok(MAX_AUTO_CONTINUES > 0);
});

test("an account out of credit is told apart from a window that resets by itself", () => {
  for (const text of [
    "Your credit balance is too low to access the Anthropic API",
    "429 insufficient_quota: You exceeded your current quota, please check your plan and billing details",
    "You have reached your specified API usage limits: monthly spending limit reached",
    "Insufficient credits",
  ]) {
    const hit = detectUsageLimit(text, now)!;
    assert.equal(hit.exhaustion, "credit", text);
    assert.equal(hit.limit, CREDIT_LIMIT, text);
    assert.equal(planPause(hit, [], now).exhaustion, "credit", text);
  }
  for (const text of ["You've hit your 5-hour limit", "Claude AI usage limit reached|1794916800", "You're out of extra usage · resets 3pm"]) {
    assert.equal(detectUsageLimit(text, now)?.exhaustion, "window", text);
  }
  // A window the provider named, or one the account reports exhausted, is what the run waits on.
  assert.equal(detectUsageLimit("Weekly limit reached; credit balance is too low for extra usage", now)?.exhaustion, "window");
  const reported = planPause(detectUsageLimit("insufficient_quota", now)!, [window("5h", 100, "2026-11-18T12:00:00Z")], now);
  assert.equal(reported.exhaustion, "window");
  assert.equal(reported.limit, "5h");
  assert.equal(detectUsageLimit("401 Unauthorized: credit balance is too low", now), null);
});

test("the pause wording is built from the facts and cannot contradict them", () => {
  const reset = new Date("2026-11-18T17:50:00.000Z");
  const windowPlan = { limit: "5-hour limit", exhaustion: "window" as const, resetAt: reset, resumeAt: new Date(reset.getTime() + RESET_GRACE_MS) };
  const unknown = { ...windowPlan, limit: "usage limit", resetAt: null, resumeAt: new Date(now.getTime() + UNKNOWN_RESET_BACKOFF_MS) };
  const credit = { limit: CREDIT_LIMIT, exhaustion: "credit" as const, resetAt: null, resumeAt: unknown.resumeAt };
  const base = { continues: 0, autoContinue: true, apiCredits: false };
  const table: Array<[string, PauseFacts, ReturnType<typeof pauseHold>, string]> = [
    [
      "a window on a sign-in",
      { ...base, plan: windowPlan },
      null,
      "Paused on the 5-hour limit (resets 2026-11-18 17:50 UTC). Continues automatically at 2026-11-18 17:51 UTC (continue 1 of 3).",
    ],
    [
      "a window on a run labelled API credits",
      { ...base, plan: windowPlan, apiCredits: true, continues: 1 },
      null,
      "Paused on the 5-hour limit (resets 2026-11-18 17:50 UTC). Continues automatically at 2026-11-18 17:51 UTC (continue 2 of 3).",
    ],
    [
      "a window with no reset time",
      { ...base, plan: unknown },
      null,
      "Paused on the usage limit (its reset time is not known). Continues automatically at 2026-11-18 10:30 UTC (continue 1 of 3).",
    ],
    [
      "automatic continue off",
      { ...base, plan: windowPlan, autoContinue: false, apiCredits: true },
      "off",
      "Paused on the 5-hour limit (resets 2026-11-18 17:50 UTC). Automatic continue is off for this project, so it waits for you to resume it.",
    ],
    [
      "the continue cap",
      { ...base, plan: windowPlan, continues: MAX_AUTO_CONTINUES },
      "capped",
      "Paused on the 5-hour limit (resets 2026-11-18 17:50 UTC). It was already continued 3 times, so it waits for you to resume it.",
    ],
    [
      "out of credit on an API key",
      { ...base, plan: credit, apiCredits: true },
      "credit",
      "Paused on the credit balance (it does not reset by itself). This run is billed to API credits and the account is out of credit, so it waits for you to resume it.",
    ],
    [
      "out of credit on a sign-in",
      { ...base, plan: credit },
      "credit",
      "Paused on the credit balance (it does not reset by itself). The account is out of credit, so it waits for you to resume it.",
    ],
  ];
  for (const [name, facts, hold, reason] of table) {
    assert.equal(pauseHold(facts), hold, name);
    assert.equal(pauseReason(facts), reason, name);
    if (facts.plan.exhaustion === "window") assert.doesNotMatch(reason, /API credits|out of credit/, name);
    assert.equal(/Continues automatically/.test(reason), hold === null, name);
  }
});
