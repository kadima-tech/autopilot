import assert from "node:assert/strict";
import test from "node:test";
import { VOICE_CHAT_ID, type SupervisorOverview } from "@autopilot/contracts";
import { appSettingsView, saveAppSettings } from "./app-settings";
import {
  DEFAULT_JEV_VOICE_MIN_CONFIDENCE, JEV_MAX_CANDIDATES, JEV_MAX_REQUEST_BYTES, JEV_VOICE_ESCALATE,
  chooseVoiceIntentWithJev, jevVoiceRequest, loadJevCredential, resolveJevVoiceMinConfidence, type JevDeps,
} from "./jev-routing";
import {
  VOICE_COMMANDS, VOICE_NO, VOICE_YES, matchVoiceCommand, spokenPending, voiceCandidates, voiceConfirmationReply, voiceOptions, voiceScene,
  voiceUtterance, type VoiceItem,
} from "./voice-fast";
import { listVoicePending } from "./voice-pending";
import { voiceContext, voiceFixture } from "./voice.fixture";

const fixture = (t: Parameters<typeof voiceFixture>[0], runtime?: Record<string, unknown>, jev?: JevDeps) => voiceFixture(t, "codex", runtime, jev);
type Fixture = Awaited<ReturnType<typeof voiceFixture>>;
const KEY = "sk-jev-voice-secret";

const events = (f: Fixture) => f.db.rows<any>(
  `select seq,turn_id,type,payload from events where chat_surface='supervisor' and chat_id=$1 order by seq`, [VOICE_CHAT_ID]);
const turnRow = async (f: Fixture, id: unknown) => (await f.db.one<any>(`select * from chat_turns where id=$1`, [id]))!;
const runStatus = async (f: Fixture) => (await f.db.one<any>(`select status from runs where id='run_1'`))!.status;

let key = 0;
/** Send a message and return its turn with the events it wrote. */
async function say(f: Fixture, text: string, extra: Record<string, unknown> = {}) {
  const before = (await events(f)).length;
  const sent = await f.voice.message({ text, requestKey: `fast-${++key}`, ...extra });
  const turn = await turnRow(f, sent.turnId);
  const written = (await events(f)).slice(before);
  return { sent, turn, written, reply: written.find((event) => event.type === "agent.message")?.payload, focus: written.filter((event) => event.type === "ui.focus").map((event) => event.payload.target) };
}

/** A Jev that answers with `pick`, and remembers what it was asked. */
function fakeJev(pick: (criteria: Record<string, string>, body: any, signal: AbortSignal) => { choice: string; confidence?: number } | Response | Promise<never>) {
  const requests: any[] = [];
  const deps: JevDeps = {
    env: { JEV_API_KEY: KEY },
    fetchImpl: (async (_url: string, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body));
      requests.push({ body, authorization: (init?.headers as Record<string, string>).Authorization });
      const picked = await pick(body.questions.intent.criteria, body, init!.signal!);
      if (picked instanceof Response) return picked;
      return new Response(JSON.stringify({ code: 0, data: { result: { answers: { intent: { type: "choice", ...picked } } } } }), { status: 200 });
    }) as unknown as typeof fetch,
  };
  return { deps, requests };
}

test("only the listed words, said alone, answer a confirmation", () => {
  for (const yes of [...VOICE_YES, "Yes.", "YES!", "Yeah", "Okay, yes please", "Do it", "Go ahead.", "Sure, thanks", "Hey Autopilot, confirm"]) {
    assert.equal(voiceConfirmationReply(yes), "yes", yes);
  }
  for (const no of [...VOICE_NO, "No.", "Nope", "Don't", "Do not.", "Cancel that", "Stop", "Never mind", "No thank you"]) {
    assert.equal(voiceConfirmationReply(no), "no", no);
  }
  for (const other of [
    "yes please open the board", "yes and also start the login fix", "no, the other one", "yes yes", "not yet", "I think so", "okay", "approve the deploy",
    "do it later", "go", "stop the settings work", "sure thing boss", "", "please",
  ]) {
    assert.equal(voiceConfirmationReply(other), null, other);
  }
  assert.equal(voiceUtterance("  Okay — open the BOARD, please!  "), "open the board");
});

