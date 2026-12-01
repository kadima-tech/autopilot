import assert from "node:assert/strict";
import test from "node:test";
import Fastify from "fastify";
import { SUPERVISOR_ID, VOICE_CHAT_ID, VOICE_RULES, type ChatRef } from "@autopilot/contracts";
import { registerAuth } from "./auth";
import { registerChatRoutes } from "../chat-routes";
import { registerVoiceRoutes } from "../voice-routes";
import type { StreamMessage } from "./store";
import { HEAD_OF_PRODUCT_TOOLS, VOICE_TOOLS } from "./voice";
import { voiceMatchScore } from "./voice-fast";
import { voiceContext, voiceFixture } from "./voice.fixture";

const fixture = (t: Parameters<typeof voiceFixture>[0], runtime?: Record<string, unknown>) => voiceFixture(t, "codex", runtime);

const VOICE: ChatRef = { surface: "supervisor", id: VOICE_CHAT_ID };
const HEAD: ChatRef = { surface: "supervisor", id: SUPERVISOR_ID };
const OPERATOR = "operator-token-at-least-24-characters";

test("the voice chat and the Head of Product keep separate transcripts and separate active turns", async t => {
  const f = await fixture(t);
  const spoken = await f.voice.message({ text: "What is going on today?", requestKey: "v1" });
  const typed = await f.engine.send(HEAD, { text: "Give me the portfolio report", requestKey: "h1" });
  assert.ok(spoken.turnId && typed.turnId && spoken.turnId !== typed.turnId);
  const active = await f.db.rows<any>(`select chat_id from chat_turns where surface='supervisor' and status='queued' order by chat_id`);
  assert.deepEqual(active.map(row => row.chat_id), [SUPERVISOR_ID, VOICE_CHAT_ID]);
  await assert.rejects(f.voice.message({ text: "And again", requestKey: "v2" }), /routing your message/);

  const voiceView = await f.engine.view(VOICE);
  const headView = await f.engine.view(HEAD);
  assert.deepEqual(voiceView.entries.filter(e => e.kind === "text").map(e => e.text), ["What is going on today?"]);
  assert.deepEqual(headView.entries.filter(e => e.kind === "text").map(e => e.text), ["Give me the portfolio report"]);
  assert.equal(voiceView.entries.some(e => e.eventType === "pm.report"), false);
  assert.equal(voiceView.turn?.id, spoken.turnId);
  assert.equal(headView.turn?.id, typed.turnId);
  await assert.rejects(f.engine.view({ surface: "supervisor", id: "someone-else" }), /not found/);
});

test("a voice lease carries the token, the grants with usage and the voice prompt; a Head of Product lease carries its own tools", async t => {
  const f = await fixture(t);
  await f.engine.send(HEAD, { text: "Report", requestKey: "h1" });
  const head = (await f.supervisor.agent.claimNext("runtime", ["codex"]))!;
  assert.deepEqual(head.chat!.promptParts, ["role.supervisor", "ui.a2ui"]);
  assert.deepEqual(head.chat!.toolGrants.map(grant => grant.id), HEAD_OF_PRODUCT_TOOLS.map(tool => `supervisor.${tool}`));
  for (const grant of head.chat!.toolGrants) assert.equal(grant.url, `http://cp/api/voice/tools/${grant.id.slice("supervisor.".length)}`);
  assert.match(head.tools!.token, /^[0-9a-f]{64}$/);
  assert.equal((await f.db.one<any>(`select token from chat_turns where id=$1`, [head.runId]))!.token, head.tools!.token);
  // #764: the portfolio goes to a file the agent is told to read, and what the user asked is in the prompt itself.
  assert.match(head.chat!.contextFile!.objective, /\{path\}/);
  assert.equal(head.task.message, "The user's message:\nReport");
  assert.deepEqual(JSON.parse(head.task.objective).transcript, [{ type: "user.message", text: "Report" }]);

  const { lease } = await f.turn("What is going on today?");
  assert.equal(lease.purpose, "supervisor");
  assert.equal(lease.workstreamId, VOICE_CHAT_ID);
  assert.deepEqual(lease.chat!.promptParts, ["role.voice"]);
  assert.deepEqual(lease.chat!.toolGrants.map(grant => grant.id), VOICE_TOOLS.map(tool => `voice.${tool}`));
  for (const grant of lease.chat!.toolGrants) {
    assert.equal(grant.url, `http://cp/api/voice/tools/${grant.id.slice("voice.".length)}`);
    assert.match(grant.usage!, /\{.*\}/, `${grant.id} shows a JSON example`);
  }
  assert.match(lease.tools!.token, /^[0-9a-f]{64}$/);
  assert.equal((await f.db.one<any>(`select token from chat_turns where id=$1`, [lease.runId]))!.token, lease.tools!.token);
  const context = voiceContext(lease.task.objective);
  assert.deepEqual(context.message, { text: "What is going on today?", origin: "user" });
  assert.equal(context.notice, undefined);
  assert.equal(lease.chat!.contextFile, undefined, "the context is inline, not a file to read first");
  assert.deepEqual(context.portfolio.projects.map((project: any) => project.name), ["Atlas", "Beacon"]);
  assert.match(VOICE_RULES, /confirmationKey/);
});

