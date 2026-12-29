import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { closeSync, existsSync, mkdtempSync, openSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import { builtServer } from "./harness";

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

async function eventually(what: string | (() => string), limitMs: number, holds: () => boolean): Promise<void> {
  const deadline = Date.now() + limitMs;
  while (!holds()) {
    if (Date.now() >= deadline) assert.fail(typeof what === "string" ? what : what());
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
  const said = path.join(dir, "said");
  const [program, ...args] = [...command, ready];
  const env = { ...process.env, NODE_TEST_CONTEXT: "child", AUTOPILOT_SERVER_BIN: builtServer() };
  const output = openSync(said, "w");
  const held: ChildProcess = spawn(program!, args, { stdio: ["ignore", output, output], env });
  closeSync(output);
  t.after(() => held.kill("SIGKILL"));
  const withOutput = (what: string) => `${what}; it said:\n${readFileSync(said, "utf8")}`;
  await eventually(() => withOutput("the server never started"), START_LIMIT_MS, () => {
    const ended = held.exitCode ?? held.signalCode;
    if (ended !== null) assert.fail(withOutput(`the process that holds the server ended with ${ended}`));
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
