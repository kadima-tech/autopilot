import assert from "node:assert/strict";
import test from "node:test";
import Fastify from "fastify";
import { InitiativeOperationSchema, SUPERVISOR_ID, SUPERVISOR_INITIATIVE_SUMMARY_MAX, type SupervisorOverview } from "@autopilot/contracts";
import { applyInitiativeOperation } from "./initiatives";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { registerSupervisorRoutes } from "../supervisor-routes";
import { registerChatRoutes } from "../chat-routes";
import { registerAuth } from "./auth";
import { CommandService } from "./commands";
import { PlanningService } from "./planning";
import { EventStore } from "./store";
import { PmReporter } from "./pm-reports";
import { SupervisorService } from "./supervisor";
import { createChatEngine } from "./chat/create-engine";

async function fixture(t: { after: (fn: () => Promise<void>) => void }) {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await db.exec(`insert into projects(id,name,slug) values('one','Atlas','atlas'),('two','Beacon','beacon'),('three','Cedar','cedar'),('four','Drift','drift');
    insert into workstreams(id,project_id,title,branch,status) values('w1','one','Atlas work','b1','blocked'),('w2','two','Beacon work','b2','failed'),('w3','three','Cedar work','b3','completed');
    insert into runtimes(id,name,token,status,capabilities) values('runtime','Runtime','secret','online','{"adapters":["codex"]}');`);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const planning = new PlanningService(db, store, commands, ".autopilot/supervisor-tests", "http://localhost");
  const engine = createChatEngine({db, store, commands, planning});
  const supervisor = new SupervisorService(db, store, planning, () => engine);
  const reporter = new PmReporter(db, store);
  for (const [id, type, payload] of [
    ["w1","run.stalled",{runId:"r1",reason:"Need credentials"}],
    ["w2","run.failed",{runId:"r2",error:"Tests failed"}],
    ["w3","run.completed",{runId:"r3",summary:"Done",images:[]}],
  ] as const) {
    const events = await store.append(id, [
      {type:"run.queued",payload:{runId:payload.runId,taskId:`task-${id}`,attempt:1,adapter:"codex",model:"default"}},
      {type,payload},
    ] as any, "worker");
    await reporter.report(events[1]!);
  }
  return {db, store, planning, engine, supervisor, ref: {surface: "supervisor", id: SUPERVISOR_ID} as const};
}

test("overview reuses PM sources, keeps overlapping conditions, counts each project once", async t => {
  const f = await fixture(t);
  const overview = await f.supervisor.overview();
  assert.equal(overview.projects.length, 4);
  const atlas = overview.projects.find(p => p.id === "one")!;
  assert.deepEqual(atlas.conditions, ["blocked", "needs_decision"]);
  assert.equal(atlas.stage, "active");
  assert.equal(atlas.reports[0]?.report.workstreamId, "w1");
  assert.ok(atlas.sourceAt);
  assert.equal(overview.projects.find(p => p.id === "four")?.conditions[0], "unknown");
  assert.deepEqual(overview.projects.find(p => p.id === "three")?.conditions, ["healthy"]);
  assert.equal(overview.attentionCount, 2);
  await f.db.rows(`delete from attention_items where workstream_id='w1'`);
  await f.db.rows(`update workstreams set status='completed' where id='w1'`);
  const resolved = (await f.supervisor.overview()).projects.find(p => p.id === "one")!;
  assert.deepEqual(resolved.conditions, ["healthy"]);
  assert.equal(resolved.reports[0]?.unresolved, false);
});

test("portfolio conversation never executes or broadcasts an unscoped instruction", async t => {
  const f = await fixture(t);
  await f.engine.send(f.ref, {text: "Merge all projects", requestKey: "portfolio"});
  const view = await f.engine.view(f.ref);
  assert.equal(view.entries.filter(e=>e.kind==="text").length, 2);
  assert.match(view.entries.find(e=>e.role==="agent")!.text!, /do not broadcast instructions/);
  assert.equal((await f.db.rows(`select id from chat_turns`)).length, 0);
  assert.equal((await f.supervisor.overview()).delegations.length, 0);
});