test("a tool call needs the token of a running voice or Head of Product turn", async t => {
  const f = await fixture(t);
  await f.engine.send(HEAD, { text: "Report", requestKey: "h1" });
  const head = (await f.supervisor.agent.claimNext("runtime", ["codex"]))!;
  await f.db.rows(`update chat_turns set token='head-token' where id=$1`, [head.runId]);
  const live = await f.turn("What is going on today?");

  const app = Fastify();
  t.after(() => app.close());
  registerAuth(app, { apiToken: OPERATOR, workerToken: "worker-token-at-least-24-characters" });
  registerVoiceRoutes(app, f.voice);
  registerChatRoutes(app, { engine: f.engine });
  const call = (token: string, tool = "pending") => app.inject({ method: "POST", url: `/api/voice/tools/${tool}`,
    headers: token ? { authorization: `Bearer ${token}` } : {}, payload: { input: {} } });

  assert.equal((await call(live.token)).statusCode, 200);
  assert.equal((await call(live.token)).json().ok, true);
  for (const token of ["", "wrong", "run-token", OPERATOR]) assert.equal((await call(token)).statusCode, 401, token);
  assert.equal((await call(live.token, "merge_everything")).statusCode, 404);
  // The Head of Product reads and directs PMs; it never starts, stops or approves work itself.
  assert.equal((await call("head-token")).statusCode, 200);
  for (const tool of ["start_work", "stop_work", "decide", "show"]) assert.equal((await call("head-token", tool)).statusCode, 404, tool);
  await live.end();
  assert.equal((await call(live.token)).statusCode, 401, "a finished turn's token stops working");

  // The message, stop and chat routes take the operator, never a turn token.
  for (const headers of [{}, { authorization: `Bearer ${live.token}` }]) {
    assert.equal((await app.inject({ method: "POST", url: "/api/voice/messages", headers, payload: { text: "Hi", requestKey: "x" } })).statusCode, 401);
    assert.equal((await app.inject({ method: "POST", url: "/api/voice/stop", headers })).statusCode, 401);
    assert.equal((await app.inject({ method: "GET", url: "/api/voice/turns", headers })).statusCode, 401);
    assert.equal((await app.inject({ method: "GET", url: `/api/chat/supervisor/${VOICE_CHAT_ID}`, headers })).statusCode, 401);
  }
  const operator = { authorization: `Bearer ${OPERATOR}` };
  const listed = await app.inject({ method: "GET", url: "/api/voice/turns", headers: operator });
  assert.deepEqual([listed.statusCode, listed.json().turns[0].text], [200, "What is going on today?"]);
  assert.equal((await app.inject({ method: "GET", url: `/api/chat/supervisor/${VOICE_CHAT_ID}`, headers: operator })).statusCode, 200);
  assert.equal((await app.inject({ method: "POST", url: "/api/voice/messages", headers: operator, payload: { text: " ", requestKey: "x" } })).statusCode, 400);
  const sent = await app.inject({ method: "POST", url: "/api/voice/messages", headers: operator, payload: { text: "Hello", requestKey: "route" } });
  assert.equal(sent.statusCode, 200);
  assert.ok(sent.json().turnId);
  assert.deepEqual((await app.inject({ method: "POST", url: "/api/voice/stop", headers: operator })).json(), { stopped: true, turnId: sent.json().turnId });
});

