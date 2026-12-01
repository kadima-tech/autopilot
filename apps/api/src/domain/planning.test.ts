import assert from "node:assert/strict";
import test from "node:test";
import { PLANNING_CONTEXT_MAX_LINE_LENGTH, PLANNING_RULES } from "@autopilot/contracts";
import { userConstraints } from "@autopilot/contracts/discovery";
import { FINISHED_WORKSTREAM_NOTE } from "./planning-workstreams";
import { configureAccount, openMemoryDb, seedAccounts } from "../db/testing";
import { PlanningService } from "./planning";
import { EventStore } from "./store";
import { CommandService } from "./commands";
import { connectComputers } from "./agent-slots.fixture";
import { MemoryService } from "./memory";
import { PlanningChatHandler } from "./chat/handlers/planning";

async function fixture() {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one'),('p2','Two','two')`);
  await db.rows(`insert into project_tasks(id,project_id,title) values('task1','p1','First task'),('task2','p2','Other project')`);
  await db.rows(`insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`,[JSON.stringify({adapters:["codex"],models:["codex/default"]})]);
  const store=new EventStore(db), commands=new CommandService(db,store,{} as any,{} as any);
  const service=new PlanningService(db,store,commands,"/tmp/autopilot-pm-tests","http://localhost");
  const conversation=await service.create('p1');
  await service.message(conversation.id,{text:'Help me plan',requestId:'first'});
  const lease=(await service.lease('rt',['codex']))!;
  const token=lease.tools!.token;
  return {db,service,commands,conversation,lease,token,close:()=>db.close()};
}
const focus=(input:unknown)=>({tool:'focus',input});
const action=(requestKey:string,input:unknown)=>({tool:'action',input:{requestKey,reason:'Keep scope manageable',action:input}});

test('PM focus, isolation, action policy, lifecycle and stale proposals',async t=>{
 const f=await fixture();t.after(f.close);
 await t.test('leases have a per-conversation scratch path, no PR capability and current project context',async()=>{
  assert.equal(f.lease.purpose,'planning');assert.equal(f.lease.workspace.branch,'');assert.equal(f.lease.tools?.openChangeUrl,null);
  assert.ok(f.lease.workspace.path.endsWith(`${f.conversation.id}/session`),'a harness resumes its session from the same directory');assert.equal(f.lease.resumeSessionId,null,'the first turn starts a fresh session');assert.match(f.lease.task.objective,/First task/);assert.doesNotMatch(f.lease.task.objective,/Other project/);
 });
 await t.test('structured task focus is persisted and replayable',async()=>{
  await f.service.tool(f.token,focus({panel:'task',taskId:'task1',reason:'Review the scope'}));
  const detail=await f.service.detail(f.conversation.id);assert.equal(detail.events.at(-1)?.type,'panel.focus');assert.equal(detail.events.at(-1)?.payload.taskId,'task1');
 });
 await t.test('cross-project and malformed focus and context are rejected',async()=>{
  await assert.rejects(f.service.tool(f.token,focus({panel:'task',taskId:'task2',reason:'No'})),/belong/);
  await assert.rejects(f.service.tool(f.token,{tool:'context',input:{taskId:'task2'}}),/belong/);
  await assert.rejects(f.service.tool(f.token,focus({panel:'task',reason:'Missing id'})));
  await assert.rejects(f.service.tool(f.token,focus({panel:'url',reason:'http://example.com'})));
  await assert.rejects(f.service.tool('wrong',focus({panel:'plan',reason:'No'})),/token/);
 });
 await t.test('a configuration request records masked presence, never a value',async()=>{
  const result=await f.service.tool(f.token,{tool:'config',input:{requestKey:'jev-api-key',name:'Jev API key',purpose:'Automatic routing needs it',destination:'Jev model routing',scope:'project',secret:true,required:true}});
  const request=(result.result as any);
  assert.equal(request.configured,false);assert.equal(request.status,'pending');
  const detail=await f.service.detail(f.conversation.id);
  const asked=detail.events.filter(event=>event.type==='config.requested');
  assert.equal(asked.length,1);
  assert.equal(JSON.stringify(asked).includes('super-secret'),false);
  // A retry of the same tool call returns the original card, not a second one.
  const replay=await f.service.tool(f.token,{tool:'config',input:{requestKey:'jev-api-key',name:'Jev API key'}});
  assert.equal((replay.result as any).requestId,request.requestId);
  assert.equal((await f.service.detail(f.conversation.id)).events.filter(event=>event.type==='config.requested').length,1);
 });
 await t.test('review mode prepares an action without mutating the board; applying is idempotent',async()=>{
  const result=await f.service.tool(f.token,action('create', {kind:'create_task',title:'Scoped work'}));
  const id=(result.result as any).actionId;
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n,1);
  await f.service.applyAction(id);await f.service.applyAction(id);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n,2);
  const replay=await f.service.tool(f.token,action('create',{kind:'create_task',title:'Scoped work'}));assert.equal((replay.result as any).id,id);
 });
 await t.test('cross-project actions are rejected',async()=>{
  await assert.rejects(f.service.tool(f.token,action('outside',{kind:'update_task',taskId:'task2',status:'done'})),/belong/);
 });
 await t.test('stale proposal cannot overwrite tracker or human changes',async()=>{
  const result=await f.service.tool(f.token,action('stale',{kind:'update_task',taskId:'task1',title:'Proposed title'}));
  await f.db.rows(`update project_tasks set title='New human title',updated_at=now()+interval '1 second' where id='task1'`);
  await assert.rejects(f.service.applyAction((result.result as any).actionId),/changed after/);
  assert.equal((await f.db.one<any>(`select title from project_tasks where id='task1'`))?.title,'New human title');
 });
 await t.test('board autonomy moves a task without starting engineering, even at In Progress',async()=>{
  await f.service.saveSettings('p1',{autonomy:'board',maxWorkers:1});
  await f.service.tool(f.token,action('move',{kind:'update_task',taskId:'task1',status:'in_progress'}));
  assert.equal((await f.db.one<any>(`select status from project_tasks where id='task1'`))?.status,'in_progress');
  assert.equal((await f.db.one<any>(`select count(*)::int as n from runs`))?.n,0);
 });
 await t.test('board autonomy requires human approval to start a worker',async()=>{
  const result=await f.service.tool(f.token,action('delegate',{kind:'delegate',taskId:'task1',objective:'Research options'}));
  assert.equal((await f.db.one<any>(`select status from planning_actions where id=$1`,[(result.result as any).actionId]))?.status,'pending');
  assert.equal((await f.db.one<any>(`select count(*)::int as n from runs`))?.n,0);
 });
 await t.test('turns serialize and same message request can be replayed',async()=>{
  assert.equal((await f.service.message(f.conversation.id,{text:'Help me plan',requestId:'first'})).turnId,f.lease.runId);
  await assert.rejects(f.service.message(f.conversation.id,{text:'Second turn',requestId:'second'}),/still responding/);
 });
 await t.test('completion revokes focus tools and late worker events',async()=>{
  await f.service.handle('rt',{type:'planning.complete',runId:f.lease.runId,leaseId:f.lease.leaseId,epoch:f.lease.epoch,status:'completed',summary:'A plan is ready.'});
  await assert.rejects(f.service.tool(f.token,focus({panel:'board',reason:'Late'})),/token/);
  await assert.rejects(f.service.handle('rt',{type:'planning.event',runId:f.lease.runId,leaseId:f.lease.leaseId,epoch:f.lease.epoch,event:{type:'agent.message',payload:{text:'Late'}}}),/Stale/);
  assert.equal((await f.service.detail(f.conversation.id)).turn?.status,'completed');
 });
 await t.test('cancel revokes current turn and follow-up gets a distinct token in the same conversation scratch',async()=>{
  await f.service.message(f.conversation.id,{text:'Follow up',requestId:'follow'});const next=(await f.service.lease('rt',['codex']))!;
  assert.equal(next.workspace.path,f.lease.workspace.path,'one directory per conversation, so the session can resume');assert.notEqual(next.tools?.token,f.token);
  await f.service.cancel(f.conversation.id);assert.equal((await f.service.detail(f.conversation.id)).turn?.status,'cancelled');
  await assert.rejects(f.service.tool(next.tools!.token,focus({panel:'plan',reason:'Late'})),/token/);
 });
 await t.test('lease expiry and restart reconcile interrupted PM work honestly',async()=>{
  await f.service.message(f.conversation.id,{text:'Try again',requestId:'expiry'});const next=(await f.service.lease('rt',['codex']))!;
  await f.db.rows(`update chat_turns set expires_at=now()-interval '1 second' where id=$1`,[next.runId]);
  assert.deepEqual(await f.service.expire(),['rt']);assert.equal((await f.service.detail(f.conversation.id)).turn?.status,'failed');
  await f.service.message(f.conversation.id,{text:'Restart',requestId:'restart'});await f.service.lease('rt',['codex']);await f.service.recover();assert.equal((await f.service.detail(f.conversation.id)).turn?.status,'failed');
 });
});

