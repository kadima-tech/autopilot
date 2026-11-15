import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { AUTOPILOT_RULES, DESIGN_RULES, PLANNING_RULES, createVaultKey, encryptHarnessCredential, leaseChat, type LeaseChat } from "@autopilot/contracts";
import type { AdapterContext, AdapterResult } from "./adapters/types";
import { runChatLease, type Lease } from "./chat-runner";

const run = promisify(execFile);

async function tempDir(t: { after(fn: () => Promise<void>): void }, prefix: string): Promise<string> {
  const dir = await mkdtemp(path.join(os.tmpdir(), prefix));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
}

function lease(overrides: Partial<Lease> & { workspacePath: string }): Lease {
  const { workspacePath, ...rest } = overrides;
  return {
    type: "lease",
    leaseId: "lease_1",
    epoch: 3,
    runId: "run_1",
    workstreamId: "ws_1",
    adapter: "fake",
    model: "fake/default",
    task: { title: "Title", objective: "The objective", risk: "low" },
    profile: null,
    workspace: { path: workspacePath, branch: "", baseRef: "", baseBranch: "", repoPath: "" },
    ...rest,
  };
}

/** Runs one lease with a fake adapter and records what was sent and what the adapter saw. */
// Every completion reports usage; its duration varies, so it is checked here and left out of the exact comparison.
function withoutUsage(complete: Record<string, unknown>) {
  const { usage, ...rest } = complete as { usage?: { durationMs?: unknown } };
  assert.equal(typeof usage?.durationMs, "number", "a completion reports the run's duration");
  return rest;
}

async function runWith(
  msg: Lease,
  adapter: (ctx: AdapterContext) => Promise<AdapterResult>,
  options: { protocol?: number; heartbeatMs?: number; controller?: AbortController; vaultKey?: string | null; logs?: string[] } = {},
) {
  const sent: Array<Record<string, any>> = [];
  let seen: AdapterContext | null = null;
  await runChatLease(msg, options.controller ?? new AbortController(), {
    adapters: {
      fake: async (ctx) => {
        seen = ctx;
        return adapter(ctx);
      },
    },
    send: (m) => sent.push(m),
    protocol: () => options.protocol ?? 2,
    log: (line) => options.logs?.push(line),
    heartbeatMs: options.heartbeatMs ?? 60_000,
    vaultKey: () => options.vaultKey ?? null,
    vaultError: () => null,
  });
  return { sent, seen: seen as AdapterContext | null, complete: sent.find((m) => /complete$/.test(m.type))! };
}

test("a scratch lease gets its directory, its context file and a prompt from its parts", async (t) => {
  const root = await tempDir(t, "autopilot-chat-scratch-");
  const workspacePath = path.join(root, "planning", "conv_1", "turn_1");
  const tools = { openChangeUrl: null, imageUrl: "", planningUrl: "http://127.0.0.1:9/api/planning/tools", token: "pm-token" };
  const msg = lease({
    workspacePath,
    purpose: "planning",
    chat: leaseChat("planning", { tools }),
    tools,
    task: { title: "Project manager: One", objective: "SNAPSHOT: the whole project", risk: "low" },
  });

  const { seen, complete } = await runWith(msg, async () => ({ summary: "Planned" }));

  const contextPath = path.join(workspacePath, "project-context.txt");
  assert.match(await readFile(contextPath, "utf8"), /SNAPSHOT: the whole project/);
  assert.ok(seen);
  assert.equal(seen.workspaceKind, "scratch");
  assert.match(seen.task.objective, new RegExp(`^Read ${contextPath.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")} for the current project snapshot`));
  assert.equal(seen.prompt.system, PLANNING_RULES);
  assert.equal(seen.prompt.task.includes(PLANNING_RULES), false, "the rules are sent once, as the system prompt");
  assert.equal(seen.prompt.combined.startsWith(PLANNING_RULES), true);
  assert.match(seen.prompt.task, /autopilot planning plan/);
  assert.deepEqual(seen.toolGrants?.map((grant) => grant.id), ["planning.context", "planning.focus", "planning.action", "planning.plan", "planning.refine", "planning.note", "planning.config"]);
  assert.deepEqual(withoutUsage(complete), { type: "complete", surface: "planning", runId: "run_1", leaseId: "lease_1", epoch: 3, status: "completed", summary: "Planned" });
});