test("status reads the portfolio and resolves a spoken reference", async t => {
  const f = await fixture(t);
  const { call } = await f.turn("Where is the login fix?");
  const portfolio = await call("status");
  assert.deepEqual(portfolio.projects.map((p: any) => [p.name, p.target]), [
    ["Atlas", { kind: "project", projectId: "atlas" }], ["Beacon", { kind: "project", projectId: "beacon" }]]);

  for (const query of ["COR-4262", "what about cor 4262 please"]) {
    const found = await call("status", { query });
    assert.equal(found.candidates.length, 1, query);
    assert.deepEqual(found.candidates[0].target, { kind: "task", projectId: "atlas", taskId: "ptask_login" });
    assert.equal(found.candidates[0].identifier, "COR-4262");
    assert.equal(found.candidates[0].projectName, "Atlas");
  }
  const fuzzy = await call("status", { query: "login redirect" });
  assert.equal(fuzzy.candidates[0].title, "Fix login redirect loop");
  const several = await call("status", { query: "invoices" });
  assert.deepEqual(several.candidates.map((c: any) => [c.kind, c.title]).sort(), [
    ["task", "Export invoices as CSV"], ["workstream", "Migrate the invoices table"]]);
  assert.deepEqual((await call("status", { query: "invoices", projectId: "atlas" })).candidates.map((c: any) => c.taskId), ["ptask_export"]);
  assert.deepEqual((await call("status", { query: "zebra crossing" })).candidates, []);

  const project = await call("status", { projectId: "atlas" });
  assert.deepEqual(project.tasks.map((task: any) => task.identifier).sort(), ["COR-4262", null]);
  assert.deepEqual(project.workstreams.map((w: any) => [w.workstreamId, w.run?.runId]), [["ws_run", "run_1"]]);
  assert.equal((await call("status", { projectId: "atlas", taskId: "cor-4262" })).task.taskId, "ptask_login");
  assert.equal((await call("status", { workstreamId: "ws_blocked" })).workstream.projectName, "Beacon");
  await assert.rejects(call("status", { projectId: "nope" }), /Project not found/);

  assert.equal(voiceMatchScore("COR 4262", { identifier: "COR-4262", title: "x" }), 1);
  assert.equal(voiceMatchScore("billing", { title: "Rework billing page" }) >= 0.5, true);
  assert.equal(voiceMatchScore("payments", { title: "Rework billing page" }), 0);
});

test("pending lists every kind of thing waiting on the user and never a configuration value", async t => {
  const f = await fixture(t);
  const { call } = await f.turn("What is going on today?");
  const pending = await call("pending");
  assert.equal(pending.count, 5);
  const byKind = Object.fromEntries(pending.items.map((item: any) => [item.kind, item]));
  assert.deepEqual(Object.keys(byKind).sort(), ["approval", "attention", "configuration", "decision", "refinement"]);
  assert.deepEqual(byKind.approval.target, { kind: "approval", projectId: "atlas", workstreamId: "ws_run", approvalId: f.approvalId });
  assert.match(byKind.approval.description, /Tidy the settings screen.*Atlas.*asks to run/);
  assert.deepEqual(byKind.decision.target, { kind: "decision", projectId: "atlas", conversationId: f.conversation, actionId: "pact_create" });
  assert.match(byKind.decision.description, /create the ticket "Add checkout retries"/);
  assert.equal(byKind.refinement.target.actionId, "pact_refine");
  assert.deepEqual(byKind.attention.target, { kind: "workstream", projectId: "beacon", workstreamId: "ws_blocked" });
  assert.match(byKind.attention.description, /Migrate the invoices table.*Needs database credentials/);
  assert.deepEqual(byKind.configuration.target, { kind: "settings", projectId: "atlas" });
  assert.match(byKind.configuration.description, /STRIPE_SECRET_KEY.*not spoken/);
  assert.equal(pending.items.some((item: any) => "value" in item), false);
  assert.deepEqual((await call("pending", { projectId: "beacon" })).items.map((item: any) => item.kind), ["attention"]);
});