test("tier 0 answers the exact commands and leaves anything ambiguous alone", async (t) => {
  const f = await fixture(t);
  const overview = await f.supervisor.overview();
  const match = (text: string, view?: Record<string, string>) =>
    matchVoiceCommand(voiceScene(f.db, text, view as never, overview, () => listVoicePending(f.db)));
  const shown = async (text: string, view?: Record<string, string>) => {
    const found = await match(text, view);
    return found?.action.do === "show" ? [found.intent, found.action.target] : found ? [found.intent, found.action.do] : null;
  };
  const atlas = { screen: "planning", projectId: "atlas" };

  for (const text of ["What needs me?", "what needs my attention", "What's waiting?", "what is waiting for me", "Show me what needs me", "what do I need to do"]) {
    assert.deepEqual(await shown(text), ["answer:pending", "pending"], text);
  }
  for (const text of ["Open the board", "show me the board", "Go to my board", "take me to the board please", "Can you bring up the board?"]) {
    assert.deepEqual(await shown(text, atlas), ["show:board", { kind: "board", projectId: "atlas" }], text);
  }
  assert.equal(await shown("open the board"), null, "two projects and nothing on screen: not guessed");
  assert.equal(await shown("open the board", { screen: "planning", projectId: "gone" }), null);
  assert.deepEqual(await shown("open the board for Beacon"), ["show:board", { kind: "board", projectId: "beacon" }]);
  assert.deepEqual(await shown("show the beacon board", atlas), ["show:board", { kind: "board", projectId: "beacon" }]);
  assert.equal(await shown("open the board for Zebra"), null);
  assert.deepEqual(await shown("Open settings"), ["show:settings", { kind: "settings" }]);
  assert.deepEqual(await shown("go to the preferences"), ["show:settings", { kind: "settings" }]);
  assert.deepEqual(await shown("open voice settings"), ["show:settings-section", { kind: "settings-section", section: "voice" }]);
  assert.deepEqual(await shown("show me the head of product"), ["show:head-of-product", { kind: "head-of-product" }]);
  assert.deepEqual(await shown("open my notes", atlas), ["show:notes", { kind: "notes", projectId: "atlas" }]);
  assert.equal(await shown("open my notes"), null);
  assert.deepEqual(await shown("open project Atlas"), ["show:project", { kind: "project", projectId: "atlas" }]);
  assert.deepEqual(await shown("switch to the beacon project"), ["show:project", { kind: "project", projectId: "beacon" }]);
  assert.equal(await shown("open project At"), null, "a project is named whole");

  for (const text of ["Show me COR 4262", "open COR-4262", "what's the status of cor4262", "status of ticket COR 4262", "how is BEA-7"]) {
    const found = await match(text);
    assert.equal(found?.intent, "answer:status", text);
    assert.equal(found?.action.do === "status" && found.action.item.identifier?.replace("-", ""), text.includes("7") && !text.includes("4262") ? "BEA7" : "COR4262", text);
  }
  for (const text of ["show me the login ticket", "open invoices", "show me COR 42", "show me cor 42620", "open the stuck one", "tell atlas to open the board", "board", "what needs me and why"]) {
    assert.equal(await match(text), null, text);
  }
  assert.ok(VOICE_COMMANDS.length <= 12, "the table stays small");

  // An identifier that is the start of another is never taken for it, and two exact matches are a question for the next tier.
  await f.db.rows(`insert into project_tasks(id,project_id,title,status,external_identifier) values('ptask_short','beacon','Short one','planned','COR-42')`);
  assert.equal((await match("show me COR 42"))?.action.do, "status");
  await f.db.rows(`insert into project_tasks(id,project_id,title,status,external_identifier) values('ptask_twin','beacon','Twin','planned','COR-4262')`);
  assert.equal(await match("show me COR 4262"), null);
});

test("a tier 0 answer is one finished turn: the message, the focus, then the reply, with no agent involved", async (t) => {
  const f = await fixture(t, { supervisorChat: true });
  const stream: any[] = [];
  f.store.bus.on("message", (message: any) => { if (message.kind === "chat" && message.event) stream.push(message.event.type); });

  const board = await say(f, "Open the board", { view: { screen: "planning", projectId: "atlas", tab: "board" } });
  assert.ok(board.sent.turnId);
  assert.deepEqual(Object.keys(board.sent), ["turnId"], "the result has the shape a queued turn returns");
  assert.deepEqual(board.written.map((event) => [event.type, event.turn_id]), [
    ["user.message", board.sent.turnId], ["ui.focus", board.sent.turnId], ["agent.message", board.sent.turnId]]);
  assert.deepEqual(stream, ["user.message", "ui.focus", "agent.message"], "published after the turn is written");
  assert.deepEqual(board.written[0].payload, { text: "Open the board", projectIds: ["atlas", "beacon"], origin: "user" });
  assert.deepEqual(board.written[1].payload, { target: { kind: "board", projectId: "atlas" }, reason: "The board you asked for" });
  assert.equal(board.reply.text, "Showing the board of Atlas.");
  assert.equal(board.reply.final, true);
  assert.equal(board.reply.via.tier, 0);
  assert.equal(Number.isInteger(board.reply.via.ms) && board.reply.via.ms >= 0, true);

  assert.equal(board.turn.status, "completed");
  assert.equal(board.turn.summary, "Showing the board of Atlas.");
  assert.ok(board.turn.finished_at);
  assert.equal(board.turn.runtime_id, null);
  assert.deepEqual(board.turn.data, {
    projectIds: ["atlas", "beacon"], voice: { origin: "user", view: { screen: "planning", projectId: "atlas", tab: "board" } },
    tier: 0, intent: "show:board", timings: { total: board.reply.via.ms },
  });
  assert.equal(await f.supervisor.agent.claimNext("runtime", ["codex"]), null, "nothing was queued for a worker");

  const again = await f.voice.message({ text: "Open the board", requestKey: `fast-${key}` });
  assert.deepEqual(again, { turnId: board.sent.turnId, duplicate: true });
  assert.equal((await events(f)).length, 3);

  const waiting = await say(f, "What needs me?");
  assert.deepEqual(waiting.focus, [{ kind: "needs-you" }]);
  assert.match(waiting.reply.text, /^5 things are waiting on you\. .*And 2 more\.$/);
  assert.doesNotMatch(waiting.reply.text, /ptask_|ws_|pact_|apv_|sk_/);
  assert.equal(waiting.turn.data.intent, "answer:pending");
  assert.equal(spokenPending([]), "Nothing is waiting on you.");
  assert.match(spokenPending((await listVoicePending(f.db)).slice(0, 1)), /^One thing is waiting on you\. \S/);

  const ticket = await say(f, "Show me COR 4262");
  assert.deepEqual(ticket.focus, [{ kind: "task", projectId: "atlas", taskId: "ptask_login" }]);
  assert.equal(ticket.reply.text, 'The ticket COR-4262, "Fix login redirect loop" in Atlas, status planned.');

  for (const [text, target, spoken] of [
    ["Open voice settings", { kind: "settings-section", section: "voice" }, "Showing the voice settings."],
    ["Open the head of product", { kind: "head-of-product" }, "Showing the Head of Product."],
    ["Open my notes", { kind: "notes", projectId: "beacon" }, "Showing the notes of Beacon."],
    ["Open project Beacon", { kind: "project", projectId: "beacon" }, "Showing the project Beacon."],
  ] as const) {
    const done = await say(f, text, { view: { screen: "projects", projectId: "beacon" } });
    assert.deepEqual(done.focus, [target], text);
    assert.equal(done.reply.text, spoken);
  }

  const view = await f.engine.view({ surface: "supervisor", id: VOICE_CHAT_ID });
  assert.equal(view.turn?.status, "completed");
  assert.deepEqual(view.entries.filter((entry) => entry.kind === "text").slice(0, 2).map((entry) => [entry.role, entry.text]), [
    ["user", "Open the board"], ["agent", "Showing the board of Atlas."]]);
});

