import assert from "node:assert/strict";
import test from "node:test";
import { storedChat, type StoredChat } from "./testing";
import { SUPERVISOR_ID, type ChatRef } from "@autopilot/contracts";
import { ensurePmConversation } from "./pm-reports";
import { voiceFixture } from "./voice.fixture";

type Row = Record<string, any>;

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
  // Each agent-thread line a chat stored, with its thread's parties and exchanges.
  const lines = (chat: StoredChat) => Promise.all(chat.threads.map(async ({ threadId, exchangeId }) => {
    const thread = (await f.db.one<Row>(`select asker_name, answerer_name from agent_threads where id = $1`, [threadId]))!;
    const exchanges = await f.db.rows<Row>(`select id, question, answer, status from agent_exchanges where thread_id = $1 order by created_at, id`, [threadId]);
    const [asker, answerer] = [{ name: String(thread.asker_name) }, { name: String(thread.answerer_name) }];
    return {
      status: String(exchanges.find((exchange) => exchange.id === exchangeId)?.status),
      asker, answerer,
      messages: exchanges.flatMap((exchange) => [
        { role: "question", from: asker, text: String(exchange.question) },
        ...(exchange.status === "answered" ? [{ role: "reply", from: answerer, text: String(exchange.answer) }] : []),
      ]),
    };
  }));
  const texts = (chat: StoredChat) => chat.messages.filter((message) => message.final && message.text).map((message) => message.text);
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
  // A board action that autonomy would wait on is refused: nobody sees a card in a thread.
  await f.planning.saveSettings("atlas", { autonomy: "review" });
  await assert.rejects(pm.tool("action", { requestKey: "k", reason: "r", action: { kind: "create_task", title: "x", objective: "", status: "backlog" } }), /needs the user's approval/);
  // Under the project's own autonomy rule, the same action is applied from the thread.
  await f.planning.saveSettings("atlas", { autonomy: "board" });
  const created = await pm.tool("action", { requestKey: "k2", reason: "agreed with Head of Product", action: { kind: "create_task", title: "Fix login redirect", objective: "", status: "backlog" } });
  assert.equal(created.result.status, "applied");
  await pm.end(answer);

  // The reply starts the Head of Product's next turn, which reads it as an agent's.
  const next = await f.headTurn();
  assert.match(next.lease.task.message ?? "", /A reply to a question you asked \(from an agent, not the user\)/);
  assert.ok((next.lease.task.message ?? "").includes(answer));
  await next.end("Atlas's PM says the fix keeps the return URL.");

  // Each main conversation shows one line for the exchange and none of what was said.
  const headView = await storedChat(f.db, f.engine, HEAD);
  const pmView = await storedChat(f.db, f.engine, f.pmMain);
  for (const view of [headView, pmView]) {
    const [line, ...more] = await f.lines(view);
    assert.ok(line && more.length === 0, "one line per exchange");
    assert.equal(line.status, "answered");
    assert.deepEqual([line.asker.name, line.answerer.name], ["Head of Product", "Atlas PM"]);
    // The thread behind the line holds the whole back-and-forth.
    assert.deepEqual(line.messages.map((m) => [m.role, m.from.name, m.text]), [["question", "Head of Product", question], ["reply", "Atlas PM", answer]]);
    assert.equal(f.texts(view).some((text) => text.includes(question) || text.includes(answer)), false);
  }
  assert.deepEqual(f.texts(headView), ["What's the plan for Atlas login?", "I asked Atlas's PM for the brief.", "Atlas's PM says the fix keeps the return URL."]);
  assert.deepEqual(f.texts(pmView), [], "the PM's main conversation keeps only the line");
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

  // The workstream holds the question as one line; the Rust page hides the run that answers it.
  const workstream = await storedChat(f.db, f.engine, { surface: "workstream", id: "ws_run" });
  const [line] = await f.lines(workstream);
  assert.equal(line?.status, "answered");
  assert.deepEqual([line!.asker.name, line!.answerer.name], ["Atlas PM", "Worker: Tidy the settings screen"]);
  assert.equal(workstream.messages.some((e) => e.text.includes(question)), false);

  // The reply starts the PM's next turn in the conversation it asked from.
  const next = await f.pmTurn();
  assert.equal(next.lease.workstreamId, f.conversation);
  assert.match(next.lease.task.objective, /an agent you asked replied/);
  assert.ok((next.lease.task.message ?? "").includes(answer));
  await next.end("The worker changed only the profile screen so far.");
  const pmView = await storedChat(f.db, f.engine, f.pmMain);
  assert.equal((await f.lines(pmView)).length, 1);
  assert.equal(f.texts(pmView).some((text) => text.includes(answer)), false);
});

