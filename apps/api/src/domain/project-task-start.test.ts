import assert from "node:assert/strict";
import test from "node:test";
import { agentCapacityRefusal } from "./project-task-start";

const studio = (active: number, max = 10) => ({ runtimeId: "rt_studio", name: "Studio", max, active });

test("a start is admitted while any computer has a free agent slot", () => {
  assert.equal(agentCapacityRefusal({ computers: [studio(4)], queued: 0 }), null);
  assert.equal(agentCapacityRefusal({ computers: [studio(9)], queued: 0 }), null);
  assert.equal(
    agentCapacityRefusal({ computers: [studio(10), { runtimeId: "rt_mini", name: "Mini", max: 2, active: 1 }], queued: 0 }),
    null,
  );
});

test("queued work takes the free slots before a new start", () => {
  assert.equal(agentCapacityRefusal({ computers: [studio(8)], queued: 1 }), null);
  assert.match(String(agentCapacityRefusal({ computers: [studio(8)], queued: 2 })), /Studio runs 8 of 10 agents at once and 2 more are queued/);
});

test("with no computer connected nothing is refused; the work queues", () => {
  assert.equal(agentCapacityRefusal({ computers: [], queued: 5 }), null);
});

test("a full fleet gives one message naming every computer, its limit and when a slot frees up", () => {
  const message = String(
    agentCapacityRefusal({ computers: [studio(10), { runtimeId: "rt_mini", name: "Mini", max: 2, active: 2 }], queued: 0 }),
  );
  assert.equal(
    message,
    "Every agent slot is in use: Studio runs 10 of 10, Mini runs 2 of 2 agents at once. " +
      "Harness accounts are not the limit. " +
      "A slot frees up as soon as running work finishes; start this work then, or raise Agents at once in Settings → Computers.",
  );
  assert.doesNotMatch(message, /project worker limit/i);
});