/** A delegation proposal with one unrelated run already holding a slot. */
async function delegationWithRunningWork(f:Awaited<ReturnType<typeof fixture>>,maxWorkers:number){
 await f.service.saveSettings('p1',{autonomy:'review',maxWorkers});
 const result=await f.service.tool(f.token,action('delegate',{kind:'delegate',taskId:'task1',objective:'Investigate'}));
 await f.db.rows(`insert into workstreams(id,project_id,title,branch) values('ws','p1','Running','agent/test')`);
 await f.db.rows(`insert into tasks(id,workstream_id,title) values('task','ws','Running')`);
 await f.db.rows(`insert into runs(id,task_id,workstream_id,adapter,status) values('run','task','ws','codex','running')`);
 return String((result.result as any).actionId);
}

test('a full fleet refuses even an approved delegation, naming the computer',async t=>{
 const f=await fixture();t.after(f.close);
 const actionId=await delegationWithRunningWork(f,8);
 await connectComputers(f.db,f.commands,[{id:'rt_mini',name:'Mini',max:1,active:1}]);
 await assert.rejects(f.service.applyAction(actionId),/Mini runs 1 of 1 agents at once/);
});

test('an approved delegation starts beyond the old project cap while slots are free',async t=>{
 const f=await fixture();t.after(f.close);
 const actionId=await delegationWithRunningWork(f,1);
 await connectComputers(f.db,f.commands,[{id:'rt_mini',name:'Mini',max:10,active:1}]);
 // The capacity check admits it and the start reaches task.create; this
 // fixture has no repository, which is the only thing that stops it.
 const applied=await f.service.applyAction(actionId) as {ok:boolean;error?:string};
 assert.match(String(applied.error??""),/no repository/);
 assert.doesNotMatch(String(applied.error??""),/agent slot|worker limit/i);
});


test('PM honors project harness accounts and pages a bounded conversation history',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.cancel(f.conversation.id);
 await f.db.rows(`insert into harness_profiles(id,harness_id,name,source_path,config_dir_env,config,settings) values('profile','codex','Work','/test/codex-work','CODEX_HOME','{}','{}')`);
 await configureAccount(f.db,'profile','codex');
 await f.db.rows(`update projects set configuration=$1::jsonb where id='p1'`,[JSON.stringify({harnessAccounts:{codex:'profile'},planning:{autonomy:'review',maxWorkers:2,instructions:'Design pass before visual implementation.'}})]);
 await f.service.message(f.conversation.id,{text:'Continue',requestId:'account'});
 const lease=(await f.service.lease('rt',['codex']))!;
 assert.equal((lease.profile as any)?.sourcePath,'/test/codex-work');
 assert.match(lease.task.objective,/Design pass before visual implementation/);
 for(let i=0;i<110;i++)await f.db.rows(`insert into events(chat_surface,chat_id,turn_id,type,payload) values('planning',$1,$2,'agent.progress',$3::jsonb)`,[f.conversation.id,lease.runId,JSON.stringify({message:'Step '+i})]);
 const recent=await f.service.detail(f.conversation.id);
 assert.equal(recent.events.length,100);assert.equal(recent.hasMoreEvents,true);
 const earlier=await f.service.detail(f.conversation.id,recent.events[0].seq);
 assert.ok(earlier.events.every(e=>e.seq<recent.events[0].seq));
 assert.ok(earlier.events.some(e=>e.type==='user.message'));
});


test('a PM turn runs on the account the composer chose, recorded on the turn',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.cancel(f.conversation.id);
 await f.db.rows(`insert into harness_profiles(id,harness_id,name,source_path,config_dir_env,config,settings) values('work','codex','Work','/test/codex-work','CODEX_HOME','{}','{}'),('home','codex','Home','/test/codex-home','CODEX_HOME','{}','{}')`);
 await configureAccount(f.db,'work','codex');await configureAccount(f.db,'home','codex');
 await f.db.rows(`update projects set configuration=$1::jsonb where id='p1'`,[JSON.stringify({harnessAccounts:{codex:'work'}})]);
 await assert.rejects(f.service.message(f.conversation.id,{text:'No harness',requestId:'orphan',profileId:'home'}),/Choose the harness/);
 const {turnId}=await f.service.message(f.conversation.id,{text:'Use home',requestId:'home',adapter:'codex',profileId:'home'});
 assert.equal((await f.db.one<any>(`select profile_id from chat_turns where id=$1`,[turnId]))?.profile_id,'home');
 const lease=(await f.service.lease('rt',['codex']))!;
 assert.equal((lease.profile as any)?.sourcePath,'/test/codex-home');
 await f.service.cancel(f.conversation.id);
 const assigned=await f.service.message(f.conversation.id,{text:'Default account',requestId:'assigned'});
 assert.equal((await f.db.one<any>(`select profile_id from chat_turns where id=$1`,[assigned.turnId]))?.profile_id,null,'the project account is read again at lease time');
});

test('the current plan is shared across conversations, versioned and isolated by project',async t=>{
 const f=await fixture();t.after(f.close);
 assert.equal((await f.service.detail(f.conversation.id)).plan,null);
 const write=(body:string,expectedRevision:number)=>f.service.tool(f.token,{tool:'plan',input:{body,expectedRevision,summary:'Clarified priorities'}});
 await write('## Next outcome\nAdd GitHub Issues integration as one ticket.',0);
 const other=await f.service.create('p1','Another topic');
 assert.equal((await f.service.detail(other.id)).plan?.revision,1);
 assert.match((await f.service.context('p1')).plan!.body,/one ticket/);
 assert.equal((await f.service.context('p2')).plan,null);
 await assert.rejects(write('Stale overwrite',0),/plan changed/);
 await assert.rejects(write('Missing old revision',9),/plan changed/);
 await write('## Next outcome\nReview the integration scope.',1);
 const current=await f.service.detail(other.id);
 assert.equal(current.plan?.revision,2);assert.doesNotMatch(current.plan!.body,/Add GitHub/);
 const events=(await f.service.detail(f.conversation.id)).events.filter(e=>e.type==='plan.updated');
 assert.equal(events.length,2);assert.equal(events.at(-1)?.payload.summary,'Clarified priorities');
 await f.service.cancel(f.conversation.id);
 await assert.rejects(write('Late update',2),/token/);
});

test('cancelled board tasks stay readable and cannot start workers until reopened',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.saveSettings('p1',{autonomy:'board',maxWorkers:2});
 const cancelled=await f.service.tool(f.token,action('cancel-task',{kind:'update_task',taskId:'task1',status:'cancelled'}));
 assert.equal((cancelled.result as any).status,'applied');
 assert.equal((await f.service.context('p1')).tasks.find(t=>t.id==='task1')?.status,'cancelled');
 const proposal=await f.service.tool(f.token,action('cancelled-delegate',{kind:'delegate',taskId:'task1',objective:'Build it'}));
 await assert.rejects(f.service.applyAction((proposal.result as any).actionId),/Reopen/);
 const direct=await f.commands.execute({type:'task.create',payload:{projectId:'p1',projectTaskId:'task1',title:'Build it',objective:'Build it',risk:'low',attachments:[]}});
 assert.equal(direct.ok,false);assert.match(direct.error!,/cancelled/);
 await f.service.tool(f.token,action('reopen',{kind:'update_task',taskId:'task1',status:'planned'}));
 assert.equal((await f.service.context('p1')).tasks.find(t=>t.id==='task1')?.status,'planned');
});

test('PM delegation uses the current project task harness rather than the conversation harness',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.saveSettings('p1',{autonomy:'review',adapter:'codex',workerAdapter:'claude',workerModel:'claude/sonnet',maxWorkers:2});
 const proposed=await f.service.tool(f.token,action('execution-harness',{kind:'delegate',taskId:'task1',objective:'Deliver the complete outcome'}));
 let command:any;f.commands.execute=async(input:any)=>{command=input;return {ok:true,result:{workstreamId:'worker'}};};
 await f.service.applyAction((proposed.result as any).actionId);
 assert.equal(command.payload.adapter,'claude');assert.equal(command.payload.model,'claude/sonnet');
 assert.equal(f.lease.adapter,'codex');
});

test('a PM turn can swap harness and model without changing project settings',async t=>{
 const f=await fixture();t.after(f.close);
 await f.db.rows(`update runtimes set capabilities=$1::jsonb where id='rt'`,[JSON.stringify({adapters:["codex","claude"],models:["codex/default","claude/sonnet"]})]);
 await f.service.cancel(f.conversation.id);
 await f.service.saveSettings('p1',{autonomy:'review',adapter:'codex',model:'codex/default',maxWorkers:2});
 const sent=await f.service.message(f.conversation.id,{text:'Try a different model',requestId:'model-swap',adapter:'claude',model:'claude/sonnet'});
 const queued=await f.service.detail(f.conversation.id);
 assert.equal(queued.turn?.adapter,'claude');
 assert.equal(queued.turn?.model,'claude/sonnet','the model is recorded on the turn');
 const lease=(await f.service.lease('rt',['claude']))!;
 assert.equal(lease.runId,sent.turnId);
 assert.equal(lease.adapter,'claude');
 assert.equal(lease.model,'claude/sonnet','the worker receives the overridden model');
 assert.equal((await f.service.settings('p1')).adapter,'codex','the project setting is unchanged');
 assert.equal((await f.service.settings('p1')).model,'codex/default');
});

