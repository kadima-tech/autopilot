import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { CONTROL_PLANE_TARGET_NAME, createVaultKey, encryptHarnessCredential } from "@autopilot/contracts";
import Fastify from "fastify";
import { registerAuth } from "./auth";
import {
  CONTROL_PLANE_AUTH_HINT,
  READ_ONLY_POSTGRES,
  controlPlaneApi,
  controlPlaneApiPath,
  controlPlaneApiRefusal,
  readCommand,
  shellPath,
  targetCwd,
  watchLogCommand,
  type InvestigateHub,
} from "./investigate";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { recordUserMachine, resetUserMachineCache } from "./user-computer";
import { openMemoryDb } from "../db/testing";

const LOG = "~/Library/Logs/MyApp";

/** A worker hub that records what it was asked to run and answers each command. */
function fakeHub() {
  const ran: Array<{ runtimeId: string; command: string; cwd?: string | null; stream?: boolean; requestId?: string; env?: Record<string, string>; credentials?: Array<{ envVar: string; ciphertext: unknown }> }> = [];
  const streams = new Map<string, { onProgress?: (line: string) => void; finish: (detail: string) => void }>();
  const hub: InvestigateHub & { ran: typeof ran; streams: typeof streams; hookExit: number | null } = {
    ran,
    streams,
    hookExit: null,
    investigateUnavailable: () => null,
    investigateLiveUnavailable: () => null,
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

/* ------------------------------------------------------------------ */
/* Live systems                                                        */
/* ------------------------------------------------------------------ */

const RECOVERY = {
  v: 1,
  alg: "hkdf-sha256+xchacha20poly1305-ietf",
  salt: Buffer.alloc(16).toString("base64url"),
  nonce: Buffer.alloc(24).toString("base64url"),
  ciphertext: Buffer.from("wrap").toString("base64url"),
};

/** A ready grant for the project's database, its credential in the vault and the run's computer able to open it. */
async function readyGrant(f: Awaited<ReturnType<typeof fixture>>) {
  await f.db.rows(`insert into credential_vaults (id, recovery_wrap) values ('vault_install',$1::jsonb)`, [JSON.stringify(RECOVERY)]);
  await f.db.rows(`update runtimes set public_key = 'x25519:key', fingerprint = 'fp-mac' where id = 'rt_mac'`);
  await f.db.rows(
    `insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope) values ('vault_install','runtime','rt_mac','fp-mac','{}'::jsonb)`,
  );
  const ciphertext = await encryptHarnessCredential(await createVaultKey(), "postgres://agent:secret@db/app");
  await f.db.rows(
    `insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, setup, vault_id, ciphertext, approved_by, approved_at)
     values ('gnt_db','proj_1','Autopilot / Production database','autopilot-production-database','database','autopilot-agent-ro','ready','[]'::jsonb,'vault_install',$1::jsonb,'local-user',now())`,
    [JSON.stringify(ciphertext)],
  );
  return ciphertext;
}

test("an agent with an approved grant queries the project's database read-only without asking again", async (t) => {
  const f = await fixture(t);
  const ciphertext = await readyGrant(f);
  const first = await f.startRun();
  const requested = await first("request", { kind: "system", name: "Production database", grant: "Autopilot / Production database", env: "DATABASE_URL", scope: "Which runs failed and why" });
  assert.equal(requested.state, "approved", "the grant's identity approval is the read approval");
  assert.equal((await f.db.rows(`select id from approvals`)).length, 0);

  const later = await f.startRun();
  const query = `psql "$DATABASE_URL" -c "select id, status from runs order by created_at desc limit 5"`;
  const read = await later("run", { target: "Production database", command: query });
  assert.equal(read.decision, "allow");
  const sent = f.hub.ran.at(-1)!;
  assert.equal(sent.runtimeId, "rt_mac");
  assert.deepEqual(sent.credentials, [{ envVar: "DATABASE_URL", ciphertext }]);
  assert.deepEqual(sent.env, READ_ONLY_POSTGRES, "a read runs in a read-only Postgres session");
  assert.equal((await f.db.rows(`select id from approvals`)).length, 0, "no approval was asked for");
  const call = (await f.events("tool.call")).at(-1)!.payload as any;
  assert.equal(call.args.grant, "Autopilot / Production database");
  // Revoking the grant stops the next command, even in a running run.
  await f.db.rows(`update access_grants set state = 'revoked', ciphertext = null where id = 'gnt_db'`);
  const revoked = await f.commands.investigateTool({ token: "token-2", op: "run", body: { target: "Production database", command: query } });
  assert.equal(revoked.ok, false);
});

test("a run with no grant for a live system proposes an agent identity instead of working around it", async (t) => {
  const f = await fixture(t);
  const tool = await f.startRun();
  // No grant yet: the refusal names the command that asks for one.
  const missing = await f.commands.investigateTool({ token: "token-1", op: "request", body: { kind: "system", name: "Staging database", grant: "Acme / staging", scope: "Which jobs failed" } });
  assert.equal(missing.ok, false);
  assert.match(missing.error ?? "", /autopilot investigate propose --environment/);
  assert.doesNotMatch(missing.error ?? "", /propose_environment_access/, "the run is not sent to a tool it does not have");

  const proposed = await tool("propose", {
    environment: "Acme / staging",
    kind: "a Postgres database",
    identity: "autopilot-reader",
    setupMode: "manual",
    steps: [{ owner: "DBA", text: "Create a read-only role" }],
    discovery: "Roles are managed by the DBA",
  });
  assert.equal(proposed.grantState, "awaiting_identity");
  assert.equal(proposed.state, undefined, "the command does not wait for setup, which may take a person's time");
  assert.match(proposed.message, /Asked the user to approve autopilot-reader for Acme \/ staging/);
  assert.match(proposed.message, new RegExp(`--grant ${proposed.grantId}`));
  const approval = await f.db.one<any>(`select action, run_id, scope from approvals where id = $1`, [proposed.proposalId]);
  assert.equal(approval.action, "access_identity");
  assert.equal(approval.run_id, "run_1");
  assert.equal(approval.scope.environment, "Acme / staging");

  // Proposing again reuses the open grant and asks nothing new.
  const again = await tool("propose", { environment: "Acme / staging", kind: "a Postgres database", identity: "autopilot-reader", setupMode: "manual" });
  assert.equal(again.grantId, proposed.grantId);
  assert.equal(again.proposalId, undefined);
  assert.match(again.message, /^Already proposed:/);
  assert.equal((await f.db.rows(`select id from approvals`)).length, 1);

  // Until the grant is set up, requesting the system says what remains.
  const pending = await f.commands.investigateTool({ token: "token-1", op: "request", body: { kind: "system", name: "Staging database", grant: proposed.grantId, scope: "Which jobs failed" } });
  assert.equal(pending.ok, false);
  assert.ok(pending.needsYou);
});

test("a write through the grant always asks, whatever the rules or mode, and its approval is used once", async (t) => {
  const f = await fixture(t);
  await readyGrant(f);
  const tool = await f.startRun();
  await tool("request", { kind: "system", name: "Production database", grant: "gnt_db", env: "DATABASE_URL", scope: "Fix a stuck run" });
  await f.commands.investigations.addRule({ level: "project", behavior: "allow", pattern: "Run", projectId: "proj_1" }, "local-user");
  await f.commands.investigations.setMode("proj_1", "bypass", "local-user");
  const write = `psql "$DATABASE_URL" -c "update runs set status = 'failed' where id = 'run_9'"`;
  const asked = await tool("run", { target: "Production database", command: write });
  assert.equal(asked.decision, "pending");
  assert.equal(asked.write, true);
  const approval = await f.db.one<any>(`select action, scope from approvals where id = $1`, [asked.approvalId]);
  assert.equal(approval.action, "access_write");
  assert.equal(approval.scope.command, write);
  assert.equal(approval.scope.grantId, "gnt_db");
  const before = f.hub.ran.length;
  // Auto-approve can never decide it.
  assert.equal((await f.commands.execute({ type: "approval.resolve", payload: { approvalId: asked.approvalId, decision: "approved", autoApprove: true } })).ok, false);
  // An approval for this write does not cover another command.
  const other = await tool("run", { target: "Production database", command: `psql "$DATABASE_URL" -c "delete from runs"`, approvalId: asked.approvalId });
  assert.equal(other.decision, "pending");
  assert.notEqual(other.approvalId, asked.approvalId);
  assert.deepEqual(await f.decide(asked.approvalId, "approved"), { ok: true });
  const done = await tool("run", { target: "Production database", command: write, approvalId: asked.approvalId });
  assert.equal(done.decision, "allow");
  assert.equal(f.hub.ran.length, before + 1);
  assert.equal(f.hub.ran.at(-1)!.env, undefined, "an approved write is not forced read-only");
  const again = await f.commands.investigateTool({ token: "token-1", op: "run", body: { target: "Production database", command: write, approvalId: asked.approvalId } });
  assert.equal(again.ok, false, "a write approval is used once");
});

test("an Autopilot agent lists runtimes, the repository's recorded checkouts and recent tool-call failures", async (t) => {
  const f = await fixture(t);
  await f.db.rows(
    `update runtimes set machine_id = 'm-mac', capabilities = $1::jsonb where id = 'rt_mac'`,
    [JSON.stringify({ adapters: ["claude"], protocol: 3, commit: "abc123def4567890", investigate: true, investigateLive: true, harnesses: [{ id: "claude", installed: true, version: "2.1.0", status: "ready" }] })],
  );
  await f.db.rows(`insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_app','proj_1','autopilot','/m/app','git@github.com:o/autopilot.git'), ('repo_docs','proj_1','docs','/m/docs',null)`);
  await f.db.rows(`insert into repo_local_sources (repo_id, machine_id, path) values ('repo_app','m-mac','/Users/me/autopilot')`);
  await f.store.append("ws_1", [{ type: "tool.call", payload: { runId: "run_x", name: "image.add", args: { caption: "after" }, ok: false, output: "No checkout is recorded for this workstream" } }], "worker");
  await f.store.append("ws_1", [{ type: "tool.call", payload: { runId: "run_x", name: "repo.tree", args: {}, ok: true, output: "fine" } }], "worker");

  const tool = await f.startRun();
  const requested = await tool("request", { kind: "control-plane", scope: "See why capture fails for this caller" });
  assert.equal(requested.state, "pending");
  const early = await f.commands.investigateTool({ token: "token-1", op: "read", body: { target: CONTROL_PLANE_TARGET_NAME, path: "runtimes" } });
  assert.equal(early.ok, false, "nothing is read before the user approves");
  assert.deepEqual(await f.decide(requested.approvalId, "approved", { reach: "computer" }), { ok: true });
  const target = await f.db.one<any>(`select reach from investigation_targets where id = $1`, [requested.targetId]);
  assert.equal(target.reach, "project", "the control plane runs on no computer");

  const later = await f.startRun();
  const runtimes = await later("read", { target: CONTROL_PLANE_TARGET_NAME, path: "runtimes" });
  const mac = runtimes.runtimes.find((item: any) => item.runtimeId === "rt_mac");
  assert.equal(mac.online, true);
  assert.equal(mac.worker.commit, "abc123def4567890");
  assert.equal(mac.worker.protocol, 3);
  assert.equal(mac.capabilities.investigateLive, true);
  assert.match(runtimes.output, /Mac Studio \(rt_mac\) · online/);

  const checkouts = await later("read", { target: CONTROL_PLANE_TARGET_NAME, path: "checkouts" });
  assert.deepEqual(checkouts.checkouts.find((repo: any) => repo.repoId === "repo_app").checkouts.map((c: any) => [c.computer, c.path]), [["Mac Studio", "/Users/me/autopilot"]]);
  assert.deepEqual(checkouts.checkouts.find((repo: any) => repo.repoId === "repo_docs").checkouts, []);
  assert.match(checkouts.output, /No checkout is recorded on any computer/);

  const errors = await later("read", { target: CONTROL_PLANE_TARGET_NAME, path: "tool-errors" });
  assert.equal(errors.toolErrors.length, 1);
  assert.equal(errors.toolErrors[0].tool, "image.add");
  assert.match(errors.toolErrors[0].error, /No checkout is recorded/);
  // Nothing runs on a computer for it, and it answers reads only.
  assert.equal(f.hub.ran.length, 0);
  assert.equal((await f.commands.investigateTool({ token: "token-2", op: "run", body: { target: CONTROL_PLANE_TARGET_NAME, command: "ls" } })).ok, false);
});

test("the first use of one of the user's logins on a computer asks; reads through it then don't, writes always do", async (t) => {
  const f = await fixture(t);
  const tool = await f.startRun();
  await approvedTarget(f, tool);
  const read = "gcloud logging read 'severity>=ERROR' --limit 20";
  const first = await tool("run", { target: "MyApp (dev build)", command: read });
  assert.equal(first.decision, "pending");
  assert.equal(first.login, "gcloud");
  const approval = await f.db.one<any>(`select action, scope from approvals where id = $1`, [first.approvalId]);
  assert.equal(approval.action, "investigate_target");
  assert.equal(approval.scope.kind, "login");
  assert.deepEqual(await f.decide(first.approvalId, "approved", { reach: "computer" }), { ok: true });

  const later = await f.startRun();
  const ran = await later("run", { target: "MyApp (dev build)", command: read });
  assert.equal(ran.decision, "allow");
  const call = (await f.events("tool.call")).at(-1)!.payload as any;
  assert.deepEqual(call.args.logins, ["gcloud"]);
  const login = (await f.commands.investigations.overview()).targets.find((target) => target.kind === "login")!;
  assert.equal(login.login, "gcloud");
  assert.match(login.lastUsedFor ?? "", /gcloud logging read/);

  // A write through the login asks even with an allow rule, and cannot be remembered.
  await f.commands.investigations.addRule({ level: "project", behavior: "allow", pattern: "Run(gcloud:*)", projectId: "proj_1" }, "local-user");
  const write = await later("run", { target: "MyApp (dev build)", command: "gcloud run jobs execute migrate --region europe-west1" });
  assert.equal(write.decision, "pending");
  const writeApproval = await f.db.one<any>(`select action, scope from approvals where id = $1`, [write.approvalId]);
  assert.equal(writeApproval.scope.write, true);
  assert.equal(writeApproval.scope.prefix, null);
  assert.equal((await f.decide(write.approvalId, "approved", { remember: true })).ok, false);

  // Revoking the login asks again on the next command.
  assert.deepEqual(await f.commands.investigations.revokeTarget(login.id, "local-user"), { ok: true });
  assert.equal((await later("run", { target: "MyApp (dev build)", command: read })).decision, "pending");
});

test("my computer is the one the user's app acts from, not the one the agent runs on", async (t) => {
  const f = await fixture(t);
  resetUserMachineCache();
  t.after(() => resetUserMachineCache());
  await f.db.rows(`update runtimes set machine_id = case id when 'rt_mac' then 'mach_studio' else 'mach_book' end`);
  await recordUserMachine(f.db, "mach_book");
  const tool = await f.startRun();

  const targets = await tool("targets");
  assert.deepEqual(targets.userComputer, { runtimeId: "rt_book", name: "MacBook Pro" });
  const book = targets.computers.find((computer: any) => computer.runtimeId === "rt_book");
  const studio = targets.computers.find((computer: any) => computer.runtimeId === "rt_mac");
  assert.equal(book.user, true);
  assert.equal(studio.user, false);
  assert.equal(studio.current, true, "the run itself is on the Mac Studio");

  // A login request that names no computer goes to the user's computer.
  const login = await tool("request", { kind: "login", login: "gcloud", scope: "Read the Cloud Run job logs" });
  const approval = await f.db.one<any>(`select scope from approvals where id = $1`, [login.approvalId]);
  assert.equal(approval.scope.computer, "MacBook Pro");

  // So does an app target.
  const app = await tool("request", { name: "MyApp (dev build)", scope: "Read its logs", logs: [`${LOG}/app.log`] });
  assert.equal((await f.db.one<any>(`select scope from approvals where id = $1`, [app.approvalId])).scope.computer, "MacBook Pro");

  // The user's computer runs no worker: the agent is told, never sent elsewhere.
  resetUserMachineCache();
  await recordUserMachine(f.db, "mach_elsewhere");
  const refused = await f.commands.investigateTool({ token: "token-1", op: "request", body: { kind: "login", login: "aws", scope: "Read S3" } });
  assert.equal(refused.ok, false);
  assert.match(refused.error ?? "", /user's computer runs no Autopilot worker/);
});

async function approvedControlPlane(f: Awaited<ReturnType<typeof fixture>>) {
  const tool = await f.startRun();
  const requested = await tool("request", { kind: "control-plane", scope: "Read the workstream the user reported" });
  const asked = (await f.events("approval.requested")).find((event) => (event.payload as any).approvalId === requested.approvalId)!;
  assert.match((asked.payload as any).detail, /Reads: Its API \(GET \/api\/…\) with your access; your token stays on the control plane/);
  assert.deepEqual(await f.decide(requested.approvalId, "approved"), { ok: true });
  return f.startRun();
}

test("an approved control plane reads its own API with the user's access, never showing the token", async (t) => {
  const f = await fixture(t);
  const token = "operator-token-0123456789abcdef";
  const app = Fastify();
  registerAuth(app, { apiToken: token, workerToken: token });
  app.get("/api/projects", async () => ({ projects: [{ id: "proj_1", name: "Autopilot" }], echo: token }));
  app.get("/api/stream", async (_req, reply) => {
    reply.raw.writeHead(200, { "content-type": "text/event-stream" });
    reply.raw.write("data: {}\n\n");
    return reply;
  });
  await app.listen({ host: "127.0.0.1", port: 0 });
  t.after(() => app.close());
  const base = `http://127.0.0.1:${(app.server.address() as { port: number }).port}`;

  // Without the user's access the control plane answers 401: the failure this read replaces.
  assert.equal((await fetch(`${base}/api/projects`)).status, 401);

  f.commands.investigations.attachControlPlaneApi(controlPlaneApi(base, token));
  const tool = await approvedControlPlane(f);
  const projects = await tool("read", { target: CONTROL_PLANE_TARGET_NAME, path: "/api/projects" });
  assert.equal(projects.status, 200);
  assert.equal(projects.ran, true);
  assert.match(projects.output, /"name":"Autopilot"/);
  assert.doesNotMatch(projects.output, new RegExp(token), "the operator token never reaches the run");
  // A URL to the control plane is read from the control plane itself.
  assert.equal((await tool("read", { target: CONTROL_PLANE_TARGET_NAME, path: "http://192.168.2.188:3011/api/projects" })).status, 200);
  // A stream is not read, and sign-in is refused.
  assert.match((await tool("read", { target: CONTROL_PLANE_TARGET_NAME, path: "/api/stream" })).output, /a stream/);
  const signIn = await f.commands.investigateTool({ token: "token-2", op: "read", body: { target: CONTROL_PLANE_TARGET_NAME, path: "/api/auth/session" } });
  assert.equal(signIn.ok && (signIn.result as any).ok, false);
  const call = (await f.events("tool.call")).find((event) => (event.payload as any).args?.path === "GET /api/projects");
  assert.ok(call, "the read is kept on the run");
  assert.equal(f.hub.ran.length, 0, "nothing runs on a computer for it");
});

test("a control-plane read names an API path, a view or nothing it reads", () => {
  assert.equal(controlPlaneApiPath("/api/workstreams/ws_1?cursor=3"), "/api/workstreams/ws_1?cursor=3");
  assert.equal(controlPlaneApiPath("http://192.168.2.188:3011/api/projects"), "/api/projects");
  assert.equal(controlPlaneApiPath("/api/../etc/passwd"), null);
  assert.equal(controlPlaneApiPath("runtimes"), null);
  assert.equal(controlPlaneApiPath("file:///api/x"), null);
  assert.equal(controlPlaneApiRefusal("/api/projects"), null);
  for (const path of ["/api/auth/login", "/api/worker", "/api/git/repo/info/refs", "/api/agent/tools/x"]) assert.ok(controlPlaneApiRefusal(path), path);
  assert.equal(controlPlaneApiRefusal("/api/workers-list"), null, "a prefix matches whole segments");
});

test("a read that meets an Autopilot control plane's 401 is pointed at the control-plane target", async (t) => {
  const f = await fixture(t);
  const tool = await f.startRun();
  await approvedTarget(f, tool);
  f.hub.investigateExec = (input) => {
    f.hub.ran.push(input);
    return Promise.resolve({ ok: true, detail: "Exited with status 0", output: "HTTP/1.1 401 Unauthorized\nx-autopilot-auth: required\n\n{}", exitCode: 0 });
  };
  await f.commands.investigations.addRule({ level: "project", behavior: "allow", pattern: "Fetch(domain:localhost)", projectId: "proj_1" }, "local-user");
  const read = await tool("read", { target: "MyApp (dev build)", path: "http://localhost:3001/api/projects" });
  assert.equal(read.decision, "allow", JSON.stringify(read));
  assert.equal(read.hint, CONTROL_PLANE_AUTH_HINT);
});
