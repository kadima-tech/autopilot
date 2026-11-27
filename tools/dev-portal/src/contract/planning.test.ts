// The planning area (docs/api/planning.yaml) against the running API.
import assert from "node:assert/strict";
import test from "node:test";
import { contract } from "./harness";

test("planning, supervisor and voice routes answer as documented", async (t) => {
  const api = await contract(t, ["planning"]);
  const projectId = "proj_notes";
  /** Board state is created with commands, sent directly: commands are the core area's to check. */
  const command = async (type: string, payload: unknown): Promise<any> => {
    const response = await fetch(`${api.api.base}/api/commands`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ type, payload }),
    });
    const body = (await response.json()) as { ok: boolean; result: unknown; error?: string };
    assert.ok(body.ok, `${type}: ${body.error}`);
    return body.result;
  };

  // The workspace and its PM conversations.
  assert.equal((await api.call("get", "/api/projects/{projectId}/planning", { params: { projectId } })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{projectId}/planning", { params: { projectId: "nope" } })).status, 404);
  const created = await api.call("post", "/api/projects/{projectId}/planning", { params: { projectId }, body: { title: "Q1 roadmap" } });
  assert.equal(created.status, 200);
  const pm: string = created.body.conversation.id;
  assert.equal((await api.call("post", "/api/projects/{projectId}/planning", { params: { projectId }, body: { title: "" } })).status, 400);
  assert.equal((await api.call("post", "/api/projects/{projectId}/planning", { params: { projectId: "nope" }, body: {} })).status, 404);

  const conversation = (id: string, query?: Record<string, string | number>) => api.call("get", "/api/planning/conversations/{id}", { params: { id }, query });
  assert.equal((await conversation(pm)).status, 200);
  assert.equal((await conversation(pm, { before: 1 })).status, 200);
  assert.equal((await conversation(pm, { before: "soon" })).status, 400);
  assert.equal((await conversation("pconv_missing")).status, 404);

  // A message needs a PM harness on a connected runtime, which this API has none of.
  const message = (id: string, body: unknown) => api.call("post", "/api/planning/conversations/{id}/messages", { params: { id }, body });
  assert.equal((await message(pm, { text: "Plan the export feature", requestId: "msg-1" })).status, 400);
  assert.equal((await message(pm, { text: "", requestId: "msg-2" })).status, 400);
  assert.equal((await message("pconv_missing", { text: "Hello", requestId: "msg-3" })).status, 404);
  assert.equal((await api.call("post", "/api/planning/conversations/{id}/stop", { params: { id: pm } })).status, 200);
  assert.equal((await api.call("post", "/api/planning/conversations/{id}/stop", { params: { id: "pconv_missing" } })).status, 404);

  // The design canvas's conversations: the project's own and a design ticket's.
  const canvas = (body: unknown, project = projectId) => api.call("post", "/api/projects/{projectId}/planning/canvas", { params: { projectId: project }, body });
  assert.equal((await canvas({})).status, 200);
  const feature = await command("projectTask.create", { projectId, title: "Export screen", needsDesign: true });
  const designTaskId: string = feature.task.designTicket.id;
  const ticketCanvas = await canvas({ designTaskId, fresh: true });
  assert.equal(ticketCanvas.status, 200);
  assert.equal(ticketCanvas.body.conversation.designTaskId, designTaskId);
  assert.equal((await canvas({ fresh: true })).status, 400);
  assert.equal((await canvas({ designTaskId: "ptask_missing" })).status, 404);
  assert.equal((await canvas({}, "nope")).status, 404);

  // Proposals: an MCP client proposes starting a worker, which lands pending in the external-agents conversation.
  const task = await command("projectTask.create", { projectId, title: "Add search", objective: "Search notes by title" });
  const client = await api.call("post", "/api/mcp/clients", { body: { name: "Contract test", projectId } });
  const propose = async (requestKey: string) => {
    const answer = await api.call("post", "/api/mcp", {
      token: client.body.token,
      body: { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "propose_work", arguments: { taskId: task.taskId, requestKey, reason: "Users asked for it" } } },
    });
    assert.equal(answer.body.result.isError, false, JSON.stringify(answer.body));
    return answer.body.result.structuredContent.actionId as string;
  };
  const decide = (id: string, actionId: string, body: unknown) =>
    api.call("post", "/api/planning/conversations/{id}/actions/{actionId}", { params: { id, actionId }, body });
  const first = await propose("first");
  const workspace = await api.call("get", "/api/projects/{projectId}/planning", { params: { projectId } });
  const external: string = workspace.body.conversations.find((c: { kind: string }) => c.kind === "mcp").id;
  assert.equal((await conversation(external)).body.actions[0].id, first);
  assert.equal((await decide(external, first, { decision: "later" })).status, 400);
  assert.equal((await decide(external, first, { decision: "dismiss" })).status, 200);
  assert.equal((await decide(external, first, { decision: "dismiss" })).status, 400, "a dismissed proposal is no longer live");
  assert.equal((await decide(external, "paction_missing", { decision: "apply" })).status, 404);
  const second = await propose("second");
  const applied = await decide(external, second, { decision: "apply" });
  assert.equal(applied.status, 200);
  assert.equal(applied.body.ok, true);
  assert.equal((await decide(external, second, { decision: "apply" })).status, 400, "a worker-start proposal starts one worker");
  assert.equal((await message(external, { text: "Hello", requestId: "msg-4" })).status, 400, "the external-agents conversation hosts no turn");

  // Breakouts.
  const breakout = (id: string, body: unknown) => api.call("post", "/api/planning/conversations/{id}/breakouts", { params: { id }, body });
  const opened = await breakout(pm, { title: "Login", problem: "Work out how users sign in." });
  assert.equal(opened.status, 200);
  assert.equal((await breakout(pm, { title: "", problem: "Untitled" })).status, 400);
  assert.equal((await breakout(opened.body.breakout.conversationId, { title: "Nested", problem: "Not allowed" })).status, 400);
  assert.equal((await breakout("pconv_missing", { title: "Login", problem: "Nowhere" })).status, 404);
  assert.equal((await conversation(opened.body.breakout.conversationId)).status, 200);
  const giveBack = (id: string, body: unknown) => api.call("post", "/api/planning/breakouts/{id}/return", { params: { id }, body });
  assert.equal((await giveBack(opened.body.breakout.id, { summary: "" })).status, 400);
  assert.equal((await giveBack(opened.body.breakout.id, { summary: "Sign-in is email links only." })).status, 200);
  assert.equal((await giveBack(opened.body.breakout.id, { summary: "Again" })).status, 400, "a breakout returns once");
  assert.equal((await giveBack("pbreakout_missing", { summary: "Lost" })).status, 404);

  // Refinement sessions over rough notes.
  const exportNote = await command("projectNote.create", { projectId, title: "Export", body: "Users want to export notes as Markdown." });
  const tagsNote = await command("projectNote.create", { projectId, title: "Tags", body: "Tag notes." });
  const refine = (id: string, body: unknown) => api.call("post", "/api/planning/conversations/{id}/refinements", { params: { id }, body });
  const started = await refine(pm, { noteIds: [exportNote.noteId] });
  assert.equal(started.status, 200);
  const sessionId: string = started.body.session.id;
  const working: string = started.body.breakout.conversationId;
  assert.equal((await refine(pm, { noteIds: [exportNote.noteId] })).body.session.id, sessionId, "the same notes reopen the same session");
  assert.equal((await refine(pm, { noteIds: [exportNote.noteId, tagsNote.noteId] })).status, 400, "a note lives in one open session");
  assert.equal((await refine(external, {})).status, 400);
  assert.equal((await refine("pconv_missing", {})).status, 404);

  const open = (id: string, session: string) => api.call("post", "/api/planning/conversations/{id}/refinements/{sessionId}/open", { params: { id, sessionId: session } });
  assert.equal((await open(pm, sessionId)).status, 200);
  assert.equal((await open(pm, "nref_missing")).status, 400);
  assert.equal((await open("pconv_missing", sessionId)).status, 404);

  const decideRefinement = (id: string, session: string, body: unknown) =>
    api.call("post", "/api/planning/conversations/{id}/refinements/{sessionId}/decisions", { params: { id, sessionId: session }, body });
  const rejected = await decideRefinement(working, sessionId, { decision: "dismiss" });
  assert.equal(rejected.status, 200);
  assert.deepEqual(rejected.body.results, [], "no draft is pending until the breakout agent proposes one");
  assert.equal((await decideRefinement(working, sessionId, { decision: "apply", actionIds: ["paction_missing"] })).status, 400);
  assert.equal((await decideRefinement(working, sessionId, { decision: "maybe" })).status, 400);
  assert.equal((await decideRefinement(pm, sessionId, { decision: "apply" })).status, 404, "the session is held by its breakout");
  assert.equal((await decideRefinement("pconv_missing", sessionId, { decision: "apply" })).status, 404);

  // Settings.
  const settings = (body: unknown, project = projectId) => api.call("put", "/api/projects/{projectId}/planning/settings", { params: { projectId: project }, body });
  assert.equal((await settings({ autonomy: "board", autoContinue: false })).status, 200);
  assert.equal((await settings({ autonomy: "wild" })).status, 400);
  assert.equal((await settings({}, "nope")).status, 404);

  // The supervisor. With no supervisor agent it answers with the portfolio report at once.
  assert.equal((await api.call("get", "/api/supervisor")).status, 200);
  const supervise = (body: unknown) => api.call("post", "/api/supervisor/messages", { body });
  assert.deepEqual((await supervise({ text: "How are we doing?", requestKey: "sup-1" })).body, {});
  assert.equal((await supervise({ text: "How are we doing?", requestKey: "sup-1" })).body.duplicate, true);
  assert.equal((await supervise({ text: "", requestKey: "sup-2" })).status, 400);
  assert.equal((await supervise({ text: "Prioritise export", requestKey: "sup-3", projectId: "nope" })).status, 404);
  assert.equal((await supervise({ text: "Yes, go ahead", requestKey: "sup-4", projectId, sourceSeq: 999_999 })).status, 409);
  // Delegating to the PM fails because no PM harness can run; the PM may have taken it, so it is not a 4xx.
  assert.equal((await supervise({ text: "Prioritise export", requestKey: "sup-5", projectId })).status, 500);
  assert.equal((await api.call("post", "/api/supervisor/stop")).status, 200);

  // Voice mode.
  const speak = (body: unknown) => api.call("post", "/api/voice/messages", { body });
  assert.equal((await speak({ text: "What needs me?", requestKey: "voice-1", view: { screen: "planning", projectId } })).status, 200);
  assert.equal((await speak({ text: "", requestKey: "voice-2" })).status, 400);
  assert.equal((await speak({ text: "Open it", requestKey: "voice-3", about: { kind: "project", projectId: "nope" } })).status, 404);
  assert.equal((await api.call("post", "/api/voice/stop")).status, 200);
  assert.equal((await api.call("get", "/api/voice/turns", { query: { limit: 5 } })).status, 200);

  api.done();
});
