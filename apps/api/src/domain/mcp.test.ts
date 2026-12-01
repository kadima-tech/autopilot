import assert from "node:assert/strict";
import test from "node:test";
import { MCP_DEFAULT_SCOPES, type CommandInput } from "@autopilot/contracts";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import { CommandService } from "./commands";
import { EventStore } from "./store";
import { PlanningService } from "./planning";
import { hashMcpToken, McpRefusal } from "./mcp-access";
import { McpService } from "./mcp";
import { handleMcpRequest } from "../mcp-protocol";

/**
 * A client granted the default scopes on one project, stored as the Rust
 * server's `POST /api/mcp/clients` stores one (apps/server/src/domain/mcp.rs);
 * this API only authenticates it.
 */
async function addMcpClient(db: Db, name: string, projectId: string) {
  const id = "mcp_0000000001";
  const token = "apmcp_test-token-for-the-mcp-protocol-tests";
  await db.rows(
    `insert into mcp_clients (id, name, token_hash, token_prefix, created_by) values ($1, $2, $3, $4, 'local-user')`,
    [id, name, hashMcpToken(token), token.slice(0, 12)],
  );
  await db.rows(
    `insert into mcp_grants (id, client_id, project_id, scopes, created_by) values ('mcpgrant_0000000001', $1, $2, $3::jsonb, 'local-user')`,
    [id, projectId, JSON.stringify(MCP_DEFAULT_SCOPES)],
  );
  return { token, client: { id } };
}

/** Revoking a grant or a client, as the Rust server's routes do. */
async function revokeMcpGrant(db: Db, clientId: string, projectId: string): Promise<boolean> {
  const row = await db.one(
    `update mcp_grants set revoked_at = now(), updated_at = now() where client_id = $1 and project_id = $2 and revoked_at is null returning id`,
    [clientId, projectId],
  );
  return Boolean(row);
}

async function revokeMcpClient(db: Db, clientId: string): Promise<boolean> {
  const row = await db.one(`update mcp_clients set revoked_at = now() where id = $1 and revoked_at is null returning id`, [clientId]);
  if (row) await db.rows(`update mcp_grants set revoked_at = now(), updated_at = now() where client_id = $1 and revoked_at is null`, [clientId]);
  return Boolean(row);
}

async function fixture() {
  const db = await openMemoryDb();
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one'),('p2','Two','two')`);
  await db.rows(
    `insert into project_tasks(id,project_id,title,objective,status)
     values('task1','p1','First task','Ship the first outcome','backlog'),
           ('task2','p2','Other task','Not this project','backlog')`,
  );
  const store = new EventStore(db);
  const executed: Array<{ command: CommandInput; actor: string }> = [];
  // The planning application path only needs the command result here; the
  // command implementation's repository/worktree work is covered by its own
  // tests. The assertion that matters is which command reached it and under
  // which actor.
  // What the fleet's capacity check answers; null while a slot is free.
  const capacity = { refusal: null as string | null };
  const commands = {
    execute: async (command: CommandInput, actor: string) => {
      executed.push({ command, actor });
      if (command.type === "project.create") {
        // Stands in for CommandService.createProject: the row the app lists.
        const slug = command.payload.name.toLowerCase();
        if (await db.one(`select id from projects where slug = $1`, [slug])) {
          return { ok: false, error: `A project named "${command.payload.name}" already exists` };
        }
        const projectId = `proj_${slug}`;
        await db.rows(`insert into projects(id,name,slug,description) values($1,$2,$3,$4)`, [
          projectId,
          command.payload.name,
          slug,
          command.payload.description,
        ]);
        const repositories = command.payload.repository ? ["repo1"] : [];
        return { ok: true, result: { projectId, repositories } };
      }
      return { ok: true, result: { workstreamId: "ws1", taskId: "task1", runId: "run1" } };
    },
    capacityRefusal: async () => capacity.refusal,
  } as unknown as CommandService;
  const planning = new PlanningService(db, store, commands, "/tmp/autopilot-mcp-tests", "http://localhost");
  await planning.saveSettings("p1", { autonomy: "review", maxWorkers: 2 });
  const created = await addMcpClient(db, "Claude Code", "p1");
  const mcp = new McpService(db, store, planning, commands);
  return {
    db,
    store,
    planning,
    mcp,
    token: created.token,
    client: created.client,
    executed,
    capacity,
    close: () => db.close(),
  };
}