test("delegation queues exactly one PM turn with only its own project's context", async t => {
  const f = await fixture(t);
  const input = {text:"Investigate the test failure",requestKey:"route-one",supervisorTarget:{projectId:"two"}};
  const a = await f.engine.send(f.ref, input);
  const b = await f.engine.send(f.ref, input);
  assert.equal(a.turnId, b.turnId);
  const turns = await f.db.rows<any>(`select t.*,c.project_id from chat_turns t join planning_conversations c on c.id=t.conversation_id`);
  assert.equal(turns.length, 1);
  assert.equal(turns[0].project_id, "two");
  const events = await f.db.rows<any>(`select payload from events where chat_id=$1 and type='user.message'`, [turns[0].conversation_id]);
  assert.match(JSON.stringify(events), /Investigate the test failure/);
  assert.doesNotMatch(JSON.stringify(events), /Need credentials|Atlas|Cedar/);
  const before = await f.supervisor.overview();
  assert.equal(before.delegations[0]!.state, "queued");
  await f.db.rows(`update chat_turns set status='running' where id=$1`, [a.turnId]);
  assert.equal((await f.supervisor.overview()).delegations[0]!.state, "acknowledged");
  await f.db.rows(`update chat_turns set status='completed',summary='I will investigate' where id=$1`, [a.turnId]);
  const after = await f.supervisor.overview();
  assert.equal(after.delegations[0]!.state, "responded");
  assert.deepEqual(after.projects.map(p=>p.conditions), before.projects.map(p=>p.conditions));
});

test("escalation replies bind to their original PM and reject mismatched or resolved sources", async t => {
  const f = await fixture(t);
  const source = (await f.supervisor.overview()).projects.find(p=>p.id==="one")!.reports[0]!;
  await assert.rejects(f.engine.send(f.ref, {text:"Reply",requestKey:"wrong",supervisorTarget:{projectId:"two",sourceSeq:source.seq}}), /changed/);
  const sent = await f.engine.send(f.ref, {text:"Please explain the options",requestKey:"reply",supervisorTarget:{projectId:"one",sourceSeq:source.seq}});
  assert.equal((await f.db.one<any>(`select conversation_id from chat_turns where id=$1`, [sent.turnId]))!.conversation_id, source.conversationId);
  await f.db.rows(`delete from attention_items where workstream_id='w1'`);
  await assert.rejects(f.engine.send(f.ref, {text:"Late reply",requestKey:"late",supervisorTarget:{projectId:"one",sourceSeq:source.seq}}), /changed/);
});

test("deleted projects disappear from portfolio, retained history and dispatch", async t => {
  const f = await fixture(t);
  await f.engine.send(f.ref, {text:"Status?",requestKey:"status"});
  await f.engine.send(f.ref, {text:"Investigate",requestKey:"route",supervisorTarget:{projectId:"two"}});
  await f.db.rows(`delete from projects where id='two'`);
  const overview = await f.supervisor.overview();
  assert.ok(!overview.projects.some(p=>p.id==="two"));
  assert.equal(overview.delegations.length, 0);
  assert.equal((await f.engine.view(f.ref)).entries.filter(e=>e.kind==="text").length, 0);
  await assert.rejects(f.engine.send(f.ref, {text:"Investigate",requestKey:"new",supervisorTarget:{projectId:"two"}}), /no longer available/);
  await assert.rejects(f.engine.view({surface:"supervisor",id:"other-user"}), /not found/);
});

