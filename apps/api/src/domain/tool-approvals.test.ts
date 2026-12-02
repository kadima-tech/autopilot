import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { project } from "./projector";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { toolApprovalPolicy } from "./tool-approval-policy";
import { loadWorkstreamView } from "./views";
import { openMemoryDb } from "../db/testing";

async function runWithToken(t: { after(fn: () => Promise<void>): void }) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Autopilot','autopilot')`);
  // The project's own repository; the GitHub tests name it as acme/app.
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_1','proj_1','app','/tmp/app.git','git@github.com:acme/app.git')`,
  );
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
  /** A later run of the same workstream, with its own token. */
  const nextRun = async () => {
    await db.rows(`update runs set status = 'completed' where id = 'run_1'`);
    await db.rows(
      `insert into runs (id, task_id, workstream_id, status, adapter) values ('run_2','task_1','ws_1','running','claude')`,
    );
    await db.rows(
      `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token)
       values ('lease_2','run_2','rt_1',1, now() + interval '1 hour','run-token-2')`,
    );
    return (command: string) => commands.requestToolApproval({ token: "run-token-2", tool: "Bash", input: { command } });
  };
  const setConfiguration = (configuration: unknown) =>
    db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [JSON.stringify(configuration)]);
  return { db, store, commands, ask, status, projection, nextRun, setConfiguration };
}

const decisionOf = (result: { result?: unknown }) => (result.result as { decision: string }).decision;
const approvalOf = (result: { result?: unknown }) => (result.result as { approvalId: string }).approvalId;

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

  const first = await ask("pnpm add left-pad --save-dev");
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

  assert.deepEqual((await ask("pnpm add")).result, { decision: "allow" });
  assert.equal(((await ask("pnpm remove left-pad")).result as { decision: string }).decision, "pending");
});

