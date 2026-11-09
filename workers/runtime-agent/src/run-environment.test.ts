import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { runHarness } from "./adapters/shared";
import type { AdapterContext } from "./adapters/types";
import { releaseRunEnvironment, reservedRunPorts, runEnvironment } from "./run-environment";

const GIT_ENV = {
  ...process.env,
  GIT_AUTHOR_NAME: "test",
  GIT_AUTHOR_EMAIL: "test@localhost",
  GIT_COMMITTER_NAME: "test",
  GIT_COMMITTER_EMAIL: "test@localhost",
};

function repo(): string {
  const dir = mkdtempSync(path.join(tmpdir(), "autopilot-env-"));
  const git = (...args: string[]) => execFileSync("git", args, { cwd: dir, env: GIT_ENV, stdio: "pipe" });
  git("init", "-q", "-b", "main", ".");
  return dir;
}

function context(worktree: string, runId = "run_ports"): AdapterContext {
  return {
    runId,
    workstreamId: "ws_ports",
    worktree,
    tools: null,
    resumeSessionId: null,
    profile: null,
    branch: "agent/test",
    baseBranch: "main",
    workstreamBranch: "agent/test",
    model: "test",
    task: { title: "Port isolation", objective: "Keep runs apart.", risk: "low" },
    emit: () => undefined,
    signal: new AbortController().signal,
    log: () => undefined,
  };
}

function canBind(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const server = createServer();
    server.once("error", () => resolve(false));
    server.listen({ port, host: "127.0.0.1", exclusive: true }, () => server.close(() => resolve(true)));
  });
}

async function waitForGone(pid: number, timeoutMs = 5_000): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      process.kill(pid, 0);
    } catch {
      return true;
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  return false;
}

test("a run gets its own data dir, temp dir and free port pair", async () => {
  const worktree = repo();
  const ctx = context(worktree, "run_scoped_env");

  const env = await runEnvironment(ctx);
  const gitDir = execFileSync("git", ["rev-parse", "--absolute-git-dir"], {
    cwd: worktree,
    env: GIT_ENV,
    encoding: "utf8",
  }).trim();

  assert.equal(env.AUTOPILOT_RUN_ID, "run_scoped_env");
  assert.equal(env.AUTOPILOT_WORKSTREAM_ID, "ws_ports");
  assert.equal(env.AUTOPILOT_ISOLATED_RUN, "1");
  assert.equal(env.DATA_DIR, path.join(gitDir, "autopilot", "agent", "data"));
  assert.equal(env.TMPDIR, path.join(gitDir, "autopilot", "agent", "tmp"));
  assert.equal(existsSync(env.DATA_DIR), true);
  assert.equal(existsSync(env.TMPDIR), true);

  assert.notEqual(env.PORT, "3001", "the machine default is not inherited");
  assert.notEqual(env.WEB_PORT, "5180", "the machine default is not inherited");
  assert.equal(env.AUTOPILOT_API_PORT, env.PORT);
  assert.equal(env.AUTOPILOT_WEB_PORT, env.WEB_PORT);
  assert.equal(env.API_TARGET, `http://127.0.0.1:${env.PORT}`);
  assert.equal(await canBind(Number(env.PORT)), true, "the allocator hands out a bindable port");
  assert.equal(await canBind(Number(env.WEB_PORT)), true, "the pair's second port is bindable too");

  assert.deepEqual(reservedRunPorts(), [Number(env.PORT), Number(env.WEB_PORT)].sort((a, b) => a - b));
  releaseRunEnvironment(ctx.runId);
  assert.deepEqual(reservedRunPorts(), []);
});

test("concurrent runs never share a reserved port pair", async () => {
  const a = context(repo(), "run_a");
  const b = context(repo(), "run_b");

  const [left, right] = await Promise.all([runEnvironment(a), runEnvironment(b)]);
  assert.notEqual(left.PORT, right.PORT);
  assert.notEqual(left.WEB_PORT, right.WEB_PORT);

  releaseRunEnvironment(a.runId);
  releaseRunEnvironment(b.runId);
});

test(
  "runHarness injects the scoped environment and reaps background descendants",
  { skip: process.platform === "win32" },
  async () => {
    const worktree = repo();
    const pidFile = path.join(worktree, "child.pid");
    const ctx = context(worktree, "run_process_cleanup");
    const env = await runEnvironment(ctx);

    const script = [
      "const { spawn } = require('node:child_process');",
      "const fs = require('node:fs');",
      "const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'inherit' });",
      "fs.writeFileSync(process.argv[1], String(child.pid));",
      "console.log(JSON.stringify({ port: process.env.PORT, data: process.env.DATA_DIR }));",
      "process.exit(0);",
    ].join("\n");

    const lines: string[] = [];
    const started = Date.now();
    const result = await runHarness({
      binary: process.execPath,
      args: ["-e", script, pidFile],
      cwd: worktree,
      env: { ...process.env },
      signal: new AbortController().signal,
      onLine: (line) => lines.push(line),
      ctx,
    });

    assert.equal(result.code, 0);
    assert.ok(Date.now() - started < 5_000, "a background process holding stdout must not hang the run");
    const reported = JSON.parse(lines.at(-1) as string);
    assert.equal(reported.port, env.PORT);
    assert.equal(reported.data, env.DATA_DIR);

    const childPid = Number(readFileSync(pidFile, "utf8"));
    assert.equal(await waitForGone(childPid), true, "the run's process group was reaped");
    assert.deepEqual(reservedRunPorts(), [], "ports are released when the harness finishes");
  },
);
