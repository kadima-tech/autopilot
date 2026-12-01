import assert from "node:assert/strict";
import test from "node:test";
import { SUPERVISOR_ID, type AgentThreadView, type ChatEntry, type ChatRef } from "@autopilot/contracts";
import { voiceFixture } from "./voice.fixture";

const HEAD: ChatRef = { surface: "supervisor", id: SUPERVISOR_ID };
const ADAPTER = "codex";

const fixture = async (t: Parameters<typeof voiceFixture>[0]) => {
  const f = await voiceFixture(t, ADAPTER);
  const pmMain: ChatRef = { surface: "planning", id: f.conversation };
  /** Lease the next PM turn and run it to the end with `reply` as its final message. */
  const pmTurn = async () => {
    const lease = (await f.planning.lease("runtime", [ADAPTER]))!;
    assert.ok(lease, "a PM turn is queued");
    const fence = { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch };
    return {
      lease,
      tool: (tool: string, input: unknown) => f.planning.tool(lease.tools!.token, { tool, input }) as Promise<{ ok: true; result: any }>,
      end: async (reply: string, status: "completed" | "failed" = "completed") => {
        if (reply) await f.planning.handle("runtime", { type: "planning.event", ...fence, event: { type: "agent.message", payload: { text: reply } } });
        await f.planning.handle("runtime", { type: "planning.complete", ...fence, status, summary: reply });
        await f.planning.threads.idle();
      },
    };
  };
  /** Lease the next Head of Product turn. */
  const headTurn = async () => {
    const lease = (await f.supervisor.agent.claimNext("runtime", [ADAPTER]))!;
    assert.ok(lease, "a Head of Product turn is queued");
    const fence = { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch };
    return {
      lease,
      call: async (tool: string, input: unknown) => (await f.voice.tool(lease.tools!.token, tool, { input })).result as any,
      end: (summary: string) => f.supervisor.agent.onComplete("runtime", { ...fence, status: "completed", summary }),
    };
  };
  const lines = (entries: ChatEntry[]) => entries.filter((entry) => entry.widget?.type === "agent.thread").map((entry) => entry.widget!.data as AgentThreadView);
  const texts = (entries: ChatEntry[]) => entries.filter((entry) => entry.kind === "text").map((entry) => entry.text ?? "");
  return { ...f, pmMain, pmTurn, headTurn, lines, texts };
};

test("the Head of Product asks a PM and gets its reply, with one line in each main conversation", async (t) => {
  const f = await fixture(t);
  const question = "What is the brief for the login redirect fix?";
  const answer = "Users loop between login and home; the fix keeps the return URL. Ticket COR-4262.";

  await f.engine.send(HEAD, { text: "What's the plan for Atlas login?", requestKey: "h1" });
  const head = await f.headTurn();
  const asked = await head.call("ask_pm", { projectId: "atlas", question });
  assert.equal(asked.status, "asked");
  assert.equal((await head.call("ask_pm", { projectId: "atlas", question })).exchangeId, asked.exchangeId, "a retried call asks once");
  await head.end("I asked Atlas's PM for the brief.");

  // The PM answers in a thread conversation of its own, which is never listed.
  const conversations = await f.planning.list("atlas");
  assert.deepEqual(conversations.map((c) => c.id), [f.conversation]);
  const pm = await f.pmTurn();
  assert.notEqual(pm.lease.workstreamId, f.conversation);
  assert.match(pm.lease.task.objective, /agent-to-agent thread, not your conversation with the user\. Head of Product \(an agent, not the user\)/);
  assert.match(pm.lease.task.message ?? "", /"from": "Head of Product \(an agent, not the user\)"/);
  assert.match(pm.lease.task.message ?? "", /login redirect fix/);
  // There it reads and asks; it changes nothing.
  await assert.rejects(pm.tool("plan", { body: "x", expectedRevision: 0, summary: "x" }), /agent-to-agent thread/);
  await assert.rejects(pm.tool("action", { requestKey: "k", reason: "r", action: { kind: "create_task", title: "x", objective: "", status: "backlog" } }), /agent-to-agent thread/);
  await pm.end(answer);

  // The reply starts the Head of Product's next turn, which reads it as an agent's.
  const next = await f.headTurn();
  assert.match(next.lease.task.message ?? "", /A reply to a question you asked \(from an agent, not the user\)/);
  assert.ok((next.lease.task.message ?? "").includes(answer));
  await next.end("Atlas's PM says the fix keeps the return URL.");

  // Each main conversation shows one line for the exchange and none of what was said.
  const headView = await f.engine.view(HEAD);
  const pmView = await f.engine.view(f.pmMain);
  for (const view of [headView, pmView]) {
    const [line, ...more] = f.lines(view.entries);
    assert.ok(line && more.length === 0, "one line per exchange");
    assert.equal(line.status, "answered");
    assert.deepEqual([line.asker.name, line.answerer.name], ["Head of Product", "Atlas PM"]);
    // The thread behind the line holds the whole back-and-forth.
    assert.deepEqual(line.messages.map((m) => [m.role, m.from.name, m.text]), [["question", "Head of Product", question], ["reply", "Atlas PM", answer]]);
    assert.equal(f.texts(view.entries).some((text) => text.includes(question) || text.includes(answer)), false);
  }
  assert.deepEqual(f.texts(headView.entries), ["What's the plan for Atlas login?", "I asked Atlas's PM for the brief.", "Atlas's PM says the fix keeps the return URL."]);
  assert.deepEqual(f.texts(pmView.entries), [], "the PM's main conversation keeps only the line");
});