async function rpc(
  mcp: McpService,
  token: string,
  body: Record<string, unknown>,
) {
  return handleMcpRequest(mcp, `Bearer ${token}`, body);
}

async function tool(
  mcp: McpService,
  token: string,
  name: string,
  args: Record<string, unknown>,
) {
  const response = await rpc(mcp, token, {
    jsonrpc: "2.0",
    id: 7,
    method: "tools/call",
    params: { name, arguments: args },
  });
  const body = response.body as any;
  return body?.result as {
    content: Array<{ type: string; text: string }>;
    structuredContent: any;
    isError: boolean;
  };
}

test("MCP authenticates, discovers scoped tools and never echoes the token", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const missing = await handleMcpRequest(f.mcp, undefined, {
    jsonrpc: "2.0",
    id: 1,
    method: "tools/list",
  });
  assert.equal(missing.status, 401);
  assert.match(JSON.stringify(missing.body), /Authentication required/i);

  const invalid = await handleMcpRequest(f.mcp, "Bearer not-a-real-token", {
    jsonrpc: "2.0",
    id: 1,
    method: "tools/list",
  });
  assert.equal(invalid.status, 401);
  assert.match(JSON.stringify(invalid.body), /invalid or has been revoked/i);

  const initialized = await rpc(f.mcp, f.token, {
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: { protocolVersion: "2025-03-26", clientInfo: { name: "test", version: "1" } },
  });
  assert.equal(initialized.status, 200);
  assert.equal((initialized.body as any).result.serverInfo.name, "autopilot");

  const listed = await rpc(f.mcp, f.token, { jsonrpc: "2.0", id: 2, method: "tools/list" });
  const payload = JSON.stringify(listed.body);
  assert.doesNotMatch(payload, new RegExp(f.token.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
  const tools = (listed.body as any).result.tools as Array<{
    name: string;
    description: string;
    _meta: { autopilot: { requiredScopes: string[] } };
  }>;
  assert.deepEqual(
    tools.map((entry) => entry.name),
    [
      "list_projects",
      "read_project",
      "list_tickets",
      "read_ticket",
      "list_notes",
      "read_note",
      "create_note",
      "propose_work",
      "create_project",
    ],
  );
  assert.deepEqual(
    tools.find((entry) => entry.name === "create_note")?._meta.autopilot.requiredScopes,
    ["note:create"],
  );
  assert.deepEqual(
    tools.find((entry) => entry.name === "propose_work")?._meta.autopilot.requiredScopes,
    ["work:propose"],
  );
  for (const entry of tools) {
    assert.ok(entry.description.length > 0);
    assert.doesNotMatch(entry.description, /apmcp_/);
  }
  // Only the prefix is ever listed, never the secret.
  const clients = await f.db.rows<any>(`select token_hash, token_prefix from mcp_clients`);
  assert.equal(clients.length, 1);
  assert.notEqual(clients[0].token_hash, f.token);
  assert.equal(String(clients[0].token_prefix).startsWith("apmcp_"), true);
  assert.equal(String(clients[0].token_prefix).length < f.token.length, true);
});

test("MCP grants are per project and revocation fails cleanly without changing state", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(
    `update mcp_grants set scopes = '["project:read","ticket:read"]'::jsonb
      where client_id = $1 and project_id = 'p1'`,
    [f.client.id],
  );

  const project = await tool(f.mcp, f.token, "read_project", { projectId: "p1" });
  assert.equal(project.isError, false, project.structuredContent?.error);
  assert.equal(project.structuredContent.projectId, "p1");

  const listed = await tool(f.mcp, f.token, "list_projects", {});
  assert.equal(listed.isError, false);
  assert.deepEqual(
    listed.structuredContent.projects.map((entry: { id: string }) => entry.id),
    ["p1"],
  );

  const foreign = await tool(f.mcp, f.token, "read_ticket", { taskId: "task2" });
  assert.equal(foreign.isError, true);
  assert.match(foreign.content[0]!.text, /no access/i);

  const noteDenied = await tool(f.mcp, f.token, "create_note", {
    projectId: "p1",
    body: "Should not be written",
    requestKey: "denied-note",
  });
  assert.equal(noteDenied.isError, true);
  assert.match(noteDenied.content[0]!.text, /note:create/);
  const noteCount = await f.db.one<any>(`select count(*)::int as n from project_notes`);
  assert.equal(noteCount?.n, 0);

  const workDenied = await tool(f.mcp, f.token, "propose_work", {
    taskId: "task1",
    requestKey: "denied-work",
  });
  assert.equal(workDenied.isError, true);
  assert.match(workDenied.content[0]!.text, /work:propose/);
  const actions = await f.db.one<any>(`select count(*)::int as n from planning_actions`);
  assert.equal(actions?.n, 0);

  // Revoking the project grant leaves the client token valid but removes that
  // project. The refusal is readable and no read succeeds.
  assert.equal(await revokeMcpGrant(f.db, f.client.id, "p1"), true);
  const revokedGrant = await tool(f.mcp, f.token, "read_project", { projectId: "p1" });
  assert.equal(revokedGrant.isError, true);
  assert.match(revokedGrant.content[0]!.text, /no access/i);
  const stillListed = await tool(f.mcp, f.token, "list_projects", {});
  assert.equal(stillListed.isError, false);
  assert.deepEqual(stillListed.structuredContent.projects, []);

  // Revoking the client invalidates the bearer token itself.
  assert.equal(await revokeMcpClient(f.db, f.client.id), true);
  const afterRevoke = await rpc(f.mcp, f.token, {
    jsonrpc: "2.0",
    id: 9,
    method: "tools/call",
    params: { name: "read_project", arguments: { projectId: "p1" } },
  });
  assert.equal(afterRevoke.status, 401);
  assert.match(JSON.stringify(afterRevoke.body), /invalid or has been revoked/i);
});

