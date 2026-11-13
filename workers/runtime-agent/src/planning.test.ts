import assert from "node:assert/strict";
import test from "node:test";
import { mkdtemp, rm, readFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { createServer } from "node:http";
import { agentToolEnv } from "./tools";
import { applyProfile } from "./profile";
import { leaseChat } from "@autopilot/contracts/worker-protocol";
import { composeRunPrompt } from "./adapters/prompt";
import { finalizeRun, sessionHome } from "./adapters/shared";
import type { AdapterContext } from "./adapters/types";
const run=promisify(execFile);

test('PM prompt/state/finalization work without a git repository, and CLI sends structured focus',async t=>{
 const dir=await mkdtemp(path.join(os.tmpdir(),'autopilot-pm-'));t.after(()=>rm(dir,{recursive:true,force:true}));
 const server=createServer((req,res)=>{let text='';req.on('data',part=>text+=part);req.on('end',()=>{const body=JSON.parse(text);assert.equal(req.headers.authorization,'Bearer pm-secret');assert.deepEqual(body,{tool:'focus',input:{panel:'task',taskId:'task1',reason:'Review scope'}});res.setHeader('content-type','application/json');res.end(JSON.stringify({ok:true,result:{message:'Focused'}}));});});
 await new Promise<void>(resolve=>server.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise<void>(resolve=>server.close(()=>resolve())));
 const port=(server.address() as any).port;
 const tools={openChangeUrl:null,imageUrl:'',planningUrl:`http://127.0.0.1:${port}`,token:'pm-secret'};
 const chat=leaseChat('planning',{tools}),task={title:'PM',objective:'Plan the next release',risk:'low'};
 const ctx:AdapterContext={runId:'turn',workspaceKind:'scratch',prompt:composeRunPrompt(chat,{task}),worktree:dir,branch:'',model:'codex/default',profile:null,task,tools,toolGrants:chat.toolGrants,emit:()=>{},signal:new AbortController().signal,log:()=>{}};
 assert.match(ctx.prompt.combined,/project manager inside Autopilot Planning/);assert.doesNotMatch(ctx.prompt.combined,/Open the pull request/);
 assert.ok((await sessionHome(ctx,'state')).startsWith(dir));
 const profileEnv=await applyProfile(dir,{configDirEnv:'CODEX_HOME',subdir:null,files:{'settings.json':'{}'}},'scratch');
 assert.ok(profileEnv.CODEX_HOME.startsWith(dir));
 assert.deepEqual(await finalizeRun(ctx,{lastText:'Plan ready',toolCalls:0,fallbackSummary:''}),{summary:'Plan ready',reply:'Plan ready'});
 const env=await agentToolEnv(ctx);const bin=env.PATH.split(path.delimiter)[0];
 const output=await run(process.execPath,[path.join(bin,'autopilot.cjs'),'planning','focus','--input',JSON.stringify({panel:'task',taskId:'task1',reason:'Review scope'})],{env:{...process.env,...env}});
 assert.match(output.stdout,/Focused/);
 assert.equal(JSON.parse(await readFile(path.join(bin,'autopilot-tool.json'),'utf8')).grants['planning.focus'],tools.planningUrl);
});


test('PM scope keeps integration requests at outcome level and maintains a living plan',()=>{
 const prompt=composeRunPrompt(leaseChat('planning'),{task:{title:'PM',objective:'Add GitHub Issues integration',risk:'low'}}).combined;
 assert.match(prompt,/one high-level ticket per independently valuable user outcome/);
 assert.match(prompt,/engineering workers once the user starts that task/);
 assert.match(prompt,/autopilot planning plan/);assert.match(prompt,/expectedRevision/);
 assert.match(prompt,/autopilot planning note/);assert.match(prompt,/one entry per note, in the order/);
 assert.match(prompt,/#shorthand/);assert.match(prompt,/never creates a ticket/);
 assert.match(prompt,/not a changelog/);assert.match(prompt,/settings.workerAdapter/);
});