test("a PM asks a worker; the question waits for its run, and the answer comes back without entering either transcript", async (t) => {
  const f = await fixture(t);
  const question = "Which settings screens did you change so far?";
  const answer = "Only src/settings/profile.tsx; the billing screen is next.";

  await f.engine.send(f.pmMain, { text: "Find out where the settings work is", requestKey: "p1" });
  const pm = await f.pmTurn();
  // ws_run has a run in progress: the question waits for it.
  const asked = await pm.tool("ask", { requestKey: "settings-progress", workstreamId: "ws_run", question });
  assert.equal(asked.result.status, "waiting");
  await assert.rejects(pm.tool("ask", { requestKey: "again", workstreamId: "ws_run", question: "Another?" }), /not answered your earlier question/);
  await pm.end("I asked the settings worker what it changed.");

  // The run in progress ends; the question goes as a follow-up run in that workstream.
  await f.db.rows(`update runs set status='completed' where id='run_1'`);
  await f.store.append("ws_run", [{ type: "run.completed", payload: { runId: "run_1", summary: "", images: [] } }], "worker");
  await f.planning.threads.idle();
  const exchange = (await f.db.one<any>(`select status,answer_turn_id from agent_exchanges`))!;
  assert.equal(exchange.status, "asked");
  const runId = String(exchange.answer_turn_id);
  const sent = (await f.db.one<any>(`select payload,actor_id from events where chat_surface='workstream' and chat_id='ws_run' and type='user.message'`))!;
  assert.equal(sent.payload.from.name, "Atlas PM", "the worker is told an agent asks");
  assert.match(sent.payload.text, /an agent, not the user/);

  await f.store.append("ws_run", [{ type: "agent.message", payload: { runId, text: answer, final: true } }], "worker");
  await f.db.rows(`update runs set status='completed' where id=$1`, [runId]);
  await f.store.append("ws_run", [{ type: "run.completed", payload: { runId, summary: "", images: [] } }], "worker");
  await f.planning.threads.idle();

  // The workstream shows one line for the question and none of its run.
  const workstream = await f.engine.view({ surface: "workstream", id: "ws_run" });
  const [line] = f.lines(workstream.entries);
  assert.equal(line?.status, "answered");
  assert.deepEqual([line!.asker.name, line!.answerer.name], ["Atlas PM", "Worker: Tidy the settings screen"]);
  assert.deepEqual(workstream.entries.filter((e) => (e.text ?? "").includes(answer) || (e.text ?? "").includes(question)).map((e) => [e.eventType, e.turnId, e.text]), []);
  assert.deepEqual(workstream.entries.filter((entry) => entry.turnId === runId).map((e) => [e.eventType, e.kind, e.text]), []);

  // The reply starts the PM's next turn in the conversation it asked from.
  const next = await f.pmTurn();
  assert.equal(next.lease.workstreamId, f.conversation);
  assert.match(next.lease.task.objective, /an agent you asked replied/);
  assert.ok((next.lease.task.message ?? "").includes(answer));
  await next.end("The worker changed only the profile screen so far.");
  const pmView = await f.engine.view(f.pmMain);
  assert.equal(f.lines(pmView.entries).length, 1);
  assert.equal(f.texts(pmView.entries).some((text) => text.includes(answer)), false);
});

test("instruct_pm still queues a PM turn in its main conversation, marked as the Head of Product's", async (t) => {
  const f = await fixture(t);
  await f.engine.send(HEAD, { text: "Tell Atlas to fix login", requestKey: "h1" });
  const head = await f.headTurn();
  assert.equal((await head.call("instruct_pm", { projectId: "atlas", text: "Plan the login fix" })).status, "queued");
  const pm = await f.pmTurn();
  assert.equal(pm.lease.workstreamId, f.conversation);
  assert.match(pm.lease.task.message ?? "", /"from": "Head of Product \(an agent, not the user\)"/);
  const view = await f.engine.view(f.pmMain);
  const prompt = view.entries.find((entry) => entry.text === "Plan the login fix")!;
  assert.equal(prompt.role, "user");
  assert.equal(prompt.author, "Head of Product", "the app shows who sent it");
});

test("an archived workstream, or one from another project, cannot be asked", async (t) => {
  const f = await fixture(t);
  await f.db.rows(`update workstreams set archived=true where id='ws_blocked'`);
  await f.db.rows(`insert into workstreams(id,project_id,title,status,archived,branch) values('ws_old','atlas','Old work','done',true,'agent/old')`);
  await f.engine.send(f.pmMain, { text: "Ask the old worker", requestKey: "p1" });
  const pm = await f.pmTurn();
  await assert.rejects(pm.tool("ask", { requestKey: "k", workstreamId: "ws_old", question: "Why?" }), /archived/);
  await assert.rejects(pm.tool("ask", { requestKey: "k2", workstreamId: "ws_blocked", question: "Why?" }), /does not belong/);
  await pm.end("Could not ask.");
});