test("MCP note creation is attributed to the client and idempotent", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(
    `update mcp_grants set scopes = '["project:read","ticket:read","note:create"]'::jsonb
      where client_id = $1 and project_id = 'p1'`,
    [f.client.id],
  );

  const first = await tool(f.mcp, f.token, "create_note", {
    projectId: "p1",
    title: "From an external agent",
    body: "A note that must be attributable.",
    requestKey: "note-1",
  });
  assert.equal(first.isError, false, first.content[0]!.text);
  assert.equal(first.structuredContent.existed, false);
  const noteId = first.structuredContent.note.id as string;

  const second = await tool(f.mcp, f.token, "create_note", {
    projectId: "p1",
    title: "From an external agent",
    body: "A note that must be attributable.",
    requestKey: "note-1",
  });
  assert.equal(second.isError, false);
  assert.equal(second.structuredContent.existed, true);
  assert.equal(second.structuredContent.note.id, noteId);

  const notes = await f.db.rows<any>(`select * from project_notes`);
  assert.equal(notes.length, 1);
  assert.equal(notes[0].created_by, `mcp:${f.client.id}`);
  assert.equal(notes[0].updated_by, `mcp:${f.client.id}`);
  assert.equal(notes[0].captured_via, "mcp");

  const calls = await f.db.rows<any>(
    `select client_id, client_name, tool, outcome from mcp_calls order by created_at asc, id asc`,
  );
  assert.equal(calls.length, 2);
  for (const call of calls) {
    assert.equal(call.client_id, f.client.id);
    assert.equal(call.client_name, "Claude Code");
    assert.equal(call.tool, "create_note");
    assert.equal(call.outcome, "ok");
  }
});

