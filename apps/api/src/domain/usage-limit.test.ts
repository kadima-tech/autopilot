import assert from "node:assert/strict";
import test from "node:test";
import type { HarnessUsageWindow } from "@autopilot/contracts";
import { detectUsageLimit, exhaustedWindow, MAX_AUTO_CONTINUES, planPause, RESET_GRACE_MS, UNKNOWN_RESET_BACKOFF_MS } from "./usage-limit";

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
  const plan = planPause({ limit: null, resetsAt: null }, windows, now);
  assert.equal(plan.limit, "week");
  assert.equal(plan.resumeAt.getTime(), Date.parse("2026-11-20T00:00:00Z") + RESET_GRACE_MS);
});

test("with no reset known the wait is a fixed backoff, never zero", () => {
  const plan = planPause({ limit: null, resetsAt: null }, [], now);
  assert.equal(plan.resetAt, null);
  assert.equal(plan.resumeAt.getTime(), now.getTime() + UNKNOWN_RESET_BACKOFF_MS);
  assert.ok(MAX_AUTO_CONTINUES > 0);
});