test("a fast answer is refused while a voice turn is active, and a body without a view still parses", async (t) => {
  const f = await fixture(t);
  const queued = await f.voice.message({ text: "Why is the migration stuck?", requestKey: "busy-1" });
  assert.ok(queued.turnId);
  await assert.rejects(f.voice.message({ text: "Open settings", requestKey: "busy-2" }), (error: any) => error.status === 409);
  assert.equal((await f.db.rows(`select id from chat_turns where surface='supervisor'`)).length, 1);
  await f.voice.stop();
  assert.ok((await f.voice.message({ text: "Open settings", requestKey: "busy-2" })).turnId);
  await assert.rejects(f.voice.message({ text: "Open settings", requestKey: "busy-3", view: { projectId: "atlas" } }), /expected string|Invalid input|required/i);
});

test("a spoken yes runs the confirmed action without the agent, under every existing check", async (t) => {
  const f = await fixture(t);
  const first = await f.turn("Stop the settings work");
  const asked = await first.call("stop_work", { workstreamId: "ws_run" });
  const stored = (await turnRow(f, first.lease.runId)).data.confirmations[0];
  assert.deepEqual([stored.tool, stored.input], ["stop_work", { workstreamId: "ws_run" }], "the call is kept beside the fingerprint, without the key");
  await first.end(asked.say);

  // The app speaking is not the user answering, even with the word "yes".
  const notice = await f.turn("Yes", { origin: "system", about: { kind: "workstream", workstreamId: "ws_run" } });
  assert.equal((await turnRow(f, notice.lease.runId)).data.escalated, "system_notice");
  await notice.end("Should I stop it?");
  assert.equal(await runStatus(f), "running");

  // The notice came between the question and the answer, so a bare yes no longer refers to it.
  const stale = await f.voice.message({ text: "Yes", requestKey: "stale" });
  assert.equal((await turnRow(f, stale.turnId)).status, "queued", "handed to the agent");
  const agent = (await f.supervisor.agent.claimNext("runtime", ["codex"]))!;
  await f.supervisor.agent.onComplete("runtime", { runId: agent.runId, leaseId: agent.leaseId, epoch: agent.epoch, status: "completed", summary: "Which one?" });
  assert.equal(await runStatus(f), "running");

  const second = await f.turn("Stop the settings work then");
  const again = await second.call("stop_work", { workstreamId: "ws_run" });
  await second.end(again.say);
  const longer = await f.voice.message({ text: "yes please open the board", requestKey: "longer" });
  assert.equal((await turnRow(f, longer.turnId)).status, "queued", "more than a yes is a command, not an answer");
  await f.voice.stop();
  assert.equal(await runStatus(f), "running");

  const third = await f.turn("Stop the settings work now");
  const final = await third.call("stop_work", { workstreamId: "ws_run" });
  await third.end(final.say);
  const yes = await say(f, "Yes.");
  assert.equal(await runStatus(f), "cancelled");
  assert.equal(yes.reply.text, "Stopped.");
  assert.deepEqual(yes.reply.via.tier, 0);
  assert.deepEqual(yes.focus, [{ kind: "workstream", projectId: "atlas", workstreamId: "ws_run" }]);
  assert.equal(yes.turn.data.intent, "confirm:yes:stop_work");
  assert.equal((await turnRow(f, third.lease.runId)).data.confirmations[0].used, true);

  const repeat = await f.voice.message({ text: "Yes", requestKey: "repeat" });
  assert.equal((await turnRow(f, repeat.turnId)).status, "queued", "a used key answers nothing");
});

