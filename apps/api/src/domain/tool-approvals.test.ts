import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { project } from "./projector";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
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
  await db.rows(
    `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token)
     values ('lease_1','run_1','rt_1',1, now() + interval '1 hour','run-token')`,
  );
  const store = new EventStore(db);
  const commands = new CommandService(
    db,
    store,
    new RepoManager(path.join(os.tmpdir(), "autopilot-tool-approvals")),
    {} as AppUpdater,
  );
  const ask = (command: string) =>
    commands.requestToolApproval({ token: "run-token", tool: "Bash", input: { command } });
  const status = (approvalId: string) => commands.toolApprovalStatus({ token: "run-token", approvalId });
  const projection = async () => project(await store.forWorkstream("ws_1"));
  return { db, commands, ask, status, projection };
}

test("tests and typecheck run without asking", async (t) => {
  const { ask, db } = await runWithToken(t);
  for (const command of ["pnpm test", "pnpm typecheck", "cargo clippy 2>&1 | tail -20"]) {
    const result = await ask(command);
    assert.deepEqual(result, { ok: true, result: { decision: "allow" } }, command);
  }
  assert.equal((await db.rows(`select id from approvals`)).length, 0);
});

test("an uncovered command waits for the user, and always-allow covers the next one", async (t) => {
  const { ask, status, commands, projection } = await runWithToken(t);

  const first = await ask("pnpm install --frozen-lockfile");
  assert.equal(first.ok, true, first.error);
  const { decision, approvalId } = first.result as { decision: string; approvalId: string };
  assert.equal(decision, "pending");
  assert.deepEqual((await status(approvalId)).result, { decision: "pending", note: undefined });
  assert.equal((await projection()).status, "needs_action");

  const resolved = await commands.execute({
    type: "approval.resolve",
    payload: { approvalId, decision: "approved", remember: true },
  });
  assert.equal(resolved.ok, true, resolved.error);
  assert.deepEqual((await status(approvalId)).result, { decision: "allow", note: undefined });
  assert.equal((await projection()).attentions.length, 0);

  assert.deepEqual((await ask("pnpm install")).result, { decision: "allow" });
  assert.equal(((await ask("pnpm add left-pad")).result as { decision: string }).decision, "pending");
});

test("a denied call reports the decision, and a finished run cannot be approved", async (t) => {
  const { ask, status, commands, db } = await runWithToken(t);
  const denied = (await ask("rm -rf build")).result as { approvalId: string };
  await commands.execute({
    type: "approval.resolve",
    payload: { approvalId: denied.approvalId, decision: "denied", note: "keep it" },
  });
  assert.deepEqual((await status(denied.approvalId)).result, { decision: "deny", note: "keep it" });

  const late = (await ask("docker ps")).result as { approvalId: string };
  await db.rows(`update runs set status = 'completed' where id = 'run_1'`);
  const refused = await commands.execute({
    type: "approval.resolve",
    payload: { approvalId: late.approvalId, decision: "approved" },
  });
  assert.equal(refused.ok, false);
  assert.match(refused.error ?? "", /already finished/);
});

test("auto-approve allows every later call and releases the calls already waiting", async (t) => {
  const { ask, status, commands, db, projection } = await runWithToken(t);
  const first = (await ask("pnpm install")).result as { approvalId: string };
  const second = (await ask("docker ps")).result as { approvalId: string };

  const resolved = await commands.execute({
    type: "approval.resolve",
    payload: { approvalId: first.approvalId, decision: "approved", autoApprove: true },
  });
  assert.equal(resolved.ok, true, resolved.error);
  assert.equal((await status(first.approvalId)).result?.decision, "allow");
  assert.deepEqual((await status(second.approvalId)).result, { decision: "allow", note: "auto-approved" });
  assert.equal((await projection()).attentions.length, 0);

  const [project] = await db.rows<{ configuration: unknown }>(`select configuration from projects where id = 'proj_1'`);
  const configuration = typeof project.configuration === "string" ? JSON.parse(project.configuration) : project.configuration;
  assert.equal(configuration.autoApproveTools, true);
  // Even a command no rule may cover runs without asking now.
  assert.deepEqual((await ask("curl https://example.com > out.txt")).result, { decision: "allow" });
  assert.equal((await db.rows(`select id from approvals where status = 'pending'`)).length, 0);
});

test("switching auto-approve on in the project settings releases waiting calls; off asks again", async (t) => {
  const { ask, status, commands } = await runWithToken(t);
  const waiting = (await ask("docker ps")).result as { approvalId: string };

  const on = await commands.execute({
    type: "project.update",
    payload: { projectId: "proj_1", configuration: { autoApproveTools: true } },
  });
  assert.equal(on.ok, true, on.error);
  assert.equal((await status(waiting.approvalId)).result?.decision, "allow");

  await commands.execute({
    type: "project.update",
    payload: { projectId: "proj_1", configuration: { autoApproveTools: false } },
  });
  assert.equal(((await ask("docker ps")).result as { decision: string }).decision, "pending");
});

test("only an approved tool call can switch on auto-approve", async (t) => {
  const { ask, commands } = await runWithToken(t);
  const waiting = (await ask("docker ps")).result as { approvalId: string };
  const refused = await commands.execute({
    type: "approval.resolve",
    payload: { approvalId: waiting.approvalId, decision: "denied", autoApprove: true },
  });
  assert.equal(refused.ok, false);
});

test("a waiting tool call's attention names its action and rule, for the pinned card", async (t) => {
  const { ask, db } = await runWithToken(t);
  const waiting = (await ask("docker ps")).result as { approvalId: string };
  const view = await loadWorkstreamView(db, "ws_1");
  const attention = view?.attentions.find((item) => item.approvalId === waiting.approvalId);
  assert.equal(attention?.approvalAction, "tool");
  assert.equal(attention?.approvalRule, "bash:docker ps");
});
