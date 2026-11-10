import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { initialPlanningPanel, planningPanelReducer, isActivePlanningWorker, planningHistoryEntry, isLivePlanningAction, livePlanningActions } from "../src/lib/planning";
import { ActionList, ProjectPlan } from "../src/components/PlanningWorkspace";
import type { PlanningEvent, PlanningAction } from "@autopilot/contracts";
const event=(seq:number,payload:unknown):PlanningEvent=>({seq,type:'panel.focus',payload:payload as any,turnId:'t',createdAt:new Date().toISOString()});
test('PM structured focus opens a hidden panel and selects the exact target',()=>{
 const state=planningPanelReducer({...initialPlanningPanel,open:false},{type:'event',event:event(1,{panel:'task',taskId:'p1',reason:'Review this objective'})});
 assert.equal(planningPanelReducer(state,{type:'pause'}).follow,false);
 assert.equal(state.open,true);assert.equal(state.target.taskId,'p1');assert.equal(state.target.reason,'Review this objective');
});
test('manual navigation pauses following; new focus is offered without stealing the panel',()=>{
 let state=planningPanelReducer(initialPlanningPanel,{type:'navigate',target:{panel:'board',reason:''}});
 state=planningPanelReducer(state,{type:'event',event:event(5,{panel:'decision',actionId:'a1',reason:'Approve the scope'})});
 assert.equal(state.target.panel,'board');assert.equal(state.pending?.actionId,'a1');
 state=planningPanelReducer(state,{type:'follow'});assert.equal(state.target.panel,'decision');assert.equal(state.follow,true);
});
test('replayed focus does not undo user navigation and malformed events cannot navigate',()=>{
 let state=planningPanelReducer(initialPlanningPanel,{type:'event',event:event(9,{panel:'workers',reason:'Inspect blocked work'})});
 state=planningPanelReducer(state,{type:'navigate',target:{panel:'plan',reason:''}});
 assert.equal(planningPanelReducer(state,{type:'event',event:event(9,{panel:'workers',reason:'Replay'})}),state);
 assert.equal(planningPanelReducer(state,{type:'event',event:event(10,{panel:'task',reason:'Missing task id'})}).target.panel,'plan');
 assert.equal(planningPanelReducer(state,{type:'reset'}).follow,true);assert.equal(planningPanelReducer(state,{type:'reset'}).lastSeq,0);
});
test('a pending delegation is visibly an approval, not a worker already started',()=>{
 const action:PlanningAction={id:'a',conversationId:'c',action:{kind:'delegate',taskId:'task',objective:'Research only',risk:'low'},status:'pending',reason:'Investigate first',result:null,createdAt:new Date().toISOString()};
 const html=renderToStaticMarkup(createElement(ActionList,{actions:[action],busy:false,onDecision:()=>{}}));
 assert.match(html,/Approve worker start/);assert.match(html,/pending/);assert.match(html,/Investigate first/);
});


test('Plan displays only the current project plan, with an honest empty state',()=>{
 const html=renderToStaticMarkup(createElement(ProjectPlan,{plan:{body:'## Next outcome\nConnect GitHub Issues, then plan the release.',revision:3,updatedAt:new Date().toISOString()}}));
 assert.match(html,/Connect GitHub Issues/);assert.doesNotMatch(html,/Apply change|Latest PM response|Proposal/);
 const empty=renderToStaticMarkup(createElement(ProjectPlan,{plan:null}));assert.match(empty,/build a shared plan/);
});
test('Workers includes active and waiting work, excluding completed and archived work',()=>{
 for(const status of ['running','queued','needs_action','ready_for_review','ready_to_merge'])assert.equal(isActivePlanningWorker({status,archived:false}),true,status);
 for(const status of ['done','cancelled','failed','backlog'])assert.equal(isActivePlanningWorker({status,archived:false}),false,status);
 assert.equal(isActivePlanningWorker({status:'running',archived:true}),false);
});
test('History translates outcomes and suppresses unhelpful legacy tool names',()=>{
 assert.equal(planningHistoryEntry({...event(1,{}),type:'agent.progress',payload:{message:'bash'}},[]),null);
 assert.equal(planningHistoryEntry({...event(2,{}),type:'turn.status',payload:{status:'completed'}},[])?.title,'Finished responding');
 const action:PlanningAction={id:'a',conversationId:'c',action:{kind:'update_task',taskId:'ticket',status:'cancelled'},reason:'Duplicated scope',status:'applied',result:null,createdAt:''};
 const entry=planningHistoryEntry({...event(3,{}),type:'action.result',payload:{actionId:'a',ok:true}},[action],[{id:'ticket',title:'Connect GitHub Issues'}]);
 assert.equal(entry?.title,'Applied · Cancel task: Connect GitHub Issues');assert.equal(entry?.description,'Duplicated scope');
});