test("a spoken no uses the key up and says nothing was done; an expired key is not answered", async (t) => {
  const f = await fixture(t);
  const target = { kind: "decision", projectId: "atlas", conversationId: f.conversation, actionId: "pact_create" };
  const status = async () => (await f.db.one<any>(`select status from planning_actions where id='pact_create'`))!.status;

  const first = await f.turn("Reject the retries ticket");
  const asked = await first.call("decide", { target, decision: "reject" });
  await first.end(asked.say);
  const no = await say(f, "No, thanks");
  assert.equal(no.reply.text, "Okay, I did not do that.");
  assert.equal(no.turn.data.intent, "confirm:no:decide");
  assert.deepEqual(no.focus, []);
  assert.equal(await status(), "pending");
  assert.equal((await turnRow(f, first.lease.runId)).data.confirmations[0].used, true);
  const late = await f.turn("Actually yes, reject it");
  await assert.rejects(late.call("decide", { target, decision: "reject", confirmationKey: asked.confirmationKey }), /already used/);

  const again = await late.call("decide", { target, decision: "reject" });
  await late.end(again.say);
  f.clock.now += 5 * 60 * 1000 + 1;
  const expired = await f.voice.message({ text: "Yes", requestKey: "expired" });
  assert.equal((await turnRow(f, expired.turnId)).status, "queued");
  assert.equal(await status(), "pending");
  await f.voice.stop();

  f.clock.now -= 60 * 1000;
  const fresh = await f.turn("Reject the retries ticket please");
  const third = await fresh.call("decide", { target, decision: "reject" });
  await fresh.end(third.say);
  const yes = await say(f, "Yes");
  assert.equal(yes.reply.text, "Rejected.");
  assert.equal(await status(), "dismissed");

  // What changed underneath is said, not acted on.
  const approval = { kind: "approval", workstreamId: "ws_run", approvalId: f.approvalId };
  const fourth = await f.turn("Approve the tool call");
  const fifth = await fourth.call("decide", { target: approval, decision: "approve" });
  await fourth.end(fifth.say);
  await f.db.rows(`update approvals set status='denied' where id=$1`, [f.approvalId]);
  const gone = await say(f, "Go ahead");
  assert.equal(gone.reply.text, "This is no longer waiting for a decision.");
  assert.equal(gone.turn.data.error, "This is no longer waiting for a decision.");
});

test("the option set names every action by its ids, in rank order, and is cut to Jev's limits from the tail", async (t) => {
  const f = await fixture(t);
  const overview = await f.supervisor.overview();
  const scene = voiceScene(f.db, "stop the work on the settings screen", { screen: "engineering", projectId: "atlas", workstreamId: "ws_run" }, overview, () => listVoicePending(f.db));
  const built = voiceOptions(scene, await scene.items(), await scene.pending(), overview);
  const keys = built.options.map((option) => option.key);
  const approval = `approval:atlas:ws_run:${f.approvalId}`;
  for (const expected of [
    "answer:pending", "show:needs-you", "show:workstream:atlas:ws_run", "answer:status:workstream:ws_run", "tool:stop_work:ws_run",
    "show:board:atlas", "show:notes:atlas", "tool:instruct_pm:atlas", "tool:instruct_pm:beacon", "show:project:beacon", "show:board:beacon",
    `show:${approval}`, `tool:decide:approve:${approval}`, `tool:decide:reject:${approval}`,
    `tool:decide:approve:decision:atlas:${f.conversation}:pact_create`, "show:settings:atlas", "show:settings", "show:settings-section:voice", "show:head-of-product",
  ]) {
    assert.ok(keys.includes(expected), expected);
  }
  assert.equal(new Set(keys).size, keys.length);
  assert.equal(keys.includes(JEV_VOICE_ESCALATE), false, "the request adds the way out itself");
  assert.equal(keys.includes("tool:stop_work:ws_blocked"), false, "nothing is running there");
  assert.ok(keys.indexOf("tool:stop_work:ws_run") < keys.indexOf("show:settings"), "what was named comes before the fixed screens");
  for (const option of built.options) {
    assert.match(option.description, /^[A-Z].*\.$/, option.key);
    assert.equal(built.actions.has(option.key), true);
  }
  assert.equal(built.options.find((option) => option.key === "tool:stop_work:ws_run")!.description, 'Stop the running work on workstream "Tidy the settings screen" in Atlas.');
  assert.deepEqual(built.actions.get("tool:start_work:ptask_login"), undefined, "the login ticket was not named");
  assert.deepEqual((built.state.screen as any), { name: "engineering", tab: null, project: "Atlas", showing: 'workstream "Tidy the settings screen" in Atlas' });
  assert.equal(JSON.stringify(built.state).includes("ws_run"), false, "the state describes; only keys carry ids");

  const named = voiceCandidates("start the login redirect fix", await scene.items());
  assert.equal(named[0]!.item.id, "ptask_login");
  const login = voiceOptions(voiceScene(f.db, "start the login redirect fix", undefined, overview, () => listVoicePending(f.db)), await scene.items(), [], overview);
  assert.deepEqual(login.actions.get("tool:start_work:ptask_login"), { do: "tool", tool: "start_work", input: { projectId: "atlas", taskId: "ptask_login" } });

  const request = jevVoiceRequest({ query: "stop it", state: built.state, options: built.options });
  assert.equal(request.trimmed, false);
  assert.equal(request.offered.at(-1), JEV_VOICE_ESCALATE);
  assert.deepEqual(Object.keys(request.questions.intent!.criteria), request.offered);
  assert.equal(request.state.query, "stop it");

  const many = Array.from({ length: 100 }, (_, index) => ({ key: `show:task:p:${index}`, description: `Open ticket number ${index}.` }));
  const capped = jevVoiceRequest({ query: "x", state: {}, options: many });
  assert.equal(capped.offered.length, JEV_MAX_CANDIDATES);
  assert.deepEqual(capped.offered.slice(0, 2), ["show:task:p:0", "show:task:p:1"]);
  assert.equal(capped.offered.at(-1), JEV_VOICE_ESCALATE);
  assert.equal(capped.trimmed, true);

  const heavy = jevVoiceRequest({ query: "x", state: { notes: "n".repeat(20_000) }, options: many.map((option) => ({ ...option, description: "d".repeat(400) })) });
  const bytes = Buffer.byteLength(JSON.stringify({ model: "typesafe/jev-1.14", state: heavy.state, questions: heavy.questions }));
  assert.ok(bytes <= JEV_MAX_REQUEST_BYTES, `${bytes} bytes`);
  assert.ok(heavy.offered.length > 2 && heavy.offered.length < JEV_MAX_CANDIDATES);
  assert.deepEqual([heavy.offered[0], heavy.offered.at(-1), heavy.trimmed], ["show:task:p:0", JEV_VOICE_ESCALATE, true]);

  const trimmed = await chooseVoiceIntentWithJev({ credential: { apiKey: KEY, source: "install", integrationId: null }, query: "x", state: {}, options: many },
    fakeJev(() => ({ choice: "show:task:p:99", confidence: 1 })).deps);
  assert.deepEqual([trimmed.ok, trimmed.ok ? "" : trimmed.code, trimmed.trimmed], [false, "unsupported", true], "an option that was cut cannot be chosen");
});

