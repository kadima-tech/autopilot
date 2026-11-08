import assert from "node:assert/strict";
import test from "node:test";
import type { StoredEvent } from "@autopilot/contracts";
import { parseCommand, parseEvent } from "@autopilot/contracts";
import { project } from "./projector";

function event(seq: number, type: string, payload: Record<string, unknown> = {}): StoredEvent {
  return {
    seq,
    workstreamId: "ws_test",
    runId: null,
    type,
    payload,
    actorId: "test",
    createdAt: "2026-11-08T10:00:00.000Z",
  };
}

const queued = event(1, "run.queued", {
  runId: "run_test",
  taskId: "task_test",
  attempt: 1,
  adapter: "scripted",
  model: "scripted/deterministic",
});

test("archive events toggle the projected archived flag", () => {
  const archived = project([queued, event(2, "workstream.archived", { reason: "done with it" })]);
  assert.equal(archived.archived, true);
  assert.equal(archived.archivedChanged, true);
  // Archiving is visibility only: the run state is untouched.
  assert.equal(archived.status, "queued");

  const restored = project([
    queued,
    event(2, "workstream.archived", { reason: "done with it" }),
    event(3, "workstream.unarchived", { reason: "need it again" }),
  ]);
  assert.equal(restored.archived, false);
});

test("a workstream is not archived by default", () => {
  const projection = project([queued]);
  assert.equal(projection.archived, false);
  // No archive decision in the log: a rebuild must leave the stored flag alone.
  assert.equal(projection.archivedChanged, false);
});

test("archive commands and events are part of the contract", () => {
  assert.deepEqual(parseCommand({ type: "workstream.archive", payload: { workstreamId: "ws_1" } }), {
    type: "workstream.archive",
    payload: { workstreamId: "ws_1" },
  });
  assert.deepEqual(parseCommand({ type: "workstream.unarchive", payload: { workstreamId: "ws_1" } }), {
    type: "workstream.unarchive",
    payload: { workstreamId: "ws_1" },
  });
  assert.deepEqual(parseEvent({ type: "workstream.archived", payload: {} }), {
    type: "workstream.archived",
    payload: {},
  });
});