test('swapping harness drops a project model that belongs to the previous harness',async t=>{
 const f=await fixture();t.after(f.close);
 await f.db.rows(`update runtimes set capabilities=$1::jsonb where id='rt'`,[JSON.stringify({adapters:["codex","claude"],models:["codex/default","claude/sonnet"]})]);
 await f.service.cancel(f.conversation.id);
 await f.service.saveSettings('p1',{autonomy:'review',adapter:'codex',model:'codex/default',maxWorkers:2});
 await f.service.message(f.conversation.id,{text:'Use the other harness',requestId:'harness-only',adapter:'claude'});
 const lease=(await f.service.lease('rt',['claude']))!;
 assert.equal(lease.adapter,'claude');
 assert.equal(lease.model,'claude/sonnet','a stale codex model never reaches claude');
});

test('an unavailable per-turn PM harness fails with a readable reason',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.cancel(f.conversation.id);
 await assert.rejects(f.service.message(f.conversation.id,{text:'Try grok',requestId:'missing-harness',adapter:'grok'}),/not available on an online runtime or is not allowed/);
 assert.equal(await f.db.one(`select id from chat_turns where request_key='missing-harness'`),null,'no turn is queued for an unusable harness');
});

test('tool progress retains meaningful intent without shell labels or command arguments',async t=>{
 const f=await fixture();t.after(f.close);
 const emit=(payload:any)=>f.service.handle('rt',{type:'planning.event',runId:f.lease.runId,leaseId:f.lease.leaseId,epoch:f.lease.epoch,event:{type:'tool.call',payload}});
 await emit({name:'bash',args:{command:'autopilot planning context --token secret'}});
 await emit({name:'bash',args:{command:'echo secret'}});
 await emit({name:'bash',args:'echo private detail'});
 const progress=(await f.service.detail(f.conversation.id)).events.filter(e=>e.type==='agent.progress');
 assert.equal(progress.length,1);assert.equal(progress[0].payload.message,'Reviewing project context');
 assert.doesNotMatch(JSON.stringify(progress),/secret|bash/);
});

test('a planning lease carries the brief and full plan without harness line truncation',async t=>{
 const f=await fixture();t.after(f.close);
 const planRun='p'.repeat(28000),planTail='END-OF-PLAN';
 await f.service.tool(f.token,{tool:'plan',input:{body:`## Plan\n${planRun}\n${planTail}`,expectedRevision:0,summary:'Long plan'}});
 await f.service.cancel(f.conversation.id);
 // Earlier transcript entries still use their 4,000-character bound.
 await f.db.rows(`insert into events(chat_surface,chat_id,turn_id,type,payload) values('planning',$1,$2,'agent.message',$3::jsonb)`,[f.conversation.id,f.lease.runId,JSON.stringify({text:'a'.repeat(10000)})]);
 const messageRun='u'.repeat(25000),messageTail='END-OF-MESSAGE';
 await f.service.message(f.conversation.id,{text:`${messageRun}\n${messageTail}`,requestId:'snapshot'});
 const objective=(await f.service.lease('rt',['codex']))!.task.objective;
 assert.doesNotMatch(objective,/line truncated|characters truncated/);
 assert.ok(objective.split('\n').every(line=>line.length<=PLANNING_CONTEXT_MAX_LINE_LENGTH));
 const flat=objective.replace(/\n/g,'');
 assert.ok(flat.includes(planRun),'the full plan body survives');
 assert.ok(flat.includes(planTail));
 assert.ok(flat.includes(messageRun),'the latest message keeps its 30,000-character bound');
 assert.ok(flat.includes(messageTail));
 assert.ok(flat.includes('a'.repeat(4000))&&!flat.includes('a'.repeat(4001)),'older messages keep their 4,000-character bound');
 for(const field of ['plan','project','settings','needsDecision','board','notes','harnesses','observedAt'])assert.match(objective,new RegExp(`"${field}"`),`the brief keeps ${field}`);
 assert.match(flat,/Read the complete live project with `autopilot planning context`/,'the turn is told where the full project lives');
});


test('a newer worker-start proposal supersedes the earlier pending one',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.saveSettings('p1',{autonomy:'review',maxWorkers:2});
 const first=await f.service.tool(f.token,action('worker-one',{kind:'delegate',taskId:'task1',objective:'First attempt'}));
 const firstId=(first.result as any).actionId;
 const second=await f.service.tool(f.token,action('worker-two',{kind:'delegate',taskId:'task1',objective:'Second attempt'}));
 const secondId=(second.result as any).actionId;
 assert.notEqual(firstId,secondId);
 const detail=await f.service.detail(f.conversation.id);
 const live=detail.actions.filter(a=>a.status==='pending'&&a.action.kind==='delegate');
 assert.equal(live.length,1,'one live worker-start card remains');
 assert.equal(live[0].id,secondId,'the newest proposal is the live one');
 assert.equal((await f.db.one<any>(`select status from planning_actions where id=$1`,[firstId]))?.status,'superseded');
 assert.ok(detail.events.some(e=>e.type==='action.superseded'&&e.payload.actionId===firstId),'the old proposal is retained in history');
 const context=await f.service.context('p1');
 assert.equal(context.pendingActions.length,1,'the PM sees the live decision and need not re-propose');
 assert.equal(context.pendingActions[0].id,secondId);
});

test('starting a worker resolves its proposal and refuses a replacement',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.saveSettings('p1',{autonomy:'review',maxWorkers:2});
 let starts=0;
 f.commands.execute=async()=>{
  starts+=1;
  await f.db.rows(`insert into workstreams(id,project_id,project_task_id,title,branch,status) values($1,'p1','task1','Worker','agent/test','running')`,[`ws-${starts}`]);
  return {ok:true,result:{workstreamId:`ws-${starts}`}};
 };
 const proposed=await f.service.tool(f.token,action('start-one',{kind:'delegate',taskId:'task1',objective:'Build it'}));
 await f.service.applyAction((proposed.result as any).actionId);
 assert.equal(starts,1);
 await assert.rejects(f.service.applyAction((proposed.result as any).actionId),/already applied/i);
 assert.equal(starts,1,'re-approving the same proposal does not start a second worker');
 const after=await f.service.detail(f.conversation.id);
 assert.equal(after.actions.filter(a=>a.status==='pending').length,0,'the proposal is resolved after the worker starts');
 await assert.rejects(f.service.tool(f.token,action('start-again',{kind:'delegate',taskId:'task1',objective:'Again'})),/already has an active worker/i);
 const latest=await f.service.detail(f.conversation.id);
 assert.equal(latest.actions.filter(a=>a.status==='pending').length,0,'a proposal for a started ticket is not left pending');
});

test('a pending proposal is resolved when the ticket already has a running workstream',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.saveSettings('p1',{autonomy:'review',maxWorkers:2});
 const proposed=await f.service.tool(f.token,action('external-start',{kind:'delegate',taskId:'task1',objective:'Build it'}));
 const id=(proposed.result as any).actionId;
 await f.db.rows(`insert into workstreams(id,project_id,project_task_id,title,branch,status) values('ws-external','p1','task1','Already running','agent/test','ready_for_review')`);
 const detail=await f.service.detail(f.conversation.id);
 assert.equal(detail.actions.filter(a=>a.status==='pending'&&a.action.kind==='delegate').length,0);
 assert.equal((await f.db.one<any>(`select status from planning_actions where id=$1`,[id]))?.status,'superseded');
 await assert.rejects(f.service.applyAction(id),/already has an active worker/i);
});

test('pre-existing duplicate proposals are reconciled and cannot start two workers',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.saveSettings('p1',{autonomy:'review',maxWorkers:2});
 let starts=0;
 f.commands.execute=async()=>{
  starts+=1;
  await f.db.rows(`insert into workstreams(id,project_id,project_task_id,title,branch,status) values($1,'p1','task1','Worker','agent/test','running')`,[`ws-${starts}`]);
  return {ok:true,result:{workstreamId:`ws-${starts}`}};
 };
 const insert=async(id:string,requestKey:string,offset:string)=>{
  await f.db.rows(
   `insert into planning_actions(id,conversation_id,turn_id,request_key,action,reason,expected_updated_at,project_task_id,status,created_at)
    values($1,$2,$3,$4,$5::jsonb,'Legacy duplicate',(select updated_at from project_tasks where id='task1'),'task1','pending',now()+$6::interval)`,
   [id,f.conversation.id,f.lease.runId,requestKey,JSON.stringify({kind:'delegate',taskId:'task1',objective:'Legacy work'}),offset],
  );
 };
 await insert('legacy-old','legacy-old','0 seconds');
 await insert('legacy-new','legacy-new','1 second');
 const detail=await f.service.detail(f.conversation.id);
 const live=detail.actions.filter(a=>a.status==='pending'&&a.action.kind==='delegate');
 assert.equal(live.length,1,'pre-existing duplicates expose one live card');
 assert.equal(live[0].id,'legacy-new');
 assert.equal((await f.db.one<any>(`select status from planning_actions where id='legacy-old'`))?.status,'superseded');
 await assert.rejects(f.service.applyAction('legacy-old'),/newer worker-start proposal/i);
 await f.service.applyAction('legacy-new');
 assert.equal(starts,1);
 await assert.rejects(f.service.applyAction('legacy-old'),/newer worker-start proposal/i);
 await f.db.rows(
  `insert into planning_actions(id,conversation_id,turn_id,request_key,action,reason,expected_updated_at,project_task_id,status)
   values('legacy-extra',$1,$2,'legacy-extra',$3::jsonb,'Another legacy',(select updated_at from project_tasks where id='task1'),'task1','pending')`,
  [f.conversation.id,f.lease.runId,JSON.stringify({kind:'delegate',taskId:'task1',objective:'Legacy work'})],
 );
 await assert.rejects(f.service.applyAction('legacy-extra'),/already has an active worker/i);
 assert.equal(starts,1,'a second approval never starts a second worker');
});