test("tier 1 runs a navigation or an answer at once, and records what Jev chose", async (t) => {
  const picks: Record<string, string> = {
    "take me to the billing rework": "show:task:beacon:ptask_billing",
    "how is the settings tidy going": "answer:status:workstream:ws_run",
    "how is atlas doing": "answer:status:project:atlas",
    "anything i should deal with": "answer:pending",
    "where do i change how you sound": "show:settings-section:voice",
  };
  const jev = fakeJev((criteria, body) => {
    const choice = picks[body.state.query]!;
    assert.ok(choice in criteria, `${choice} was offered`);
    return { choice, confidence: 0.91 };
  });
  const f = await fixture(t, { supervisorChat: true }, jev.deps);

  const billing = await say(f, "take me to the billing rework");
  assert.deepEqual(billing.focus, [{ kind: "task", projectId: "beacon", taskId: "ptask_billing" }]);
  assert.equal(billing.reply.text, 'Showing the ticket BEA-7, "Rework billing page" in Beacon, status planned.');
  assert.equal(billing.reply.via.tier, 1);
  assert.deepEqual(billing.written.map((event) => event.type), ["user.message", "ui.focus", "agent.message"]);
  const { timings, jev: asked, ...data } = billing.turn.data;
  assert.deepEqual(data, { projectIds: ["atlas", "beacon"], voice: { origin: "user" }, tier: 1, intent: "show:task:beacon:ptask_billing", confidence: 0.91 });
  assert.deepEqual([asked.choice, asked.confidence, asked.trimmed, asked.offered > 10], ["show:task:beacon:ptask_billing", 0.91, false, true]);
  assert.equal(timings.jev, asked.ms);
  assert.ok(timings.total >= timings.jev && timings.total === billing.reply.via.ms);

  const request = jev.requests[0]!;
  assert.equal(request.authorization, `Bearer ${KEY}`);
  assert.equal(request.body.model, "typesafe/jev-1.14");
  assert.deepEqual(Object.keys(request.body.questions), ["intent"]);
  assert.equal(request.body.questions.intent.type, "choice");
  assert.equal(request.body.questions.intent.criteria[JEV_VOICE_ESCALATE], "Needs reasoning, a longer answer, or none of these fits.");
  assert.equal(request.body.state.matches[0].name, 'the ticket BEA-7, "Rework billing page" in Beacon');

  const work = await say(f, "how is the settings tidy going");
  assert.equal(work.reply.text, 'Workstream "Tidy the settings screen" in Atlas, status needs action.');
  assert.deepEqual(work.focus, [{ kind: "workstream", projectId: "atlas", workstreamId: "ws_run" }]);
  const project = await say(f, "how is atlas doing");
  assert.equal(project.reply.text, "Atlas: needs decision. Nothing is running.");
  const pending = await say(f, "anything i should deal with");
  assert.match(pending.reply.text, /^5 things are waiting on you\./);
  assert.deepEqual(pending.focus, [{ kind: "needs-you" }]);
  const settings = await say(f, "where do i change how you sound");
  assert.deepEqual(settings.focus, [{ kind: "settings-section", section: "voice" }]);

  for (const done of [billing, work, project, pending, settings]) {
    assert.equal(JSON.stringify([done.turn.data, done.written]).includes(KEY), false, "the key is never recorded");
  }
});