test("show validates the target, fills in its project and puts ui.focus on the stream", async t => {
  const f = await fixture(t);
  const { call, lease } = await f.turn("Show me the stuck one");
  const stream: StreamMessage[] = [];
  f.store.bus.on("message", (message: StreamMessage) => stream.push(message));

  const shown = await call("show", { target: { kind: "workstream", workstreamId: "ws_blocked" }, reason: "This one is blocked" });
  assert.deepEqual(shown, { shown: true, target: { kind: "workstream", projectId: "beacon", workstreamId: "ws_blocked" } });
  await call("show", { target: { kind: "approval", workstreamId: "ws_run", approvalId: f.approvalId }, reason: "Waiting for you" });
  await call("show", { target: { kind: "needs-you" }, reason: "Everything waiting" });

  const focus = stream.filter((m: any) => m.kind === "chat" && m.event?.type === "ui.focus") as any[];
  assert.deepEqual(focus.map(m => [m.surface, m.id, m.event.turnId]), Array(3).fill(["supervisor", VOICE_CHAT_ID, lease.runId]));
  assert.deepEqual(focus.map(m => m.event.payload), [
    { target: { kind: "workstream", projectId: "beacon", workstreamId: "ws_blocked" }, reason: "This one is blocked" },
    { target: { kind: "approval", projectId: "atlas", workstreamId: "ws_run", approvalId: f.approvalId }, reason: "Waiting for you" },
    { target: { kind: "needs-you" }, reason: "Everything waiting" },
  ]);
  assert.ok(focus.every(m => typeof m.seq === "number"));

  await assert.rejects(call("show", { target: { kind: "task", projectId: "atlas" }, reason: "x" }), /A task target requires taskId/);
  await assert.rejects(call("show", { target: { kind: "task", projectId: "beacon", taskId: "ptask_login" }, reason: "x" }), /Ticket not found/);
  await assert.rejects(call("show", { target: { kind: "workstream", workstreamId: "ws_missing" }, reason: "x" }), /Workstream not found/);
  await assert.rejects(call("show", { target: { kind: "approval", workstreamId: "ws_blocked", approvalId: f.approvalId }, reason: "x" }), /Approval not found/);
  await assert.rejects(call("show", { target: { kind: "decision", projectId: "beacon", conversationId: f.conversation, actionId: "pact_create" }, reason: "x" }), /Decision not found/);
  assert.equal((await f.engine.view(VOICE)).entries.some(e => e.eventType === "ui.focus"), false, "a focus is a stream event, not a transcript line");
});

test("instruct_pm queues one PM turn for that project and returns the receipt", async t => {
  const f = await fixture(t);
  const { call, lease } = await f.turn("Tell Atlas to prioritise the login bug");
  const receipt = await call("instruct_pm", { projectId: "atlas", text: "Prioritise the login bug this week" });
  const again = await call("instruct_pm", { projectId: "atlas", text: "Prioritise the login bug this week" });
  assert.equal(receipt.status, "queued");
  assert.equal(receipt.projectName, "Atlas");
  assert.equal(receipt.conversationId, f.conversation);
  assert.equal(again.turnId, receipt.turnId);
  const turns = await f.db.rows<any>(`select id,conversation_id,status from chat_turns where surface='planning'`);
  assert.deepEqual(turns.map(row => [row.id, row.conversation_id]), [[receipt.turnId, f.conversation]]);
  const delivered = await f.db.rows<any>(`select payload from events where chat_surface='planning' and chat_id=$1 and type='user.message'`, [f.conversation]);
  assert.deepEqual(delivered.map(row => row.payload.text), ["Prioritise the login bug this week"]);
  const delegations = (await f.supervisor.overview()).delegations;
  assert.deepEqual(delegations.map(d => [d.projectId, d.turnId, d.state]), [["atlas", receipt.turnId, "queued"]]);
  const receipts = await f.db.rows<any>(`select turn_id from events where chat_surface='supervisor' and chat_id=$1 and type='supervisor.delegated'`, [VOICE_CHAT_ID]);
  assert.deepEqual(receipts.map(row => row.turn_id), [lease.runId]);
  await assert.rejects(call("instruct_pm", { projectId: "gone", text: "Hello" }), /no longer available/);
});

