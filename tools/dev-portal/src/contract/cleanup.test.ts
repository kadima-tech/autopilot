import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";

const START_LIMIT_MS = 600_000;
const holder = [process.execPath, "--import", "tsx", fileURLToPath(new URL("./hold-api.ts", import.meta.url))];

function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function eventually(what: string, limitMs: number, holds: () => boolean): Promise<void> {
  const deadline = Date.now() + limitMs;
  while (!holds()) {
    assert.ok(Date.now() < deadline, what);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

function pidIn(file: string): number {
  return Number(readFileSync(file, "utf8").split(/\s/)[0]);
}

async function nothingOutlives(t: TestContext, command: string[]): Promise<void> {
  const dir = mkdtempSync(path.join(os.tmpdir(), "autopilot-cleanup-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ready = path.join(dir, "ready");
  const [program, ...args] = [...command, ready];
  const held: ChildProcess = spawn(program!, args, { stdio: "ignore", env: { ...process.env, NODE_TEST_CONTEXT: "child" } });
  t.after(() => held.kill("SIGKILL"));
  await eventually("the server never started", START_LIMIT_MS, () => {
    assert.equal(held.exitCode, null, "the process that holds the server ended");
    return existsSync(ready);
  });
  const dataDir = readFileSync(ready, "utf8");
  const processes = { "autopilot-server": pidIn(path.join(dataDir, "autopilot.lock")), Postgres: pidIn(path.join(dataDir, "pgdata-native/postmaster.pid")) };
  for (const pid of Object.values(processes)) assert.ok(isAlive(pid));

  held.kill("SIGKILL");
  for (const [name, pid] of Object.entries(processes)) await eventually(`${name} ${pid} outlived its test`, 15_000, () => !isAlive(pid));
  await eventually(`${path.dirname(dataDir)} was left behind`, 10_000, () => !existsSync(path.dirname(dataDir)));
}

test("a killed test takes its server and database with it", (t) => nothingOutlives(t, holder));

test("a killed test runner ends its tests, their servers and databases", (t) => nothingOutlives(t, ["/bin/sh", "-c", '"$0" "$@"; exit', ...holder]));