test("MCP note reads default to unrefined notes and need the note:read scope", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(
    `insert into project_tasks(id,project_id,title,objective,status) values('tk-made','p1','Made ticket','x','backlog'),('tk-made2','p1','Second ticket','x','backlog')`,
  );
  await f.db.rows(
    `insert into project_notes(id,project_id,title,body,status,created_by,updated_by)
     values ('n-raw','p1','Raw one','raw body','raw','u','u'),
            ('n-shape','p1','Shaping one','shaping body','shaping','u','u'),
            ('n-other','p2','Other project','elsewhere','raw','u','u')`,
  );
  await f.db.rows(
    `insert into project_notes(id,project_id,title,body,status,promoted_task_id,promoted_at,created_by,updated_by)
     values ('n-prom','p1','Promoted one','promoted body','promoted','tk-made',now(),'u','u'),
            ('n-arch','p1','Archived after promotion','arch body','archived','tk-made2',now(),'u','u')`,
  );
  await f.db.rows(
    `insert into project_note_tickets(id,project_id,note_id,task_id)
     values ('l1','p1','n-prom','tk-made'),('l2','p1','n-arch','tk-made2')`,
  );
  await f.db.rows(
    `insert into project_notes(id,project_id,title,body,status,dismissed_at,dismissed_reason,created_by,updated_by)
     values ('n-dis','p1','Dismissed one','dismissed body','dismissed',now(),'Duplicate of another note','u','u')`,
  );

  // Without note:read the call is refused and nothing is returned.
  await f.db.rows(
    `update mcp_grants set scopes = '["project:read","note:create"]'::jsonb where client_id = $1`,
    [f.client.id],
  );
  const denied = await tool(f.mcp, f.token, "list_notes", { projectId: "p1" });
  assert.equal(denied.isError, true);
  assert.match(denied.content[0]!.text, /note:read/);

  // Note read is separable from note creation.
  await f.db.rows(
    `update mcp_grants set scopes = '["note:read"]'::jsonb where client_id = $1`,
    [f.client.id],
  );
  const byDefault = await tool(f.mcp, f.token, "list_notes", { projectId: "p1" });
  assert.equal(byDefault.isError, false, byDefault.content[0]!.text);
  assert.deepEqual(
    byDefault.structuredContent.notes.map((n: any) => n.id).sort(),
    ["n-raw", "n-shape"],
  );
  const first = byDefault.structuredContent.notes.find((n: any) => n.id === "n-raw");
  assert.equal(first.title, "Raw one");
  assert.equal(first.status, "raw");
  assert.equal(first.excerpt, "raw body");
  assert.ok(first.updatedAt);
  assert.equal(first.body, undefined);

  const promoted = await tool(f.mcp, f.token, "list_notes", { projectId: "p1", includePromoted: true });
  assert.deepEqual(
    promoted.structuredContent.notes.map((n: any) => n.id).sort(),
    ["n-arch", "n-prom", "n-raw", "n-shape"],
  );
  const prom = promoted.structuredContent.notes.find((n: any) => n.id === "n-arch");
  assert.equal(prom.status, "promoted");
  assert.deepEqual(prom.producedTickets, [{ id: "tk-made2", title: "Second ticket", status: "backlog" }]);

  const dismissed = await tool(f.mcp, f.token, "list_notes", { projectId: "p1", includeDismissed: true });
  assert.deepEqual(
    dismissed.structuredContent.notes.map((n: any) => n.id).sort(),
    ["n-dis", "n-raw", "n-shape"],
  );
  assert.equal(
    dismissed.structuredContent.notes.find((n: any) => n.id === "n-dis").dismissedReason,
    "Duplicate of another note",
  );

  // Single read: full body, state gated on an explicit request, project scoped.
  const read = await tool(f.mcp, f.token, "read_note", { projectId: "p1", noteId: "n-raw" });
  assert.equal(read.isError, false);
  assert.equal(read.structuredContent.note.body, "raw body");
  const hidden = await tool(f.mcp, f.token, "read_note", { projectId: "p1", noteId: "n-dis" });
  assert.equal(hidden.isError, true);
  assert.match(hidden.content[0]!.text, /includeDismissed/);
  const shown = await tool(f.mcp, f.token, "read_note", {
    projectId: "p1",
    noteId: "n-dis",
    includeDismissed: true,
  });
  assert.equal(shown.structuredContent.note.dismissedReason, "Duplicate of another note");
  const unknown = await tool(f.mcp, f.token, "read_note", { projectId: "p1", noteId: "nope" });
  assert.match(unknown.content[0]!.text, /Unknown note/);
  const crossProject = await tool(f.mcp, f.token, "read_note", { projectId: "p1", noteId: "n-other" });
  assert.match(crossProject.content[0]!.text, /Unknown note/);
  const noProject = await tool(f.mcp, f.token, "list_notes", { projectId: "p2" });
  assert.equal(noProject.isError, true);

  // Every call is attributed; revoking the grant stops reads.
  const calls = await f.db.rows<any>(`select client_id, tool, outcome from mcp_calls`);
  assert.ok(calls.length >= 9);
  for (const call of calls) assert.equal(call.client_id, f.client.id);
  assert.ok(calls.some((call) => call.tool === "read_note" && call.outcome === "refused"));
  await revokeMcpClient(f.db, f.client.id);
  const afterRevoke = await handleMcpRequest(f.mcp, `Bearer ${f.token}`, {
    jsonrpc: "2.0",
    id: 9,
    method: "tools/call",
    params: { name: "list_notes", arguments: { projectId: "p1" } },
  });
  assert.equal(afterRevoke.status, 401);
});

