import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { readCommand, shellPath, targetCwd, watchLogCommand, type InvestigateHub } from "./investigate";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { openMemoryDb } from "../db/testing";

const LOG = "~/Library/Logs/MyApp";

/** A worker hub that records what it was asked to run and answers each command. */
function fakeHub() {
  const ran: Array<{ runtimeId: string; command: string; cwd?: string | null; stream?: boolean; requestId?: string; env?: Record<string, string> }> = [];
  const streams = new Map<string, { onProgress?: (line: string) => void; finish: (detail: string) => void }>();
  const hub: InvestigateHub & { ran: typeof ran; streams: typeof streams; hookExit: number | null } = {
    ran,
    streams,
    hookExit: null,
    investigateUnavailable: () => null,
    onlineRuntimeIds: () => new Set(["rt_mac"]),
    investigateExec(input) {
      ran.push(input);
      if (input.env?.AUTOPILOT_INVESTIGATE_COMMAND !== undefined) {
        return Promise.resolve({ ok: hub.hookExit === 0, detail: "hook", exitCode: hub.hookExit ?? 1 });
      }
      if (input.stream) {
        return new Promise((resolve) => {
          streams.set(input.requestId!, { onProgress: input.onProgress, finish: (detail) => resolve({ ok: false, detail, output: "" }) });
        });
      }
      return Promise.resolve({ ok: true, detail: "Exited with status 0", output: `ran: ${input.command}\ntoken=abcdef123456`, exitCode: 0 });
    },
    stopInvestigation(_runtimeId, requestId) {
      streams.get(requestId)?.finish("Stopped");
      return true;
    },
  };
  return hub;
}

async function fixture(t: { after(fn: () => Promise<void>): void }) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Autopilot','autopilot','{}'::jsonb)`);
  await db.rows(
    `insert into workstreams (id, project_id, title, status, branch, base_branch)
     values ('ws_1','proj_1','App freezes','running','agent/freeze','main')`,
  );
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1','ws_1','Freeze')`);
  for (const [id, name] of [["rt_mac", "Mac Studio"], ["rt_book", "MacBook Pro"]]) {
    await db.rows(
      `insert into runtimes (id, name, host, os, arch, token, status, approval_state) values ($1,$2,'host','darwin','arm64','token','online','approved')`,
      [id, name],
    );
  }
  const store = new EventStore(db);
  const commands = new CommandService(db, store, new RepoManager(path.join(os.tmpdir(), "autopilot-investigate")), {} as AppUpdater);
  const hub = fakeHub();
  commands.attachHub(hub as never);

  let n = 0;
  const startRun = async () => {
    n += 1;
    await db.rows(`insert into runs (id, task_id, workstream_id, status, adapter) values ($1,'task_1','ws_1','running','claude')`, [`run_${n}`]);
    await db.rows(
      `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token) values ($1,$2,'rt_mac',1, now() + interval '1 hour',$3)`,
      [`lease_${n}`, `run_${n}`, `token-${n}`],
    );
    const token = `token-${n}`;
    return async (op: string, body: Record<string, unknown> = {}) => {
      const result = await commands.investigateTool({ token, op, body });
      assert.ok(result.ok, `${op} failed: ${result.error}`);
      return result.result as Record<string, any>;
    };
  };
  const decide = (approvalId: string, decision: "approved" | "denied", extra: Record<string, unknown> = {}) =>
    commands.execute({ type: "approval.resolve", payload: { approvalId, decision, ...extra } });
  const events = async (type: string) => (await store.forWorkstream("ws_1")).filter((event) => event.type === type);
  return { db, store, commands, hub, startRun, decide, events };
}

async function approvedTarget(f: Awaited<ReturnType<typeof fixture>>, tool: Awaited<ReturnType<Awaited<ReturnType<typeof fixture>>["startRun"]>>, reach: "computer" | "project" = "computer") {
  const requested = await tool("request", { name: "MyApp (dev build)", computer: "Mac Studio", scope: "Read its logs while it freezes", logs: [`${LOG}/app.log`], process: "MyApp", port: 3000 });
  assert.equal(requested.state, "pending");
  const approval = await f.db.one<any>(`select action, scope from approvals where id = $1`, [requested.approvalId]);
  assert.equal(approval.action, "investigate_target");
  assert.equal(approval.scope.computer, "Mac Studio");
  assert.deepEqual(approval.scope.reaches, ["computer", "project"]);
  assert.deepEqual(await f.decide(requested.approvalId, "approved", { reach }), { ok: true });
  assert.equal((await tool("status", { approvalId: requested.approvalId })).decision, "allow");
  return requested.targetId as string;
}

