import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer, type IncomingMessage } from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { LeaseChat } from "@autopilot/contracts";
import type { AdapterContext } from "./adapters/types";
import { agentToolEnv, toolchainPath } from "./tools";

interface Received {
  url: string;
  authorization: string | undefined;
  body: any;
}

/** A control plane that records every tool call and answers ok. */
async function controlPlane(t: { after(fn: () => Promise<void>): void }) {
  const received: Received[] = [];
  const server = createServer((req: IncomingMessage, res) => {
    let text = "";
    req.on("data", (part) => (text += part));
    req.on("end", () => {
      received.push({ url: req.url ?? "", authorization: req.headers.authorization, body: JSON.parse(text) });
      res.setHeader("content-type", "application/json");
      res.end(JSON.stringify({ ok: true, result: { message: `recorded ${req.url}` } }));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise<void>((resolve) => server.close(() => resolve())));
  return { base: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, received };
}

async function shim(
  t: { after(fn: () => Promise<void>): void },
  toolGrants: LeaseChat["toolGrants"],
  approvalUrl?: string,
) {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-shim-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const ctx = {
    runId: "run_1",
    workspaceKind: "scratch",
    worktree: dir,
    tools: { openChangeUrl: null, imageUrl: "", token: "run-token", ...(approvalUrl ? { approvalUrl } : {}) },
    toolGrants,
  } as unknown as AdapterContext;
  const env = await agentToolEnv(ctx);
  const script = path.join(env.PATH!.split(path.delimiter)[0]!, "autopilot.cjs");
  // Only PATH is passed on: the shim must work from its config file when a harness scrubs the env.
  const call = (...args: string[]) => callWithInput("", ...args);
  const callWithInput = (input: string, ...args: string[]) =>
    new Promise<{ code: number; stdout: string; stderr: string }>((resolve) => {
      const child = execFile(process.execPath, [script, ...args], { cwd: dir, env: { PATH: process.env.PATH } }, (err, stdout, stderr) => {
        resolve({ code: err ? Number((err as { code?: number }).code ?? 1) : 0, stdout, stderr });
      });
      child.stdin?.end(input);
    });
  return { dir, env, call, callWithInput, ctx };
}

/** An approval endpoint that answers `pending` and then each queued decision in turn. */
async function approvalPlane(t: { after(fn: () => Promise<void>): void }, decisions: string[]) {
  const requests: { method: string; url: string; body: string }[] = [];
  const server = createServer((req, res) => {
    let text = "";
    req.on("data", (part) => (text += part));
    req.on("end", () => {
      requests.push({ method: req.method ?? "", url: req.url ?? "", body: text });
      const decision = req.method === "POST" ? "pending" : (decisions.shift() ?? "pending");
      res.setHeader("content-type", "application/json");
      res.end(JSON.stringify({ ok: true, result: { decision, approvalId: "apv_1", note: "not now" } }));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise<void>((resolve) => server.close(() => resolve())));
  return { url: `http://127.0.0.1:${(server.address() as AddressInfo).port}/approval`, requests };
}

const hookEvent = JSON.stringify({ hook_event_name: "PreToolUse", tool_name: "Bash", tool_input: { command: "pnpm install" } });
const hookDecision = (stdout: string) => JSON.parse(stdout).hookSpecificOutput;

test("the approval hook waits for the user's decision and returns it to Claude", async (t) => {
  const plane = await approvalPlane(t, ["pending", "allow"]);
  const { callWithInput } = await shim(t, [], plane.url);

  const result = await callWithInput(hookEvent, "approval", "hook");
  assert.equal(result.code, 0, result.stderr);
  assert.deepEqual(hookDecision(result.stdout), {
    hookEventName: "PreToolUse",
    permissionDecision: "allow",
    permissionDecisionReason: "Approved in Autopilot.",
  });
  assert.deepEqual(
    plane.requests.map((entry) => [entry.method, entry.url]),
    [["POST", "/approval"], ["GET", "/approval/apv_1"], ["GET", "/approval/apv_1"]],
  );
  assert.deepEqual(JSON.parse(plane.requests[0]!.body), { tool: "Bash", input: { command: "pnpm install" } });
});

test("a denied approval tells the model not to retry", async (t) => {
  const plane = await approvalPlane(t, ["deny"]);
  const { callWithInput } = await shim(t, [], plane.url);

  const decision = hookDecision((await callWithInput(hookEvent, "approval", "hook")).stdout);
  assert.equal(decision.permissionDecision, "deny");
  assert.match(decision.permissionDecisionReason, /denied this in Autopilot\. not now Do not retry/);
});

test("a verb the lease did not grant is refused before anything is sent", async (t) => {
  const cp = await controlPlane(t);
  const { call } = await shim(t, [{ id: "image.add", url: `${cp.base}/image` }]);

  for (const args of [["pr", "open", "--title", "Change"], ["open-pr", "--title", "Change"], ["open_pull_request", "--title", "Change"]]) {
    const refused = await call(...args);
    assert.equal(refused.code, 2, args.join(" "));
    assert.match(refused.stderr, /autopilot: this command is not available on this run/);
  }
  const planning = await call("planning", "context");
  assert.equal(planning.code, 2);
  assert.match(planning.stderr, /autopilot: planning context is not available on this run/);
  assert.deepEqual(cp.received, []);
});

test("granted verbs and their aliases post to the granted URL with the run token", async (t) => {
  const cp = await controlPlane(t);
  const { dir, call } = await shim(t, [
    { id: "pr.open", url: `${cp.base}/pr` },
    { id: "image.add", url: `${cp.base}/image` },
  ]);
  await writeFile(path.join(dir, "shot.png"), "png-bytes");

  assert.equal((await call("pr", "open", "--title", "Add retries", "--body", "Why")).code, 0);
  assert.equal((await call("open-pr", "--title", "Alias")).code, 0);
  assert.equal((await call("image", "add", "shot.png", "--caption", "After")).code, 0);
  assert.equal((await call("screenshot", "shot.png")).code, 0);

  assert.deepEqual(
    cp.received.map((entry) => [entry.url, entry.authorization]),
    [
      ["/pr", "Bearer run-token"],
      ["/pr", "Bearer run-token"],
      ["/image", "Bearer run-token"],
      ["/image", "Bearer run-token"],
    ],
  );
  assert.deepEqual(cp.received[0]!.body, { title: "Add retries", body: "Why", draft: false });
  assert.equal(cp.received[2]!.body.caption, "After");
});

test("image unavailable reports why no screenshot was captured, and needs a reason", async (t) => {
  const cp = await controlPlane(t);
  const { call } = await shim(t, [{ id: "image.add", url: `${cp.base}/image` }]);

  const missing = await call("image", "unavailable");
  assert.equal(missing.code, 2);
  assert.match(missing.stderr, /image unavailable needs --reason/);

  const ok = await call("image", "unavailable", "--reason", "no display in the sandbox");
  assert.equal(ok.code, 0, ok.stderr);
  assert.deepEqual(
    cp.received.map((entry) => [entry.url, entry.body]),
    [["/image", { unavailable: "no display in the sandbox" }]],
  );
});

test("a breakout's planning grants refuse plan and refine but serve the rest", async (t) => {
  const cp = await controlPlane(t);
  const url = `${cp.base}/planning`;
  const { call } = await shim(t, (["context", "focus", "action", "note"] as const).map((tool) => ({ id: `planning.${tool}` as const, url })));

  for (const tool of ["plan", "refine"]) {
    const refused = await call("planning", tool, "--input", "{}");
    assert.equal(refused.code, 2);
    assert.match(refused.stderr, new RegExp(`planning ${tool} is not available on this run`));
  }
  const ok = await call("planning", "note", "--input", JSON.stringify({ operation: "create", notes: [] }));
  assert.equal(ok.code, 0, ok.stderr);
  assert.deepEqual(cp.received, [
    { url: "/planning", authorization: "Bearer run-token", body: { tool: "note", input: { operation: "create", notes: [] } } },
  ]);
  const unknown = await call("planning", "delete");
  assert.match(unknown.stderr, /planning supports context, focus, action, plan, refine, note and config/);
});

test("the shim environment exposes only granted URLs", async (t) => {
  const { env } = await shim(t, [{ id: "image.add", url: "http://127.0.0.1:9/image" }]);
  assert.equal(env.AUTOPILOT_TOOL_URL, "");
  assert.equal(env.AUTOPILOT_IMAGE_URL, "http://127.0.0.1:9/image");
  assert.equal(env.AUTOPILOT_TOOL_TOKEN, "run-token");
});

test("a plugin's tool is called by its key, and only when the run was granted it", async (t) => {
  const { base, received } = await controlPlane(t);
  const granted = `${base}/api/agent/tools/call/example.hello.remember`;
  const { call } = await shim(t, [{ id: "example.hello.remember", url: granted, usage: "Keep a fact." }]);

  const saved = await call("tool", "example.hello.remember", '{"text":"ship on Friday"}');
  assert.equal(saved.code, 0, saved.stderr);
  assert.deepEqual(JSON.parse(saved.stdout), { message: "recorded /api/agent/tools/call/example.hello.remember" });
  assert.deepEqual(received.at(-1), {
    url: "/api/agent/tools/call/example.hello.remember",
    authorization: "Bearer run-token",
    body: { input: { text: "ship on Friday" } },
  });

  const calls = received.length;
  const ungranted = await call("tool", "example.hello.recall");
  assert.equal(ungranted.code, 2);
  assert.match(ungranted.stderr, /example\.hello\.recall is not available on this run/);
  assert.match((await call("tool", "example.hello.remember", "{not json")).stderr, /invalid JSON input/);
  assert.equal(received.length, calls, "neither reached the control plane");
});

test("a control plane that does not answer times out with advice not to retry blindly", async (t) => {
  const server = createServer(() => {});
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise<void>((resolve) => {
    server.closeAllConnections();
    server.close(() => resolve());
  }));
  const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/planning`;
  const { env, call } = await shim(t, [{ id: "planning.action", url }]);
  const config = path.join(env.PATH!.split(path.delimiter)[0]!, "autopilot-tool.json");
  await writeFile(config, JSON.stringify({ ...JSON.parse(await readFile(config, "utf8")), postTimeoutMs: 200 }));

  const result = await call("planning", "action", "--input", "{}");
  assert.equal(result.code, 1);
  assert.match(result.stderr, /did not answer within .* may still be applying: do not retry it blindly.*autopilot planning context/);
});

test("toolchainPath appends existing toolchain dirs after the inherited PATH, once", async () => {
  const { mkdir } = await import("node:fs/promises");
  const home = await mkdtemp(path.join(os.tmpdir(), "tc-"));
  try {
    await mkdir(path.join(home, ".cargo", "bin"), { recursive: true });
    const result = toolchainPath("/usr/bin:/bin", home).split(path.delimiter);
    assert.deepEqual(result.slice(0, 2), ["/usr/bin", "/bin"]);
    assert.ok(result.includes(path.join(home, ".cargo", "bin")));
    assert.ok(!result.includes(path.join(home, "go", "bin")));
    assert.deepEqual(toolchainPath(result.join(path.delimiter), home).split(path.delimiter), result);
  } finally {
    await rm(home, { recursive: true, force: true });
  }
});

test("discovery record posts the agent's findings with the run token, and only when granted", async (t) => {
  const cp = await controlPlane(t);
  const ungranted = await shim(t, [{ id: "image.add", url: `${cp.base}/image` }]);
  const refused = await ungranted.call("discovery", "record", "--input", '{"recommendation":"proceed"}');
  assert.equal(refused.code, 2);
  assert.match(refused.stderr, /autopilot: discovery record is not available on this run/);
  assert.deepEqual(cp.received, []);

  const granted = await shim(t, [{ id: "discovery.record", url: `${cp.base}/discovery` }]);
  const findings = { recommendation: "split", inspected: ["dispatcher"], packages: [{ title: "A", risk: "a" }, { title: "B", risk: "b" }] };
  const result = await granted.call("discovery", "record", "--input", JSON.stringify(findings));
  assert.equal(result.code, 0, result.stderr);
  assert.match(result.stdout, /recorded \/discovery/);
  assert.deepEqual((cp.received as Received[]).map((entry) => [entry.url, entry.authorization, entry.body]), [["/discovery", "Bearer run-token", findings]]);

  const unknown = await granted.call("discovery", "split");
  assert.equal(unknown.code, 2);
  assert.match(unknown.stderr, /discovery supports record/);
});