test('a stale worker-start proposal stops being pending',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.saveSettings('p1',{autonomy:'review',maxWorkers:2});
 const proposed=await f.service.tool(f.token,action('stale-worker',{kind:'delegate',taskId:'task1',objective:'Build it'}));
 const id=(proposed.result as any).actionId;
 await f.db.rows(`update project_tasks set title='Changed after proposal',updated_at=now()+interval '1 second' where id='task1'`);
 const detail=await f.service.detail(f.conversation.id);
 assert.equal(detail.actions.filter(a=>a.status==='pending'&&a.action.kind==='delegate').length,0,'a stale proposal is no longer live');
 assert.equal((await f.db.one<any>(`select status from planning_actions where id=$1`,[id]))?.status,'superseded');
 await assert.rejects(f.service.applyAction(id),/changed after/i);
});

test('PM planning actions carry a design decision and reuse the one design ticket',async t=>{
 const f=await fixture();t.after(f.close);
 const required=await f.service.tool(f.token,action('design-create',{
  kind:'create_task',title:'Checkout screen',objective:'Rework the checkout screen.',
  designDecision:'required',designReason:'The checkout screen needs a reviewed design before engineering.',
 }));
 const created=await f.service.applyAction((required.result as any).actionId);
 assert.equal(created.ok,true,(created as {error?:string}).error);
 const feature=(created.result as any).task;
 assert.equal(feature.needsDesign,true);
 assert.ok(feature.designTicket);
 assert.ok(feature.designBlock);
 const featureObjective=(await f.db.one<any>(`select objective from project_tasks where id=$1`,[feature.id]))?.objective;
 assert.match(featureObjective,/## Design decision\n\nRequired/);
 assert.equal(
  Number((await f.db.one<any>(`select count(*)::int as n from project_tasks where kind='design'`))?.n??0),
  1,
 );

 // An existing feature that lacks a design pass can gain one through update_task.
 const update=await f.service.tool(f.token,action('design-update',{
  kind:'update_task',taskId:'task1',designDecision:'required',
  designReason:'Existing onboarding work needs a visual pass.',
 }));
 const updated=await f.service.applyAction((update.result as any).actionId);
 assert.equal(updated.ok,true,(updated as {error?:string}).error);
 const existing=(updated.result as any).task;
 assert.equal(existing.id,'task1');
 assert.equal(existing.needsDesign,true);
 assert.ok(existing.designTicket);
 assert.ok(existing.designBlock);
 const existingObjective=(await f.db.one<any>(`select objective from project_tasks where id='task1'`))?.objective;
 assert.match(existingObjective,/Existing onboarding work needs a visual pass/);
 assert.equal(
  Number((await f.db.one<any>(`select count(*)::int as n from project_tasks where kind='design'`))?.n??0),
  2,
 );

 // A not-required action creates only the feature ticket.
 const plain=await f.service.tool(f.token,action('design-none',{
  kind:'create_task',title:'Copy tweak',objective:'Clarify one line of copy.',
  designDecision:'not_required',designReason:'No visible design decision is needed.',
 }));
 const plainCreated=await f.service.applyAction((plain.result as any).actionId);
 assert.equal(plainCreated.ok,true,(plainCreated as {error?:string}).error);
 const plainTask=(plainCreated.result as any).task;
 assert.equal(plainTask.needsDesign,false);
 assert.equal(plainTask.designTicket,null);
 assert.equal(plainTask.designBlock,null);
 const plainObjective=(await f.db.one<any>(`select objective from project_tasks where id=$1`,[plainTask.id]))?.objective;
 assert.match(plainObjective,/## Design decision\n\nNot required/);
 assert.equal(
  Number((await f.db.one<any>(`select count(*)::int as n from project_tasks where kind='design'`))?.n??0),
  2,
  'a not-required decision never creates a design ticket',
 );
});

test('design decisions require a reason before a proposal can be made',async t=>{
 const f=await fixture();t.after(f.close);
 await assert.rejects(
  f.service.tool(f.token,action('design-no-reason',{kind:'create_task',title:'Unscoped design',designDecision:'required'})),
 );
});

test('PM turns keep the full agent stream while the PM transcript reads one answer per turn',async t=>{
 const f=await fixture();t.after(f.close);
 const send=(type:string,payload:Record<string,unknown>)=>f.service.handle('rt',{type:'planning.event',runId:f.lease.runId,leaseId:f.lease.leaseId,epoch:f.lease.epoch,event:{type,payload}});
 await send('agent.thinking',{text:'Considering the board'});
 await send('tool.call',{name:'bash',args:{command:'autopilot planning context'},output:'{}'});
 await send('agent.message',{text:'Draft'});
 await send('agent.message',{text:'Draft, finished'});
 await send('session.started',{sessionId:'s1'});
 const stored=await f.db.rows<{type:string}>(`select type from events where chat_surface='planning' and chat_id=$1 and turn_id=$2 order by seq`,[f.conversation.id,f.lease.runId]);
 assert.deepEqual(stored.map(r=>r.type),['user.message','turn.status','turn.status','agent.thinking','tool.call','agent.progress','agent.message','agent.message']);
 const detail=await f.service.detail(f.conversation.id);
 assert.deepEqual(detail.events.filter(e=>e.type==='agent.message').map(e=>e.payload.text),['Draft, finished']);
 assert.ok(!detail.events.some(e=>e.type==='agent.thinking'||e.type==='tool.call'),'the PM detail shows no raw stream');
 assert.equal(detail.events.find(e=>e.type==='agent.progress')?.payload.message,'Reviewing project context');
 const chat=await f.service.chatEntries({surface:'planning',id:f.conversation.id});
 assert.deepEqual(chat.entries.filter(e=>e.eventType==='agent.message').map(e=>e.text),['Draft, finished']);
 const activity=chat.entries.find(e=>e.kind==='activity')!.activity!;
 assert.deepEqual(activity.entries.map(e=>e.widget!.data),[
  {name:'bash',ok:true,status:'completed',content:'withheld'},
  {message:'Reviewing project context'},
 ],'the PM chat shows the call and its intent, never the command or its output');
 assert.doesNotMatch(JSON.stringify(chat.entries),/autopilot planning context|Considering the board/);
 await assert.rejects(f.service.chatEntries({surface:'breakout',id:f.conversation.id}),/not found/);
 await f.service.handle('rt',{type:'planning.complete',runId:f.lease.runId,leaseId:f.lease.leaseId,epoch:f.lease.epoch,status:'completed',summary:'Summary'});
 assert.equal((await f.db.one<any>(`select count(*)::int as n from events where chat_id=$1 and type='agent.message'`,[f.conversation.id]))?.n,2,'the summary is not added when the turn already answered');
 await f.service.message(f.conversation.id,{text:'Next',requestId:'next'});
 const next=(await f.service.lease('rt',['codex']))!;
 assert.equal(next.resumeSessionId,'s1','the next turn resumes the reported session');
 const conversation=JSON.stringify(((await f.service.tool(next.tools!.token,{tool:'context',input:{turn:'full'}})).result as any).conversation);
 assert.ok(conversation.includes('Draft, finished'));
 assert.ok(!/Draft(?!, finished)/.test(conversation),'the prompt transcript carries only the latest answer of a turn');
});


test("planning context reads the whole project without a task id and stays scoped with one",async t=>{
  const db=await seedAccounts(await openMemoryDb());t.after(()=>db.close());
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one')`);
  await db.rows(`insert into project_tasks(id,project_id,title,status) values('task1','p1','Ship onboarding','planned')`);
  await db.rows(`insert into project_notes(id,project_id,title,body,status) values('note1','p1','Onboarding note','First-run setup is too long.','raw')`);
  await db.rows(`insert into workstreams(id,project_id,project_task_id,title,branch,status) values('ws1','p1','task1','Onboarding worker','agent/onboarding','running')`);
  await db.rows(`insert into planning_plans(project_id,body,revision) values('p1','## Plan\nShip the onboarding flow.',4)`);
  await db.rows(`insert into planning_conversations(id,project_id,title,kind) values('pconv_ctx','p1','Project manager','pm')`);
  await db.rows(
    `insert into chat_turns(id,surface,chat_id,conversation_id,request_key,status,adapter,model,token,expires_at)
     values('pturn_ctx','planning','pconv_ctx','pconv_ctx','context','running','codex','codex/default','ctx-token',now()+interval '1 hour')`,
  );
  const store=new EventStore(db),commands=new CommandService(db,store,{} as any,{} as any);
  const service=new PlanningService(db,store,commands,"/tmp/autopilot-pm-context-tests","http://localhost",new MemoryService(db,store));

  const unscoped=await service.tool('ctx-token',{tool:'context'});
  assert.equal(unscoped.ok,true);
  const context=unscoped.result as any;
  assert.equal(context.plan.body,'## Plan\nShip the onboarding flow.');
  assert.equal(context.plan.revision,4,'the current plan revision is part of the snapshot');
  assert.deepEqual(context.tasks.map((task:any)=>task.id),['task1']);
  assert.equal(context.tasks[0].status,'planned');
  assert.deepEqual(context.notes.map((note:any)=>note.id),['note1']);
  assert.deepEqual(context.workstreams.map((workstream:any)=>workstream.id),['ws1']);
  assert.ok(context.settings,'the PM settings are present');
  assert.ok(Array.isArray(context.pendingActions),'pending decisions are part of the snapshot');

  const scoped=await service.tool('ctx-token',{tool:'context',input:{taskId:'task1'}});
  assert.equal(scoped.ok,true);
  assert.deepEqual(Object.keys(scoped).sort(),Object.keys(unscoped).sort(),'both reads use the same envelope');
  const task=(scoped.result as any).task;
  assert.equal(task.id,'task1');
  assert.deepEqual(task.workstreams.map((workstream:any)=>workstream.id),['ws1'],'the scoped read keeps the linked workstream');
  assert.equal('plan' in (scoped.result as any),false,'a scoped read only returns the selected task');

  await assert.rejects(
    service.tool('ctx-token',{tool:'context',input:{status:'planned'}}),
    /Invalid planning context filter "status"/,
    'an unsupported filter is named instead of silently widening the read',
  );

  const rows=db.rows;
  (db as any).rows=async()=>{throw new Error('could not determine data type of parameter $6')};
  try {
    await assert.rejects(
      service.tool('ctx-token',{tool:'context'}),
      err=>err instanceof Error&&/Could not read the project planning context/.test(err.message)&&!/parameter|\$6|sql/i.test(err.message),
      'a driver failure is replaced by a readable message, not surfaced verbatim',
    );
  } finally {
    (db as any).rows=rows;
  }
});

test('a PM delegation in a project with several repositories must name one',async t=>{
 const f=await fixture();t.after(f.close);
 await f.db.rows(`insert into repos(id,project_id,name,mirror_path,sort_order) values('r1','p1','api','/tmp/r1.git',0),('r2','p1','web','/tmp/r2.git',1)`);
 await assert.rejects(f.service.tool(f.token,action('no-repo',{kind:'delegate',taskId:'task1',objective:'Build it'})),/2 repositories.*api \(r1\), web \(r2\)/);
 await assert.rejects(f.service.tool(f.token,action('wrong-repo',{kind:'delegate',taskId:'task1',objective:'Build it'
 ,repoId:'elsewhere'})),/does not belong.*web \(r2\)/);
 await f.service.tool(f.token,action('by-name',{kind:'delegate',taskId:'task1',objective:'Build it',repoId:'Web'}));
 const detail=await f.service.detail(f.conversation.id);
 assert.equal((detail.actions.find(a=>a.action.kind==='delegate')?.action as {repoId?:string}).repoId,'r2');
});

test('the PM archives and replies in its project workstreams through the action policy',async t=>{
 const f=await fixture();t.after(f.close);
 await f.db.rows(`insert into workstreams(id,project_id,project_task_id,title,branch,status) values('ws-done','p1','task1','Empty discovery','agent/empty','ready_to_merge'),('ws-ask','p1','task1','Asking worker','agent/ask','needs_action'),('ws-other','p2','task2','Other project','agent/other','ready_to_merge')`);
 await f.db.rows(`insert into workstreams(id,project_id,title,branch,status) values('ws-busy','p1','Busy worker','agent/busy','running')`);
 await f.db.rows(`insert into tasks(id,workstream_id,title) values('t-busy','ws-busy','Busy'),('t-ask','ws-ask','Ask')`);
 await f.db.rows(`insert into runs(id,task_id,workstream_id,adapter,status,summary) values('run-busy','t-busy','ws-busy','codex','running',null),('run-ask','t-ask','ws-ask','codex','completed','Should the export include archived rows?')`);
 await t.test('the snapshot carries the worker\'s last reply so the PM can answer it',async()=>{
  const context=(await f.service.tool(f.token,{tool:'context'})).result as any;
  const asking=context.workstreams.find((w:any)=>w.id==='ws-ask');
  assert.equal(asking.latestRun.summary,'Should the export include archived rows?');
 });
 await t.test('another project\'s, an archived or a busy workstream is refused',async()=>{
  await assert.rejects(f.service.tool(f.token,action('arch-other',{kind:'archive_workstream',workstreamId:'ws-other'})),/belong/);
  await assert.rejects(f.service.tool(f.token,action('msg-other',{kind:'message_workstream',workstreamId:'ws-other',text:'Hi'})),/belong/);
  await assert.rejects(f.service.tool(f.token,action('arch-busy',{kind:'archive_workstream',workstreamId:'ws-busy'})),/run in progress/);
 });
 await t.test('under review an archive waits on a card that names the workstream',async()=>{
  const result=await f.service.tool(f.token,action('arch-done',{kind:'archive_workstream',workstreamId:'ws-done'}));
  const id=(result.result as any).actionId;
  assert.equal((result.result as any).status,'pending');
  const row=await f.db.one<any>(`select action from planning_actions where id=$1`,[id]);
  assert.equal(row.action.workstreamTitle,'Empty discovery');
  assert.equal((await f.db.one<any>(`select archived from workstreams where id='ws-done'`))?.archived,false);
  const applied=await f.service.applyAction(id) as {ok:boolean};
  assert.equal(applied.ok,true);
  assert.equal((await f.db.one<any>(`select archived from workstreams where id='ws-done'`))?.archived,true);
  await assert.rejects(f.service.tool(f.token,action('arch-again',{kind:'archive_workstream',workstreamId:'ws-done'})),/already archived/);
 });
 await t.test('board autonomy delivers a reply to the worker directly',async()=>{
  await f.service.saveSettings('p1',{autonomy:'board',maxWorkers:1});
  const result=await f.service.tool(f.token,action('reply',{kind:'message_workstream',workstreamId:'ws-ask',text:'No, active rows only.'}));
  assert.equal((result.result as any).status,'applied',JSON.stringify(result.result));
  const events=await f.db.rows<any>(`select type,payload from events where workstream_id='ws-ask' order by seq`);
  assert.ok(events.some(e=>JSON.stringify(e.payload).includes('No, active rows only.')),JSON.stringify(events.map(e=>e.type)));
 });
 await t.test('an empty reply is refused',async()=>{
  await assert.rejects(f.service.tool(f.token,{tool:'action',input:{requestKey:'empty',reason:'x',action:{kind:'message_workstream',workstreamId:'ws-ask',text:''}}}));
 });
});

test('a PM message to a finished workstream only asks it a question',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.saveSettings('p1',{autonomy:'board',maxWorkers:1});
 await f.db.rows(`insert into workstreams(id,project_id,project_task_id,title,branch,status) values('ws-merged','p1','task1','Step 1','agent/step-1','done'),('ws-open','p1','task1','Step 1 review','agent/step-1-review','ready_to_merge')`);
 const delivered=async(id:string)=>(await f.db.rows<any>(`select payload from events where workstream_id=$1 and type='user.message' order by seq`,[id])).map(e=>String(e.payload.text));
 const sent=await f.service.tool(f.token,action('step-2',{kind:'message_workstream',workstreamId:'ws-merged',text:'Now do step 2.'}));
 assert.equal((sent.result as any).status,'applied',JSON.stringify(sent.result));
 assert.deepEqual(await delivered('ws-merged'),[`${FINISHED_WORKSTREAM_NOTE}\n\nNow do step 2.`],'a merged workstream\'s worker is told to answer, not to take on the work');
 await f.service.tool(f.token,action('open',{kind:'message_workstream',workstreamId:'ws-open',text:'Rename the flag.'}));
 assert.deepEqual(await delivered('ws-open'),['Rename the flag.'],'an unfinished workstream gets the message as sent');
 assert.match(PLANNING_RULES,/never send new work to a finished workstream/);
});

test('the PM reads a worker\'s whole reply and follows up with it in the same conversation',async t=>{
 const f=await fixture();t.after(f.close);
 await f.db.rows(`insert into workstreams(id,project_id,project_task_id,title,branch,status) values('ws-research','p1','task1','Middleware research','agent/research','ready_to_merge'),('ws-other','p2','task2','Other project','agent/other','ready_to_merge')`);
 await f.db.rows(`insert into workstreams(id,project_id,title,branch,status,archived) values('ws-old','p1','Archived research','agent/old','ready_to_merge',true)`);
 await f.db.rows(`insert into tasks(id,workstream_id,title) values('t-research','ws-research','Research'),('t-old','ws-old','Old')`);
 // The worker's answer runs to sections 1-6; the run summary the worker stores is cut at 400 characters.
 const reply=`Recommendation: HubRise.\n${Array.from({length:6},(_,i)=>`Section ${i+1}: ${'detail '.repeat(150)}`).join('\n')}\nEnd of summary.`;
 await f.db.rows(`insert into runs(id,task_id,workstream_id,adapter,status,summary) values('run-1','t-research','ws-research','claude','completed',$1)`,[reply.slice(0,400)]);
 const chat=`insert into events(workstream_id,run_id,type,payload,actor_id,chat_surface,chat_id,turn_id) values($1,$2,$3,$4::jsonb,$5,'workstream',$1,$2)`;
 await f.db.rows(chat,['ws-research','run-1','user.message',JSON.stringify({text:'Research the middleware options.'}),'local-user']);
 await f.db.rows(chat,['ws-research','run-1','agent.message',JSON.stringify({text:'Reading the HubRise docs.'}),'worker']);
 await f.db.rows(chat,['ws-research','run-1','agent.message',JSON.stringify({text:reply}),'worker']);
 await f.db.rows(chat,['ws-old','run-x','agent.message',JSON.stringify({text:'Old answer.'}),'worker']);
 await f.db.rows(chat,['ws-other','run-y','agent.message',JSON.stringify({text:'Another project.'}),'worker']);

 await t.test('the snapshot carries the worker\'s reply, not only the cut summary',async()=>{
  const context=(await f.service.tool(f.token,{tool:'context'})).result as any;
  const research=context.workstreams.find((w:any)=>w.id==='ws-research');
  assert.equal(research.latestRun.summary.length,400);
  assert.ok(research.latestRun.reply.startsWith('Recommendation: HubRise.'));
  assert.equal(research.latestRun.reply.length,4000,'the snapshot reply is a bounded excerpt');
 });
 await t.test('a workstream read returns the conversation with the whole reply',async()=>{
  const read=(await f.service.tool(f.token,{tool:'context',input:{workstreamId:'ws-research'}})).result as any;
  assert.equal(read.workstream.id,'ws-research');
  assert.equal(read.workstream.archived,false);
  assert.equal(read.hasEarlier,false);
  assert.deepEqual(read.conversation.map((m:any)=>m.from),['user','worker'],'only a run\'s final message is its reply');
  assert.equal(read.conversation[1].text,reply,'the worker\'s whole answer, sections 1-6 included');
  assert.equal(read.conversation[1].runId,'run-1');
 });
 await t.test('a PM follow-up reads as the PM\'s and keeps the reply whole',async()=>{
  await f.service.saveSettings('p1',{autonomy:'board',maxWorkers:1});
  const sent=await f.service.tool(f.token,action('follow-up',{kind:'message_workstream',workstreamId:'ws-research',text:'Which bridge does JET assign?'}));
  assert.equal((sent.result as any).status,'applied',JSON.stringify(sent.result));
  const read=(await f.service.tool(f.token,{tool:'context',input:{workstreamId:'ws-research'}})).result as any;
  assert.deepEqual(read.conversation.map((m:any)=>m.from),['user','worker','pm']);
  assert.equal(read.conversation[1].text,reply,'a follow-up after the reply does not cut it');
  assert.equal(read.conversation[2].text,'Which bridge does JET assign?');
 });
 await t.test('an archived workstream of the project can be read; another project\'s cannot',async()=>{
  const old=(await f.service.tool(f.token,{tool:'context',input:{workstreamId:'ws-old'}})).result as any;
  assert.equal(old.workstream.archived,true);
  assert.equal(old.conversation[0].text,'Old answer.');
  await assert.rejects(f.service.tool(f.token,{tool:'context',input:{workstreamId:'ws-other'}}),/does not belong to this project/);
  await assert.rejects(f.service.tool(f.token,{tool:'context',input:{workstreamId:'ws-missing'}}),/does not belong to this project/);
 });
});

test('the PM stops, retries, continues and restores its project workers like the workstream header does',async t=>{
 const f=await fixture();t.after(f.close);
 await f.db.rows(`insert into repos(id,project_id,name,mirror_path,sort_order) values('r1','p1','api','/tmp/p1.git',0)`);
 await f.db.rows(`insert into workstreams(id,project_id,repo_id,project_task_id,title,branch,status) values('ws-run','p1','r1','task1','Running worker','agent/run','running'),('ws-fail','p1','r1','task1','Failed worker','agent/fail','failed'),('ws-ok','p1','r1','task1','Finished worker','agent/ok','ready_to_merge'),('ws-other','p2',null,'task2','Other project','agent/other','failed')`);
 await f.db.rows(`insert into workstreams(id,project_id,repo_id,title,branch,status,archived) values('ws-old','p1','r1','Archived worker','agent/old','ready_to_merge',true)`);
 await f.db.rows(`insert into tasks(id,workstream_id,title) values('t-run','ws-run','Run'),('t-fail','ws-fail','Fail'),('t-ok','ws-ok','Ok'),('t-other','ws-other','Other')`);
 await f.db.rows(`insert into runs(id,task_id,workstream_id,adapter,model,status,error) values('run-run','t-run','ws-run','codex','codex/default','running',null),('run-fail','t-fail','ws-fail','codex','codex/default','failed','harness crashed'),('run-ok','t-ok','ws-ok','codex',null,'completed',null),('run-other','t-other','ws-other','codex',null,'failed','x')`);
 await t.test('the snapshot names each run\'s harness and the archived workstreams to restore',async()=>{
  const context=(await f.service.tool(f.token,{tool:'context'})).result as any;
  const failed=context.workstreams.find((w:any)=>w.id==='ws-fail');
  assert.equal(failed.latestRun.adapter,'codex');
  assert.equal(failed.latestRun.model,'codex/default');
  assert.deepEqual(context.archivedWorkstreams.map((w:any)=>w.id),['ws-old']);
 });
 await t.test('an action the workstream\'s state does not allow is refused with the reason',async()=>{
  await assert.rejects(f.service.tool(f.token,action('stop-idle',{kind:'stop_workstream',workstreamId:'ws-ok'})),/no run in progress/);
  await assert.rejects(f.service.tool(f.token,action('retry-ok',{kind:'retry_workstream',workstreamId:'ws-ok'})),/latest run is completed/);
  await assert.rejects(f.service.tool(f.token,action('retry-busy',{kind:'retry_workstream',workstreamId:'ws-run'})),/run in progress/);
  await assert.rejects(f.service.tool(f.token,action('fork-busy',{kind:'fork_workstream',workstreamId:'ws-run'})),/run in progress/);
  await assert.rejects(f.service.tool(f.token,action('unarchive-live',{kind:'unarchive_workstream',workstreamId:'ws-ok'})),/not archived/);
  await assert.rejects(f.service.tool(f.token,action('stop-archived',{kind:'stop_workstream',workstreamId:'ws-old'})),/already archived/);
  await assert.rejects(f.service.tool(f.token,action('retry-other',{kind:'retry_workstream',workstreamId:'ws-other'})),/belong/);
 });
 await t.test('under review a stop waits on a card, then cancels the run',async()=>{
  const result=await f.service.tool(f.token,action('stop',{kind:'stop_workstream',workstreamId:'ws-run'}));
  assert.equal((result.result as any).status,'pending');
  assert.equal((await f.db.one<any>(`select status from runs where id='run-run'`))?.status,'running');
  const applied=await f.service.applyAction((result.result as any).actionId) as {ok:boolean;error?:string};
  assert.equal(applied.ok,true,applied.error);
  assert.equal((await f.db.one<any>(`select status from runs where id='run-run'`))?.status,'cancelled');
 });
 await t.test('board autonomy restores an archived workstream directly',async()=>{
  await f.service.saveSettings('p1',{autonomy:'board',maxWorkers:3});
  const result=await f.service.tool(f.token,action('unarchive',{kind:'unarchive_workstream',workstreamId:'ws-old'}));
  assert.equal((result.result as any).status,'applied',JSON.stringify(result.result));
  assert.equal((await f.db.one<any>(`select archived from workstreams where id='ws-old'`))?.archived,false);
 });
 await t.test('a retry starts a worker, so board autonomy still waits for approval',async()=>{
  const result=await f.service.tool(f.token,action('retry',{kind:'retry_workstream',workstreamId:'ws-fail'}));
  assert.equal((result.result as any).status,'pending',JSON.stringify(result.result));
  const before=Number((await f.db.one<any>(`select count(*) as n from runs where workstream_id='ws-fail'`))?.n);
  const applied=await f.service.applyAction((result.result as any).actionId) as {ok:boolean;error?:string};
  assert.equal(applied.ok,true,applied.error);
  const after=Number((await f.db.one<any>(`select count(*) as n from runs where workstream_id='ws-fail'`))?.n);
  assert.equal(after,before+1,'the retry queues a new attempt on the same workstream');
 });
 await t.test('continuing in a new workstream carries the ticket and archives the source',async()=>{
  const result=await f.service.tool(f.token,action('fork',{kind:'fork_workstream',workstreamId:'ws-ok'}));
  assert.equal((result.result as any).status,'pending');
  const applied=await f.service.applyAction((result.result as any).actionId) as {ok:boolean;error?:string};
  assert.equal(applied.ok,true,applied.error);
  assert.equal((await f.db.one<any>(`select archived from workstreams where id='ws-ok'`))?.archived,true);
  const forked=await f.db.rows<any>(`select id,objective from workstreams where project_task_id='task1' and id not in ('ws-run','ws-fail','ws-ok')`);
  assert.equal(forked.length,1);
  assert.match(String(forked[0].objective),/Continuing from "Finished worker"/);
 });
});

test('the PM resolves an open discovery through a decision action and closes its discovery workstream', async t => {
 const f=await fixture();t.after(f.close);
 await f.db.rows(`insert into repos(id,project_id,name,mirror_path,sort_order) values('r1','p1','api','/tmp/p1.git',0)`);
 const discovery={
  status:'split_proposed',inspected:['Webhook dispatcher'],couldNotInspect:[],risks:['Duplicate webhooks on replay'],
  summary:'Two independent risks.',recommendation:'split',missingAccess:null,
  packages:[{title:'Make delivery idempotent',risk:'Prevents duplicate webhooks.'},{title:'Route through the queue',risk:'Gives a rollback path.'}],
  decision:null,workstreamId:'ws_disc',updatedAt:new Date().toISOString(),
 };
 await f.db.rows(`update project_tasks set discovery=$1::jsonb where id='task1'`,[JSON.stringify(discovery)]);
 await f.db.rows(`insert into workstreams(id,project_id,project_task_id,title,branch,status) values('ws_disc','p1','task1','Discovery: First task','agent/discovery','needs_action')`);
 await f.db.rows(`insert into tasks(id,workstream_id,title) values('t_disc','ws_disc','Discovery')`);
 await f.db.rows(`insert into runs(id,task_id,workstream_id,adapter,status) values('run_disc','t_disc','ws_disc','codex','completed')`);

 const context=(await f.service.tool(f.token,{tool:'context'})).result as any;
 const task=context.tasks.find((entry:any)=>entry.id==='task1');
 assert.equal(task.discovery.status,'split_proposed','the PM sees the open discovery and its packages');
 assert.equal(task.discovery.packages.length,2);
 assert.equal(context.workstreams.find((entry:any)=>entry.id==='ws_disc').projectTaskId,'task1');

 const proposed=await f.service.tool(f.token,action('resolve-discovery',{kind:'decide_discovery',taskId:'task1',decision:'accept_risk'}));
 const id=(proposed.result as any).actionId;
 assert.equal((proposed.result as any).status,'pending','review autonomy leaves the decision on a card');
 const stored=await f.db.one<any>(`select action from planning_actions where id=$1`,[id]);
 assert.equal(stored.action.taskTitle,'First task');
 assert.equal((await f.db.one<any>(`select archived from workstreams where id='ws_disc'`))?.archived,false);

 const applied=await f.service.applyAction(id) as {ok:boolean;error?:string;result?:any};
 assert.equal(applied.ok,true,applied.error);
 assert.equal((await f.db.one<any>(`select discovery from project_tasks where id='task1'`))?.discovery.status,'risk_accepted');
 assert.equal((await f.db.one<any>(`select archived from workstreams where id='ws_disc'`))?.archived,true,'the discovery workstream is closed');
 const started=await f.db.rows<any>(`select id,status from workstreams where project_task_id='task1' and id <> 'ws_disc'`);
 assert.equal(started.length,1,'accepting the risk starts exactly one new workstream');
 assert.equal(started[0].status,'needs_action','review autonomy parks the new worker on its approval');
});

test('the PM splits an open discovery into the packages it names, and a block is not a decision', async t => {
 const f=await fixture();t.after(f.close);
 await f.db.rows(`insert into project_tasks(id,project_id,title,status) values('task3','p1','Second task','planned')`);
 const discovery={
  status:'split_proposed',inspected:['Queue configuration'],couldNotInspect:[],risks:['Harder rollback'],
  summary:'Split it.',recommendation:'split',missingAccess:null,
  packages:[{title:'Suggested one',risk:'First risk.'},{title:'Suggested two',risk:'Second risk.'}],
  decision:null,workstreamId:null,updatedAt:new Date().toISOString(),
 };
 await f.db.rows(`update project_tasks set discovery=$1::jsonb where id='task3'`,[JSON.stringify(discovery)]);
 const adjusted=[{title:'Cut over first',risk:'Keeps the old path during cutover.'},{title:'Remove the old path',risk:'Finishes the migration.'}];
 const proposed=await f.service.tool(f.token,action('split-discovery',{kind:'decide_discovery',taskId:'task3',decision:'split',packages:adjusted}));
 const applied=await f.service.applyAction((proposed.result as any).actionId) as {ok:boolean;error?:string};
 assert.equal(applied.ok,true,applied.error);
 assert.equal((await f.db.one<any>(`select discovery from project_tasks where id='task3'`))?.discovery.status,'split_recorded');
 const created=await f.db.rows<any>(`select title,status from project_tasks where project_id='p1' and id not in ('task1','task3') order by title`);
 assert.deepEqual(created.map((row)=>row.title),['Cut over first','Remove the old path']);
 assert.ok(created.every((row)=>row.status==='backlog'),'packages are ordinary unstarted tickets');

 await f.db.rows(`update project_tasks set discovery=$1::jsonb where id='task3'`,[JSON.stringify({...discovery,status:'blocked',recommendation:null,missingAccess:'Staging queue access'})]);
 await assert.rejects(
  f.service.tool(f.token,action('blocked-discovery',{kind:'decide_discovery',taskId:'task3',decision:'accept_risk'})),
  /missing access/i,
  'a block is answered by supplying access, not by a decision',
 );
});

/** End the fixture's current turn the way a worker does: report its harness session, then complete. */
async function finishTurn(f:Awaited<ReturnType<typeof fixture>>,lease:any,sessionId:string,resumed=false){
 await f.service.handle('rt',{type:'planning.event',runId:lease.runId,leaseId:lease.leaseId,epoch:lease.epoch,event:{type:'session.started',payload:{sessionId,resumable:true,resumed}}});
 await f.service.handle('rt',{type:'planning.event',runId:lease.runId,leaseId:lease.leaseId,epoch:lease.epoch,event:{type:'agent.message',payload:{text:`Reply from ${lease.runId}`}}});
 await f.service.handle('rt',{type:'planning.complete',runId:lease.runId,leaseId:lease.leaseId,epoch:lease.epoch,status:'completed',summary:'Done'});
}

test('the next PM turn resumes the harness session with only what is new',async t=>{
 const f=await fixture();t.after(f.close);
 await finishTurn(f,f.lease,'sess-1');
 await f.service.message(f.conversation.id,{text:'Now split the first task',requestId:'second'});
 const next=(await f.service.lease('rt',['codex']))!;
 assert.equal(next.resumeSessionId,'sess-1','the session the previous turn reported is resumed');
 assert.equal(next.workspace.path,f.lease.workspace.path,'the turn runs in the same directory');
 const objective=next.task.objective;
 assert.match(objective,/resumes your harness session/);
 assert.match(objective,/Now split the first task/);
 assert.doesNotMatch(objective,/Help me plan/,'the session already holds the earlier message');
 assert.doesNotMatch(objective,new RegExp(`Reply from ${f.lease.runId}`),'nor the previous reply');
 assert.doesNotMatch(objective,/"needsDecision"/,'the brief is not re-sent');
 // The worker writes the objective to a file and tells the harness to read
 // it; the same words every turn let a resumed Claude conclude nothing was
 // new (#627), so the user's message also travels inline.
 assert.match(next.task.message??'',/Now split the first task/,'what the user said reaches the prompt itself');
 assert.doesNotMatch(next.task.message??'',/Help me plan|Reply from/,'only what is new');
 assert.match(f.lease.task.message??'',/Help me plan/,'a fresh session gets the latest message inline too, not only at the end of a long brief');
 const state=(await f.db.one<any>(`select data from chat_turns where id=$1`,[next.runId]))!.data.session;
 assert.equal(state.mode,'resumed');assert.equal(state.turn,2);assert.equal(state.resumedFrom,f.lease.runId);
 // A fresh session can recover the full brief through the context tool.
 const full=(await f.service.tool(next.tools!.token,{tool:'context',input:{turn:'full'}})).result as any;
 assert.ok(full.brief.needsDecision,'the brief is returned');
 assert.deepEqual(full.conversation.filter((m:any)=>m.type==='user.message').map((m:any)=>m.text),['Help me plan','Now split the first task']);
});

test('a PM session is compacted into a fresh one from the brief after enough turns',async t=>{
 const f=await fixture();t.after(f.close);
 let lease:any=f.lease;
 const { PM_SESSION_MAX_TURNS } = await import('./planning-session');
 for(let turn=1;turn<PM_SESSION_MAX_TURNS;turn++){
  await finishTurn(f,lease,'sess-long',turn>1);
  await f.service.message(f.conversation.id,{text:`Message ${turn+1}`,requestId:`m${turn+1}`});
  lease=(await f.service.lease('rt',['codex']))!;
  assert.equal(lease.resumeSessionId,'sess-long',`turn ${turn+1} resumes`);
 }
 await finishTurn(f,lease,'sess-long',true);
 await f.service.message(f.conversation.id,{text:'One more',requestId:'compact'});
 const fresh=(await f.service.lease('rt',['codex']))!;
 assert.equal(fresh.resumeSessionId,null,'the session is restarted');
 assert.match(fresh.task.objective,/"needsDecision"/,'the fresh session starts from the brief');
 assert.match(fresh.task.objective,/Help me plan/,'with the recent conversation');
 const state=(await f.db.one<any>(`select data from chat_turns where id=$1`,[fresh.runId]))!.data.session;
 assert.equal(state.mode,'fresh');assert.match(state.reason,/compacted after/);
});

test('a session is not resumed on another harness, and a failed resume restarts the count',async t=>{
 const f=await fixture();t.after(f.close);
 await finishTurn(f,f.lease,'sess-1');
 await f.db.rows(`update chat_turns set runtime_id='elsewhere' where id=$1`,[f.lease.runId]);
 await f.service.message(f.conversation.id,{text:'Second',requestId:'second'});
 const moved=(await f.service.lease('rt',['codex']))!;
 assert.equal(moved.resumeSessionId,null,'a session on another computer cannot be resumed');
 await finishTurn(f,moved,'sess-2');
 await f.service.message(f.conversation.id,{text:'Third',requestId:'third'});
 const resumed=(await f.service.lease('rt',['codex']))!;
 assert.equal(resumed.resumeSessionId,'sess-2');
 // The harness could not find the session and started a new one.
 await f.service.handle('rt',{type:'planning.event',runId:resumed.runId,leaseId:resumed.leaseId,epoch:resumed.epoch,event:{type:'session.started',payload:{sessionId:'sess-3',resumable:true,resumed:false}}});
 const state=(await f.db.one<any>(`select data from chat_turns where id=$1`,[resumed.runId]))!.data.session;
 assert.equal(state.mode,'fresh');assert.equal(state.turn,1);assert.equal(state.harnessSessionId,'sess-3');
});

test('a fresh turn on another computer carries the recent exchange inline, with the conversation first in its context file',async t=>{
 const f=await fixture();t.after(f.close);
 await finishTurn(f,f.lease,'sess-1');
 await f.db.rows(`update chat_turns set runtime_id='elsewhere' where id=$1`,[f.lease.runId]);
 await f.service.message(f.conversation.id,{text:'The design for that ticket is done, pick it up',requestId:'second'});
 const moved=(await f.service.lease('rt',['codex']))!;
 assert.equal(moved.resumeSessionId,null,'a fresh session');
 const message=moved.task.message??'';
 assert.match(message,/Help me plan/,'the earlier user message is inline');
 assert.match(message,new RegExp(`Reply from ${f.lease.runId}`),'and the PM reply that "that ticket" refers to');
 assert.match(message,/The design for that ticket is done/);
 assert.match(message,/context file/,'it says where the rest of the conversation is');
 const objective=moved.task.objective;
 assert.ok(objective.indexOf('Help me plan')<objective.indexOf('"needsDecision"'),'the conversation comes before the brief, so a cut-short read still has it');
});

test('a fresh turn carries at most the last ten messages, and always everything since the last reply',async t=>{
 const f=await fixture();t.after(f.close);
 let lease:any=f.lease;
 for(let i=2;i<=8;i++){
  await finishTurn(f,lease,`sess-${i}`);
  await f.db.rows(`update chat_turns set runtime_id='elsewhere' where id=$1`,[lease.runId]);
  await f.service.message(f.conversation.id,{text:`Message ${i}`,requestId:`m${i}`});
  lease=(await f.service.lease('rt',['codex']))!;
 }
 const message=lease.task.message??'';
 const quoted=(message.match(/"text": "/g)??[]).length;
 assert.equal(quoted,10,'ten messages');
 assert.match(message,/Message 8/);assert.doesNotMatch(message,/Help me plan/,'the oldest fall out');
});

test('a PM reads a page the user links: its fetch goes through the project tool approvals and the card is in the PM chat',async t=>{
 // Issue #624: the PM lease carried no approval endpoint, so headless Claude
 // refused WebFetch with nobody to ask and the PM could not open the link.
 const f=await fixture();t.after(f.close);
 assert.equal(f.lease.tools?.approvalUrl,'http://localhost/api/agent/tools/approval');
 const url='https://claude.com/resources/articles/introducing-claude-ship';
 const fetchPage=()=>f.commands.requestToolApproval({token:f.token,tool:'WebFetch',input:{url,prompt:'What is Claude Ship?'}});
 const asked=await fetchPage();
 assert.equal(asked.ok,true,asked.error);
 const {decision,approvalId}=asked.result as {decision:string;approvalId:string};
 assert.equal(decision,'pending');
 const row=await f.db.one<any>(`select workstream_id,review_id,run_id,scope from approvals where id=$1`,[approvalId]);
 assert.equal(row?.workstream_id,null);assert.equal(row?.review_id,null);assert.equal(row?.run_id,f.lease.runId);
 assert.deepEqual(row?.scope.chat,{surface:'planning',id:f.conversation.id,projectId:'p1'});

 // The card is in the PM conversation and decided there.
 const handler=new PlanningChatHandler(f.db,f.service,()=>null,f.commands);
 const ref={surface:'planning' as const,id:f.conversation.id};
 const card=(await handler.project(ref,{limit:50,turn:null})).entries.find(entry=>entry.widget?.type==='approval');
 assert.equal((card?.widget?.data as any)?.approvalId,approvalId);
 await handler.decide(ref,{widget:'approval',targetId:approvalId,decision:'approved'} as any);
 assert.deepEqual((await f.commands.toolApprovalStatus({token:f.token,approvalId})).result,{decision:'allow',note:undefined});
 assert.deepEqual((await fetchPage()).result,{decision:'allow'},'approved once, the rule holds for the rest of the turn');

 // A project that auto-approves lets the next turn fetch at once.
 await f.service.cancel(f.conversation.id);
 await f.db.rows(`update projects set configuration=$1::jsonb where id='p1'`,[JSON.stringify({autoApproveTools:true})]);
 await f.service.message(f.conversation.id,{text:url,requestId:'link'});
 const next=(await f.service.lease('rt',['codex']))!;
 assert.deepEqual((await f.commands.requestToolApproval({token:next.tools!.token,tool:'WebFetch',input:{url}})).result,{decision:'allow'});

 // A finished PM turn cannot ask any more.
 await f.service.cancel(f.conversation.id);
 assert.equal((await f.commands.requestToolApproval({token:next.tools!.token,tool:'WebFetch',input:{url}})).ok,false);
});

test('the PM finds any ticket by search, however many tickets the brief leaves out',async t=>{
 const f=await fixture();t.after(f.close);
 // A tracker-synced project: well over a hundred open backlog tickets, so the
 // brief's index cannot hold them all, then the Linear ticket the user names.
 for(let i=0;i<150;i++) await f.db.rows(`insert into project_tasks(id,project_id,title,status,created_at) values($1,'p1',$2,'backlog',now()-interval '30 days'+($3::int*interval '1 minute'))`,[`old${i}`,`Backlog ${i}`,i]);
 await f.db.rows(`insert into project_tasks(id,project_id,title,objective,status,external_identifier) values('signed','p1','Signed CDN URLs (editor)','Derive media URLs from asset identity behind the seam.','backlog','COR-4868')`);
 await f.db.rows(`insert into project_tasks(id,project_id,title,status,external_metadata) values('labelled','p1','Retry uploads','done',$1::jsonb)`,[JSON.stringify({identifier:'GH-12',labels:['media-pipeline','bug']})]);
 await f.db.rows(`insert into project_tasks(id,project_id,title,objective) values('other-project','p2','Signed CDN URLs elsewhere','COR-4868 in another project')`);
 await f.service.cancel(f.conversation.id);
 await f.service.message(f.conversation.id,{text:'COR-4868 can be picked up now',requestId:'pick-up'});
 const next=(await f.service.lease('rt',['codex']))!;
 assert.match(next.task.objective,/"query"/,'the turn brief tells the PM it can search tickets');
 const search=async(query:string)=>(await f.service.tool(next.tools!.token,{tool:'context',input:{query}})).result as any;

 const byIdentifier=await search('cor-4868');
 assert.deepEqual(byIdentifier.tickets.map((t:any)=>t.id),['signed'],'a tracker identifier finds the ticket, case-insensitively, in this project only');
 assert.deepEqual(byIdentifier.tickets[0].matched,['externalIdentifier']);
 assert.equal(byIdentifier.tickets[0].status,'backlog');
 assert.deepEqual((await search('signed')).tickets.map((t:any)=>t.id),['signed'],'an internal id finds it');
 assert.deepEqual((await search('cdn editor')).tickets.map((t:any)=>t.id),['signed'],'every word must match, here in the title');
 const byBody=await search('asset identity');
 assert.deepEqual(byBody.tickets.map((t:any)=>t.id),['signed']);
 assert.match(byBody.tickets[0].excerpt,/asset identity/,'a body match shows where it matched');
 const byLabel=await search('media-pipeline');
 assert.deepEqual(byLabel.tickets.map((t:any)=>({id:t.id,status:t.status,externalIdentifier:t.externalIdentifier,labels:t.labels})),[{id:'labelled',status:'done',externalIdentifier:'GH-12',labels:['media-pipeline','bug']}],'labels are searched and settled tickets are found too');
 assert.deepEqual((await search('gh-12')).tickets.map((t:any)=>t.id),['labelled'],'an identifier kept only in tracker metadata is found');
 const many=await search('backlog');
 assert.equal(many.total,150,'the total says how many matched');
 assert.equal(many.tickets.length,20,'results are bounded');
 assert.deepEqual((await search('100%_')).tickets,[],'like wildcards in a query are literal');
 await assert.rejects(f.service.tool(next.tools!.token,{tool:'context',input:{query:'x',bogus:1}}),/bogus/,'an unknown filter is still named');
});

test('constraints the user stated to the PM reach the worker brief verbatim',async t=>{
 const f=await fixture();t.after(f.close);
 await f.service.saveSettings('p1',{autonomy:'review',maxWorkers:2});
 let sent:any=null;
 f.commands.execute=async(command:any)=>{sent=command;return {ok:true,result:{workstreamId:'ws-1'}};};
 const constraint='no database operations by hand — the dev DB is shared';
 const proposed=await f.service.tool(f.token,action('constrained',{kind:'delegate',taskId:'task1',objective:'Unblock deploys. A no-op migration plus a runbook is one way.',constraints:[constraint]}));
 await f.service.applyAction((proposed.result as any).actionId);
 assert.equal(sent?.type,'task.create');
 const objective=String(sent.payload.objective);
 assert.match(objective,/^Unblock deploys\. A no-op migration plus a runbook is one way\.\n\n## Constraints you stated\n/);
 assert.ok(objective.includes(`- "${constraint}"`),objective);
 assert.deepEqual(userConstraints(objective),[constraint]);
});