test("a target is approved once with a reach, and a later run reads its logs without asking", async (t) => {
  const f = await fixture(t);
  const first = await f.startRun();
  await approvedTarget(f, first);
  const later = await f.startRun();
  const read = await later("read", { target: "MyApp (dev build)", path: "app.log" });
  assert.equal(read.decision, "allow");
  assert.equal(f.hub.ran.at(-1)!.command, readCommand("app.log", 400));
  assert.equal(f.hub.ran.at(-1)!.cwd, LOG);
  assert.match(read.output, /token=\[redacted\]/);
  // Asking again for the same target needs no new approval.
  assert.equal((await later("request", { name: "MyApp (dev build)", computer: "rt_mac", scope: "again" })).state, "approved");
  // A computer reach does not cover another computer; a project reach does.
  const elsewhere = await f.commands.investigateTool({ token: "token-2", op: "read", body: { target: "MyApp (dev build)", computer: "MacBook Pro", path: "app.log" } });
  assert.equal(elsewhere.ok, false);
  const target = await f.db.one<any>(`select id from investigation_targets`);
  assert.deepEqual(await f.commands.investigations.setTargetReach(target.id, "project", "local-user"), { ok: true });
  assert.equal((await later("read", { target: "MyApp (dev build)", computer: "MacBook Pro", path: "app.log" })).decision, "allow");
  const calls = await f.events("tool.call");
  assert.ok(calls.every((event) => (event.payload as any).name === "investigate"));
});

test("an uncovered command asks; don't ask again writes an allow rule at the chosen reach", async (t) => {
  const f = await fixture(t);
  const tool = await f.startRun();
  await approvedTarget(f, tool);
  const asked = await tool("run", { target: "MyApp (dev build)", command: "appctl restart --soft" });
  assert.equal(asked.decision, "pending");
  assert.equal(asked.prefix, "Run(appctl restart:*)");
  const approval = await f.db.one<any>(`select scope from approvals where id = $1`, [asked.approvalId]);
  assert.equal(approval.scope.approveLabel, "Yes");
  assert.equal(approval.scope.declineLabel, "No, tell the agent what to do instead");
  assert.equal(approval.scope.prefixLabel, "appctl restart");
  // Auto-approve never decides it.
  assert.equal((await f.decide(asked.approvalId, "approved", { autoApprove: true })).ok, false);
  assert.deepEqual(await f.decide(asked.approvalId, "approved", { remember: true, reach: "computer" }), { ok: true });
  const rule = await f.db.one<any>(`select * from investigation_rules`);
  assert.equal(rule.pattern, "Run(appctl restart:*)");
  assert.equal(rule.behavior, "allow");
  assert.equal(rule.runtime_id, "rt_mac");
  const ran = await tool("run", { target: "MyApp (dev build)", command: "appctl restart --soft", approvalId: asked.approvalId });
  assert.equal(ran.decision, "allow");
  // The approval is used once; the rule now covers the next matching command.
  const next = await tool("run", { target: "MyApp (dev build)", command: "appctl restart" });
  assert.equal(next.decision, "allow");
  const resolved = await f.events("approval.resolved");
  assert.equal((resolved.at(-1)!.payload as any).rule, "Run(appctl restart:*)");
});

test("a deny rule blocks a command a broader allow covers, and a compound asks for its uncovered part", async (t) => {
  const f = await fixture(t);
  const tool = await f.startRun();
  await approvedTarget(f, tool);
  const inv = f.commands.investigations;
  assert.ok((await inv.addRule({ level: "user", behavior: "allow", pattern: "Run(appctl clear-*)", projectId: "proj_1", runtimeId: "rt_mac" }, "local-user")).ok);
  assert.ok((await inv.addRule({ level: "project", behavior: "deny", pattern: "Run(appctl clear-data)", projectId: "proj_1", runtimeId: null }, "local-user")).ok);
  const before = f.hub.ran.length;
  const denied = await tool("run", { target: "MyApp (dev build)", command: "appctl clear-data" });
  assert.equal(denied.decision, "deny");
  assert.equal(f.hub.ran.length, before, "nothing ran");
  assert.equal((await tool("run", { target: "MyApp (dev build)", command: "appctl clear-cache" })).decision, "allow");
  assert.ok((await inv.addRule({ level: "project", behavior: "allow", pattern: "Run(appctl status)", projectId: "proj_1", runtimeId: null }, "local-user")).ok);
  const compound = await tool("run", { target: "MyApp (dev build)", command: "appctl status && appctl restart" });
  assert.equal(compound.decision, "pending");
  assert.deepEqual(compound.parts.map((part: any) => part.decision), ["allow", "ask"]);
  // No, with instructions: the agent is told what to do instead.
  await f.decide(compound.approvalId, "denied", { note: "Keep collecting logs" });
  const status = await tool("status", { approvalId: compound.approvalId });
  assert.equal(status.decision, "deny");
  assert.match(status.message, /Keep collecting logs/);
});