test("a git-worktree lease runs in place, with no context file and the engineering prompt", async (t) => {
  const work = await tempDir(t, "autopilot-chat-git-");
  await run("git", ["init", "-q", work]);
  const tools = { openChangeUrl: "http://127.0.0.1:9/api/agent/tools/open-change", imageUrl: "http://127.0.0.1:9/api/agent/tools/attach-image", token: "run-token" };
  const msg = lease({
    workspacePath: work,
    chat: leaseChat("workstream", { tools }),
    tools,
    workspace: { path: work, branch: "autopilot/ws-1", baseRef: "autopilot/ws-1", baseBranch: "main", repoPath: "/repo" },
  });

  const { seen, complete } = await runWith(msg, async () => ({ summary: "Changed 1 file" }));

  assert.ok(seen);
  assert.equal(seen.workspaceKind, "git-worktree");
  assert.equal(seen.task.objective, "The objective");
  assert.equal(seen.prompt.system, AUTOPILOT_RULES);
  assert.equal(seen.prompt.combined.startsWith(`${AUTOPILOT_RULES}\n\n---\n\n# Task\n\nTitle`), true);
  assert.match(seen.prompt.task, /autopilot pr open/);
  assert.match(seen.prompt.task, /autopilot image add/);
  assert.equal(seen.branch, "autopilot/ws-1");
  assert.equal(seen.workstreamBranch, "autopilot/ws-1");
  assert.deepEqual((await readdir(work)).filter((entry) => entry !== ".git"), []);
  assert.equal(complete.type, "complete");
  assert.equal(complete.surface, "workstream");
  assert.equal(complete.status, "completed");
});

test("a lease from a v1 control plane is run from its purpose and answered with v1 messages", async (t) => {
  const root = await tempDir(t, "autopilot-chat-v1-");
  const workspacePath = path.join(root, "design", "review_1", "run_1");
  const msg = lease({ workspacePath, purpose: "design", task: { title: "Design: brief", objective: "STAGE BRIEF", risk: "low" } });

  const { sent, seen, complete } = await runWith(
    msg,
    async (ctx) => {
      ctx.emit("run.progress", { message: "Drafting" });
      await writeFile(path.join(ctx.worktree, "design-artifact.json"), JSON.stringify({ kind: "brief", body: "# Brief" }));
      return { summary: "Wrote the brief" };
    },
    { protocol: 1 },
  );

  assert.ok(seen);
  assert.equal(seen.prompt.system, DESIGN_RULES);
  assert.equal(seen.task.objective, `Read ${path.join(workspacePath, "design-context.txt")} for the stage brief, output contract, prior artifacts and feedback. Produce this stage in design-artifact.json.`);
  assert.deepEqual(sent[0], { type: "design.event", runId: "run_1", leaseId: "lease_1", epoch: 3, event: { type: "run.progress", payload: { message: "Drafting" } } });
  assert.deepEqual(withoutUsage(complete), {
    type: "design.complete",
    runId: "run_1",
    leaseId: "lease_1",
    epoch: 3,
    status: "completed",
    summary: "Wrote the brief",
    artifact: { kind: "brief", body: "# Brief" },
  });
});

test("the declared output file is returned as v2 output", async (t) => {
  const workspacePath = await tempDir(t, "autopilot-chat-output-");
  const msg = lease({ workspacePath, purpose: "design", chat: leaseChat("design") });
  const { complete } = await runWith(msg, async (ctx) => {
    await writeFile(path.join(ctx.worktree, "design-artifact.json"), JSON.stringify({ kind: "brief" }));
    return { summary: "done" };
  });
  assert.equal(complete.type, "complete");
  assert.equal(complete.surface, "design");
  assert.deepEqual(complete.output, { kind: "brief" });
  assert.equal("artifact" in complete, false);
});

test("a missing output file completes with the harness's own reply and no output", async (t) => {
  const workspacePath = await tempDir(t, "autopilot-chat-output-missing-");
  const asked = await runWith(lease({ workspacePath, chat: leaseChat("design") }), async () => ({
    summary: "Which plan tier should this target?",
    reply: "Which plan tier should this target?",
  }));
  assert.equal(asked.complete.status, "completed");
  assert.equal(asked.complete.summary, "Which plan tier should this target?");
  assert.equal("output" in asked.complete, false);

  // A fallback summary is the adapter's words, not the agent's: it is not sent as a reply.
  const silent = await runWith(lease({ workspacePath, chat: leaseChat("design") }), async () => ({ summary: "Claude Code finished without file changes.", reply: "" }));
  assert.equal(silent.complete.status, "completed");
  assert.equal(silent.complete.summary, "");
});

test("an oversized output file fails the turn", async (t) => {
  const workspacePath = await tempDir(t, "autopilot-chat-output-fail-");
  const small: LeaseChat = { ...leaseChat("design"), output: { kind: "json-file", file: "out.json", maxBytes: 1024 * 1024 } };
  const oversized = await runWith(lease({ workspacePath, chat: small }), async (ctx) => {
    await writeFile(path.join(ctx.worktree, "out.json"), JSON.stringify({ body: "x".repeat(1024 * 1024) }));
    return { summary: "too much" };
  });
  assert.equal(oversized.complete.status, "failed");
  assert.equal(oversized.complete.error, "The design artifact must be a JSON file under 1 MB.");
});