test("the Head of Product directs a PM: one PM turn in that project, its receipt in the Head of Product's chat", async t => {
  const f = await fixture(t);
  await f.engine.send(HEAD, { text: "Ask Atlas's PM to plan the login fix", requestKey: "h1" });
  const head = (await f.supervisor.agent.claimNext("runtime", ["codex"]))!;
  const call = async (tool: string, input: unknown) => (await f.voice.tool(head.tools!.token, tool, { input })).result as any;
  const status = await call("status", { projectId: "atlas" });
  assert.equal(status.project.name, "Atlas");
  const receipt = await call("instruct_pm", { projectId: "atlas", text: "Plan the login redirect fix for this week" });
  assert.equal(receipt.status, "queued");
  assert.equal(receipt.conversationId, f.conversation);
  const delivered = await f.db.rows<any>(`select payload from events where chat_surface='planning' and chat_id=$1 and type='user.message'`, [f.conversation]);
  assert.deepEqual(delivered.map(row => row.payload.text), ["Plan the login redirect fix for this week"]);
  const receipts = await f.db.rows<any>(`select chat_id,turn_id from events where chat_surface='supervisor' and type='supervisor.delegated'`);
  assert.deepEqual(receipts.map(row => [row.chat_id, row.turn_id]), [[SUPERVISOR_ID, head.runId]]);
  assert.deepEqual((await f.supervisor.overview()).delegations.map(d => [d.projectId, d.state]), [["atlas", "queued"]]);
  await assert.rejects(call("decide", { target: { kind: "approval", workstreamId: "ws_1", approvalId: f.approvalId }, decision: "approve" }), /Unknown voice tool/);
});

test("the confirmation protocol: nothing runs until the user answers in a later turn", async t => {
  const f = await fixture(t);
  const runStatus = async () => (await f.db.one<any>(`select status from runs where id='run_1'`))!.status;
  const first = await f.turn("Stop the settings work");
  const asked = await first.call("stop_work", { workstreamId: "ws_run" });
  assert.equal(asked.status, "confirm");
  assert.match(asked.say, /Stop the running work on workstream "Tidy the settings screen" in Atlas\?/);
  assert.match(asked.confirmationKey, /^[0-9a-f]{32}$/);
  assert.equal(await runStatus(), "running", "the first call performs nothing");
  const stored = (await f.db.one<any>(`select data from chat_turns where id=$1`, [first.lease.runId]))!.data.confirmations;
  assert.equal(stored.length, 1);
  assert.equal(stored[0].used, false);

  const stop = { workstreamId: "ws_run", confirmationKey: asked.confirmationKey };
  await assert.rejects(first.call("stop_work", stop), /the user has to answer first/);
  await first.end("Stop the running work on the settings screen?");

  const notice = await f.turn("An approval is waiting", { origin: "system", about: { kind: "approval", workstreamId: "ws_run", approvalId: f.approvalId } });
  await assert.rejects(notice.call("stop_work", stop), /a system notice is not an answer/);
  await notice.end();
  assert.equal(await runStatus(), "running");

  const answer = await f.turn("Yes, stop it");
  assert.equal((await answer.call("stop_work", { runId: "run_x", confirmationKey: asked.confirmationKey })).status, "nothing_to_stop");
  await assert.rejects(answer.call("decide", { target: { kind: "approval", workstreamId: "ws_run", approvalId: f.approvalId }, decision: "approve", confirmationKey: asked.confirmationKey }),
    /issued for a different action/);
  await assert.rejects(answer.call("stop_work", { workstreamId: "ws_run", confirmationKey: "0".repeat(32) }), /unknown confirmation key/);
  assert.equal(await runStatus(), "running", "a mismatched or unknown key performs nothing");

  const done = await answer.call("stop_work", stop);
  assert.deepEqual(done, { status: "done", stopped: true, runId: "run_1", target: { kind: "workstream", projectId: "atlas", workstreamId: "ws_run" } });
  assert.equal(await runStatus(), "cancelled");
  assert.deepEqual(await answer.call("stop_work", { workstreamId: "ws_run" }), { status: "nothing_to_stop", say: "Nothing is running there right now." });
});

