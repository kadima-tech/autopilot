import assert from "node:assert/strict";
import test from "node:test";
import type { StoredEvent } from "@autopilot/contracts";
import {
  ACTIVITY_WINDOW_STEP,
  MAX_VISIBLE_ACTIVITY,
  hiddenActivityCount,
  tailWindow,
} from "../src/lib/activityWindow";
import {
  EventLog,
  MAX_CACHED_PROJECT_TASKS,
  cacheProjectTask,
  MAX_LIVE_EVENT_BYTES,
  MAX_LIVE_EVENTS,
  eventByteSize,
} from "../src/lib/store";

function event(seq: number, text = "small"): StoredEvent {
  return {
    seq,
    workstreamId: "ws_a",
    runId: null,
    type: "tool.call",
    payload: { runId: "run_1", name: "bash", args: {}, ok: true, output: text },
    actorId: "worker",
    createdAt: new Date(1_700_000_000_000 + seq * 1000).toISOString(),
  };
}

test("the live tail keeps the newest events when the byte budget is exceeded", () => {
  const log = new EventLog();
  const chunk = "x".repeat(Math.floor(MAX_LIVE_EVENT_BYTES / 3));
  for (let seq = 1; seq <= 6; seq += 1) log.append(event(seq, chunk));

  const stats = log.stats();
  assert.equal(stats.events, 2, "only the newest events fit in the budget");
  assert.ok(stats.bytes <= MAX_LIVE_EVENT_BYTES);
  assert.deepEqual(
    log.getSnapshot().map((item) => item.seq),
    [5, 6],
  );
});

test("the live tail still has a hard event-count ceiling", () => {
  const log = new EventLog();
  for (let seq = 1; seq <= MAX_LIVE_EVENTS + 5; seq += 1) log.append(event(seq));

  const stats = log.stats();
  assert.equal(stats.events, MAX_LIVE_EVENTS);
  assert.equal(log.getSnapshot().at(-1)?.seq, MAX_LIVE_EVENTS + 5);
  assert.ok(stats.bytes <= MAX_LIVE_EVENT_BYTES);
});

test("an event is measured by its serialized size, not its field count", () => {
  assert.ok(eventByteSize(event(1, "x".repeat(10_000))) > 10_000);
});

test("the activity window renders the newest rows and reports the hidden ones", () => {
  const items = Array.from({ length: 10 }, (_, index) => index);
  assert.deepEqual(tailWindow(items, 3), [7, 8, 9]);
  assert.equal(tailWindow(items, 20), items, "a short list is not copied");
  assert.equal(hiddenActivityCount(10, 3), 7);
  assert.equal(hiddenActivityCount(3, 10), 0);
  assert.equal(MAX_VISIBLE_ACTIVITY, 600);
  assert.equal(ACTIVITY_WINDOW_STEP, 300);
});

test("the full-task cache keeps only the newest bodies", () => {
  let cache: Record<string, unknown> | undefined;
  for (let index = 0; index < MAX_CACHED_PROJECT_TASKS + 5; index += 1) {
    cache = cacheProjectTask(cache as never, `ptask_${index}`, { id: `ptask_${index}` } as never);
  }
  const keys = Object.keys(cache ?? {});
  assert.equal(keys.length, MAX_CACHED_PROJECT_TASKS);
  assert.ok(cache?.[`ptask_${MAX_CACHED_PROJECT_TASKS + 4}`]);
  assert.equal(cache?.ptask_0, undefined);
});
