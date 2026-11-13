import assert from "node:assert/strict";
import test from "node:test";
import { mergeReportedUsage, reportableUsage, reportedUsageFromEvent } from "./usage-events";

test("Claude's result event supplies tokens and the reported cost", () => {
  const usage = reportedUsageFromEvent({
    type: "result",
    subtype: "success",
    usage: {
      input_tokens: 12,
      cache_creation_input_tokens: 30,
      cache_read_input_tokens: 100,
      output_tokens: 7,
    },
    total_cost_usd: 0.0123,
    duration_ms: 4321,
  });
  assert.deepEqual(usage, {
    inputTokens: 142,
    outputTokens: 7,
    costUsd: 0.0123,
    durationMs: 4321,
  });
});

test("Codex's turn completion is read from the same vocabulary", () => {
  const usage = reportedUsageFromEvent({
    type: "turn.completed",
    usage: { input_tokens: "120", output_tokens: 40, cached_input_tokens: 20 },
  });
  assert.equal(usage?.inputTokens, 120, "numeric strings are accepted");
  assert.equal(usage?.outputTokens, 40);
  assert.equal(usage?.costUsd, null);
});

test("events with no consumption are ignored", () => {
  assert.equal(reportedUsageFromEvent({ type: "agent.message", text: "hello" }), null);
  assert.equal(reportedUsageFromEvent({ type: "usage", input_tokens: -1 }), null);
  assert.equal(reportedUsageFromEvent({ type: "usage", input_tokens: "not a number" }), null);
  assert.equal(reportedUsageFromEvent("not an object"), null);
});

test("a later complete reading replaces partial per-message readings", () => {
  const first = reportedUsageFromEvent({ usage: { output_tokens: 3 } })!;
  const second = reportedUsageFromEvent({ usage: { input_tokens: 40, output_tokens: 9 } })!;
  const merged = mergeReportedUsage(first, second);
  assert.equal(merged.inputTokens, 40);
  assert.equal(merged.outputTokens, 9);
});

test("finishing adds the measured duration and names an unmeasured run", () => {
  assert.deepEqual(reportableUsage({ inputTokens: 5, outputTokens: 2 }, 1234), {
    inputTokens: 5,
    outputTokens: 2,
    durationMs: 1234,
    detail: null,
  });
  assert.deepEqual(reportableUsage({}, 999), {
    durationMs: 999,
    detail: "This harness did not report token usage or cost for this run.",
  });
  assert.equal(
    reportableUsage({ inputTokens: 5 }, 1).detail,
    null,
    "a harness that reported tokens needs no unavailable note",
  );
});
