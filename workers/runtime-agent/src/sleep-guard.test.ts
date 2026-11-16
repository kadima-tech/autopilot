import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { test } from "node:test";
import type { ChildProcess } from "node:child_process";
import { createSleepGuard, inhibitorCommand } from "./sleep-guard.js";

function fake() {
  const spawned: { args: string[]; killed: boolean; proc: ChildProcess }[] = [];
  const spawner = (_c: string, args: string[]) => {
    const proc = new EventEmitter() as ChildProcess;
    const entry = { args, killed: false, proc };
    proc.kill = () => {
      entry.killed = true;
      return true;
    };
    spawned.push(entry);
    return proc;
  };
  return { spawned, spawner };
}

test("holds one inhibitor while runs are active and releases at zero", () => {
  const { spawned, spawner } = fake();
  const guard = createSleepGuard({ platform: "darwin", pid: 42, spawner });
  guard.update(1);
  guard.update(2);
  assert.equal(spawned.length, 1);
  assert.deepEqual(spawned[0]!.args, ["-i", "-w", "42"]);
  assert.equal(guard.held, true);
  guard.update(0);
  assert.equal(spawned[0]!.killed, true);
  assert.equal(guard.held, false);
});

test("respawns after the inhibitor exits unexpectedly", () => {
  const { spawned, spawner } = fake();
  const guard = createSleepGuard({ platform: "darwin", pid: 1, spawner });
  guard.update(1);
  spawned[0]!.proc.emit("exit");
  guard.update(1);
  assert.equal(spawned.length, 2);
});

test("is a no-op on unsupported platforms", () => {
  const { spawned, spawner } = fake();
  const guard = createSleepGuard({ platform: "win32", spawner });
  guard.update(1);
  assert.equal(spawned.length, 0);
  assert.equal(inhibitorCommand("win32", 1), null);
});