test("a confirmation key is single-use and expires after five minutes", async t => {
  const f = await fixture(t);
  const target = { kind: "decision", projectId: "atlas", conversationId: f.conversation, actionId: "pact_create" };
  const status = async (id: string) => (await f.db.one<any>(`select status from planning_actions where id=$1`, [id]))!.status;

  const first = await f.turn("Reject the retries ticket");
  const asked = await first.call("decide", { target, decision: "reject" });
  assert.match(asked.say, /create the ticket "Add checkout retries".*Reject it\?/);
  await first.end(asked.say);
  f.clock.now += 5 * 60 * 1000 + 1;
  const late = await f.turn("Yes");
  await assert.rejects(late.call("decide", { target, decision: "reject", confirmationKey: asked.confirmationKey }), /expired/);
  assert.equal(await status("pact_create"), "pending");

  const again = await late.call("decide", { target, decision: "reject" });
  await late.end();
  const answer = await f.turn("Yes, reject it");
  await assert.rejects(answer.call("decide", { target, decision: "approve", confirmationKey: again.confirmationKey }), /different action/);
  const done = await answer.call("decide", { target, decision: "reject", confirmationKey: again.confirmationKey });
  assert.equal(done.status, "done");
  assert.equal(await status("pact_create"), "dismissed");
  await assert.rejects(answer.call("decide", { target, decision: "reject", confirmationKey: again.confirmationKey }), /no longer waiting/);

  // The same key on a second, still-pending action of the same shape is refused as used or mismatched.
  const other = { ...target, actionId: "pact_refine" };
  await assert.rejects(answer.call("decide", { target: other, decision: "reject", confirmationKey: again.confirmationKey }), /different action/);
  await f.db.rows(`update planning_actions set status='pending' where id='pact_create'`);
  await assert.rejects(answer.call("decide", { target, decision: "reject", confirmationKey: again.confirmationKey }), /already used/);
  assert.equal(await status("pact_create"), "pending");
});

test("decide resolves a tool approval through the approval command, with the spoken words as its note", async t => {
  const f = await fixture(t);
  const target = { kind: "approval", workstreamId: "ws_run", approvalId: f.approvalId };
  const first = await f.turn("Approve that tool call");
  const asked = await first.call("decide", { target, decision: "approve" });
  assert.match(asked.say, /asks to run .*Approve it\?/);
  assert.equal((await f.db.one<any>(`select status from approvals where id=$1`, [f.approvalId]))!.status, "pending");
  await first.end();
  const answer = await f.turn("Yes go ahead");
  const done = await answer.call("decide", { target, decision: "approve", confirmation: "Yes go ahead", confirmationKey: asked.confirmationKey });
  assert.equal(done.status, "done");
  assert.deepEqual(done.target, { ...target, projectId: "atlas" });
  const approval = (await f.db.one<any>(`select status,note,resolved_by from approvals where id=$1`, [f.approvalId]))!;
  assert.deepEqual([approval.status, approval.note, approval.resolved_by], ["approved", 'Approved by voice: "Yes go ahead"', "voice"]);
  await assert.rejects(answer.call("decide", { target: { kind: "project", projectId: "atlas" }, decision: "approve" }), /Only a pending decision or approval/);
});