test("MCP work follows existing autonomy instead of inventing a start path", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(
    `update mcp_grants set scopes = '["project:read","ticket:read","work:propose"]'::jsonb
      where client_id = $1 and project_id = 'p1'`,
    [f.client.id],
  );

  // Review autonomy records a proposal for a human and starts nothing.
  const pending = await tool(f.mcp, f.token, "propose_work", {
    taskId: "task1",
    requestKey: "work-1",
    reason: "The external agent sees an eligible ticket.",
  });
  assert.equal(pending.isError, false, pending.content[0]!.text);
  assert.equal(pending.structuredContent.status, "pending");
  assert.equal(f.executed.length, 0);
  const pendingRow = await f.db.one<any>(
    `select * from planning_actions where id = $1`,
    [pending.structuredContent.actionId],
  );
  assert.equal(pendingRow.status, "pending");
  assert.equal(pendingRow.actor_name, "Claude Code");
  assert.equal(pendingRow.actor_id, f.client.id);
  const runs = await f.db.one<any>(`select count(*)::int as n from runs`);
  assert.equal(runs?.n, 0);

  // Delegate autonomy applies the same proposal through the existing path.
  await f.planning.saveSettings("p1", { autonomy: "delegate", maxWorkers: 2 });
  const applied = await tool(f.mcp, f.token, "propose_work", {
    taskId: "task1",
    requestKey: "work-2",
    reason: "Delegate autonomy allows this.",
  });
  assert.equal(applied.isError, false, applied.content[0]!.text);
  assert.equal(applied.structuredContent.status, "applied");
  assert.equal(f.executed.length, 1);
  assert.equal(f.executed[0]!.command.type, "task.create");
  assert.equal(f.executed[0]!.actor, `mcp:${f.client.id}`);

  // An active worker is refused with the existing readable reason and no new
  // proposal is created.
  await f.db.rows(
    `insert into workstreams(id,project_id,project_task_id,title,branch,status)
     values('ws1','p1','task1','Running','agent/running','running')`,
  );
  await f.db.rows(
    `insert into tasks(id,workstream_id,title) values('t1','ws1','Running')`,
  );
  await f.db.rows(
    `insert into runs(id,task_id,workstream_id,adapter,status) values('r1','t1','ws1','codex','running')`,
  );
  const before = await f.db.one<any>(`select count(*)::int as n from planning_actions`);
  const refused = await tool(f.mcp, f.token, "propose_work", {
    taskId: "task1",
    requestKey: "work-3",
    reason: "This should be refused.",
  });
  assert.equal(refused.isError, true);
  assert.match(refused.content[0]!.text, /already has an active worker/i);
  const after = await f.db.one<any>(`select count(*)::int as n from planning_actions`);
  assert.equal(after?.n, before?.n);
});

test("MCP exposes the client actor on the visible approval surface", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(
    `update mcp_grants set scopes = '["project:read","ticket:read","work:propose"]'::jsonb
      where client_id = $1 and project_id = 'p1'`,
    [f.client.id],
  );

  const pending = await tool(f.mcp, f.token, "propose_work", {
    taskId: "task1",
    requestKey: "actor-1",
    reason: "Attribution check.",
  });
  assert.equal(pending.isError, false);
  const conversations = await f.planning.list("p1");
  const external = conversations.find((conversation) => conversation.kind === "mcp");
  assert.ok(external);
  const detail = await f.planning.detail(external!.id);
  const action = detail.actions.find((entry) => entry.id === pending.structuredContent.actionId);
  assert.ok(action);
  assert.deepEqual(action!.actor, {
    kind: "mcp",
    id: f.client.id,
    name: "Claude Code",
  });
  const proposed = detail.events.find((event) => event.type === "action.proposed");
  assert.equal(proposed?.payload.actor.name, "Claude Code");
  await assert.rejects(
    f.planning.message(external!.id, { text: "hello", requestId: "external-chat" }),
    /cannot host a project-manager turn/i,
  );
});