test("a changing action chosen by Jev only asks; the yes that follows runs it through tier 0", async (t) => {
  const picks: Record<string, string> = {
    "stop the work on the settings screen": "tool:stop_work:ws_run",
    "start the login redirect fix": "tool:start_work:ptask_login",
    "start the billing rework": "tool:start_work:ptask_billing",
  };
  const jev = fakeJev((_criteria, body) => ({ choice: picks[body.state.query] ?? `tool:decide:approve:${body.state.query}`, confidence: 0.95 }));
  const f = await fixture(t, { supervisorChat: true }, jev.deps);

  const target = `approval:atlas:ws_run:${f.approvalId}`;
  const decide = await say(f, target);
  assert.match(decide.reply.text, /asks to run .* Approve it\?$/);
  assert.equal((await f.db.one<any>(`select status from approvals where id=$1`, [f.approvalId]))!.status, "pending");
  const sure = await say(f, "Sure");
  assert.equal(sure.reply.text, "Approved.");
  const approval = (await f.db.one<any>(`select status,note from approvals where id=$1`, [f.approvalId]))!;
  assert.deepEqual([approval.status, approval.note], ["approved", 'Approved by voice: "Sure"']);

  const asked = await say(f, "stop the work on the settings screen");
  assert.equal(asked.reply.text, 'Stop the running work on workstream "Tidy the settings screen" in Atlas?');
  assert.equal(asked.reply.via.tier, 1);
  assert.equal(await runStatus(f), "running", "nothing ran on the turn that asked");
  assert.deepEqual(asked.focus, []);
  const [issued] = asked.turn.data.confirmations;
  assert.deepEqual([issued.tool, issued.input, issued.used], ["stop_work", { workstreamId: "ws_run" }, false]);
  assert.equal(issued.afterSeq, asked.written.at(-1).seq, "the answer has to come after this turn");
  assert.equal(JSON.stringify(asked.written).includes(issued.key), false, "the key never reaches the chat");

  const yes = await say(f, "Yep");
  assert.equal(jev.requests.length, 2, "a yes needs no model");
  assert.equal(yes.reply.text, "Stopped.");
  assert.equal(await runStatus(f), "cancelled");
  assert.equal((await turnRow(f, asked.sent.turnId)).data.confirmations[0].used, true);

  const start = await say(f, "start the login redirect fix");
  assert.equal(start.reply.text, 'Start work on COR-4262, "Fix login redirect loop" in Atlas?');
  assert.equal((await f.db.rows(`select id from workstreams where project_task_id='ptask_login'`)).length, 0);
  const go = await say(f, "Do it");
  assert.equal(go.reply.text, "Started.");
  assert.equal((await f.db.one<any>(`select status from project_tasks where id='ptask_login'`))!.status, "in_progress");
  assert.equal(go.focus[0].kind, "workstream");

  // What a handler needs before it can ask is spoken as it returns it.
  const choose = await say(f, "start the billing rework");
  assert.match(choose.reply.text, /^Beacon has 2 repositories\. Which one is this work for: api, app\?$/);
  assert.equal(choose.turn.data.confirmations, undefined);

});

test("instruct_pm through tier 1 sends the user's own words to that project's PM and says so", async (t) => {
  const jev = fakeJev(() => ({ choice: "tool:instruct_pm:atlas", confidence: 0.8 }));
  const f = await fixture(t, { supervisorChat: true }, jev.deps);
  const sent = await say(f, "Tell Atlas to prioritise the login bug this week");
  assert.equal(sent.reply.text, "Sent to the project manager of Atlas: Tell Atlas to prioritise the login bug this week. It is queued, not done yet.");
  assert.deepEqual(sent.written.map((event) => event.type), ["user.message", "supervisor.delegated", "agent.message"]);
  assert.equal(sent.turn.data.confirmations, undefined, "an instruction needs no confirmation");
  const delivered = await f.db.rows<any>(`select payload from events where chat_surface='planning' and chat_id=$1 and type='user.message'`, [f.conversation]);
  assert.deepEqual(delivered.map((row) => row.payload.text), ["Tell Atlas to prioritise the login bug this week"]);
  assert.equal((await f.db.rows(`select id from chat_turns where surface='planning'`)).length, 1);
});

