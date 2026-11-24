import { MemoryContentError } from "@autopilot/contracts";
import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { EventStore } from "./store";
import { MemoryService } from "./memory";
import { PlanningService } from "./planning";
import { CommandService } from "./commands";

async function fixture() {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one'),('p2','Two','two')`);
  await db.rows(`insert into planning_conversations(id,project_id,title,kind) values('pconv_1','p1','PM','pm')`);
  await db.rows(`insert into chat_turns(id,surface,chat_id,conversation_id,adapter,model,status) values('pturn_1','planning','pconv_1','pconv_1','claude','sonnet','completed')`);
  const store = new EventStore(db);
  const memory = new MemoryService(db, store);
  return { db, store, memory, close: () => db.close() };
}

const learnings = [
  {
    title: "Retry policy",
    statement: "Retry transient network failures with exponential backoff and a bounded attempt count.",
    tags: ["retry", "network"],
    importance: 4,
  },
];

test("memory persists, is searchable without a model and is project isolated", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const assessed = await f.memory.assess({
    projectId: "p1",
    sessionId: "pturn_1",
    sessionSurface: "pm",
    assessedBy: "claude / sonnet",
    summary: "Settled retry behaviour",
    learnings,
  });
  assert.equal(assessed.memories.length, 1);
  assert.equal(assessed.duplicate, false);
  const id = assessed.memories[0]!.id;

  const found = await f.memory.search("p1", { query: "retry backoff" });
  assert.equal(found.state, "ok");
  assert.equal(found.items[0]!.id, id);
  assert.ok((found.items[0]!.score ?? 0) > 0);
  assert.ok(found.items[0]!.reasons?.some((reason) => reason.startsWith("Text:")));
  assert.match(found.items[0]!.citation, new RegExp(`${id} · v1 · claude / sonnet`));

  const other = await f.memory.search("p2", { query: "retry backoff" });
  assert.equal(other.state, "empty", "a project with no memory says so instead of reporting a failed match");
  assert.equal(other.items.length, 0, "a memory never leaks to another project by default");

  const detail = await f.memory.get("p1", id);
  assert.equal(detail.versions.length, 1);
  assert.equal(detail.versions[0]!.correctedBy, "claude / sonnet");

  // Explicit sharing is the only cross-project read, and it is auditable.
  await f.memory.share("p1", id, "p2");
  const shared = await f.memory.search("p2", { query: "retry backoff" });
  assert.equal(shared.items.length, 1);
  assert.equal(shared.items[0]!.shared, true);
  assert.equal(shared.items[0]!.sharedFromProjectId, "p1");
  assert.match(shared.items[0]!.reasons?.join(" ") ?? "", /Shared from p1/);
  const sharedDetail = await f.memory.get("p2", id);
  assert.equal(sharedDetail.shares[0]!.toProjectId, "p2");
});

test("an unfiltered memory search binds only the parameters it uses", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.memory.assess({
    projectId: "p1",
    sessionId: "pturn_1",
    sessionSurface: "pm",
    assessedBy: "claude / sonnet",
    summary: "Settled retry behaviour",
    learnings,
  });
  const found = await f.memory.search("p1", {});
  assert.equal(found.total, 1);
  assert.equal(found.items.length, 1);
  assert.equal(found.items[0]!.title, "Retry policy");
});

