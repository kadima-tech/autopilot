import assert from "node:assert/strict";
import test from "node:test";
import { withKeyedLock } from "./keyed-lock";

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

test("tasks for one key run one after another, and the one that queues is told", async () => {
  const gate = deferred();
  const order: string[] = [];
  const first = withKeyedLock(
    "repo",
    async () => {
      order.push("first starts");
      await gate.promise;
      order.push("first ends");
    },
    () => order.push("first waits"),
  );
  const second = withKeyedLock(
    "repo",
    async () => {
      order.push("second starts");
      return "done";
    },
    () => order.push("second waits"),
  );
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(order, ["first starts", "second waits"]);
  gate.resolve();
  assert.equal(await second, "done");
  await first;
  assert.deepEqual(order, ["first starts", "second waits", "first ends", "second starts"]);
});

test("tasks for different keys overlap", async () => {
  const gate = deferred();
  const started: string[] = [];
  const hold = (name: string) => async () => {
    started.push(name);
    await gate.promise;
  };
  const both = Promise.all([withKeyedLock("repo-a", hold("a")), withKeyedLock("repo-b", hold("b"))]);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, ["a", "b"]);
  gate.resolve();
  await both;
});

test("a task that fails releases the key", async () => {
  const waits: string[] = [];
  const failed = withKeyedLock("repo", async () => {
    throw new Error("fetch failed");
  });
  const next = withKeyedLock("repo", async () => "ran", () => waits.push("next"));
  await assert.rejects(failed, /fetch failed/);
  assert.equal(await next, "ran");
  assert.deepEqual(waits, ["next"]);
  assert.equal(await withKeyedLock("repo", async () => "free", () => waits.push("later")), "free");
  assert.deepEqual(waits, ["next"]);
});