test("Jev is acted on only at or above the threshold", async (t) => {
  assert.equal(DEFAULT_JEV_VOICE_MIN_CONFIDENCE, 0.6);
  assert.equal(resolveJevVoiceMinConfidence({}), 0.6);
  assert.equal(resolveJevVoiceMinConfidence({ JEV_VOICE_MIN_CONFIDENCE: "0.85" }), 0.85);
  for (const bad of ["", " ", "high", "-1", "1.5"]) assert.equal(resolveJevVoiceMinConfidence({ JEV_VOICE_MIN_CONFIDENCE: bad }), 0.6, bad);

  let confidence: number | undefined = 0.6;
  const jev = fakeJev(() => ({ choice: "show:board:atlas", confidence }));
  const f = await fixture(t, undefined, jev.deps);
  const at = await say(f, "let me see where atlas stands on the board");
  assert.equal(at.reply.via.tier, 1, "exactly the threshold acts");

  for (const low of [0.59, undefined]) {
    confidence = low;
    const below = await say(f, "let me see where atlas stands on the board");
    assert.equal(below.turn.status, "queued", String(low));
    assert.deepEqual(below.written.map((event) => event.type), ["user.message", "turn.status"]);
    assert.deepEqual([below.turn.data.tier, below.turn.data.escalated, below.turn.data.jev.choice, below.turn.data.jev.threshold], [2, "low_confidence", "show:board:atlas", 0.6]);
    assert.equal(below.turn.data.jev.confidence, low ?? null);
    await f.voice.stop();
  }

  confidence = 0.7;
  jev.deps.env = { JEV_API_KEY: KEY, JEV_VOICE_MIN_CONFIDENCE: "0.75" };
  assert.equal((await say(f, "let me see where atlas stands on the board")).turn.data.escalated, "low_confidence");
});

test("escalate, every Jev failure and a missing key all hand the message to the agent, with the reason on the turn", async (t) => {
  let answer: (signal: AbortSignal) => { choice: string; confidence?: number } | Response | Promise<never> = () => ({ choice: JEV_VOICE_ESCALATE, confidence: 0.99 });
  const jev = fakeJev((_criteria, _body, signal) => answer(signal));
  jev.deps.timeoutMs = 250;
  const f = await fixture(t, undefined, jev.deps);
  const handed = async (text: string) => {
    const done = await say(f, text);
    assert.equal(done.turn.status, "queued", text);
    assert.equal(done.turn.data.tier, 2);
    assert.equal(JSON.stringify(done.turn.data).includes(KEY), false);
    await f.voice.stop();
    return done.turn.data;
  };

  const escalated = await handed("why did the invoices migration stall and what should we do about it");
  assert.deepEqual([escalated.escalated, escalated.jev.choice, escalated.intent], ["escalate", JEV_VOICE_ESCALATE, "agent"]);
  assert.equal(escalated.timings.jev, escalated.jev.ms);
  assert.deepEqual(escalated.hint.map((entry: any) => entry.title).slice(0, 2).sort(), ["Export invoices as CSV", "Migrate the invoices table"]);

  const failures: Array<[string, typeof answer]> = [
    ["invalid_key", () => new Response("{}", { status: 401 })],
    ["rate_limited", () => new Response("{}", { status: 429 })],
    ["http_error", () => new Response("{}", { status: 500 })],
    ["unreachable", () => Promise.reject(new Error("socket closed"))],
    ["invalid_response", () => new Response(JSON.stringify({ code: 0, data: {} }), { status: 200 })],
    ["invalid_response", () => new Response("not json", { status: 200 })],
    ["unsupported", () => ({ choice: "tool:delete_everything", confidence: 1 })],
    ["timeout", (signal) => new Promise<never>((_resolve, reject) => signal.addEventListener("abort", () => reject(new Error("aborted"))))],
  ];
  for (const [code, respond] of failures) {
    answer = respond;
    const data = await handed(`tidy up atlas somehow (${code})`);
    assert.deepEqual([data.escalated, data.jev.code], ["jev_failed", code]);
    assert.equal(typeof data.jev.ms, "number");
  }

  const bare = await fixture(t);
  const sent = await bare.voice.message({ text: "take me to the billing rework", requestKey: "nokey" });
  const data = (await turnRow(bare, sent.turnId)).data;
  assert.deepEqual([data.tier, data.escalated, data.jev], [2, "no_key", undefined]);
  assert.equal(data.hint[0].identifier, "BEA-7");
  const unconfigured = await chooseVoiceIntentWithJev({ credential: null, query: "x", state: {}, options: [] }, { env: {}, fetchImpl: (() => assert.fail("no call without a key")) as never });
  assert.equal(unconfigured.ok ? "" : unconfigured.code, "unconfigured");
});