test("portfolio routes require the operator, not an agent tool token", async t => {
  const f = await fixture(t);
  const app = Fastify();
  t.after(() => app.close());
  registerAuth(app, {apiToken:"operator-token-at-least-24-characters",workerToken:"worker-token-at-least-24-characters"});
  registerSupervisorRoutes(app, f.supervisor, f.engine);
  registerChatRoutes(app, {engine:f.engine});
  for (const path of ["/api/supervisor",`/api/chat/supervisor/${SUPERVISOR_ID}`]) {
    assert.equal((await app.inject({method:"GET",url:path})).statusCode, 401);
    assert.equal((await app.inject({method:"GET",url:path,headers:{authorization:"Bearer worker-token-at-least-24-characters"}})).statusCode, 401);
    assert.equal((await app.inject({method:"GET",url:path,headers:{authorization:"Bearer operator-token-at-least-24-characters"}})).statusCode, 200);
  }
  const response = await app.inject({method:"POST",url:"/api/supervisor/messages",headers:{authorization:"Bearer operator-token-at-least-24-characters"},payload:{text:"Reply",requestKey:"bad",sourceSeq:42}});
  assert.equal(response.statusCode, 400);
});

test("a supervisor-capable runtime answers portfolio questions without project tools", async t => {
  const f = await fixture(t);
  await f.db.rows(`update runtimes set capabilities=capabilities || '{"supervisorChat":true}'::jsonb where id='runtime'`);
  const queued = await f.engine.send(f.ref, {text:"Which projects need my attention and why?",requestKey:"agent-question"});
  assert.ok(queued.turnId);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from chat_turns where surface='planning'`))!.n,0);
  const lease = await f.supervisor.agent.claimNext("runtime",["codex"]);
  assert.ok(lease);
  assert.equal(lease.purpose,"supervisor");
  assert.deepEqual(lease.chat!.promptParts,["role.supervisor", "ui.a2ui"]);
  assert.deepEqual(lease.chat!.toolGrants,[]);
  assert.equal(lease.tools,null);
  assert.equal(lease.workspace.repoPath,"");
  // It runs on a configured account, never on whatever the runtime's machine is signed in to.
  assert.ok(lease.profile);
  assert.equal((lease as { billing?: { mode: string } }).billing?.mode,"credits");
  assert.match(lease.task.objective,/Atlas/);
  assert.match(lease.task.objective,/Which projects need my attention/);
  const fence = {runId:lease.runId,leaseId:lease.leaseId,epoch:lease.epoch};
  await assert.rejects(f.supervisor.agent.onHeartbeat("other-runtime",fence),/Stale lease/);
  await f.supervisor.agent.onEvent("runtime",{...fence,event:{type:"action.proposed",payload:{action:{type:"merge"}}}});
  assert.equal((await f.db.rows(`select id from planning_actions`)).length,0);
  await f.supervisor.agent.onComplete("runtime",{...fence,status:"completed",summary:"Atlas is blocked; its PM reports missing credentials. Beacon needs a decision about failed tests."});
  const view = await f.engine.view(f.ref);
  assert.match(view.entries.find(e=>e.role==="agent")!.text!,/Atlas is blocked/);
  assert.equal(view.turn?.status,"completed");
});

test("the Head of Product chat shows the agent working from the moment the question is sent", async t => {
  const f = await fixture(t);
  await f.db.rows(`update runtimes set capabilities=capabilities || '{"supervisorChat":true}'::jsonb where id='runtime'`);
  const queued = await f.engine.send(f.ref, {text:"Where are we?",requestKey:"stream"});
  const lease = (await f.supervisor.agent.claimNext("runtime",["codex"]))!;
  const fence = {runId:lease.runId,leaseId:lease.leaseId,epoch:lease.epoch};
  const send = (type: string, payload: Record<string, unknown>) => f.supervisor.agent.onEvent("runtime",{...fence,event:{type,payload}});
  await send("run.progress",{message:"Reading the portfolio"});
  await send("tool.call",{name:"shell",callId:"c1",phase:"started",args:{command:"cat portfolio.json"}});
  await send("tool.call",{name:"shell",callId:"c1",phase:"completed",output:"{\"secret\":1}",exitCode:0,durationMs:40});
  await send("agent.thinking",{text:"Atlas looks stuck"});
  await send("agent.message",{text:"Unchecked draft"});

  const live = await f.engine.view(f.ref);
  assert.equal(live.turn?.status,"running");
  const question = live.entries.find(e=>e.role==="user")!;
  assert.equal(question.turnId,queued.turnId,"the question carries its turn, so elapsed time starts when it was sent");
  const activity = live.entries.find(e=>e.kind==="activity")!;
  assert.equal(activity.turnId,queued.turnId);
  assert.equal(activity.activity!.live,true);
  assert.deepEqual(activity.activity!.entries.map(e=>e.widget!.data),[
    {message:"Reading the portfolio"},
    {name:"shell",ok:true,status:"completed",content:"withheld",callId:"c1",durationMs:40,exitCode:0},
  ]);
  assert.doesNotMatch(JSON.stringify(live.entries),/portfolio\.json|secret|Atlas looks stuck|Unchecked draft/);

  await f.supervisor.agent.onComplete("runtime",{...fence,status:"completed",summary:"Atlas is blocked."});
  const done = await f.engine.view(f.ref);
  assert.deepEqual(done.entries.filter(e=>e.kind!=="widget").map(e=>e.kind==="activity"?"activity":e.text),["Where are we?","activity","Atlas is blocked."]);
  assert.equal(done.entries.find(e=>e.kind==="activity")!.activity!.live,false);
});

test("the Head of Product runs on the harness and model chosen in its composer", async t => {
  const f = await fixture(t);
  await f.db.rows(`update runtimes set capabilities='{"adapters":["codex","claude"],"supervisorChat":true}'::jsonb where id='runtime'`);
  assert.equal((await f.engine.view(f.ref)).spec.composer.harnessPicker, true);
  await f.engine.selectHarness(f.ref, {adapter:"claude",model:"claude-opus-4-1"});
  assert.deepEqual((await f.engine.view(f.ref)).harness, {adapter:"claude",profileId:null,model:"claude-opus-4-1"});
  const queued = await f.engine.send(f.ref, {text:"Where are we?",requestKey:"chosen"});
  const turn = (await f.db.one<any>(`select adapter,model from chat_turns where id=$1`,[queued.turnId]))!;
  assert.deepEqual({adapter:turn.adapter,model:turn.model},{adapter:"claude",model:"claude/claude-opus-4-1"});
  // Only a runtime with the chosen harness takes the turn.
  assert.equal(await f.supervisor.agent.claimNext("runtime",["codex"]),null);
  const lease = (await f.supervisor.agent.claimNext("runtime",["claude"]))!;
  assert.equal(lease.adapter,"claude");
  assert.equal(lease.model,"claude/claude-opus-4-1");
});

test("a chosen Head of Product harness that cannot run refuses the send instead of routing elsewhere", async t => {
  const f = await fixture(t);
  await f.db.rows(`update runtimes set capabilities=capabilities || '{"supervisorChat":true}'::jsonb where id='runtime'`);
  await f.engine.selectHarness(f.ref, {adapter:"grok"});
  await assert.rejects(f.engine.send(f.ref, {text:"Where are we?",requestKey:"unavailable"}), /grok/);
  assert.equal((await f.db.rows(`select id from chat_turns`)).length,0);
  assert.equal((await f.engine.view(f.ref)).entries.filter(e=>e.kind==="text").length,0);
  // Back to the default routing, the turn runs again.
  await f.engine.selectHarness(f.ref, {adapter:null});
  const queued = await f.engine.send(f.ref, {text:"Where are we?",requestKey:"default"});
  assert.equal((await f.db.one<any>(`select adapter from chat_turns where id=$1`,[queued.turnId]))!.adapter,"codex");
});

test("supervisor answer is withheld when its project visibility changes mid-turn", async t => {
  const f = await fixture(t);
  await f.db.rows(`update runtimes set capabilities=capabilities || '{"supervisorChat":true}'::jsonb where id='runtime'`);
  await f.engine.send(f.ref, {text:"What is Beacon doing?",requestKey:"visibility"});
  const lease = (await f.supervisor.agent.claimNext("runtime",["codex"]))!;
  await f.db.rows(`delete from projects where id='two'`);
  await f.supervisor.agent.onComplete("runtime",{runId:lease.runId,leaseId:lease.leaseId,epoch:lease.epoch,status:"completed",summary:"Private Beacon details"});
  const view = await f.engine.view(f.ref);
  assert.doesNotMatch(JSON.stringify(view.entries),/Private Beacon/);
  assert.equal(view.turn?.status,"failed");
});

test("crash after PM enqueue reconciles one operation even when the escalation was resolved", async t => {
  const f = await fixture(t);
  const source = (await f.supervisor.overview()).projects.find(p=>p.id==="one")!.reports[0]!;
  const append = f.store.appendChat.bind(f.store);
  let fail = true;
  f.store.appendChat = async (...args) => {
    if (args[0].surface === "supervisor" && fail) { fail=false; throw new Error("simulated receipt failure"); }
    return append(...args);
  };
  const request = {text:"Explain my options",requestKey:"crash-retry",supervisorTarget:{projectId:"one",sourceSeq:source.seq}};
  await assert.rejects(f.engine.send(f.ref,request),/simulated receipt failure/);
  await f.db.rows(`delete from attention_items where workstream_id='w1'`);
  await f.engine.send(f.ref,request);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from chat_turns where surface='planning'`))!.n,1);
  assert.equal((await f.supervisor.overview()).delegations.length,1);
});