test("start_work goes through the board start: autonomy decides, and several repositories need a choice", async t => {
  const f = await fixture(t);
  const first = await f.turn("Start the login fix and the billing rework");
  const choose = await first.call("start_work", { projectId: "beacon", taskId: "BEA-7" });
  assert.equal(choose.status, "choose_repository");
  assert.deepEqual(choose.repositories, [{ id: "repo_api", name: "api" }, { id: "repo_app", name: "app" }]);
  assert.match(choose.say, /Beacon has 2 repositories.*api, app/);
  assert.equal((await first.call("start_work", { projectId: "beacon", taskId: "BEA-7", repoId: "nope" })).status, "choose_repository");

  const delegate = await first.call("start_work", { projectId: "atlas", taskId: "COR-4262" });
  assert.equal(delegate.status, "confirm");
  assert.equal(delegate.say, 'Start work on COR-4262, "Fix login redirect loop" in Atlas?');
  const review = await first.call("start_work", { projectId: "beacon", taskId: "ptask_billing", repoId: "app" });
  assert.match(review.say, /Start work on BEA-7, "Rework billing page" in Beacon\? This project asks for approval/);
  assert.equal((await f.db.rows(`select id from workstreams where project_task_id in ('ptask_login','ptask_billing')`)).length, 0);
  await first.end();

  const answer = await f.turn("Yes, both");
  await assert.rejects(answer.call("start_work", { projectId: "beacon", taskId: "ptask_billing", repoId: "api", confirmationKey: review.confirmationKey }), /different action/);
  const started = await answer.call("start_work", { projectId: "atlas", taskId: "COR-4262", confirmationKey: delegate.confirmationKey });
  assert.equal(started.status, "done");
  assert.equal(started.startState, "started");
  assert.equal(started.requiresApproval, false);
  assert.deepEqual(started.target, { kind: "workstream", projectId: "atlas", workstreamId: started.workstreamId });
  const login = (await f.db.one<any>(`select status,sync_state from project_tasks where id='ptask_login'`))!;
  assert.equal(login.status, "in_progress");
  assert.equal(login.sync_state.lastStart.trigger, "voice");
  assert.equal(login.sync_state.lastStart.actor, "voice");

  const gated = await answer.call("start_work", { projectId: "beacon", taskId: "ptask_billing", repoId: "app", confirmationKey: review.confirmationKey });
  assert.equal(gated.startState, "approval");
  assert.equal(gated.requiresApproval, true);
  assert.deepEqual(gated.target, { kind: "approval", projectId: "beacon", workstreamId: gated.workstreamId, approvalId: gated.approvalId });
  const workstream = (await f.db.one<any>(`select repo_id from workstreams where id=$1`, [gated.workstreamId]))!;
  assert.equal(workstream.repo_id, "repo_app");
  assert.equal((await f.db.one<any>(`select status from runs where workstream_id=$1`, [gated.workstreamId]))!.status, "pending_approval");
});

test("a voice draft is forwarded while the agent streams; the final message is what is spoken", async t => {
  const f = await fixture(t);
  const { fence, lease, end } = await f.turn("What is going on today?");
  const stream: any[] = [];
  f.store.bus.on("message", (message: any) => { if (message.kind === "chat" && message.event) stream.push(message); });
  const send = (type: string, payload: Record<string, unknown>) => f.supervisor.agent.onEvent("runtime", { ...fence, event: { type, payload } });
  await send("agent.message", { text: "Two things" });
  await send("tool.call", { name: "shell", callId: "c1", phase: "started", args: { command: "autopilot tool voice.pending '{}'" } });
  await send("agent.message", { text: "Two things need you." });
  const drafts = stream.filter(m => m.event.type === "agent.message").map(m => [m.id, m.event.turnId, m.event.payload.text, m.event.payload.final]);
  assert.deepEqual(drafts, [[VOICE_CHAT_ID, lease.runId, "Two things", false], [VOICE_CHAT_ID, lease.runId, "Two things need you.", false]]);
  assert.deepEqual((await f.engine.view(VOICE)).entries.filter(e => e.kind === "text").map(e => e.text), ["What is going on today?"], "a draft is not a transcript line");

  await end("Two things need you: an approval on Atlas and a blocked migration on Beacon.");
  const final = stream.filter(m => m.event.type === "agent.message").at(-1);
  assert.deepEqual([final.event.payload.text, final.event.payload.final], ["Two things need you: an approval on Atlas and a blocked migration on Beacon.", true]);
  assert.deepEqual(stream.filter(m => m.event.type === "turn.status").map(m => m.event.payload.status), ["completed"]);
  assert.deepEqual((await f.engine.view(VOICE)).entries.filter(e => e.kind === "text").map(e => [e.role, e.text]), [
    ["user", "What is going on today?"], ["agent", "Two things need you: an approval on Atlas and a blocked migration on Beacon."]]);

  // The next turn reads the conversation without the drafts.
  const next = await f.turn("Thanks, and Beacon?");
  assert.deepEqual(voiceContext(next.lease.task.objective).transcript.map((entry: any) => entry.role), ["user", "you", "user"]);

  // The Head of Product still withholds its draft until completion.
  await f.engine.send(HEAD, { text: "Report", requestKey: "h1" });
  const head = (await f.supervisor.agent.claimNext("runtime", ["codex"]))!;
  stream.length = 0;
  await f.supervisor.agent.onEvent("runtime", { runId: head.runId, leaseId: head.leaseId, epoch: head.epoch, event: { type: "agent.message", payload: { text: "Unchecked" } } });
  assert.equal(stream.some(m => m.event.type === "agent.message"), false);
});