test("the agent's turn gets its context inline with the fast tiers' candidates, reads the overview once, and reports its tier and time", async (t) => {
  const f = await fixture(t);
  let reads = 0;
  const overview = f.supervisor.overview.bind(f.supervisor);
  f.supervisor.overview = async (): Promise<SupervisorOverview> => { reads += 1; return overview(); };

  const stream: any[] = [];
  f.store.bus.on("message", (message: any) => { if (message.kind === "chat" && message.event) stream.push(message.event); });
  const turn = await f.turn("Why is migrate the invoices table stuck?", { view: { screen: "engineering", projectId: "beacon", workstreamId: "ws_blocked" } });
  const context = voiceContext(turn.lease.task.objective);
  assert.equal(turn.lease.chat!.contextFile, undefined);
  assert.deepEqual(context.screen, { screen: "engineering", projectId: "beacon", workstreamId: "ws_blocked" });
  assert.match(context.likely.note, /check it with voice\.status/);
  assert.deepEqual(context.likely.candidates[0], {
    kind: "workstream", title: "Migrate the invoices table", identifier: null, projectName: "Beacon", status: "blocked", score: 0.9,
    target: { kind: "workstream", projectId: "beacon", workstreamId: "ws_blocked" },
  });
  assert.equal((await turn.call("status")).projects.length, 2);
  assert.equal((await turn.call("status", { projectId: "atlas" })).project.name, "Atlas");
  await turn.end("It needs database credentials.");
  assert.equal(reads, 1, "one overview for the message, its lease, its status calls and its completion");

  const final = stream.filter((event) => event.type === "agent.message").at(-1);
  assert.equal(final.payload.final, true);
  assert.equal(final.payload.via.tier, 2);
  const data = (await turnRow(f, turn.lease.runId)).data;
  assert.deepEqual([data.tier, data.intent, data.escalated], [2, "agent", "no_key"]);
  assert.equal(data.timings.total, final.payload.via.ms);
  assert.equal(data.timings.total, data.timings.fast + data.timings.agent);

  // A turn that waited longer than the overview stays fresh reads it again.
  const later = await f.voice.message({ text: "And the login fix?", requestKey: "later" });
  f.clock.now += 31_000;
  assert.equal((await f.supervisor.agent.claimNext("runtime", ["codex"]))!.runId, later.turnId);
  assert.equal(reads, 3);
});

test("the install-wide Jev key is saved through the settings, never read back, and sits between the project's key and the environment", async (t) => {
  const f = await fixture(t);
  assert.deepEqual((await appSettingsView(f.db)).jev?.configured ?? false, Boolean(process.env.JEV_API_KEY));
  assert.equal(await loadJevCredential(f.db, "", {}), null);
  assert.deepEqual(await loadJevCredential(f.db, "", { JEV_API_KEY: "sk-env" }), { apiKey: "sk-env", source: "environment", integrationId: null });

  const saved = await f.commands.execute({ type: "app.settings.update", payload: { jevApiKey: `  ${KEY}  ` } }, "local-user");
  assert.equal(saved.ok, true);
  assert.equal(JSON.stringify(saved).includes(KEY), false, "the response says only that a key exists");
  assert.deepEqual((saved.result as any).settings.jev, { configured: true, source: "install" });
  assert.equal(JSON.stringify(await appSettingsView(f.db)).includes(KEY), false);
  assert.deepEqual(await loadJevCredential(f.db, "", { JEV_API_KEY: "sk-env" }), { apiKey: KEY, source: "install", integrationId: null });
  assert.equal((await loadJevCredential(f.db, "atlas", {}))?.source, "install", "a project without its own key uses the install's");

  const project = await f.commands.execute({ type: "project.routing.save", payload: { projectId: "atlas", jevApiKey: "sk-project" } }, "local-user");
  assert.equal(project.ok, true);
  assert.equal((await loadJevCredential(f.db, "atlas", {}))?.source, "project");
  assert.equal((await loadJevCredential(f.db, "", {}))?.apiKey, KEY, "voice spans projects and never takes one project's key");

  // The saved key is the one voice uses.
  const jev = fakeJev(() => ({ choice: "show:board:beacon", confidence: 0.9 }));
  const keyed = await fixture(t, undefined, { ...jev.deps, env: {} });
  await saveAppSettings(keyed.db, { jevApiKey: KEY });
  assert.equal((await say(keyed, "let me look at the beacon work")).reply.via.tier, 1);
  assert.equal(jev.requests[0].authorization, `Bearer ${KEY}`);

  assert.equal((await saveAppSettings(keyed.db, { jevApiKey: null, autoUpdate: false })).settings?.autoUpdate, false);
  assert.equal(await loadJevCredential(keyed.db, "", {}), null);
  assert.equal((await say(keyed, "let me look at the beacon work")).turn.data.escalated, "no_key");
  assert.equal((await saveAppSettings(keyed.db, { jevApiKey: 7 as never })).ok, false);
});

test("the new target kinds are checked and named like the others", async (t) => {
  const f = await fixture(t);
  const { call } = await f.turn("Where are my notes kept?");
  assert.deepEqual((await call("show", { target: { kind: "notes", projectId: "atlas" }, reason: "Your notes" })).target, { kind: "notes", projectId: "atlas" });
  assert.deepEqual((await call("show", { target: { kind: "head-of-product", projectId: "atlas" }, reason: "x" })).target, { kind: "head-of-product" });
  assert.deepEqual((await call("show", { target: { kind: "settings-section", section: "accounts" }, reason: "x" })).target, { kind: "settings-section", section: "accounts" });
  await assert.rejects(call("show", { target: { kind: "notes", projectId: "gone" }, reason: "x" }), /Project not found/);
  await assert.rejects(call("show", { target: { kind: "notes" }, reason: "x" }), /A notes target requires projectId/);
  await assert.rejects(call("show", { target: { kind: "settings-section" }, reason: "x" }), /requires section/);
  const items: VoiceItem[] = [];
  assert.deepEqual(voiceCandidates("anything", items), []);
});