test("MCP refuses cancelled tickets and unknown tools without leaking the token", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(`update project_tasks set status = 'cancelled' where id = 'task1'`);
  await f.db.rows(
    `update mcp_grants set scopes = '["project:read","ticket:read","work:propose"]'::jsonb
      where client_id = $1 and project_id = 'p1'`,
    [f.client.id],
  );

  const cancelled = await tool(f.mcp, f.token, "propose_work", {
    taskId: "task1",
    requestKey: "cancel-1",
  });
  assert.equal(cancelled.isError, true);
  assert.match(cancelled.content[0]!.text, /reopen this ticket/i);
  assert.equal(f.executed.length, 0);

  const unknown = await tool(f.mcp, f.token, "no_such_tool", {});
  assert.equal(unknown.isError, true);
  assert.match(unknown.content[0]!.text, /unknown tool/i);
  assert.doesNotMatch(JSON.stringify(unknown), new RegExp(f.token.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
});

test("MCP audit and call log never contain the bearer token", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const response = await tool(f.mcp, f.token, "read_project", { projectId: "p1" });
  assert.equal(response.isError, false);
  const calls = await f.db.rows<any>(`select * from mcp_calls`);
  assert.equal(calls.length, 1);
  assert.doesNotMatch(JSON.stringify(calls), new RegExp(f.token.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
  const clients = await f.db.rows<any>(`select * from mcp_clients`);
  assert.doesNotMatch(JSON.stringify(clients), new RegExp(f.token.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
});

test("MCP resolves a full-fleet refusal instead of leaving an actionable proposal", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(
    `update mcp_grants set scopes = '["project:read","ticket:read","work:propose"]'::jsonb
      where client_id = $1 and project_id = 'p1'`,
    [f.client.id],
  );
  await f.planning.saveSettings("p1", { autonomy: "delegate", maxWorkers: 8 });
  // Every agent slot is already consumed by unrelated work.
  f.capacity.refusal = "Every agent slot is in use: Studio runs 1 of 1 agents at once.";
  await f.db.rows(
    `insert into workstreams(id,project_id,title,branch,status)
     values('ws-other','p1','Other work','agent/other','running')`,
  );
  await f.db.rows(`insert into tasks(id,workstream_id,title) values('task-other','ws-other','Other work')`);
  await f.db.rows(
    `insert into runs(id,task_id,workstream_id,adapter,status)
     values('run-other','task-other','ws-other','codex','running')`,
  );

  const refused = await tool(f.mcp, f.token, "propose_work", {
    taskId: "task1",
    requestKey: "over-limit",
    reason: "This must hit the agent capacity limit.",
  });
  assert.equal(refused.isError, true);
  assert.match(refused.content[0]!.text, /Studio runs 1 of 1 agents at once/);
  const action = await f.db.one<any>(
    `select status, result from planning_actions order by created_at desc limit 1`,
  );
  assert.equal(action?.status, "failed");
  assert.match(String(action?.result?.error ?? ""), /Studio runs 1 of 1 agents at once/);
  const newWork = await f.db.one<any>(
    `select count(*)::int as n from runs where workstream_id <> 'ws-other'`,
  );
  assert.equal(newWork?.n, 0);
});

test("MCP access denies are typed refusals rather than crashes", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const foreign = await tool(f.mcp, f.token, "read_project", { projectId: "p2" });
  assert.equal(foreign.isError, true);
  assert.match(foreign.content[0]!.text, /no access/i);
  assert.equal(f.executed.length, 0);
  const refusal = new McpRefusal("A readable refusal");
  assert.equal(refusal.name, "McpRefusal");
});

test("MCP create_project is refused without the project:create permission", async (t) => {
  const f = await fixture();
  t.after(() => f.close());
  const before = await f.db.rows(`select id from projects`);

  const tools = ((await rpc(f.mcp, f.token, { jsonrpc: "2.0", id: 1, method: "tools/list" })).body as any).result
    .tools as Array<{ name: string; _meta: any }>;
  assert.deepEqual(
    tools.find((entry) => entry.name === "create_project")?._meta.autopilot.requiredScopes,
    ["project:create"],
  );

  // A client created with the default scopes does not have it.
  assert.equal((MCP_DEFAULT_SCOPES as readonly string[]).includes("project:create"), false);
  const refused = await tool(f.mcp, f.token, "create_project", { name: "Grok Ideas" });
  assert.equal(refused.isError, true);
  assert.match(refused.content[0]!.text, /project:create permission/);
  assert.match(refused.content[0]!.text, /Create new projects/);
  assert.equal(f.executed.length, 0);
  assert.equal((await f.db.rows(`select id from projects`)).length, before.length);

  const calls = await f.db.rows<any>(`select * from mcp_calls where tool = 'create_project'`);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].outcome, "refused");
});

