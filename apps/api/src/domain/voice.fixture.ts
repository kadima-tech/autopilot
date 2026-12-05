import assert from "node:assert/strict";
import { openMemoryDb, seedAccounts } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import type { JevDeps } from "./jev-routing";
import { PlanningService } from "./planning";
import { ensurePmConversation } from "./pm-reports";
import { EventStore } from "./store";
import { SupervisorService } from "./supervisor";
import { createChatEngine } from "./chat/create-engine";
import { fakeRepos, storePendingToolApproval } from "./testing";
import { VOICE_OBJECTIVE } from "@autopilot/contracts";
import { VoiceService } from "./voice";

/** The JSON context a voice lease's objective carries after its instruction. */
export function voiceContext(objective: string): any {
  assert.ok(objective.startsWith(`${VOICE_OBJECTIVE}\n\n`));
  return JSON.parse(objective.slice(VOICE_OBJECTIVE.length + 2));
}

/**
 * Two projects with tickets, work, and one of everything that can wait on the
 * user, with one runtime driving `adapter`. Without a key in `jev.env` tier 1
 * is skipped.
 */
export async function voiceFixture(
  t: { after: (fn: () => Promise<void>) => void },
  adapter: string,
  runtime: Record<string, unknown> = { supervisorChat: true, voiceChat: true },
  jev: JevDeps = { env: {} },
) {
  const db = await seedAccounts(await openMemoryDb());
  await db.exec(`
    insert into projects(id,name,slug,configuration) values
      ('atlas','Atlas','atlas','{"planning":{"autonomy":"delegate"}}'),
      ('beacon','Beacon','beacon','{"planning":{"autonomy":"review"}}');
    insert into repos(id,project_id,name,mirror_path,default_branch,sort_order) values
      ('repo_atlas','atlas','web','/tmp/autopilot-test/repo.git','main',0),
      ('repo_api','beacon','api','/tmp/autopilot-test/repo.git','main',0),
      ('repo_app','beacon','app','/tmp/autopilot-test/repo.git','main',1);
    insert into project_tasks(id,project_id,title,objective,status,sort_order,external_identifier) values
      ('ptask_login','atlas','Fix login redirect loop','Users bounce between login and home.','planned',0,'COR-4262'),
      ('ptask_export','atlas','Export invoices as CSV','','backlog',1,null),
      ('ptask_billing','beacon','Rework billing page','','planned',0,'BEA-7');
    insert into workstreams(id,project_id,title,status,branch,base_branch) values
      ('ws_run','atlas','Tidy the settings screen','running','agent/tidy','main'),
      ('ws_blocked','beacon','Migrate the invoices table','blocked','agent/migrate','main');
    insert into tasks(id,workstream_id,title) values ('task_run','ws_run','Tidy the settings screen');
    insert into runs(id,task_id,workstream_id,status,adapter) values ('run_1','task_run','ws_run','running','${adapter}');
    insert into leases(id,run_id,runtime_id,epoch,expires_at,tool_token) values ('lease_1','run_1','runtime',1,now()+interval '1 hour','run-token');
    insert into attention_items(id,workstream_id,dedupe_key,kind,title,detail,action) values
      ('att_1','ws_blocked','ws_blocked:stalled','failure','Run stalled','Needs database credentials','inspect');`);
  await db.rows(`insert into runtimes(id,name,token,status,capabilities) values('runtime','Runtime','secret','online',$1::jsonb)`,
    [JSON.stringify({ adapters: [adapter], models: [`${adapter}/default`], ...runtime })]);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, fakeRepos(), {} as AppUpdater);
  t.after(async () => { await commands.preparationSettled(); await db.close(); });
  const planning = new PlanningService(db, store, commands, ".autopilot/voice-tests", "http://cp");
  const supervisor: SupervisorService = new SupervisorService(db, store, planning, () => engine);
  const engine = createChatEngine({ db, store, commands, planning, supervisor });
  const clock = { now: Date.now() };
  const voice = new VoiceService(db, store, supervisor, commands, planning, () => engine, "http://cp", () => clock.now, jev);

  const conversation = String((await ensurePmConversation(db, "atlas")).id);
  await db.rows(
    `insert into planning_actions(id,conversation_id,turn_id,request_key,action,reason) values
      ('pact_create',$1,'pturn_x','k1',$2::jsonb,'The checkout needs a retry path'),
      ('pact_refine',$1,'pturn_x','k2',$3::jsonb,'Promote the onboarding note')`,
    [conversation, JSON.stringify({ kind: "create_task", title: "Add checkout retries", objective: "", status: "backlog" }),
      JSON.stringify({ kind: "refine_note", sessionId: "rs_1", noteId: "note_1", title: "Guided onboarding" })]);
  await db.rows(
    `insert into configuration_requests(id,project_id,conversation_id,request_key,name,purpose,secret,required)
     values('creq_1','atlas',$1,'stripe','STRIPE_SECRET_KEY','charging cards',true,true)`, [conversation]);
  const approvalId = await storePendingToolApproval(db, store, {
    workstreamId: "ws_run",
    runId: "run_1",
    taskId: "task_run",
    command: "pnpm add left-pad --save-dev",
    rule: "bash:pnpm add",
  });

  let n = 0;
  /** Send a message and lease its turn, as a worker would. */
  const turn = async (text: string, extra: Record<string, unknown> = {}) => {
    const sent = await voice.message({ text, requestKey: `k${++n}`, ...extra });
    const lease = (await supervisor.agent.claimNext("runtime", [adapter]))!;
    assert.equal(lease.runId, sent.turnId);
    const fence = { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch };
    const token = lease.tools!.token;
    return {
      lease, fence, token,
      call: async <T = any>(tool: string, input: unknown = {}) => (await voice.tool(token, tool, { input })).result as T,
      end: (summary = "Done.") => supervisor.agent.onComplete("runtime", { ...fence, status: "completed", summary }),
    };
  };
  return { db, store, commands, planning, supervisor, engine, voice, clock, conversation, approvalId, turn };
}