test("correction and supersession keep history and write once per session", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const first = await f.memory.assess({
    projectId: "p1",
    sessionId: "pturn_1",
    sessionSurface: "pm",
    assessedBy: "claude",
    summary: "",
    learnings,
  });
  const id = first.memories[0]!.id;

  const corrected = await f.memory.correct("p1", id, {
    expectedRevision: 1,
    statement: "Retry only idempotent transient failures, with exponential backoff and a bounded attempt count.",
    reason: "Idempotency matters",
    retire: false,
  });
  assert.equal(corrected.revision, 2);
  assert.equal(corrected.versions.length, 2);
  assert.equal(corrected.versions[0]!.revision, 2);
  assert.equal(corrected.versions[0]!.correctionReason, "Idempotency matters");
  assert.equal(corrected.versions[1]!.statement, learnings[0]!.statement);

  const second = await f.memory.assess({
    projectId: "p1",
    sessionId: "pturn_1",
    sessionSurface: "pm",
    assessedBy: "claude",
    summary: "",
    learnings,
  });
  assert.equal(second.duplicate, true);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from memories where project_id='p1'`))?.n, 1);

  // A later session replaces the claim; the old row and its versions remain.
  await f.db.rows(`insert into chat_turns(id,surface,chat_id,conversation_id,adapter,model,status) values('pturn_2','planning','pconv_1','pconv_1','claude','sonnet','completed')`);
  const superseding = await f.memory.assess({
    projectId: "p1",
    sessionId: "pturn_2",
    sessionSurface: "pm",
    assessedBy: "claude",
    summary: "",
    learnings: [{
      title: "Retry policy v2",
      statement: "Retry idempotent transient failures with exponential backoff and a bounded attempt count.",
      tags: ["retry"],
      importance: 5,
      supersedesId: id,
    }],
  });
  const newId = superseding.memories[0]!.id;
  const old = await f.memory.get("p1", id);
  assert.equal(old.status, "superseded");
  assert.equal(old.supersededById, newId);
  assert.ok(old.versions.some((version) => version.status === "superseded"));

  const active = await f.memory.search("p1", { query: "retry" });
  assert.equal(active.items.some((item) => item.id === id), false, "superseded memory is not recalled by default");
  assert.equal(active.items[0]!.id, newId);
  const all = await f.memory.search("p1", { query: "retry", status: "all" });
  assert.equal(all.items.some((item) => item.id === id), true);
});

test("the write path rejects transcripts, ticket text, repository contents and secrets atomically", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const rejected = [
    "User: please remember that retries are important.\nAssistant: I will retry.",
    "## Acceptance criteria\n- Retry transient failures\n- Bounded attempts",
    "diff --git a/src/retry.ts b/src/retry.ts\n+try { retry() }",
    "The deploy key is api_key = sk_live_ABCDEFGHIJKLMNOPQRSTUV and must be reused.",
  ];
  for (const statement of rejected) {
    await assert.rejects(
      f.memory.assess({
        projectId: "p1",
        sessionId: "pturn_1",
        sessionSurface: "pm",
        assessedBy: "claude",
        summary: "",
        learnings: [{ title: "", statement, tags: [], importance: 3 }],
      }),
      MemoryContentError,
      statement,
    );
  }
  assert.equal((await f.db.one<any>(`select count(*)::int as n from memories`))?.n, 0);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from memory_assessments`))?.n, 0);

  // One bad claim in a batch writes none of the batch.
  await assert.rejects(
    f.memory.assess({
      projectId: "p1",
      sessionId: "pturn_1",
      sessionSurface: "pm",
      assessedBy: "claude",
      summary: "",
      learnings: [learnings[0]!, { title: "", statement: "User: transcript line that cannot be stored.", tags: [], importance: 3 }],
    }),
    /Learning 2 was not stored/,
  );
  assert.equal((await f.db.one<any>(`select count(*)::int as n from memories`))?.n, 0);
});

test("bounded selection never injects the full store at realistic scale", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.exec(`
    insert into memories(id,project_id,title,statement,tags,importance,author_id,assessed_by,search_vector)
    select 'mem_seed_' || i, 'p1', 'Retry policy ' || i,
           'Retry transient failure number ' || i || ' with exponential backoff for service ' || i,
           '["retry","service"]'::jsonb, 1 + (i % 5), 'pm', 'pm',
           to_tsvector('english', 'Retry policy ' || i || ' Retry transient failure number ' || i || ' with exponential backoff for service ' || i || ' ["retry","service"]')
      from generate_series(1, 3000) i;
  `);
  const result = await f.memory.search("p1", { query: "retry backoff", limit: 20 });
  assert.equal(result.total, 3000);
  assert.equal(result.items.length, 20, "search itself is bounded");
  assert.equal(result.index.status, "ready");

  const { selection } = await f.memory.selectForTask("p1", "retry backoff service 42", "worker");
  assert.ok(selection.items.length <= 5);
  assert.ok(selection.tokenEstimate <= 600);
  assert.ok(selection.charCount <= 2400);
  assert.equal(selection.note.includes("mem_seed_1) "), false, "the full store is not in the note");
  assert.equal((selection.note.match(/mem_seed_/g) ?? []).length, selection.items.length);
  assert.match(selection.note, /## Project memory \(selected at worker start\)/);

  const pm = await f.memory.selectForTask("p1", "retry backoff service 42", "pm");
  assert.ok(pm.selection.items.length <= 5);
  assert.ok(pm.selection.tokenEstimate <= 700);
  assert.ok(pm.selection.charCount <= 2800);
});