test("the project's hook can deny, and bypass mode is shown on the run", async (t) => {
  const f = await fixture(t);
  const tool = await f.startRun();
  await approvedTarget(f, tool);
  await f.db.rows(`update projects set configuration = '{"investigateHook":"./check.sh","investigateMode":"bypass"}'::jsonb`);
  f.hub.hookExit = 2;
  assert.equal((await tool("run", { target: "MyApp (dev build)", command: "appctl restart" })).decision, "deny");
  f.hub.hookExit = 1;
  assert.equal((await tool("run", { target: "MyApp (dev build)", command: "appctl restart" })).decision, "allow");
  const progress = await f.events("run.progress");
  assert.ok(progress.some((event) => /bypass mode/.test(String((event.payload as any).message))));
});

test("a watch streams a log, shows on the workstream and stops on the user's Stop", async (t) => {
  const f = await fixture(t);
  const tool = await f.startRun();
  await approvedTarget(f, tool);
  const started = await tool("watch", { target: "MyApp (dev build)", path: `${LOG}/app.log`, label: "Desktop app log" });
  assert.equal(started.decision, "allow");
  assert.equal(f.hub.ran.at(-1)!.command, watchLogCommand(`${LOG}/app.log`));
  const stream = f.hub.streams.get(f.hub.ran.at(-1)!.requestId!)!;
  stream.onProgress?.("project_open pending");
  stream.onProgress?.("retry password: hunter22");
  const output = await tool("output", { watchId: started.watchId });
  assert.deepEqual(output.lines, ["project_open pending", "retry password: [redacted]"]);
  const watches = await f.commands.investigations.activeWatches("ws_1");
  assert.equal(watches.length, 1);
  assert.equal(watches[0]!.stream, "Desktop app log");
  assert.equal(watches[0]!.computer, "Mac Studio");
  assert.equal((await f.events("investigate.watch.started")).length, 1);
  assert.ok((await f.commands.investigations.stopWatch(started.watchId, "user")).ok);
  await new Promise((resolve) => setTimeout(resolve, 20));
  const stopped = await f.events("investigate.watch.stopped");
  assert.equal((stopped[0]!.payload as any).reason, "Stopped by the user");
  assert.equal((await f.commands.investigations.activeWatches("ws_1")).length, 0);
});

test("Settings › Access lists targets and rules, changes reach and revokes", async (t) => {
  const f = await fixture(t);
  const tool = await f.startRun();
  const targetId = await approvedTarget(f, tool);
  const asked = await tool("run", { target: "MyApp (dev build)", command: "appctl restart" });
  await f.decide(asked.approvalId, "approved", { remember: true, reach: "project" });
  const inv = f.commands.investigations;
  let overview = await inv.overview();
  assert.equal(overview.targets[0]!.reach, "computer");
  assert.equal(overview.rules[0]!.runtimeId, null);
  assert.deepEqual(overview.projects, [{ id: "proj_1", name: "Autopilot", mode: "ask" }]);
  const ruleId = overview.rules[0]!.id;
  assert.ok((await inv.setRuleReach(ruleId, "computer", "local-user")).ok);
  overview = await inv.overview();
  assert.equal(overview.rules[0]!.runtimeId, "rt_mac");
  assert.ok((await inv.revokeRule(ruleId, "local-user")).ok);
  assert.equal((await tool("run", { target: "MyApp (dev build)", command: "appctl restart" })).decision, "pending");
  assert.ok((await inv.revokeTarget(targetId, "local-user")).ok);
  const after = await f.commands.investigateTool({ token: "token-1", op: "read", body: { target: "MyApp (dev build)", path: "app.log" } });
  assert.equal(after.ok, false);
  assert.ok((await inv.setMode("proj_1", "acceptReads", "local-user")).ok);
  assert.equal((await inv.overview()).projects[0]!.mode, "acceptReads");
});

test("paths are quoted for the shell and relative paths resolve in the target", () => {
  assert.equal(shellPath("~/Library/Logs/My App/app.log"), "~/'Library/Logs/My App/app.log'");
  assert.equal(shellPath("/tmp/it's"), `'/tmp/it'\\''s'`);
  assert.equal(targetCwd({ cwd: null, logs: ["~/Library/Logs/MyApp/*.log"], dataDir: null }), "~/Library/Logs/MyApp");
  assert.equal(targetCwd({ cwd: null, logs: [], dataDir: "~/data" }), "~/data");
});