test("MCP create_project creates a project through the app's command, without starting work", async (t) => {
  const f = await fixture();
  t.after(() => f.close());
  await f.db.rows(
    `update mcp_grants set scopes = '["project:read","note:create","project:create"]'::jsonb where client_id = $1`,
    [f.client.id],
  );

  const created = await tool(f.mcp, f.token, "create_project", {
    name: "  Grok Ideas ",
    description: "Things Grok wants built",
  });
  assert.equal(created.isError, false, created.content[0]?.text);
  assert.equal(created.structuredContent.projectId, "proj_grok ideas");
  assert.equal(created.structuredContent.name, "Grok Ideas");
  assert.equal(created.structuredContent.repositoryCount, 0);

  // The one command that ran is the app's own project.create; nothing started.
  assert.deepEqual(
    f.executed.map((entry) => [entry.command.type, entry.actor]),
    [["project.create", `mcp:${f.client.id}`]],
  );
  const payload = f.executed[0]!.command.payload as any;
  assert.equal(payload.name, "Grok Ideas");
  assert.equal(payload.description, "Things Grok wants built");
  assert.equal(payload.repository, undefined);
  assert.deepEqual(payload.repositories, []);
  assert.equal((await f.db.rows(`select id from workstreams`)).length, 0);

  // The client may use its new project like the one that allowed the call.
  const listed = await tool(f.mcp, f.token, "list_projects", {});
  assert.ok(listed.structuredContent.projects.some((p: any) => p.id === "proj_grok ideas"));
  const grant = await f.db.one<any>(`select scopes from mcp_grants where client_id = $1 and project_id = $2`, [
    f.client.id,
    "proj_grok ideas",
  ]);
  assert.deepEqual(grant.scopes, ["project:read", "note:create", "project:create"]);

  const calls = await f.db.rows<any>(`select * from mcp_calls where tool = 'create_project'`);
  assert.equal(calls[0].outcome, "ok");
  assert.equal(calls[0].project_id, "proj_grok ideas");

  // A name already in use is refused with the command's reason.
  const duplicate = await tool(f.mcp, f.token, "create_project", { name: "Grok Ideas" });
  assert.equal(duplicate.isError, true);
  assert.match(duplicate.content[0]!.text, /already exists/);
});

test("MCP create_project attaches an optional repository by remote URL only", async (t) => {
  const f = await fixture();
  t.after(() => f.close());
  await f.db.rows(
    `update mcp_grants set scopes = '["project:read","project:create"]'::jsonb where client_id = $1`,
    [f.client.id],
  );

  const withRepo = await tool(f.mcp, f.token, "create_project", {
    name: "Storefront",
    repository: { remoteUrl: "https://github.com/acme/storefront.git", defaultBranch: "develop" },
  });
  assert.equal(withRepo.isError, false, withRepo.content[0]?.text);
  assert.equal(withRepo.structuredContent.repositoryCount, 1);
  assert.deepEqual((f.executed[0]!.command.payload as any).repository, {
    remoteUrl: "https://github.com/acme/storefront.git",
    defaultBranch: "develop",
  });

  for (const remoteUrl of ["/Users/me/code/app", "file:///srv/app", "~/app"]) {
    const local = await tool(f.mcp, f.token, "create_project", { name: "Local", repository: { remoteUrl } });
    assert.equal(local.isError, true);
    assert.match(local.content[0]!.text, /remote URL/);
  }
  const blank = await tool(f.mcp, f.token, "create_project", { name: "  " });
  assert.equal(blank.isError, true);
  assert.match(blank.content[0]!.text, /project name is required/);
  assert.equal(f.executed.length, 1);
});