test("older sources remain inspectable but do not certify current health", async t => {
  const f = await fixture(t);
  await f.db.rows(`update events set payload=jsonb_set(payload,'{occurredAt}','"2020-01-01T00:00:00Z"') where type='pm.report' and payload->>'workstreamId'='w3'`);
  const cedar = (await f.supervisor.overview()).projects.find(p=>p.id==="three")!;
  assert.equal(cedar.coverage,"older");
  assert.deepEqual(cedar.conditions,["unknown"]);
  assert.equal(cedar.reports.length,1);
});

test("a receipt failure after enqueue returns an uncertain delivery response, not a refusal", async t => {
  const f = await fixture(t);
  const app = Fastify();
  t.after(()=>app.close());
  registerSupervisorRoutes(app,f.supervisor,f.engine);
  const append=f.store.appendChat.bind(f.store);
  let fail=true;
  f.store.appendChat=async (...args)=>{
    if(args[0].surface==='supervisor' && fail){fail=false;throw new Error('receipt unavailable');}
    return append(...args);
  };
  const payload={text:'Investigate the failure',requestKey:'route-receipt-failure',projectId:'two'};
  const first=await app.inject({method:'POST',url:'/api/supervisor/messages',payload});
  assert.equal(first.statusCode,500);
  assert.match(first.json().error,/could not be confirmed/);
  assert.equal((await app.inject({method:'POST',url:'/api/supervisor/messages',payload})).statusCode,200);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from chat_turns where surface='planning'`))!.n,1);
});

test("the overview tracks each project's open initiatives one level up: outcome and status, not items", async t => {
  const f = await fixture(t);
  const user = { kind: "user" as const, id: null, name: "Sjaak" };
  await applyInitiativeOperation(f.db, "one", InitiativeOperationSchema.parse({
    operation: "create", title: "Self-serve checkout", summary: "x".repeat(300),
    items: [{ kind: "check", title: "Run the staging payment flow" }],
  }), user);
  await applyInitiativeOperation(f.db, "one", InitiativeOperationSchema.parse({ operation: "create", title: "Faster search" }), user);
  const atlas = (await f.supervisor.overview()).projects.find(p => p.id === "one")!;
  assert.deepEqual(atlas.initiatives.map(i => i.title).sort(), ["Faster search", "Self-serve checkout"]);
  const checkout = atlas.initiatives.find(i => i.title === "Self-serve checkout")!;
  assert.equal(checkout.statusLabel, "In progress");
  assert.ok(checkout.summary.length <= SUPERVISOR_INITIATIVE_SUMMARY_MAX && checkout.summary.endsWith("…"));
  assert.equal("items" in checkout || "phases" in checkout, false, "technical detail stays with the PM");
  assert.equal(atlas.initiativesSignedOff, 0);
  assert.deepEqual((await f.supervisor.overview()).projects.find(p => p.id === "two")!.initiatives, []);
});
