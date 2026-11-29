import assert from "node:assert/strict";
import test from "node:test";
import { chatEntriesFromWorkstreamEvents } from "@autopilot/contracts";
import { CommandService } from "./commands";
import { PAUSE_ATTENTION_DETAIL } from "./projector";
import { turnState } from "./chat/engine";
import { SUPERSEDED_PAUSE_REASON } from "./run-pause";
import { MAX_AUTO_CONTINUES, RESET_GRACE_MS } from "./usage-limit";
import { EventStore } from "./store";
import { openMemoryDb } from "../db/testing";

type Row = Record<string, any>;
const LIMIT = "You've hit your 5-hour limit";

async function fixture(t: test.TestContext, planning: Record<string, unknown> = {}) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug, configuration) values ('p1','One','one',$1::jsonb)`, [JSON.stringify({ planning })]);
  await db.exec(`
    insert into workstreams (id, project_id, title, objective, status, branch, base_branch)
      values ('ws_1','p1','Work','Work','running','agent/work','main');
    insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
      values ('work_1','ws_1','Work','Work','low','running',false);
    insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, profile_id)
      values ('run_1','work_1','ws_1',1,'running','claude','m','profile_1');
  `);
  const store = new EventStore(db);
  await store.append("ws_1", [{ type: "run.queued", payload: { runId: "run_1", taskId: "work_1", attempt: 1, adapter: "claude", model: "m" } }], "system");
  const commands = new CommandService(db, store, {} as any, {} as any);
  const events = async (type: string) =>
    (await db.rows<Row>(`select payload from events where type = $1 order by seq`, [type])).map((row) =>
      typeof row.payload === "string" ? JSON.parse(row.payload) : row.payload,
    );
  const run = (id: string) => db.one<Row>(`select * from runs where id = $1`, [id]);
  const latest = async () => (await db.one<Row>(`select * from runs order by attempt desc limit 1`))!;
  return { db, commands, events, run, latest, store };
}

const later = (hours: number) => new Date(Date.now() + hours * 3_600_000);

test("a usage limit pauses the run, says which limit and when, then continues it after the reset", async (t) => {
  const f = await fixture(t);
  await f.commands.completeRun("run_1", "failed", "", `${LIMIT}, resets ${new Date(Date.now() + 3_600_000).toISOString()}`);
  const paused = await f.run("run_1");
  assert.equal(paused!.status, "paused");
  const [event] = await f.events("run.paused");
  assert.equal(event.limit, "5-hour limit");
  assert.equal(event.autoContinue, true);
  assert.ok(event.resetsAt && event.resumeAt && event.reason.includes("Continues automatically"));
  assert.equal((await f.events("run.failed")).length, 0);

  // Before the reset nothing continues.
  assert.equal(await f.commands.continuePausedRuns(), 0);
  // After it, one new run on the same account, recorded as a continue.
  assert.equal(await f.commands.continuePausedRuns(later(2)), 1);
  assert.equal(await f.commands.continuePausedRuns(later(2)), 0);
  const next = await f.latest();
  assert.equal(next.status, "queued");
  assert.equal(next.adapter, "claude");
  assert.equal(next.profile_id, "profile_1");
  assert.equal(next.continues, 1);
  const [continued] = await f.events("run.continued");
  assert.equal(continued.runId, "run_1");
  assert.equal(continued.nextRunId, next.id);
  assert.equal(continued.automatic, true);
});

test("archiving a workstream cancels its paused run, which never continues by itself", async (t) => {
  const f = await fixture(t);
  await f.commands.completeRun("run_1", "failed", "", LIMIT);
  assert.equal((await f.run("run_1"))!.status, "paused");
  assert.equal((await f.commands.execute({ type: "workstream.archive", payload: { workstreamId: "ws_1" } } as any)).ok, true);
  assert.equal((await f.run("run_1"))!.status, "cancelled");
  assert.match((await f.events("run.cancelled"))[0].reason, /archived/);
  assert.equal(await f.commands.continuePausedRuns(later(48)), 0);
  assert.equal((await f.events("run.continued")).length, 0);
});

test("with automatic continue off the run stays paused and offers a manual resume", async (t) => {
  const f = await fixture(t, { autoContinue: false });
  await f.commands.completeRun("run_1", "failed", "", LIMIT);
  const [event] = await f.events("run.paused");
  assert.equal(event.autoContinue, false);
  assert.equal(event.resumeAt, null);
  assert.equal((await f.run("run_1"))!.paused_until, null);
  assert.equal(await f.commands.continuePausedRuns(later(48)), 0);
  const attention = await f.db.one<Row>(`select * from attention_items where run_id = 'run_1'`);
  assert.equal(attention!.action, "retry");

  const resumed = await f.commands.execute({ type: "task.retry", payload: { runId: "run_1" } } as any);
  assert.equal(resumed.ok, true);
  assert.equal((await f.events("run.continued"))[0].automatic, false);
  assert.equal((await f.latest()).status, "queued");
  // The same pause cannot be resumed twice.
  assert.equal((await f.commands.execute({ type: "task.retry", payload: { runId: "run_1" } } as any)).ok, false);
});

test("switching automatic continue off while paused keeps the run paused", async (t) => {
  const f = await fixture(t);
  await f.commands.completeRun("run_1", "failed", "", LIMIT);
  await f.db.rows(`update projects set configuration = '{"planning":{"autoContinue":false}}'::jsonb where id = 'p1'`);
  assert.equal(await f.commands.continuePausedRuns(later(2)), 0);
  assert.equal((await f.run("run_1"))!.status, "paused");
  assert.equal((await f.events("run.paused")).at(-1).autoContinue, false);
});

test("a limit that never clears stops at the cap and waits for the user", async (t) => {
  const f = await fixture(t);
  let when = 0;
  for (let round = 1; round <= MAX_AUTO_CONTINUES; round += 1) {
    const current = await f.latest();
    await f.commands.completeRun(current.id, "failed", "", LIMIT);
    when += 2;
    assert.equal(await f.commands.continuePausedRuns(later(when * 24)), 1, `continue ${round}`);
  }
  const last = await f.latest();
  assert.equal(last.continues, MAX_AUTO_CONTINUES);
  await f.commands.completeRun(last.id, "failed", "", LIMIT);
  const pauses = await f.events("run.paused");
  assert.equal(pauses.at(-1).autoContinue, false);
  assert.match(pauses.at(-1).reason, /already continued/);
  assert.equal(await f.commands.continuePausedRuns(later(9999)), 0);
  assert.equal((await f.db.rows(`select id from runs`)).length, MAX_AUTO_CONTINUES + 1);
  assert.equal((await f.events("run.failed")).length, 0);
});

test("other failures still fail, and a refused credential is not paused", async (t) => {
  const f = await fixture(t);
  await f.commands.completeRun("run_1", "failed", "", "tests failed");
  assert.equal((await f.run("run_1"))!.status, "failed");
  const g = await fixture(t);
  await g.commands.completeRun("run_1", "failed", "", `401 Unauthorized. ${LIMIT}`);
  assert.equal((await g.run("run_1"))!.status, "failed");
  assert.equal((await g.events("run.paused")).length, 0);
});

const API_CREDITS = `update runs set billing_mode = 'credits', billing_label = 'API credits', billing_source = 'default'`;
const OLD_REASON = "This run is billed to API credits, so it waits for you to resume it.";

for (const [limit, error] of [
  ["5-hour limit", LIMIT],
  ["weekly limit", "You've reached your weekly limit"],
] as const) {
  test(`a ${limit} continues by itself at the reset even on a run labelled API credits`, async (t) => {
    const f = await fixture(t);
    await f.db.rows(API_CREDITS);
    const reset = new Date(Date.now() + 3_600_000);
    await f.commands.completeRun("run_1", "failed", "", `${error}, resets ${reset.toISOString()}`);
    const [event] = await f.events("run.paused");
    assert.equal(event.limit, limit);
    assert.equal(event.autoContinue, true);
    assert.equal(event.resumeAt, new Date(reset.getTime() + RESET_GRACE_MS).toISOString());
    assert.match(event.reason, /Continues automatically/);
    assert.doesNotMatch(event.reason, /API credits/);
    assert.equal(new Date((await f.run("run_1"))!.paused_until).getTime(), reset.getTime() + RESET_GRACE_MS);
    assert.equal(await f.commands.continuePausedRuns(later(2)), 1);
  });
}

test("an API-key run that is out of credit waits for the user, and says why", async (t) => {
  const f = await fixture(t);
  await f.db.rows(API_CREDITS);
  await f.commands.completeRun("run_1", "failed", "", "Your credit balance is too low to access the API");
  const paused = await f.run("run_1");
  assert.equal(paused!.status, "paused");
  assert.equal(paused!.paused_until, null);
  const [event] = await f.events("run.paused");
  assert.equal(event.autoContinue, false);
  assert.equal(event.resumeAt, null);
  assert.match(event.reason, /This run is billed to API credits and the account is out of credit, so it waits for you to resume it\.$/);
  assert.equal(await f.commands.continuePausedRuns(later(9999)), 0);

  const g = await fixture(t);
  await g.db.rows(`update runs set billing_mode = 'credits', billing_label = 'Harness sign-in'`);
  await g.commands.completeRun("run_1", "failed", "", "insufficient_quota");
  const [own] = await g.events("run.paused");
  assert.equal(own.autoContinue, false);
  assert.doesNotMatch(own.reason, /API credits/);
});

test("with automatic continue off, a run labelled API credits gives that as the reason", async (t) => {
  const f = await fixture(t, { autoContinue: false });
  await f.db.rows(API_CREDITS);
  await f.commands.completeRun("run_1", "failed", "", LIMIT);
  const [event] = await f.events("run.paused");
  assert.equal(event.autoContinue, false);
  assert.match(event.reason, /Automatic continue is off for this project/);
  assert.doesNotMatch(event.reason, /API credits/);
});

test("a window pause left waiting for a manual resume is scheduled once, when it is safe to", async (t) => {
  const stuck = async (planning: Record<string, unknown>, resetsAt: string | null, reason = OLD_REASON) => {
    const f = await fixture(t, planning);
    await f.db.rows(`${API_CREDITS}, status = 'paused'`);
    const payload = { runId: "run_1", reason: `Paused on the 5-hour limit. ${reason}`, limit: "5-hour limit", resetsAt, resumeAt: null, autoContinue: false, continues: 0, maxContinues: MAX_AUTO_CONTINUES };
    await f.db.rows(`insert into events (workstream_id, run_id, type, payload) values ('ws_1','run_1','run.paused',$1::jsonb)`, [JSON.stringify(payload)]);
    return f;
  };
  const past = new Date(Date.now() - 3_600_000).toISOString();

  const f = await stuck({}, past);
  assert.equal(await f.commands.continuePausedRuns(), 1);
  const corrected = (await f.events("run.paused")).at(-1);
  assert.equal(corrected.autoContinue, true);
  assert.doesNotMatch(corrected.reason, /API credits/);
  assert.equal((await f.events("run.continued"))[0].automatic, true);
  assert.equal(await f.commands.continuePausedRuns(), 0);

  const future = await stuck({}, new Date(Date.now() + 3_600_000).toISOString());
  assert.equal(await future.commands.continuePausedRuns(), 0);
  assert.ok((await future.run("run_1"))!.paused_until);
  assert.equal(await future.commands.continuePausedRuns(later(2)), 1);

  for (const [name, left] of [
    ["automatic continue off", await stuck({ autoContinue: false }, past)],
    ["no reset time", await stuck({}, null)],
    ["held for another reason", await stuck({}, past, "Automatic continue is off for this project, so it waits for you to resume it.")],
  ] as const) {
    assert.equal(await left.commands.continuePausedRuns(later(2)), 0, name);
    assert.equal((await left.run("run_1"))!.paused_until, null, name);
    assert.equal((await left.events("run.paused")).length, 1, name);
  }
});

test("a run started on the workstream supersedes its paused run, which is then never continued or resumed", async (t) => {
  const f = await fixture(t);
  await f.commands.completeRun("run_1", "failed", "", `${LIMIT}, resets ${new Date(Date.now() + 3_600_000).toISOString()}`);
  assert.equal((await f.run("run_1"))!.status, "paused");
  await f.db.rows(`update runs set created_at = now() - interval '1 minute', profile_id = null, adapter = 'scripted', model = 'scripted/deterministic' where id = 'run_1'`);

  const sent = await f.commands.messageWorkstream("ws_1", "Carry on from here", [], "user");
  assert.equal(sent.ok, true, JSON.stringify(sent));
  const superseded = (await f.run("run_1"))!;
  assert.equal(superseded.status, "cancelled");
  assert.equal(superseded.paused_until, null);
  assert.deepEqual(await f.events("run.cancelled"), [{ runId: "run_1", reason: SUPERSEDED_PAUSE_REASON }]);
  assert.equal((await f.events("run.paused")).length, 1, "the pause stays in the log");

  assert.equal(await f.commands.continuePausedRuns(later(2)), 0);
  assert.equal((await f.events("run.continued")).length, 0);
  const resumed = await f.commands.execute({ type: "task.retry", payload: { runId: "run_1" } } as any, "user");
  assert.equal(resumed.ok, false);
  assert.match(String((resumed as { error?: string }).error), /superseded by a later run/);
  assert.equal((await f.db.rows(`select id from runs`)).length, 2);

  const workstream = await f.db.one<Row>(`select status from workstreams where id = 'ws_1'`);
  assert.equal(workstream!.status, "queued");
  assert.equal((await f.db.rows(`select id from attention_items where workstream_id = 'ws_1'`)).length, 0);
});

test("a pause overtaken before superseding existed is closed at the first sweep instead of rescheduled", async (t) => {
  const f = await fixture(t);
  const past = new Date(Date.now() - 3_600_000).toISOString();
  await f.db.rows(`update runs set status = 'paused', created_at = now() - interval '1 hour' where id = 'run_1'`);
  const payload = { runId: "run_1", reason: `Paused on the 5-hour limit. ${OLD_REASON}`, limit: "5-hour limit", resetsAt: past, resumeAt: null, autoContinue: false, continues: 0, maxContinues: MAX_AUTO_CONTINUES };
  await f.db.rows(`insert into events (workstream_id, run_id, type, payload) values ('ws_1','run_1','run.paused',$1::jsonb)`, [JSON.stringify(payload)]);
  await f.db.exec(`
    insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
      values ('work_2','ws_1','Follow-up','Follow-up','low','done',false);
    insert into runs (id, task_id, workstream_id, attempt, status, adapter, model)
      values ('run_2','work_2','ws_1',1,'completed','claude','m');
  `);

  assert.equal(await f.commands.continuePausedRuns(later(2)), 0);
  assert.equal((await f.run("run_1"))!.status, "cancelled");
  assert.equal((await f.events("run.paused")).length, 1, "not rescheduled");
  assert.deepEqual(await f.events("run.cancelled"), [{ runId: "run_1", reason: SUPERSEDED_PAUSE_REASON }]);
  assert.equal((await f.db.rows(`select id from runs`)).length, 2);
});

test("one limit hit is one message: repeated polls before the reset add none", async (t) => {
  for (const autoContinue of [true, false]) {
    const f = await fixture(t, { autoContinue });
    const resets = new Date(Date.now() + 3_600_000).toISOString();
    await f.commands.completeRun("run_1", "failed", "", `${LIMIT}, resets ${resets}`);
    const before = await f.store.forWorkstream("ws_1");
    // The dispatcher polls on every tick; none of them is a new limit event.
    for (let poll = 0; poll < 5; poll += 1) assert.equal(await f.commands.continuePausedRuns(), 0);
    const after = await f.store.forWorkstream("ws_1");
    assert.equal(after.length, before.length, `autoContinue ${autoContinue}: a poll appended an event`);

    const paused = chatEntriesFromWorkstreamEvents(after).filter((entry) => {
      const data = entry.widget?.data as { status?: string } | undefined;
      return data?.status === "paused";
    });
    assert.equal(paused.length, 1);
    const reason = String((paused[0]!.widget!.data as { reason: string }).reason);
    // The one message names the limit, its reset and what happens next.
    assert.match(reason, /^Paused on the 5-hour limit \(resets \d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC\)\. /);
    assert.match(reason, autoContinue ? /Continues automatically at / : /waits for you to resume it\.$/);

    // The turn under the transcript does not repeat the harness's raw failure text.
    assert.equal(turnState((await f.run("run_1"))!)!.error, null);

    // A pause that waits for the user leaves one decision, which does not restate the pause.
    const attention = await f.db.rows<Row>(`select title, detail from attention_items where run_id = 'run_1'`);
    assert.deepEqual(attention, autoContinue ? [] : [{ title: "Run paused on the 5-hour limit", detail: PAUSE_ATTENTION_DETAIL }]);
  }
});