test("instruct_pm still queues a PM turn in its main conversation, marked as the Head of Product's", async (t) => {
  const f = await fixture(t);
  await f.engine.send(HEAD, { text: "Tell Atlas to fix login", requestKey: "h1" });
  const head = await f.headTurn();
  assert.equal((await head.call("instruct_pm", { projectId: "atlas", text: "Plan the login fix" })).status, "queued");
  const pm = await f.pmTurn();
  assert.equal(pm.lease.workstreamId, f.conversation);
  assert.match(pm.lease.task.message ?? "", /"from": "Head of Product \(an agent, not the user\)"/);
  const view = await storedChat(f.db, f.engine, f.pmMain);
  const prompt = view.messages.find((entry) => entry.text === "Plan the login fix")!;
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

test("a PM asks another project's PM directly; the other PM answers in its own project and both main conversations get one line", async (t) => {
  const f = await fixture(t);
  const [other] = await f.db.rows<{ id: string; name: string }>(`select id,name from projects where id<>'atlas' order by id limit 1`);
  const otherMain: ChatRef = { surface: "planning", id: String((await ensurePmConversation(f.db, other!.id)).id) };
  const question = "Which endpoint does your checkout expose for retries?";
  const answer = "POST /checkout/retry, idempotent by order id.";

  await f.engine.send(f.pmMain, { text: "Find out how the other project does retries", requestKey: "p1" });
  const pm = await f.pmTurn();
  assert.ok((await pm.tool("context", {})).result.otherProjects.some((p: { id: string }) => p.id === other!.id), "the PM can see who to ask");
  await assert.rejects(pm.tool("ask", { requestKey: "k0", projectId: "atlas", question }), /own project/);
  await assert.rejects(pm.tool("ask", { requestKey: "k1", projectId: "nope", question }), /Project not found/);
  await assert.rejects(pm.tool("ask", { requestKey: "k2", projectId: other!.id, workstreamId: "ws_run", question }), /not both/);
  const asked = await pm.tool("ask", { requestKey: "retries", projectId: other!.id, question });
  assert.equal(asked.result.status, "asked");
  await pm.end("I asked the other PM.");

  // The other PM answers in a thread conversation of its own project, as an agent's question.
  const answering = await f.pmTurn();
  assert.match(answering.lease.task.message ?? "", new RegExp(`"from": "Atlas PM \\(an agent, not the user\\)"`));
  assert.equal(((await f.db.one<{ project_id: string }>(`select project_id from planning_conversations where id=$1`, [answering.lease.workstreamId])))?.project_id, other!.id);
  // It cannot hand the question on to a third PM; it answers.
  await assert.rejects(answering.tool("ask", { requestKey: "k3", projectId: "atlas", question: "again" }), /not another PM/);
  await answering.end(answer);

  // The reply reaches the asking PM's next turn.
  const next = await f.pmTurn();
  assert.match(next.lease.task.message ?? "", /"type": "agent.reply"/);
  assert.ok((next.lease.task.message ?? "").includes(answer));
  await next.end("The other PM says retries are POST /checkout/retry.");

  // The user sees the exchange in both PMs' conversations.
  for (const ref of [f.pmMain, otherMain]) {
    const [line, ...more] = await f.lines(await storedChat(f.db, f.engine, ref));
    assert.ok(line && more.length === 0, "one line per exchange");
    assert.equal(line.status, "answered");
    assert.deepEqual([line.asker.name, line.answerer.name], ["Atlas PM", `${other!.name} PM`]);
    assert.deepEqual(line.messages.map((m) => [m.role, m.text]), [["question", question], ["reply", answer]]);
  }
});
