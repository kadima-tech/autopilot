import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_HARNESS_IDLE_MS,
  DEFAULT_HARNESS_MAX_MS,
  harnessLimits,
  harnessWatchdog,
  streamProcess,
  timeoutMessage,
} from "./harness-process";
import { APPROVAL_WAIT_MS } from "./tools";

const node = process.execPath;
const run = (script: string, limits: { idleMs: number; maxMs: number }, signal = new AbortController().signal) => {
  const lines: string[] = [];
  const result = streamProcess(node, ["-e", script], { cwd: process.cwd(), env: process.env, signal, limits, onLine: (line) => lines.push(line) });
  return result.then((value) => ({ ...value, lines }));
};

test("limits default to a silence window and a long total, and read the environment", () => {
  assert.deepEqual(harnessLimits({}, {}), { idleMs: DEFAULT_HARNESS_IDLE_MS, maxMs: DEFAULT_HARNESS_MAX_MS });
  assert.ok(DEFAULT_HARNESS_IDLE_MS > APPROVAL_WAIT_MS, "a run waiting on an approval is not stopped as idle");
  assert.ok(DEFAULT_HARNESS_MAX_MS >= 4 * 60 * 60_000, "a long job is not cut off by age");
  assert.deepEqual(
    harnessLimits({}, { AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS: "1000", AUTOPILOT_HARNESS_TIMEOUT_MS: "5000" }),
    { idleMs: 1000, maxMs: 5000 },
  );
  assert.deepEqual(harnessLimits({}, { AUTOPILOT_HARNESS_TIMEOUT_MS: "nope" }).maxMs, DEFAULT_HARNESS_MAX_MS);
  assert.deepEqual(harnessLimits({ idleMs: 7 }, { AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS: "1000" }).idleMs, 7);
});

test("a process that keeps producing output outlives the idle window", async () => {
  // Prints every 50ms for ~600ms: four times longer than the 150ms idle window.
  const script = "let n=0;const t=setInterval(()=>{console.log('tick '+n);if(++n===12){clearInterval(t)}},50)";
  const result = await run(script, { idleMs: 150, maxMs: 10_000 });
  assert.equal(result.timeout, null);
  assert.equal(result.code, 0);
  assert.equal(result.lines.length, 12);
});

test("a silent process is stopped as idle", async () => {
  const result = await run("console.log('start');setTimeout(()=>{},10000)", { idleMs: 200, maxMs: 10_000 });
  assert.equal(result.timeout, "idle");
  assert.deepEqual(result.lines, ["start"]);
});

test("a busy process is still stopped at the total", async () => {
  const result = await run("setInterval(()=>console.log('tick'),20)", { idleMs: 1_000, maxMs: 300 });
  assert.equal(result.timeout, "max");
});

test("a process that ignores SIGTERM is killed", { timeout: 20_000 }, async () => {
  const started = Date.now();
  const result = await run("process.on('SIGTERM',()=>{});setInterval(()=>{},1000)", { idleMs: 100, maxMs: 10_000 });
  assert.equal(result.timeout, "idle");
  assert.ok(Date.now() - started < 15_000);
});

test("cancelling is reported as aborted, not as a timeout", async () => {
  const controller = new AbortController();
  const pending = run("setInterval(()=>{},1000)", { idleMs: 10_000, maxMs: 10_000 }, controller.signal);
  setTimeout(() => controller.abort(), 100);
  const result = await pending;
  assert.equal(result.aborted, true);
  assert.equal(result.timeout, null);
});

test("the watchdog fires once and not after it is stopped", async () => {
  const fired: string[] = [];
  const stopped = harnessWatchdog({ idleMs: 20, maxMs: 1000 }, (t) => fired.push(`stopped:${t}`));
  stopped.stop();
  const live = harnessWatchdog({ idleMs: 20, maxMs: 1000 }, (t) => fired.push(t));
  await new Promise((resolve) => setTimeout(resolve, 80));
  live.touch();
  live.stop();
  assert.deepEqual(fired, ["idle"]);
});

test("the timeout message names the limit that was hit", () => {
  const limits = { idleMs: 30 * 60_000, maxMs: 8 * 60 * 60_000 };
  assert.equal(
    timeoutMessage("claude", "idle", limits),
    "claude stopped after 30 minutes without any output (AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS)",
  );
  assert.equal(timeoutMessage("codex", "max", limits), "codex stopped after running for 8 hours (AUTOPILOT_HARNESS_TIMEOUT_MS)");
});
