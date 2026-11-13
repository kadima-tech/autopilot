import assert from "node:assert/strict";
import test from "node:test";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { applyProfile } from "./profile";
import { leaseChat } from "@autopilot/contracts/worker-protocol";
import { composeRunPrompt } from "./adapters/prompt";
import { finalizeRun, sessionHome } from "./adapters/shared";
import type { AdapterContext } from "./adapters/types";

test("design harness storage and completion need no git repository or PR finalization", async t => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const task = { title: "Design", objective: "Read design-context.txt", risk: "low" };
  const ctx: AdapterContext = { workspaceKind: "scratch", prompt: composeRunPrompt(leaseChat("design"), { task }), runId: "design1", worktree: dir, branch: "", model: "claude/default", profile: null,
    task, emit: () => { throw new Error("Should not finalize engineering"); }, signal: new AbortController().signal, log: () => {} };
  assert.match(ctx.prompt.combined, /design agent in Autopilot Design/);
  assert.ok((await sessionHome(ctx, "claude")).startsWith(dir));
  const env = await applyProfile(dir, { configDirEnv: "CLAUDE_CONFIG_DIR", subdir: null, files: { "settings.json": "{}" } }, "scratch");
  assert.ok(env.CLAUDE_CONFIG_DIR.startsWith(dir));
  assert.deepEqual(await finalizeRun(ctx, { lastText: "Output written", toolCalls: 1, fallbackSummary: "" }), { summary: "Output written", reply: "Output written" });
});