test('old history remains descriptive after actions leave the bounded action list',()=>{
 const entry=planningHistoryEntry({...event(4,{}),type:'action.result',payload:{actionId:'old',ok:true,action:{kind:'create_task',title:'Connect GitHub Issues'},reason:'One project outcome'}},[]);
 assert.equal(entry?.title,'Applied · Create task: Connect GitHub Issues');assert.equal(entry?.description,'One project outcome');
});

test('only live proposals can reappear in the conversation or decision panel',()=>{
 const base={conversationId:'c',reason:'Start the ticket',result:null,createdAt:''};
 const actions:PlanningAction[]=[
  {...base,id:'live',action:{kind:'delegate',taskId:'ticket',objective:'Build it',risk:'low'},status:'pending'},
  {...base,id:'applying',action:{kind:'delegate',taskId:'ticket',objective:'Build it',risk:'low'},status:'applying'},
  {...base,id:'superseded',action:{kind:'delegate',taskId:'ticket',objective:'Build it',risk:'low'},status:'superseded'},
  {...base,id:'started',action:{kind:'delegate',taskId:'ticket',objective:'Build it',risk:'low'},status:'applied'},
  {...base,id:'dismissed',action:{kind:'delegate',taskId:'ticket',objective:'Build it',risk:'low'},status:'dismissed'},
 ];
 assert.deepEqual(livePlanningActions(actions).map(a=>a.id),['live','applying']);
 assert.equal(isLivePlanningAction({status:'superseded'}),false);
 assert.equal(isLivePlanningAction({status:'applied'}),false);
 const html=renderToStaticMarkup(createElement(ActionList,{actions:livePlanningActions(actions),busy:false,onDecision:()=>{}}));
 assert.equal((html.match(/Approve worker start/g)??[]).length,1,'only the pending card is approvable');
});

test('History describes a superseded proposal without making it actionable',()=>{
 const action:PlanningAction={id:'old',conversationId:'c',action:{kind:'delegate',taskId:'ticket',objective:'Build it',risk:'low'},reason:'First attempt',status:'superseded',result:{ok:false,error:'Replaced by a newer worker-start proposal for this ticket.'},createdAt:''};
 const entry=planningHistoryEntry({...event(7,{}),type:'action.superseded',payload:{actionId:'old',message:'Replaced by a newer worker-start proposal for this ticket.'}},[action],[{id:'ticket',title:'Connect GitHub Issues'}]);
 assert.equal(entry?.title,'Superseded · Start worker for Connect GitHub Issues');
 assert.match(entry?.description??'',/newer worker-start proposal/);
});

test('a planning action shows its design decision and reason before approval',()=>{
 const action:PlanningAction={id:'d',conversationId:'c',action:{kind:'create_task',title:'Checkout screen',objective:'Rework checkout.',status:'backlog',designDecision:'required',designReason:'The screen needs a reviewed design before engineering.'},status:'pending',reason:'One independently valuable outcome',result:null,createdAt:''};
 const html=renderToStaticMarkup(createElement(ActionList,{actions:[action],busy:false,onDecision:()=>{}}));
 assert.match(html,/Design:/);
 assert.match(html,/Required/);
 assert.match(html,/reviewed design before engineering/);
 assert.match(html,/Create task|create task/);
});
