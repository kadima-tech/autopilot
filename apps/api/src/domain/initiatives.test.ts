import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { CommandService } from "./commands";
import { listInitiatives } from "./initiatives";
import { PlanningService } from "./planning";
import { turnBrief } from "./planning-brief";
import { EventStore } from "./store";

async function fixture() {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects(id,name,slug) values ('p1','Notes API','notes-api'), ('p2','Other','other')`);
  await db.rows(
    `insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`,
    [JSON.stringify({ adapters: ["codex"], models: ["codex/default"] })],
  );
  await db.rows(
    `insert into project_tasks(id,project_id,title,status) values
       ('t_limit','p1','Rate-limit the public API','in_review'),
       ('t_other','p2','Someone else''s ticket','done')`,
  );
  await db.rows(
    `insert into workstreams(id,project_id,project_task_id,title,status,branch,pr_status,ci_status) values
       ('ws_limit','p1','t_limit','Rate-limit the public API','in_review','agent/limit',$1::jsonb,$2::jsonb)`,
    [
      JSON.stringify({ provider: "github", number: 61, url: "https://example.test/pr/61", state: "open", merged: false, mergeableState: "mergeable" }),
      JSON.stringify({ state: "ok", status: "failed", conclusion: "failure", verifiedAt: null }),
    ],
  );
  await db.rows(`insert into tasks(id,workstream_id,title) values ('task_limit','ws_limit','Limit')`);
  await db.rows(
    `insert into runs(id,task_id,workstream_id,status,adapter) values
       ('run_ok','task_limit','ws_limit','completed','codex'),
       ('run_live','task_limit','ws_limit','running','codex')`,
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const planning = new PlanningService(db, store, commands, "/tmp/autopilot-initiative-tests", "http://localhost");
  const conversation = await planning.create("p1");
  await planning.message(conversation.id, { text: "Track the rate limiting work", requestId: "first" });
  const lease = (await planning.lease("rt", ["codex"]))!;
  const tool = (input: unknown) => planning.tool(lease.tools!.token, { tool: "initiative", input }) as Promise<any>;
  const edit = (change: unknown) => commands.execute({ type: "initiative.edit", payload: { projectId: "p1", change } } as any) as Promise<any>;
  const create = async () =>
    (
      await tool({
        operation: "create",
        requestKey: "rate-limiting",
        title: "API rate limiting",
        owner: "Platform",
        items: [
          { kind: "ticket", taskId: "t_limit" },
          { kind: "check", title: "Retry-path regression", owner: "QA" },
          { kind: "watch", title: "429 rate · review Friday", owner: "SRE" },
          { kind: "flag", title: "notes_rate_limit", owner: "SRE" },
        ],
      })
    ).result.initiative;
  return { db, planning, commands, conversation, tool, edit, create };
}

const phase = (initiative: any, name: string) => initiative.phases.find((entry: any) => entry.phase === name);
const item = (initiative: any, title: string) => initiative.items.find((entry: any) => entry.title === title);

test("an initiative shows its tickets, checks, watches and flags in one place, each with state and owner", async () => {
  const { create, db } = await fixture();
  const initiative = await create();
  assert.equal(initiative.status, "in_progress");
  assert.equal(initiative.statusLabel, "In progress");
  assert.deepEqual(
    initiative.items.map((entry: any) => [entry.kindLabel, entry.title, entry.stateLabel, entry.owner]),
    [
      ["Ticket", "Rate-limit the public API", "In review", ""],
      ["Check", "Retry-path regression", "Open", "QA"],
      ["Watch", "429 rate · review Friday", "Watching", "SRE"],
      ["Flag", "notes_rate_limit", "Active", "SRE"],
    ],
  );
  // The ticket is only read: nothing about it was written.
  const ticket = await db.one(`select status from project_tasks where id='t_limit'`);
  assert.equal(ticket.status, "in_review");
});

test("a partial implementation leaves the initiative visibly open", async () => {
  const { create, tool, db } = await fixture();
  const initiative = await create();
  // The run completed, but the ticket is still in review: implementation cannot close.
  await assert.rejects(
    tool({ operation: "complete", initiativeId: initiative.id, phase: "implementation", evidence: [{ kind: "run", ref: "run_ok" }] }),
    /Implementation is not complete: "Rate-limit the public API" is In review/,
  );
  // Nor can the PM tick the ticket item itself: its status is the delivery truth.
  await assert.rejects(
    tool({ operation: "complete", initiativeId: initiative.id, itemId: item(initiative, "Rate-limit the public API").id, evidence: [{ kind: "run", ref: "run_ok" }] }),
    /ticket status is the delivery truth/,
  );
  // Verification can close on its own, and the initiative is still open.
  await tool({ operation: "complete", initiativeId: initiative.id, itemId: item(initiative, "Retry-path regression").id, evidence: [{ kind: "run", ref: "run_ok", note: "retry checks passed" }] });
  const [after] = await listInitiatives(db, "p1");
  assert.equal(after.status, "in_progress");
  assert.equal(phase(after, "implementation").done, false);
  assert.deepEqual(phase(after, "implementation").openItems, ["Rate-limit the public API"]);
  assert.equal(after.headline, "Rate-limit the public API");
  assert.equal(after.openItems, 3);
});

test("an unsupported 'done' claim is refused and leaves nothing behind", async () => {
  const { create, tool, edit, db } = await fixture();
  const initiative = await create();
  const check = item(initiative, "Retry-path regression").id;
  const refused = async (evidence: unknown, pattern: RegExp) =>
    assert.rejects(tool({ operation: "complete", initiativeId: initiative.id, itemId: check, evidence }), pattern);
  await refused([], /Completing needs linked evidence/);
  await refused([{ kind: "run", ref: "run_live" }], /has not completed \(it is running\)/);
  await refused([{ kind: "run", ref: "run_missing" }], /not in this project/);
  await refused([{ kind: "pr", ref: "ws_limit" }], /PR #61 for "Rate-limit the public API" has not merged/);
  await refused([{ kind: "check", ref: "ws_limit" }], /CI on "Rate-limit the public API" has not passed \(failed\)/);
  await refused([{ kind: "brief", ref: "ws_limit" }], /no completed worker report/);
  await refused([{ kind: "ticket", ref: "t_other" }], /not in this project/);
  await refused([{ kind: "user", ref: "I looked at it" }], /Only a person can confirm/);
  // `done` is not a state anyone sets directly.
  await assert.rejects(tool({ operation: "update_item", initiativeId: initiative.id, itemId: check, state: "done" }), /Invalid option/);
  // Only a person signs off, and only a ready initiative.
  await assert.rejects(tool({ operation: "sign_off", initiativeId: initiative.id }), /Only a person signs off/);
  const early = await edit({ operation: "sign_off", initiativeId: initiative.id });
  assert.equal(early.ok, false);
  assert.match(early.error, /not ready for sign-off: implementation, verification, observation, cleanup are still open/);

  const [after] = await listInitiatives(db, "p1");
  assert.equal(item(after, "Retry-path regression").state, "open");
  assert.equal(after.revision, 1);
  assert.equal(after.events.length, 1, "only the creation was recorded");
});

test("evidence-based completion: every phase closes on verified evidence, a person signs off and the proof stays", async () => {
  const { create, tool, edit, db } = await fixture();
  const initiative = await create();
  const complete = (target: Record<string, string>, evidence: unknown[]) => tool({ operation: "complete", initiativeId: initiative.id, ...target, evidence });

  // The board moves the ticket; the PR merges and CI passes.
  await db.rows(`update project_tasks set status='done' where id='t_limit'`);
  await db.rows(
    `update workstreams set pr_status=$1::jsonb, ci_status=$2::jsonb where id='ws_limit'`,
    [
      JSON.stringify({ provider: "github", number: 61, url: "https://example.test/pr/61", state: "closed", merged: true, mergeableState: "merged" }),
      JSON.stringify({ state: "ok", status: "passed", conclusion: "success", verifiedAt: null }),
    ],
  );
  const implemented = await complete({ phase: "implementation" }, [{ kind: "pr", ref: "ws_limit", note: "limiter merged" }]);
  assert.match(implemented.result.message, /Completed implementation\. "API rate limiting" is now needs a check, with PR #61 · limiter merged/);

  await complete({ itemId: item(initiative, "Retry-path regression").id }, [{ kind: "check", ref: "ws_limit", note: "retry checks passed" }]);
  await complete({ phase: "verification" }, [{ kind: "run", ref: "run_ok" }]);
  let [current] = await listInitiatives(db, "p1");
  assert.equal(current.statusLabel, "Watching");

  // Observation: the user confirms the metric themselves; that is attributed to them.
  const watched = await edit({ operation: "complete", initiativeId: initiative.id, itemId: item(initiative, "429 rate · review Friday").id, evidence: [{ kind: "user", ref: "429 rate within threshold" }] });
  assert.equal(watched.ok, true, watched.error);
  await complete({ phase: "observation" }, [{ kind: "ticket", ref: "t_limit" }]);
  [current] = await listInitiatives(db, "p1");
  assert.equal(current.statusLabel, "Needs cleanup");

  await complete({ itemId: item(initiative, "notes_rate_limit").id }, [{ kind: "pr", ref: "ws_limit", note: "flag and fallback removed" }]);
  await complete({ phase: "cleanup" }, [{ kind: "pr", ref: "ws_limit", note: "flag and fallback removed" }]);
  [current] = await listInitiatives(db, "p1");
  assert.equal(current.status, "ready");
  assert.equal(current.statusLabel, "Ready for sign-off");

  const signed = await edit({ operation: "sign_off", initiativeId: initiative.id, note: "Staging behaves" });
  assert.equal(signed.ok, true, signed.error);
  [current] = await listInitiatives(db, "p1");
  assert.equal(current.status, "signed_off");
  assert.equal(current.signedOff?.by, "You");
  assert.ok(current.proof.some((evidence: any) => evidence.label === "PR #61 · flag and fallback removed"));
  assert.ok(current.proof.some((evidence: any) => evidence.label === "You confirmed · 429 rate within threshold"));
  // Every change is attributable: who, and what it linked.
  assert.equal(current.events[0].actorName, "You");
  assert.match(current.events[0].summary, /You signed off: Staging behaves/);
  assert.ok(current.events.some((event: any) => event.actorKind === "pm" && event.summary === "Completed implementation"));
  // A signed-off initiative is not changed by the PM without being reopened.
  await assert.rejects(complete({ phase: "cleanup" }, [{ kind: "run", ref: "run_ok" }]), /was signed off by You/);
  // A later regression reopens it visibly.
  await db.rows(`update project_tasks set status='in_progress' where id='t_limit'`);
  const reopened = await edit({ operation: "reopen", initiativeId: initiative.id, phase: "implementation", reason: "the limiter was reverted" });
  assert.equal(reopened.ok, true, reopened.error);
  [current] = await listInitiatives(db, "p1");
  assert.equal(current.status, "in_progress");
  assert.equal(current.signedOff, null);
});

test("a cancelled ticket is closed without delivery: it no longer holds its phase open, and is never shown as done", async () => {
  const { create, tool, db } = await fixture();
  await db.rows(`insert into project_tasks(id,project_id,title,status) values ('t_drop','p1','Validate the fields param','cancelled')`);
  const initiative = await create();
  await tool({ operation: "add_item", initiativeId: initiative.id, item: { kind: "ticket", taskId: "t_drop" } });
  await db.rows(`update project_tasks set status='done' where id='t_limit'`);
  await db.rows(`update workstreams set pr_status=$1::jsonb where id='ws_limit'`, [
    JSON.stringify({ provider: "github", number: 61, url: "https://example.test/pr/61", state: "closed", merged: true, mergeableState: "merged" }),
  ]);

  let [current] = await listInitiatives(db, "p1");
  const dropped = item(current, "Validate the fields param");
  assert.equal(dropped.state, "cancelled");
  assert.equal(dropped.stateLabel, "Cancelled");
  assert.deepEqual(phase(current, "implementation").openItems, [], "a cancelled ticket is not open work");

  const implemented = await tool({ operation: "complete", initiativeId: initiative.id, phase: "implementation", evidence: [{ kind: "pr", ref: "ws_limit", note: "the endpoint was removed" }] });
  assert.match(implemented.result.message, /Completed implementation/);
  [current] = await listInitiatives(db, "p1");
  assert.equal(phase(current, "implementation").done, true);
  assert.ok(!current.proof.some((evidence: any) => evidence.ref === "t_drop"), "a cancelled ticket proves nothing");
  // Ticket status stays the delivery truth: the initiative still never checks a ticket item off itself.
  await assert.rejects(tool({ operation: "complete", initiativeId: initiative.id, itemId: dropped.id, evidence: [{ kind: "run", ref: "run_ok" }] }), /ticket status is the delivery truth/);
});

test("a new conversation resumes the same initiative state, and the PM's brief agrees with the panel", async () => {
  const { create, tool, planning, db } = await fixture();
  const initiative = await create();
  await tool({ operation: "complete", initiativeId: initiative.id, itemId: item(initiative, "Retry-path regression").id, evidence: [{ kind: "run", ref: "run_ok" }] });
  // Retrying the same create returns the same initiative instead of a second one.
  const again = await tool({ operation: "create", requestKey: "rate-limiting", title: "API rate limiting" });
  assert.equal(again.result.duplicate, true);
  assert.equal((await listInitiatives(db, "p1")).length, 1);

  const fresh = await planning.create("p1", "A new conversation");
  const overview = await planning.initiatives("p1");
  const brief = turnBrief(await planning.context("p1")) as any;
  const [account] = brief.initiatives.open;
  assert.equal(account.id, initiative.id);
  assert.equal(account.status, overview[0].statusLabel);
  assert.equal(account.headline, overview[0].headline);
  assert.deepEqual(
    account.items.map((entry: any) => [entry.title, entry.state]),
    overview[0].items.map((entry) => [entry.title, entry.stateLabel]),
  );
  assert.equal(account.items.find((entry: any) => entry.title === "Retry-path regression").state, "Done");

  // The new conversation's first turn starts from that same record.
  await planning.message(fresh.id, { text: "Where are we on rate limiting?", requestId: "fresh" });
  const lease = await planning.lease("rt", ["codex"]);
  assert.ok(lease, "the new conversation's turn is leased");
  assert.match(lease.task.objective, /API rate limiting/);
  assert.match(lease.task.objective, /Retry-path regression/);
});

test("a person edits the same record, attributed to them; another project cannot reach it", async () => {
  const { create, commands } = await fixture();
  const initiative = await create();
  const run = (projectId: string, change: unknown) => commands.execute({ type: "initiative.edit", payload: { projectId, change } } as any) as Promise<any>;
  const edited = await run("p1", { operation: "update", initiativeId: initiative.id, owner: "Infra" });
  assert.equal(edited.ok, true, edited.error);
  assert.equal(edited.result.initiative.owner, "Infra");
  assert.equal(edited.result.initiative.events[0].actorName, "You");
  assert.equal(edited.result.initiative.events[0].summary, "Changed the owner");
  const foreign = await run("p2", { operation: "update", initiativeId: initiative.id, owner: "Mallory" });
  assert.equal(foreign.ok, false);
  assert.match(foreign.error, /not in this project/);
});