test("a system notice names its item for the agent, and is refused while a voice turn is active", async t => {
  const f = await fixture(t);
  const about = { kind: "approval", workstreamId: "ws_run", approvalId: f.approvalId };
  const notice = await f.turn("A tool approval is waiting on the settings workstream", { origin: "system", about });
  const context = voiceContext(notice.lease.task.objective);
  assert.deepEqual(context.message, { text: "A tool approval is waiting on the settings workstream", origin: "system" });
  assert.match(context.notice, /system notice.*voice\.show.*one short question/);
  assert.deepEqual(context.about.target, { ...about, projectId: "atlas" });
  const pending = await notice.call("pending");
  assert.equal(context.about.description, pending.items.find((item: any) => item.kind === "approval").description);
  const stored = await f.db.one<any>(`select payload from events where chat_surface='supervisor' and chat_id=$1 and type='user.message'`, [VOICE_CHAT_ID]);
  assert.equal(stored!.payload.origin, "system");
  assert.equal((await f.engine.view(VOICE)).entries.find(e => e.kind === "text")!.role, "system");

  const interrupting = f.voice.message({ text: "Another approval is waiting", requestKey: "sys2", origin: "system", about });
  await assert.rejects(interrupting, (error: any) => error.status === 409);
  assert.equal((await f.db.rows(`select id from chat_turns where surface='supervisor'`)).length, 1);
  await notice.end("Atlas wants to run a package install. Should I approve it?");
  await assert.rejects(f.voice.message({ text: "Gone", requestKey: "sys3", origin: "system", about: { ...about, approvalId: "apv_missing" } }), /Approval not found/);
  assert.ok((await f.voice.message({ text: "Another approval is waiting", requestKey: "sys2", origin: "system", about })).turnId);
});

test("without a runtime that runs the voice role, a message gets the sourced status fallback", async t => {
  const f = await fixture(t, { supervisorChat: true });
  const result = await f.voice.message({ text: "What is going on today?", requestKey: "v1" });
  assert.equal(result.turnId, undefined);
  assert.equal((await f.db.rows(`select id from chat_turns`)).length, 0);
  const entries = (await f.engine.view(VOICE)).entries.filter(e => e.kind === "text");
  assert.deepEqual(entries.map(e => e.role), ["user", "agent"]);
  assert.match(entries[1]!.text!, /No usable supervisor agent is available[\s\S]*Atlas/);
  // The Head of Product still reaches that runtime.
  assert.ok((await f.engine.send(HEAD, { text: "Report", requestKey: "h1" })).turnId);

  // A queued voice turn is never leased to a runtime that lost the capability.
  await f.db.rows(`update runtimes set capabilities=capabilities||'{"voiceChat":true}'::jsonb`);
  assert.ok((await f.voice.message({ text: "And now?", requestKey: "v2" })).turnId);
  await f.db.rows(`update runtimes set capabilities=capabilities-'voiceChat'`);
  const lease = await f.supervisor.agent.claimNext("runtime", ["codex"]);
  assert.equal(lease?.workstreamId, SUPERVISOR_ID);
  assert.equal(await f.supervisor.agent.claimNext("runtime", ["codex"]), null);
});
