import assert from "node:assert/strict";
import test from "node:test";
import {
  parseCommand,
  reorderProjectTaskIds,
} from "@autopilot/contracts";

test("a dragged card can be placed before, after or at the end of a column", () => {
  const column = ["a", "b", "c"];

  assert.deepEqual(reorderProjectTaskIds(column, "c", "a"), ["c", "a", "b"]);
  assert.deepEqual(reorderProjectTaskIds(column, "a", null, "c"), ["b", "c", "a"]);
  assert.deepEqual(reorderProjectTaskIds(column, "a"), ["b", "c", "a"]);
});

test("reordering does not depend on the card already being in the list", () => {
  // Moving between columns means the card is not in the destination list yet.
  assert.deepEqual(reorderProjectTaskIds(["a", "b"], "moved", "b"), ["a", "moved", "b"]);
});

test("an unknown neighbour appends instead of dropping the card", () => {
  assert.deepEqual(reorderProjectTaskIds(["a", "b"], "moved", "missing"), ["a", "b", "moved"]);
});

test("the projectTask.reorder contract requires a complete destination order", () => {
  const parsed = parseCommand({
    type: "projectTask.reorder",
    payload: { taskId: "ptask_1", status: "in_progress", taskIds: ["ptask_1", "ptask_2"] },
  });

  assert.equal(parsed.type, "projectTask.reorder");
  if (parsed.type !== "projectTask.reorder") return;
  assert.equal(parsed.payload.status, "in_progress");
  assert.deepEqual(parsed.payload.taskIds, ["ptask_1", "ptask_2"]);
});

test("creating a planning task defaults to backlog", () => {
  const parsed = parseCommand({
    type: "projectTask.create",
    payload: { projectId: "proj_1", title: "Ship onboarding" },
  });

  assert.equal(parsed.type, "projectTask.create");
  if (parsed.type !== "projectTask.create") return;
  assert.equal(parsed.payload.status, "backlog");
  assert.equal(parsed.payload.objective, "");
});

test("a worker task can be linked to a planning task", () => {
  const parsed = parseCommand({
    type: "task.create",
    payload: {
      projectId: "proj_1",
      title: "Ship onboarding",
      projectTaskId: "ptask_1",
    },
  });

  assert.equal(parsed.type, "task.create");
  if (parsed.type !== "task.create") return;
  assert.equal(parsed.payload.projectTaskId, "ptask_1");
});

test("an older worker task without a planning link still parses", () => {
  const parsed = parseCommand({
    type: "task.create",
    payload: { projectId: "proj_1", title: "Ship onboarding" },
  });

  assert.equal(parsed.type, "task.create");
  if (parsed.type !== "task.create") return;
  assert.equal(parsed.payload.projectTaskId, undefined);
});

test("unknown board statuses are rejected at the command boundary", () => {
  assert.throws(() =>
    parseCommand({
      type: "projectTask.reorder",
      payload: { taskId: "ptask_1", status: "doing", taskIds: ["ptask_1"] },
    }),
  );
});
