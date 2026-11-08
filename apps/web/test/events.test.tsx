import assert from "node:assert/strict";
import test from "node:test";
import type { StoredEvent } from "@autopilot/contracts";
import { mergeWorkstreamEvents } from "../src/lib/events";

function event(seq: number, workstreamId: string | null, payload: Record<string, unknown> = {}): StoredEvent {
  return {
    seq,
    workstreamId,
    runId: null,
    type: "run.progress",
    payload,
    actorId: "system",
    createdAt: new Date(1_700_000_000_000 + seq * 1000).toISOString(),
  };
}

test("an older workstream's fetched history is shown even when the live tail has moved on", () => {
  // The live log is a global tail: only recent events for other workstreams.
  const live = [event(9_001, "ws_other"), event(9_002, "ws_other")];
  const history = [event(1, "ws_quiet"), event(2, "ws_quiet"), event(3, "ws_quiet")];

  const merged = mergeWorkstreamEvents(history, live, "ws_quiet");

  assert.deepEqual(
    merged.map((e) => e.seq),
    [1, 2, 3],
    "history for the selected workstream survives a live tail that no longer contains it",
  );
});

test("live and history are combined once, in seq order, for one workstream only", () => {
  const history = [event(10, "ws_a"), event(11, "ws_a")];
  const live = [event(11, "ws_a"), event(12, "ws_a"), event(13, "ws_b")];

  const merged = mergeWorkstreamEvents(history, live, "ws_a");

  assert.deepEqual(merged.map((e) => e.seq), [10, 11, 12]);
});

test("the live copy wins when both contain the same seq", () => {
  const history = [event(5, "ws_a", { message: "stale" })];
  const live = [event(5, "ws_a", { message: "fresh" })];

  const [only] = mergeWorkstreamEvents(history, live, "ws_a");

  assert.equal((only.payload as { message: string }).message, "fresh");
});

test("no selection means no events", () => {
  assert.deepEqual(mergeWorkstreamEvents([event(1, "ws_a")], [event(2, "ws_a")], null), []);
});