test("the index reports building/unavailable and rebuilds from a retry", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.memory.assess({
    projectId: "p1",
    sessionId: "pturn_1",
    sessionSurface: "pm",
    assessedBy: "claude",
    summary: "",
    learnings,
  });
  await f.db.rows(`update memories set search_vector = null where project_id='p1'`);
  const building = await f.memory.indexState("p1");
  assert.equal(building.status, "building");
  assert.equal(building.pending, 1);
  assert.equal(building.embedding.status, "unavailable");

  await f.db.rows(`update memory_index_state set status='unavailable', error='torn index' where project_id='p1'`);
  const unavailable = await f.memory.indexState("p1");
  assert.equal(unavailable.status, "unavailable");
  assert.match(unavailable.error ?? "", /torn index/);

  const ready = await f.memory.rebuildNow("p1");
  assert.equal(ready.status, "ready");
  assert.equal(ready.pending, 0);
  const found = await f.memory.search("p1", { query: "retry backoff" });
  assert.equal(found.items.length, 1);
});

test("worker candidates are proposals only, linked to a live run token", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(`insert into project_tasks(id,project_id,title) values('task_1','p1','Retry work')`);
  await f.db.rows(`insert into workstreams(id,project_id,project_task_id,title,branch) values('ws_1','p1','task_1','Retry work','agent/retry')`);
  await f.db.rows(`insert into tasks(id,workstream_id,title,objective) values('t_1','ws_1','Retry work','Implement retries')`);
  await f.db.rows(`insert into runs(id,task_id,workstream_id,adapter,status) values('run_1','t_1','ws_1','claude','running')`);
  await f.db.rows(`insert into leases(id,run_id,runtime_id,epoch,expires_at,tool_token,status) values('lease_1','run_1','rt',1,now()+interval '1 hour','token_1','active')`);

  const result = await f.memory.proposeCandidate("token_1", {
    statement: "Bounded retries with jitter worked better than a fixed delay in this project.",
    evidence: "The retry suite passed only with jittered backoff.",
    tags: ["retry"],
  });
  assert.equal(result.candidate.status, "pending");
  assert.equal((await f.db.one<any>(`select count(*)::int as n from memories`))?.n, 0);
  assert.equal((await f.memory.listCandidates("p1")).length, 1);
  await assert.rejects(f.memory.proposeCandidate("wrong", { statement: "A durable claim that should not land.", evidence: "", tags: [] }), /token/);
  await assert.rejects(
    f.memory.proposeCandidate("token_1", { statement: "User: a transcript cannot become a candidate.", evidence: "", tags: [] }),
    MemoryContentError,
  );

  const assessed = await f.memory.assess({
    projectId: "p1",
    sessionId: "pturn_1",
    sessionSurface: "pm",
    assessedBy: "claude",
    summary: "Reviewed the worker's candidate",
    learnings: [{
      title: "Retry jitter",
      statement: "Bounded retries with jitter worked better than a fixed delay in this project.",
      tags: ["retry"],
      importance: 3,
      candidateId: result.candidate.id,
    }],
  });
  const candidate = (await f.memory.listCandidates("p1", "accepted"))[0]!;
  assert.equal(candidate.status, "accepted");
  assert.equal(candidate.memoryId, assessed.memories[0]!.id);
});

test("a starting-context snapshot is immutable after a correction", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const assessed = await f.memory.assess({
    projectId: "p1",
    sessionId: "pturn_1",
    sessionSurface: "pm",
    assessedBy: "claude",
    summary: "",
    learnings,
  });
  const id = assessed.memories[0]!.id;
  const { selection } = await f.memory.selectForTask("p1", "retry backoff", "worker");
  const first = await f.memory.getOrCreateInjection({
    projectId: "p1",
    subjectKind: "worker_run",
    subjectId: "run_snapshot",
    surface: "workstream",
    query: "retry backoff",
    selection,
  });
  assert.equal(first.items[0]!.id, id);

  await f.memory.correct("p1", id, {
    expectedRevision: 1,
    statement: "Retry idempotent transient failures with exponential backoff and jitter.",
    reason: "Clarify idempotency",
    retire: false,
  });
  const second = await f.memory.getOrCreateInjection({
    projectId: "p1",
    subjectKind: "worker_run",
    subjectId: "run_snapshot",
    surface: "workstream",
    query: "retry backoff",
    selection: (await f.memory.selectForTask("p1", "retry backoff", "worker")).selection,
  });
  assert.equal(second.items[0]!.statement, first.items[0]!.statement, "the snapshot does not change");
  assert.match(second.items[0]!.statement, /bounded attempt count/);
});