test("a denied call reports the decision, and a finished run cannot be approved", async (t) => {
  const { ask, status, commands, db } = await runWithToken(t);
  const denied = (await ask("rm -rf build")).result as { approvalId: string };
  await commands.execute({
    type: "approval.resolve",
    payload: { approvalId: denied.approvalId, decision: "denied", note: "keep it" },
  });
  const answer = (await status(denied.approvalId)).result as { decision: string; note: string; message: string };
  assert.equal(answer.decision, "deny");
  assert.equal(answer.note, "keep it");
  assert.match(answer.message, /Their note: keep it/);
  assert.match(answer.message, /Missing grant: `rm` for this project\. To allow it, choose "Always allow rm"/);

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
  const first = (await ask("pnpm add")).result as { approvalId: string };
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

test("a rule is asked once per run: a waiting ask is shared and an approval holds for the run", async (t) => {
  const { ask, commands, db, store, nextRun } = await runWithToken(t);
  const first = await ask("pnpm add left-pad");
  const second = await ask("pnpm add right-pad --save-dev");
  assert.equal(decisionOf(second), "pending");
  assert.equal(approvalOf(second), approvalOf(first));
  const requested = (await store.forWorkstream("ws_1")).filter((event) => event.type === "approval.requested");
  assert.equal(requested.length, 1);
  assert.match(String((requested[0]!.payload as { detail: string }).detail), /Approve allows `pnpm add` for the rest of this run/);

  await commands.execute({ type: "approval.resolve", payload: { approvalId: approvalOf(first), decision: "approved" } });
  assert.deepEqual((await ask("pnpm add up-pad")).result, { decision: "allow" });
  assert.equal((await db.rows(`select id from approvals`)).length, 1);

  // A one-off approval is the run's, not the project's.
  const later = await nextRun();
  assert.equal(decisionOf(await later("pnpm add left-pad")), "pending");
});

test("a denied rule is reported once: later calls get the same grant message without a new ask", async (t) => {
  const { ask, commands, db, store } = await runWithToken(t);
  const first = await ask("pnpm add left-pad");
  await commands.execute({ type: "approval.resolve", payload: { approvalId: approvalOf(first), decision: "denied" } });

  for (const command of ["pnpm add left-pad", "pnpm add other --save-dev"]) {
    const again = (await ask(command)).result as { decision: string; message: string };
    assert.equal(again.decision, "deny");
    assert.match(again.message, /^Already denied earlier in this run; Autopilot did not ask again\./);
    assert.match(again.message, /Missing grant: `pnpm add` for this project\./);
    assert.match(again.message, /"Always allow pnpm add" on its approval in the run's activity/);
  }
  assert.equal((await db.rows(`select id from approvals`)).length, 1);
  const requested = (await store.forWorkstream("ws_1")).filter((event) => event.type === "approval.requested");
  assert.equal(requested.length, 1);
  // A command no rule can cover is never folded into another decision.
  assert.equal(decisionOf(await ask("pnpm add x > log.txt")), "pending");
});

test("the operator's playbook commands are the run's declared capability; an agent-recorded one is not", async (t) => {
  const { ask, setConfiguration } = await runWithToken(t);
  await setConfiguration({
    playbook: {
      run: "pnpm native",
      capture: "pnpm native -- --capture {out} --exit-after-capture --screen {route}",
      build: "cargo run -p autopilot-chat --example transcript",
      recorded: { build: { by: "agent", runId: "run_0", workstreamId: "ws_0", at: "2026-11-01T00:00:00.000Z" } },
    },
  });
  for (const command of [
    "pnpm native -- --capture /tmp/shot.png --capture-delay-ms 4000 --screen projects",
    "PORT=3055 pnpm native -- --api http://127.0.0.1:3055",
  ]) {
    assert.deepEqual((await ask(command)).result, { decision: "allow" }, command);
  }
  assert.equal(decisionOf(await ask("cargo run -p autopilot-chat --example transcript")), "pending");
});

test("repository creation or linking still always asks, whatever the run was granted", async (t) => {
  const { ask, commands, setConfiguration } = await runWithToken(t);
  await setConfiguration({ playbook: { run: "pnpm native", test: "pnpm test" } });
  const created = await ask("gh repo create acme/x --private");
  assert.equal(decisionOf(created), "pending");
  await commands.execute({ type: "approval.resolve", payload: { approvalId: approvalOf(created), decision: "approved" } });
  // Approving `gh repo` once does not reach linking a remote, which is its own ask.
  assert.equal(decisionOf(await ask("git remote add origin git@github.com:acme/x.git")), "pending");
});

test("an always-allow grant reaches the next run and shows in its recorded access list", async (t) => {
  const { ask, commands, db, nextRun, setConfiguration } = await runWithToken(t);
  await setConfiguration({ playbook: { capture: "pnpm native -- --capture {out}" } });
  const first = await ask("pnpm add left-pad");
  await commands.execute({ type: "approval.resolve", payload: { approvalId: approvalOf(first), decision: "approved", remember: true } });

  const later = await nextRun();
  assert.deepEqual((await later("pnpm add right-pad")).result, { decision: "allow" });

  const policy = await toolApprovalPolicy(db, "proj_1", { playbook: { capture: "pnpm native -- --capture {out}" } });
  assert.equal(policy.autoApprove, false);
  assert.deepEqual(
    policy.rules.filter((entry) => entry.source !== "default"),
    [
      { rule: "bash:pnpm native", source: "playbook" },
      { rule: "bash:pnpm add", source: "project" },
    ],
  );
  assert.ok(policy.rules.some((entry) => entry.rule === "bash:autopilot" && entry.source === "default"));
});

test("GitHub work outside the intercept list runs without a rule, as the bug report's run needed", async (t) => {
  const { ask, db } = await runWithToken(t);
  for (const command of [
    "gh pr view 499 --json headRefName,commits",
    "gh pr list --head agent/gh-453-continue-the-snapshot-is-long-032a2",
    "gh run view 123 --log-failed",
    "gh issue comment 505 --body done",
    "git ls-remote origin main",
  ]) {
    assert.deepEqual((await ask(command)).result, { decision: "allow" }, command);
  }
  assert.equal((await db.rows(`select id from approvals`)).length, 0);
});

test("an approval-gated GitHub operation always asks, even when the project auto-approves", async (t) => {
  const { ask, status, commands, db, setConfiguration } = await runWithToken(t);
  await setConfiguration({ autoApproveTools: true });

  const asked = await ask("gh repo delete acme/app --yes");
  assert.equal(decisionOf(asked), "pending");
  const approvalId = approvalOf(asked);
  const [row] = await db.rows<{ scope: unknown }>(`select scope from approvals where id = $1`, [approvalId]);
  const scope = typeof row.scope === "string" ? JSON.parse(row.scope) : row.scope;
  assert.equal(scope.alwaysAsk, true);
  assert.equal(scope.rule, null, "Always allow cannot cover it");
  assert.equal(scope.operation, "gh … delete");

  // Switching auto-approve on again does not release it; only the user does.
  await commands.execute({ type: "project.update", payload: { projectId: "proj_1", configuration: { autoApproveTools: true } } });
  assert.equal((await status(approvalId)).result?.decision, "pending");
  const remembered = await commands.execute({ type: "approval.resolve", payload: { approvalId, decision: "approved", remember: true } });
  assert.equal(remembered.ok, false, "it cannot be remembered");
  const approved = await commands.execute({ type: "approval.resolve", payload: { approvalId, decision: "approved" } });
  assert.equal(approved.ok, true, approved.error);
  assert.equal((await status(approvalId)).result?.decision, "allow");

  // The approval covered that one call: the next one asks again, as does a force push.
  assert.equal(decisionOf(await ask("gh repo delete acme/app --yes")), "pending");
  assert.equal(decisionOf(await ask("git push --force origin main")), "pending");
});

test("a platform-tracked GitHub operation is refused with the platform's way, and nothing is asked", async (t) => {
  const { ask, db, setConfiguration } = await runWithToken(t);
  await setConfiguration({ autoApproveTools: true });
  const created = (await ask("gh pr create --title Fix --body Done")).result as { decision: string; message: string };
  assert.equal(created.decision, "deny");
  assert.match(created.message, /autopilot pr open/);
  const pushed = (await ask("git push origin HEAD")).result as { decision: string; message: string };
  assert.equal(pushed.decision, "deny");
  assert.match(pushed.message, /platform pushes this run's branch/);
  assert.equal((await db.rows(`select id from approvals`)).length, 0);
});

test("a run reads a repository outside the project but cannot change it, whatever auto-approve says", async (t) => {
  const { ask, db, setConfiguration } = await runWithToken(t);
  await setConfiguration({ autoApproveTools: true });
  for (const command of [
    "gh repo clone acme/sibling /tmp/sibling",
    "gh api repos/acme/sibling/contents/AGENTS.md",
    "gh pr view 3 -R acme/sibling",
  ]) {
    assert.deepEqual((await ask(command)).result, { decision: "allow" }, command);
  }
  for (const command of [
    "gh api -X PUT repos/acme/sibling/contents/a.md -f message=x -f content=eA==",
    "gh api repos/acme/sibling/git/commits -f message=x -f tree=abc",
    "gh release create v9 -R acme/sibling",
    "gh pr create -R acme/sibling --fill",
    "git push --force https://github.com/acme/sibling.git main",
    "gh api graphql -f query='mutation { createCommitOnBranch(input: {branch: {repositoryNameWithOwner: \"acme/sibling\"}}) { clientMutationId } }'",
  ]) {
    const refused = (await ask(command)).result as { decision: string; message: string };
    assert.equal(refused.decision, "deny", command);
    assert.match(refused.message, /`acme\/sibling`: it is not one of this project's repositories/, command);
  }
  assert.equal((await db.rows(`select id from approvals`)).length, 0, "nothing is asked");

  // The project's own repository keeps its rules: an API write runs, a force push asks.
  assert.deepEqual((await ask("gh api -X PUT repos/acme/app/contents/a.md -f message=x -f content=eA==")).result, { decision: "allow" });
  assert.equal(decisionOf(await ask("git push --force https://github.com/acme/app.git main")), "pending");
});

test("a canvas agent's command waits on an approval card in its own conversation", async (t) => {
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
  const asked = await commands.requestToolApproval({ token: "canvas-token", tool: "Bash", input: { command: "pnpm native -- --capture /tmp/x.png" } });
  assert.equal(asked.ok, true, asked.error);
  const { decision, approvalId } = asked.result as { decision: string; approvalId: string };
  assert.equal(decision, "pending");
  const row = await db.one<Record<string, any>>(`select workstream_id, review_id, run_id, scope from approvals where id = $1`, [approvalId]);
  assert.equal(row?.workstream_id, null);
  assert.equal(row?.review_id, null);
  assert.equal(row?.run_id, "pturn_c");
  assert.deepEqual(row?.scope.chat, { surface: "canvas", id: "pconv_c", projectId: "proj_1" });

  const chat = await store.readChat({ surface: "canvas", id: "pconv_c" }, { limit: 20 });
  assert.ok(chat.events.some((event) => event.type === "approval.requested"), "the card is in the canvas conversation");

  const resolved = await commands.execute({ type: "approval.resolve", payload: { approvalId, decision: "approved" } } as any);
  assert.equal(resolved.ok, true, resolved.error);
  assert.deepEqual((await commands.toolApprovalStatus({ token: "canvas-token", approvalId })).result, { decision: "allow", note: undefined });
  const after = await store.readChat({ surface: "canvas", id: "pconv_c" }, { limit: 20 });
  assert.ok(after.events.some((event) => event.type === "approval.resolved"), "the decision is in the canvas conversation");

  await db.rows(`update chat_turns set status = 'completed' where id = 'pturn_c'`);
  assert.equal((await commands.requestToolApproval({ token: "canvas-token", tool: "Bash", input: { command: "ls" } })).ok, false);
});