test("heartbeats carry the lease fence, and a cancelled turn completes as cancelled", async (t) => {
  const workspacePath = await tempDir(t, "autopilot-chat-heartbeat-");
  const controller = new AbortController();
  const { sent, complete } = await runWith(
    lease({ workspacePath, chat: leaseChat("breakout") }),
    async (ctx) => {
      await new Promise((resolve) => setTimeout(resolve, 60));
      controller.abort();
      throw new Error(ctx.signal.aborted ? "cancelled by user" : "unexpected");
    },
    { heartbeatMs: 10, controller },
  );
  const heartbeats = sent.filter((m) => m.type === "heartbeat");
  assert.ok(heartbeats.length >= 2);
  assert.deepEqual(heartbeats[0], { type: "heartbeat", surface: "breakout", runId: "run_1", leaseId: "lease_1", epoch: 3 });
  assert.equal(complete.status, "cancelled");
  assert.equal(complete.error, "cancelled by user");
  const after = sent.length;
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.equal(sent.length, after, "the heartbeat stops with the turn");
});

test("an unknown adapter or a lease without a workspace fails before anything runs", async (t) => {
  const workspacePath = path.join(await tempDir(t, "autopilot-chat-guard-"), "never");
  const unknown = await runWith(lease({ workspacePath, adapter: "nope", chat: leaseChat("planning") }), async () => ({ summary: "" }));
  assert.equal(unknown.complete.error, "unsupported adapter: nope");
  assert.equal(existsSync(workspacePath), false);
  const noPath = await runWith(lease({ workspacePath: "" }), async () => ({ summary: "" }));
  assert.equal(noPath.complete.error, "control plane did not provide a worktree");
});

test("a lease credential is decrypted in memory, handed to the adapter, and redacted everywhere", async (t) => {
  const workspacePath = await tempDir(t, "autopilot-chat-credential-");
  const vaultKey = await createVaultKey();
  const secret = "sk-ant-oat01-very-secret-value";
  const ciphertext = await encryptHarnessCredential(vaultKey, secret);
  const msg = lease({
    workspacePath,
    chat: leaseChat("workstream", { tools: null }),
    credential: {
      profileId: "prof_work",
      kind: "claude_code_oauth_token",
      envVar: "CLAUDE_CODE_OAUTH_TOKEN",
      ciphertext,
    },
  });
  const logs: string[] = [];
  const { sent, seen, complete } = await runWith(
    msg,
    async (ctx) => {
      // A harness transcript can echo its own environment. The runner redacts
      // it before forwarding, and before the summary leaves the process.
      ctx.emit("agent.message", { text: `token=${secret}`, nested: { token: secret } });
      ctx.log(`adapter saw ${secret}`);
      return { summary: `finished with ${secret}` };
    },
    { vaultKey, logs },
  );

  assert.ok(seen?.credential);
  assert.equal(seen.credential.envVar, "CLAUDE_CODE_OAUTH_TOKEN");
  assert.equal(seen.credential.value, secret);
  assert.equal(complete.status, "completed");
  assert.equal(complete.summary, "finished with [redacted]");
  const event = sent.find((m) => m.event?.type === "agent.message");
  assert.ok(event);
  assert.equal(JSON.stringify(event).includes(secret), false);
  assert.equal(JSON.stringify(sent).includes(secret), false);
  assert.equal(logs.join("\n").includes(secret), false);
  assert.match(logs.join("\n"), /\[redacted\]/);
});

test("a harness that rejects the credential fails explicitly and never falls back", async (t) => {
  const workspacePath = await tempDir(t, "autopilot-chat-credential-rejected-");
  const vaultKey = await createVaultKey();
  const secret = "sk-ant-oat01-rejected";
  const ciphertext = await encryptHarnessCredential(vaultKey, secret);
  const logs: string[] = [];
  const { complete } = await runWith(
    lease({
      workspacePath,
      chat: leaseChat("workstream", { tools: null }),
      credential: {
        profileId: "prof_work",
        kind: "claude_code_oauth_token",
        envVar: "CLAUDE_CODE_OAUTH_TOKEN",
        ciphertext,
      },
    }),
    async () => {
      throw new Error(`401 Unauthorized: invalid api key ${secret}`);
    },
    { vaultKey, logs },
  );
  assert.equal(complete.status, "failed");
  assert.equal(complete.error, "credential rejected: fake refused CLAUDE_CODE_OAUTH_TOKEN. Rotate it in Settings.");
  assert.equal(JSON.stringify(complete).includes(secret), false);
});

test("a credential that cannot be opened fails instead of using a machine login", async (t) => {
  const workspacePath = await tempDir(t, "autopilot-chat-credential-unopenable-");
  const vaultKey = await createVaultKey();
  const ciphertext = await encryptHarnessCredential(vaultKey, "sk-ant-oat01-real");
  const { complete } = await runWith(
    lease({
      workspacePath,
      chat: leaseChat("workstream", { tools: null }),
      credential: {
        profileId: "prof_work",
        kind: "claude_code_oauth_token",
        envVar: "CLAUDE_CODE_OAUTH_TOKEN",
        ciphertext,
      },
    }),
    async () => ({ summary: "must not run" }),
    { vaultKey: null },
  );
  assert.equal(complete.status, "failed");
  assert.match(complete.error, /no wrapped vault key/);
});
