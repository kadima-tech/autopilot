import assert from "node:assert/strict";
import test from "node:test";
import { REPOSITORY_STALE_AFTER_MS, readingFreshness } from "./repository-freshness";

type Row = Record<string, any>;

test("a reading not confirmed within the stale window is stale", () => {
  const now = Date.parse("2026-11-30T12:00:00Z");
  const at = (ms: number) => new Date(now - ms).toISOString();
  assert.equal(readingFreshness({ checked_at: at(60_000), attempted_at: at(60_000) }, now).stale, false);
  assert.equal(readingFreshness({ checked_at: at(REPOSITORY_STALE_AFTER_MS + 1), attempted_at: at(1000) }, now).stale, true);
  assert.equal(readingFreshness(null, now).stale, true, "never read is not fresh");
});
