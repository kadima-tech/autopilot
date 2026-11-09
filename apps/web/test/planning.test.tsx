import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { initialPlanningPanel, planningPanelReducer } from "../src/lib/planning";
import { ActionList } from "../src/components/PlanningWorkspace";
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
