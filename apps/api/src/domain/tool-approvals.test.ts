// Deciding a tool approval (`approval.resolve`), which the TypeScript API
// keeps. Asking for one is the Rust server's (`POST /api/agent/tools/approval`,
// tests/parity_leftovers.rs); these tests store the pending approval as that
// route does.
import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { project } from "./projector";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { storePendingToolApproval, toolApprovalDecision } from "./testing";
import { toolApprovalPolicy } from "./tool-approval-policy";
import { loadWorkstreamView } from "./views";
import { openMemoryDb } from "../db/testing";

async function runWithToken(t: { after(fn: () => Promise<void>): void }) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Autopilot','autopilot')`);
  await db.rows(
    `insert into workstreams (id, project_id, title, status, branch, base_branch)
     values ('ws_1','proj_1','Fix tests','running','agent/fix-tests','main')`,
  );
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1','ws_1','Fix tests')`);
  await db.rows(
    `insert into runs (id, task_id, workstream_id, status, adapter) values ('run_1','task_1','ws_1','running','claude')`,
  );
  const store = new EventStore(db);
  const commands = new CommandService(
    db,
    store,
    new RepoManager(path.join(os.tmpdir(), "autopilot-tool-approvals")),
    {} as AppUpdater,
  );
  const ask = (command: string, rule: string | null, extra: { alwaysAsk?: boolean; operation?: string } = {}) =>
    storePendingToolApproval(db, store, { workstreamId: "ws_1", runId: "run_1", taskId: "task_1", command, rule, ...extra });
  const status = (approvalId: string) => toolApprovalDecision(db, approvalId);
  const projection = async () => project(await store.forWorkstream("ws_1"));
  const resolve = (payload: Record<string, unknown>) => commands.execute({ type: "approval.resolve", payload } as any);
  return { db, store, commands, ask, status, projection, resolve };
}

test("approving with always-allow stores the rule for the project and clears the card", async (t) => {
  const { db, ask, status, projection, resolve } = await runWithToken(t);
  const approvalId = await ask("pnpm add left-pad --save-dev", "bash:pnpm add");
  assert.equal((await projection()).status, "needs_action");

  const resolved = await resolve({ approvalId, decision: "approved", remember: true });
  assert.equal(resolved.ok, true, resolved.error);
  assert.deepEqual(await status(approvalId), { decision: "allow", note: null });
  assert.equal((await projection()).attentions.length, 0);
  const rules = await db.rows<{ rule: string }>(`select rule from tool_approval_rules where project_id = 'proj_1'`);
  assert.deepEqual(rules.map((row) => row.rule), ["bash:pnpm add"]);

  const policy = await toolApprovalPolicy(db, "proj_1", { playbook: { capture: "pnpm native -- --capture {out}" } });
  assert.deepEqual(
    policy.rules.filter((entry) => entry.source !== "default"),
    [
      { rule: "bash:pnpm native", source: "playbook" },
      { rule: "bash:pnpm add", source: "project" },
    ],
  );
});

test("a denial keeps its note, and a finished run cannot be approved", async (t) => {
  const { db, ask, status, resolve } = await runWithToken(t);
  const denied = await ask("rm -rf build", "bash:rm");
  await resolve({ approvalId: denied, decision: "denied", note: "keep it" });
  assert.deepEqual(await status(denied), { decision: "deny", note: "keep it" });

  const late = await ask("docker ps", "bash:docker ps");
  await db.rows(`update runs set status = 'completed' where id = 'run_1'`);
  const refused = await resolve({ approvalId: late, decision: "approved" });
  assert.equal(refused.ok, false);
  assert.match(refused.error ?? "", /already finished/);
});

test("auto-approve releases the calls already waiting and is stored on the project", async (t) => {
  const { db, ask, status, projection, resolve } = await runWithToken(t);
  const first = await ask("pnpm add", "bash:pnpm add");
  const second = await ask("docker ps", "bash:docker ps");

  const resolved = await resolve({ approvalId: first, decision: "approved", autoApprove: true });
  assert.equal(resolved.ok, true, resolved.error);
  assert.equal((await status(first)).decision, "allow");
  assert.deepEqual(await status(second), { decision: "allow", note: "auto-approved" });
  assert.equal((await projection()).attentions.length, 0);
  const [stored] = await db.rows<{ configuration: unknown }>(`select configuration from projects where id = 'proj_1'`);
  const configuration = typeof stored.configuration === "string" ? JSON.parse(stored.configuration) : stored.configuration;
  assert.equal(configuration.autoApproveTools, true);
});

test("switching auto-approve on in the project settings releases waiting calls", async (t) => {
  const { commands, ask, status } = await runWithToken(t);
  const waiting = await ask("docker ps", "bash:docker ps");
  const on = await commands.execute({ type: "project.update", payload: { projectId: "proj_1", configuration: { autoApproveTools: true } } });
  assert.equal(on.ok, true, on.error);
  assert.equal((await status(waiting)).decision, "allow");
});

test("only an approved tool call can switch on auto-approve", async (t) => {
  const { ask, resolve } = await runWithToken(t);
  const waiting = await ask("docker ps", "bash:docker ps");
  assert.equal((await resolve({ approvalId: waiting, decision: "denied", autoApprove: true })).ok, false);
});

test("a waiting tool call's attention names its action and rule, for the pinned card", async (t) => {
  const { db, ask } = await runWithToken(t);
  const waiting = await ask("docker ps", "bash:docker ps");
  const view = await loadWorkstreamView(db, "ws_1");
  const attention = view?.attentions.find((item) => item.approvalId === waiting);
  assert.equal(attention?.approvalAction, "tool");
  assert.equal(attention?.approvalRule, "bash:docker ps");
});

test("an approval-gated GitHub operation is released only by the user, never remembered", async (t) => {
  const { commands, ask, status, resolve } = await runWithToken(t);
  const approvalId = await ask("gh repo delete acme/app --yes", null, { alwaysAsk: true, operation: "gh … delete" });
  await commands.execute({ type: "project.update", payload: { projectId: "proj_1", configuration: { autoApproveTools: true } } });
  assert.equal((await status(approvalId)).decision, "pending");
  assert.equal((await resolve({ approvalId, decision: "approved", remember: true })).ok, false, "it cannot be remembered");
  const approved = await resolve({ approvalId, decision: "approved" });
  assert.equal(approved.ok, true, approved.error);
  assert.equal((await status(approvalId)).decision, "allow");
});

test("a canvas agent's approval is decided in its own conversation", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug) values ('proj_1','Autopilot','autopilot');
    insert into planning_conversations (id, project_id, title, kind) values ('pconv_c','proj_1','Canvas','canvas');
    insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter, token)
      values ('pturn_c','canvas','pconv_c','pconv_c','r1','running','claude','canvas-token');
  `);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, new RepoManager(path.join(os.tmpdir(), "autopilot-tool-approvals")), {} as AppUpdater);
  const approvalId = await storePendingToolApproval(db, store, {
    runId: "pturn_c",
    chat: { surface: "canvas", id: "pconv_c", projectId: "proj_1" },
    command: "pnpm native -- --capture /tmp/x.png",
    rule: "bash:pnpm native",
  });
  const resolved = await commands.execute({ type: "approval.resolve", payload: { approvalId, decision: "approved" } } as any);
  assert.equal(resolved.ok, true, resolved.error);
  assert.equal((await toolApprovalDecision(db, approvalId)).decision, "allow");
  const after = await store.readChat({ surface: "canvas", id: "pconv_c" }, { limit: 20 });
  assert.ok(after.events.some((event) => event.type === "approval.resolved"), "the decision is in the canvas conversation");
});