test("only a PM turn can assess memory, and a PM turn receives a bounded cited selection", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one')`);
  await db.rows(`insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`,[JSON.stringify({adapters:["codex"],models:["codex/default"]})]);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const memory = new MemoryService(db, store);
  const planning = new PlanningService(db, store, commands, "/tmp/autopilot-memory-tests", "http://localhost", memory);
  const conversation = await planning.create("p1");
  await planning.message(conversation.id, { text: "Remember the retry policy", requestId: "m1" });
  const lease = (await planning.lease("rt", ["codex"]))!;
  // The worker's `autopilot planning memory` refuses a verb the lease does
  // not grant, so the grant is what makes the prompt's memory tool callable.
  assert.ok(lease.chat!.toolGrants.some((grant) => grant.id === "planning.memory"), "the PM lease grants the memory tool");
  const token = lease.tools!.token;
  const result = await planning.tool(token, {
    tool: "memory",
    input: {
      operation: "assess",
      summary: "Settled retries",
      learnings: [{
        title: "Retry policy",
        statement: "Retry transient network failures with exponential backoff and a bounded attempt count.",
        tags: ["retry"],
        importance: 4,
      }],
    },
  });
  assert.equal((result as any).ok, true);
  assert.equal((await db.one<any>(`select count(*)::int as n from memories where project_id='p1'`))?.n, 1);

  // Finish the turn, then the next PM turn starts with the cited selection.
  await planning.handle("rt", {
    type: "planning.complete",
    runId: lease.runId,
    leaseId: lease.leaseId,
    epoch: lease.epoch,
    status: "completed",
    summary: "Stored the retry policy.",
  });
  await planning.message(conversation.id, { text: "What is our retry policy?", requestId: "m2" });
  const next = (await planning.lease("rt", ["codex"]))!;
  assert.match(next.task.objective, /## Project memory \(selected for this turn\)/);
  assert.match(next.task.objective, /mem_/);
  assert.match(next.task.objective, /Retry transient network failures/);

  // A breakout can search but cannot assess: the durable write path is PM-only.
  const breakout = await planning.openBreakout(conversation.id, { title: "Retry detail", problem: "Narrow the retry policy" });
  await planning.message(breakout.conversationId, { text: "Can you write memory?", requestId: "b1" });
  const breakoutLease = (await planning.lease("rt", ["codex"]))!;
  assert.ok(breakoutLease.chat!.toolGrants.some((grant) => grant.id === "planning.memory"), "a breakout can search memory");
  await assert.rejects(
    planning.tool(breakoutLease.tools!.token, {
      tool: "memory",
      input: {
        operation: "assess",
        summary: "Should not write",
        learnings: [{ title: "No", statement: "A breakout must not write durable project memory.", tags: [], importance: 3 }],
      },
    }),
    /Only a PM conversation/,
  );
});

test("recall selects the claims a natural message is about, and nothing otherwise", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.memory.assess({
    projectId: "p1",
    sessionId: "pturn_1",
    sessionSurface: "pm",
    assessedBy: "claude / sonnet",
    summary: "Settled release and retry rules",
    learnings: [
      ...learnings,
      { title: "Release day", statement: "Production releases go out on Tuesdays only, never on Fridays.", tags: ["release"], importance: 3 },
    ],
  });

  // A whole user message is the query: it never repeats a stored claim word
  // for word, so recall must not require every word to match.
  const release = await f.memory.selectForTask("p1", "Can we ship the billing change to production this Friday afternoon?", "pm");
  assert.deepEqual(release.selection.items.map((item) => item.title), ["Release day"]);
  assert.match(release.selection.note, /\(mem_[^)]+\) Production releases go out on Tuesdays/);

  const unrelated = await f.memory.selectForTask("p1", "Rename the onboarding screen title", "pm");
  assert.equal(unrelated.selection.items.length, 0, "an unrelated message recalls nothing");
  assert.match(unrelated.selection.note, /No project memory was selected/);

  const blank = await f.memory.selectForTask("p1", "", "worker");
  assert.equal(blank.selection.items.length, 0, "no query is not a reason to dump the store");

  // Forgetting a claim takes effect on the next recall; its history stays.
  const releaseId = release.selection.items[0]!.id;
  await f.memory.correct("p1", releaseId, { expectedRevision: 1, reason: "Forgotten by the user", retire: true });
  const after = await f.memory.selectForTask("p1", "Can we ship the billing change to production this Friday afternoon?", "pm");
  assert.equal(after.selection.items.length, 0, "a forgotten claim is not recalled");
  const retired = await f.memory.search("p1", { status: "retired" });
  assert.equal(retired.items[0]!.id, releaseId);

  // With claims present but none matching, the list says no match, not empty.
  const filtered = await f.memory.search("p1", { query: "onboarding" });
  assert.equal(filtered.state, "no-match");
});

test("tags keep their words and hyphens", async () => {
  const { normalizeTags } = await import("@autopilot/contracts");
  assert.deepEqual(normalizeTags({ tags: ["notes-api", " Release Day ", "#ops!", "notes-api"] }), ["notes-api", "release-day", "ops"]);
});
