import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { parseCommand } from "@autopilot/contracts";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { discoveryFromRow, discoveryStartBlock, prepareDiscoveryRun } from "./discovery";
import { getProjectTaskView } from "./project-tasks";
import { project } from "./projector";
import { setForges, type RepoProvider } from "./providers";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { openMemoryDb, seedAccounts } from "../db/testing";

type Row = Record<string, any>;

/** An engineering ticket with one leased run on it, the way the agent's tool sees it. */
async function fixture(t: { after(fn: () => Promise<void>): void }, kind = "feature", metadata: Record<string, unknown> = {}) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Autopilot','autopilot')`);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, external_metadata)
     values ('ptask_1','proj_1','Move webhook delivery to the job queue','Deliver through the queue.','in_progress',0,$1,$2::jsonb)`,
    [kind, JSON.stringify(metadata)],
  );
  await db.rows(
    `insert into workstreams (id, project_id, project_task_id, title, status, branch, base_branch)
     values ('ws_1','proj_1','ptask_1','Webhooks','running','agent/webhooks','main')`,
  );
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1','ws_1','Webhooks')`);
  await db.rows(`insert into runs (id, task_id, workstream_id, status, adapter) values ('run_1','task_1','ws_1','running','claude')`);
  await db.rows(
    `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token)
     values ('lease_1','run_1','rt_1',1, now() + interval '1 hour','run-token')`,
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, new RepoManager(path.join(os.tmpdir(), "autopilot-discovery")), {} as AppUpdater);
  const record = (input: Record<string, unknown>) => commands.recordDiscoveryTool({ token: "run-token", input });
  const decide = (payload: Record<string, unknown>, actor = "Sjaak Meulen") =>
    commands.execute(parseCommand({ type: "projectTask.decideDiscovery", payload: { taskId: "ptask_1", ...payload } } as any), actor);
  const stored = async () => discoveryFromRow((await db.one<Row>(`select * from project_tasks where id = 'ptask_1'`))!);
  const projection = async () => project(await store.forWorkstream("ws_1"));
  const begin = () => prepareDiscoveryRun(db, "ptask_1", "ws_1");
  /** The agent asks for access (`autopilot investigate request`); `decline` has the user say no to it. */
  const ask = async (decline = true) => {
    const asked = await commands.investigateTool({
      token: "run-token",
      op: "request",
      body: { kind: "control-plane", scope: "Read the failed runs of this ticket" },
    });
    assert.equal(asked.ok, true, asked.error);
    const approvalId = String((asked.result as Record<string, unknown> | undefined)?.approvalId ?? "");
    if (decline && approvalId) {
      const declined = await commands.execute(
        parseCommand({ type: "approval.resolve", payload: { approvalId, decision: "denied" } } as any),
        "Sjaak Meulen",
      );
      assert.equal(declined.ok, true, declined.error);
    }
    return asked;
  };
  return { db, store, commands, record, decide, stored, projection, begin, ask };
}

const inspected = ["Webhook dispatcher", "Retry tests", "Queue configuration"];
const packages = [
  { title: "Make webhook delivery idempotent", risk: "Prevents replayed jobs from sending duplicate customer webhooks." },
  { title: "Route delivery through the queue", risk: "Isolates the cutover and gives operators a rollback path." },
];

test("an engineering run starts in discovery and tells the agent not to implement yet", async (t) => {
  const f = await fixture(t);
  assert.equal(await f.stored(), null);

  const { prompt } = await f.begin();

  assert.match(prompt, /Do not write or change code yet/);
  assert.match(prompt, /autopilot discovery record/);
  const discovery = await f.stored();
  assert.equal(discovery?.status, "discovering");
  assert.equal(discovery?.label, "Discovering");
  assert.equal(discovery?.open, false);
  assert.equal(discovery?.workstreamId, "ws_1");
  // The ticket shows it is in discovery, not implementing.
  const view = await getProjectTaskView(f.db, "ptask_1");
  assert.equal(view?.discovery?.status, "discovering");
});

test("PM, design and other non-engineering tickets get no discovery step", async (t) => {
  const f = await fixture(t, "design");

  assert.deepEqual(await f.begin(), { prompt: "", supersededWorkstreamId: null, attention: null });
  assert.equal(await f.stored(), null);
  const refused = await f.record({ recommendation: "proceed", inspected });
  assert.equal(refused.ok, false);
  assert.match(refused.error ?? "", /engineering tickets only/);
  assert.equal((await getProjectTaskView(f.db, "ptask_1"))?.discovery, null);
});

test("proceed records the findings and continues with no decision to wait for", async (t) => {
  const f = await fixture(t);
  await f.begin();

  const recorded = await f.record({
    recommendation: "proceed",
    summary: "The existing retry guard covers queue replays.",
    inspected,
    risks: ["Queue retries are bounded"],
  });

  assert.equal(recorded.ok, true, recorded.error);
  assert.match(String(recorded.result?.message), /Continue into implementation/);
  const discovery = await f.stored();
  assert.equal(discovery?.status, "proceed");
  assert.equal(discovery?.recommendation, "proceed");
  assert.deepEqual(discovery?.inspected, inspected);
  assert.deepEqual(discovery?.couldNotInspect, []);
  assert.equal(discovery?.open, false);
  // No decision is open, so nothing needs the user and delivery is not blocked.
  assert.equal((await f.projection()).attentions.length, 0);
  const events = await f.store.forWorkstream("ws_1");
  assert.ok(events.some((event) => event.type === "discovery.recorded"));
  // Recorded once.
  const again = await f.record({ recommendation: "proceed", inspected });
  assert.equal(again.ok, false);
  assert.match(again.error ?? "", /already recorded/);
});

test("proceed or split on a picture the agent could not verify is refused", async (t) => {
  const f = await fixture(t);
  await f.begin();

  const unverified = await f.record({ recommendation: "proceed", inspected, couldNotInspect: ["Staging queue configuration"] });
  assert.equal(unverified.ok, false);
  assert.match(unverified.error ?? "", /blocked/);
  const empty = await f.record({ recommendation: "proceed" });
  assert.equal(empty.ok, false);
  const oneSplit = await f.record({ recommendation: "split", inspected, packages: packages.slice(0, 1) });
  assert.equal(oneSplit.ok, false);
  assert.match(oneSplit.error ?? "", /at least two/);
  // Nothing was recorded by any refusal.
  assert.equal((await f.stored())?.status, "discovering");
  assert.equal((await f.stored())?.recommendation, null);
});

test("missing access asks the user in a needs-you state and records no recommendation", async (t) => {
  const f = await fixture(t);
  await f.begin();

  const noAccess = await f.record({ recommendation: "blocked", couldNotInspect: ["Staging queue"] });
  assert.equal(noAccess.ok, false);
  assert.match(noAccess.error ?? "", /missing access/);

  await f.ask();
  const blocked = await f.record({
    recommendation: "blocked",
    inspected: ["Webhook dispatcher"],
    couldNotInspect: ["Staging queue retry and dead-letter configuration"],
    missingAccess: "Read access to the staging queue retry and dead-letter configuration",
  });
  assert.equal(blocked.ok, true, blocked.error);
  const discovery = await f.stored();
  assert.equal(discovery?.status, "blocked");
  assert.equal(discovery?.label, "Needs you · Missing access");
  assert.equal(discovery?.open, true);
  assert.equal(discovery?.recommendation, null, "no recommendation on an unverified picture");
  assert.deepEqual(discovery?.packages, []);
  assert.match(discovery?.missingAccess ?? "", /staging queue/i);
  const attention = (await f.projection()).attentions;
  assert.equal(attention.length, 1);
  assert.match(attention[0]!.title, /needs access/);
  assert.equal((await f.projection()).status, "needs_action");

  // A human cannot decide a block: the access is the answer.
  const decided = await f.decide({ decision: "accept_risk" });
  assert.equal(decided.ok, false);
  assert.match(decided.error ?? "", /missing access/i);

  // Starting again once the access exists re-runs discovery and clears the old block.
  await f.db.rows(`insert into workstreams (id, project_id, project_task_id, title, status, branch, base_branch)
                   values ('ws_2','proj_1','ptask_1','Webhooks again','running','agent/webhooks-2','main')`);
  const next = await prepareDiscoveryRun(f.db, "ptask_1", "ws_2");
  assert.equal(next.supersededWorkstreamId, "ws_1");
  assert.equal((await f.stored())?.status, "discovering");
  assert.equal((await f.stored())?.missingAccess, null);
});

test("a split recommendation pauses everything until the user decides, and the agent cannot deliver", async (t) => {
  const f = await fixture(t);
  await f.begin();

  const recorded = await f.record({
    recommendation: "split",
    summary: "Two independent risks.",
    inspected,
    risks: ["Duplicate customer webhooks on replay", "Harder rollback during cutover"],
    packages,
  });

  assert.equal(recorded.ok, true, recorded.error);
  assert.match(String(recorded.result?.message), /Stop now/);
  const discovery = await f.stored();
  assert.equal(discovery?.status, "split_proposed");
  assert.equal(discovery?.label, "Needs you · Decide how to proceed");
  assert.equal(discovery?.open, true);
  assert.deepEqual(discovery?.packages, packages);
  // The proposal is in the conversation (with the packages and their risks) and on the ticket.
  const message = String(((await f.store.forWorkstream("ws_1")).find((e) => e.type === "discovery.recorded")?.payload as any).message);
  assert.match(message, /Make webhook delivery idempotent — removes: Prevents replayed jobs/);
  assert.match(message, /split as suggested, adjust the split, or accept the risk/);
  assert.equal((await f.projection()).status, "needs_action");
  // Nothing is delivered while the decision is open.
  const pr = await f.commands.requestChange({ token: "run-token", title: "Move webhooks" });
  assert.equal(pr.ok, false);
  assert.match(pr.error ?? "", /Discovery is open/);
  // A later run is told to do nothing either.
  const prompt = (await f.begin()).prompt;
  assert.match(prompt, /waiting on the user/);
  assert.match(prompt, /Discovery needs a decision/, "the brief names the item the workstream shows");
  assert.equal((await f.stored())?.status, "split_proposed");
});

test("the user splits as adjusted: ordinary unstarted tickets, a recorded decision, nothing implemented", async (t) => {
  const f = await fixture(t);
  await f.begin();
  await f.record({ recommendation: "split", inspected, risks: ["Duplicate delivery"], packages });
  const workstreamsBefore = Number((await f.db.one<Row>(`select count(*)::int as n from workstreams`))?.n);

  // The discovery run is still finishing: the decision waits for it rather
  // than archiving a workstream out from under a live run.
  const busy = await f.decide({ decision: "split", packages });
  assert.equal(busy.ok, false);
  assert.match(busy.error ?? "", /still finishing/);
  await f.db.rows(`update runs set status = 'completed' where id = 'run_1'`);

  const adjusted = [
    { title: "Make delivery idempotent first", risk: packages[0]!.risk },
    { title: "Cut over to the queue", risk: packages[1]!.risk },
  ];
  const decided = await f.decide({ decision: "split", packages: adjusted });

  assert.equal(decided.ok, true, decided.error);
  const discovery = await f.stored();
  assert.equal(discovery?.status, "split_recorded");
  assert.equal(discovery?.open, false);
  assert.equal(discovery?.decision?.kind, "split");
  assert.equal(discovery?.decision?.decidedBy, "Sjaak Meulen");
  assert.ok(discovery?.decision?.decidedAt);
  assert.deepEqual(discovery?.decision?.packages, adjusted);
  const created = await f.db.rows<Row>(
    `select id, title, status, kind, objective from project_tasks where id <> 'ptask_1' order by sort_order, created_at, id`,
  );
  assert.deepEqual(created.map((row) => row.title).sort(), ["Cut over to the queue", "Make delivery idempotent first"]);
  assert.ok(created.every((row) => row.status === "backlog" && row.kind === "feature"), "ordinary tickets, never started");
  assert.deepEqual([...discovery!.decision!.createdTaskIds].sort(), created.map((row) => row.id).sort());
  assert.match(String(created[0]?.objective), /Risk this package removes/);
  // No worker was started for the original or the packages.
  assert.equal(Number((await f.db.one<Row>(`select count(*)::int as n from workstreams`))?.n), workstreamsBefore);
  // The open decision is closed everywhere: attention cleared, event in the conversation,
  // and the discovery-only workstream archived so it no longer owns the ticket.
  assert.equal((await f.projection()).attentions.length, 0);
  assert.ok((await f.store.forWorkstream("ws_1")).some((event) => event.type === "discovery.decided"));
  assert.equal((await f.db.one<Row>(`select archived from workstreams where id = 'ws_1'`))?.archived, true);
  // Decided once.
  assert.equal((await f.decide({ decision: "split" })).ok, false);
});

test("the discovery decision needs two or more packages for a split and refuses invalid input", async (t) => {
  const f = await fixture(t);
  await f.begin();
  await f.record({ recommendation: "split", inspected, packages });

  assert.throws(() => parseCommand({ type: "projectTask.decideDiscovery", payload: { taskId: "ptask_1", decision: "merge" } } as any));
  assert.throws(() =>
    parseCommand({
      type: "projectTask.decideDiscovery",
      payload: { taskId: "ptask_1", decision: "split", packages: [{ title: "  ", risk: "r" }] },
    } as any),
  );
  await f.db.rows(`update runs set status = 'completed' where id = 'run_1'`);
  const one = await f.decide({ decision: "split", packages: packages.slice(0, 1) });
  assert.equal(one.ok, false);
  assert.match(one.error ?? "", /at least two/);
  assert.equal((await f.stored())?.status, "split_proposed", "a refused decision changes nothing");
});

/** A bug ticket (labelled on its tracker) whose run can hand off to a forge that takes change requests. */
async function bugFixture(t: { after(fn: () => Promise<void>): void }) {
  const f = await fixture(t, "feature", { provider: "github", labels: ["type: bug"] });
  const forge = {
    id: "testforge",
    label: "Test forge",
    matchesRemote: (host: string) => host === "forge.test",
    detect: async () => ({
      id: "testforge",
      label: "Test forge",
      available: true,
      account: null,
      host: "forge.test",
      detail: "",
      capabilities: { push: true, changeRequests: true },
    }),
  } as unknown as RepoProvider;
  setForges([forge]);
  t.after(async () => setForges([]));
  await f.db.rows(`insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_1','proj_1','app','/tmp/app','https://forge.test/acme/app.git')`);
  await f.db.rows(`update workstreams set repo_id = 'repo_1' where id = 'ws_1'`);
  const handoff = (reproduced?: string) =>
    f.commands.requestChange({ token: "run-token", title: "Fix the capture", body: "Records the checkout.", reproduced });
  return { ...f, handoff };
}

const reproduction = {
  how: "investigate",
  target: "MyApp on Mac Studio",
  command: "tail -n 3 ~/Library/Logs/MyApp/app.log",
  observed: "capture failed: no checkout recorded",
};

test("a bug ticket is told to reproduce first, and cannot recommend anything without a reproduction", async (t) => {
  const f = await bugFixture(t);
  const { prompt } = await f.begin();
  assert.match(prompt, /Reproduce it first/);
  assert.match(prompt, /does not count on its own/);
  assert.equal((await f.stored())?.bug, true);

  const guessed = await f.record({ recommendation: "proceed", inspected });
  assert.equal(guessed.ok, false);
  assert.match(guessed.error ?? "", /reproduce the failure before recommending anything/);
  const split = await f.record({ recommendation: "split", inspected, packages });
  assert.equal(split.ok, false);
  assert.equal((await f.stored())?.status, "discovering", "nothing was recorded by a refusal");
});

test("an agent that asks for access holds the run until the user answers, then continues with the answer", async (t) => {
  const f = await fixture(t);
  await f.begin();
  await f.ask();

  const asked = await f.record({
    recommendation: "blocked",
    inspected: ["Webhook dispatcher"],
    couldNotInspect: ["Staging queue configuration"],
    missingAccess: "Read access to the staging queue configuration",
  });
  assert.equal(asked.ok, true, asked.error);
  const result = asked.result as Record<string, any>;
  // The agent is told to wait, not to stop.
  assert.equal(result.decision, "pending");
  assert.match(String(result.approvalId), /^apv_/);
  assert.doesNotMatch(String(result.message), /Stop now/);

  // The user sees one thing to act on: the access request itself, which they can grant or answer.
  const attention = (await f.projection()).attentions;
  assert.equal(attention.length, 1);
  assert.equal(attention[0]!.approvalId, result.approvalId);
  assert.equal(attention[0]!.action, "approve");
  assert.match(attention[0]!.detail, /staging queue configuration/);

  // While nobody has answered, the agent keeps waiting.
  const waiting = await f.commands.discoveryAccessStatus({ token: "run-token", approvalId: result.approvalId });
  assert.equal((waiting.result as any).decision, "pending");

  // The user answers on the card; the run is still open, so the answer goes to the agent.
  const answered = await f.commands.execute(
    parseCommand({
      type: "approval.resolve",
      payload: { approvalId: result.approvalId, decision: "approved", note: "The MacBook is online again; target MyApp is approved." },
    } as any),
    "Sjaak Meulen",
  );
  assert.equal(answered.ok, true, answered.error);
  const status = await f.commands.discoveryAccessStatus({ token: "run-token", approvalId: result.approvalId });
  assert.equal((status.result as any).decision, "allow");
  assert.match(String((status.result as any).message), /The MacBook is online again/);
  assert.match(String((status.result as any).message), /record discovery again/);

  // Discovery is open again on the same run, so the agent can inspect and record its result.
  assert.equal((await f.stored())?.status, "discovering");
  assert.equal((await f.projection()).attentions.length, 0);
  const proceed = await f.record({ recommendation: "proceed", inspected: [...inspected, "Staging queue configuration"] });
  assert.equal(proceed.ok, true, proceed.error);
});

test("an access request declined by the user stops the run, and one answered after the run ended starts it again", async (t) => {
  const f = await fixture(t);
  await f.begin();
  const blocked = { recommendation: "blocked", couldNotInspect: ["Staging queue"], missingAccess: "Read access to the staging queue" };

  await f.ask();
  const first = (await f.record(blocked)).result as Record<string, any>;
  await f.commands.execute(
    parseCommand({ type: "approval.resolve", payload: { approvalId: first.approvalId, decision: "denied", note: "Not this week" } } as any),
    "Sjaak Meulen",
  );
  const declined = await f.commands.discoveryAccessStatus({ token: "run-token", approvalId: first.approvalId });
  assert.equal((declined.result as any).decision, "deny");
  assert.match(String((declined.result as any).message), /Not this week/);
  assert.match(String((declined.result as any).message), /Stop now/);
  assert.equal((await f.stored())?.status, "blocked");

  // A later run asks again, then ends before the user answers: the answer still reaches the work.
  await seedAccounts(f.db);
  await f.begin();
  await f.ask();
  const second = (await f.record(blocked)).result as Record<string, any>;
  await f.db.rows(`update runs set status = 'completed', finished_at = now() where id = 'run_1'`);
  await f.store.append("ws_1", [{ type: "run.completed", payload: { runId: "run_1", summary: "Waiting on access", images: [] } }], "worker");
  assert.equal((await f.projection()).attentions.some((item) => item.approvalId === second.approvalId), true, "still answerable");
  const late = await f.commands.execute(
    parseCommand({ type: "approval.resolve", payload: { approvalId: second.approvalId, decision: "approved", note: "Access granted" } } as any),
    "Sjaak Meulen",
  );
  assert.equal(late.ok, true, late.error);
  const message = (await f.store.forWorkstream("ws_1")).filter((event) => event.type === "user.message").at(-1);
  assert.match(String((message?.payload as any)?.text), /Access granted/);
  const queued = await f.db.one<Row>(`select count(*)::int as n from runs where workstream_id = 'ws_1' and status = 'queued'`);
  assert.equal(queued?.n, 1, "the answer starts the work again");
});

test("an agent that never asked for access cannot record a block, and is told how to ask", async (t) => {
  const f = await bugFixture(t);
  await f.begin();
  const block = {
    recommendation: "blocked",
    inspected: ["Canvas instructions"],
    couldNotInspect: ["The affected session's harness trace on Sjaak's MacBook Pro"],
    missingAccess: "Approved investigation access to the canvas conversation; the runtime rt_local is offline and no target is approved",
  };

  // "No target is approved" and "the computer is offline" are not missing access until the agent asked.
  const assumed = await f.record(block);
  assert.equal(assumed.ok, false);
  assert.match(assumed.error ?? "", /You have not asked for this access/);
  assert.match(assumed.error ?? "", /autopilot investigate request/);
  assert.match(assumed.error ?? "", /also when the computer is offline/);
  assert.match(assumed.error ?? "", /autopilot investigate propose --environment/, "an environment without a grant can be asked for too");
  assert.equal((await f.stored())?.status, "discovering", "nothing is recorded");
  assert.equal((await f.projection()).attentions.length, 0, "the user is not asked for access the agent never requested");

  // Once it asked (and the user declined), the block stands and says what was asked for.
  await f.ask();
  const blocked = await f.record(block);
  assert.equal(blocked.ok, true, blocked.error);
  const discovery = await f.stored();
  assert.deepEqual(discovery?.asked, ["Autopilot control plane · asked the user"]);
  const message = String(((await f.store.forWorkstream("ws_1")).find((e) => e.type === "discovery.recorded")?.payload as any).message);
  assert.match(message, /Asked for: Autopilot control plane/);

  // Access no request can give: the agent says why instead.
  const other = await bugFixture(t);
  await other.begin();
  const unrequestable = await other.record({
    ...block,
    missingAccess: "Read access to the vendor's private status page",
    unrequestable: "It is a third-party web page behind the vendor's own login; no investigate target or grant reaches it",
  });
  assert.equal(unrequestable.ok, true, unrequestable.error);
  assert.match((await other.stored())?.unrequestable ?? "", /third-party/);
});

test("a bug that cannot be reproduced becomes a needs-you item asking for the access", async (t) => {
  const f = await bugFixture(t);
  await f.begin();
  await f.ask();

  const blocked = await f.record({
    recommendation: "blocked",
    inspected: ["Capture code path"],
    couldNotInspect: ["MyApp's log on Sjaak's MacBook Pro"],
    missingAccess: "An approved investigation target for MyApp on Sjaak's MacBook Pro",
  });

  assert.equal(blocked.ok, true, blocked.error);
  const discovery = await f.stored();
  assert.equal(discovery?.label, "Needs you · Missing access");
  assert.equal(discovery?.reproduction, null);
  const attention = (await f.projection()).attentions;
  assert.equal(attention.length, 1);
  const message = String(((await f.store.forWorkstream("ws_1")).find((e) => e.type === "discovery.recorded")?.payload as any).message);
  assert.match(message, /could not be reproduced without that access/);
});

test("the hand-off shows the same reproduction passing, with its before and after output", async (t) => {
  const f = await bugFixture(t);
  await f.begin();
  const recorded = await f.record({ recommendation: "proceed", inspected, reproduction });
  assert.equal(recorded.ok, true, recorded.error);
  const stored = await f.stored();
  assert.deepEqual(stored?.reproduction, {
    how: "investigate",
    target: "MyApp on Mac Studio",
    command: reproduction.command,
    before: reproduction.observed,
    after: null,
    provedAt: null,
  });
  const message = String(((await f.store.forWorkstream("ws_1")).find((e) => e.type === "discovery.recorded")?.payload as any).message);
  assert.match(message, /Reproduced with an investigate run on MyApp on Mac Studio: tail -n 3/);

  // No proof, or the failure's own output again, is refused.
  const unproved = await f.handoff();
  assert.equal(unproved.ok, false);
  assert.match(unproved.error ?? "", /Run that same reproduction again/);
  const unchanged = await f.handoff(`  ${reproduction.observed}\n`);
  assert.equal(unchanged.ok, false);
  assert.match(unchanged.error ?? "", /same as when it failed/);
  assert.equal((await f.store.forWorkstream("ws_1")).filter((e) => e.type === "change.requested").length, 0);

  const proved = await f.handoff("capture ok: checkout /work/app recorded");
  assert.equal(proved.ok, true, proved.error);
  const requested = (await f.store.forWorkstream("ws_1")).find((e) => e.type === "change.requested")?.payload as any;
  const body = String(requested.body);
  assert.ok(body.startsWith("Records the checkout.\n\n## Reproduction"), body);
  assert.match(body, /Reproduced with an investigate run on MyApp on Mac Studio:/);
  assert.match(body, /\*\*Before the change\*\*\n\n```\ncapture failed: no checkout recorded\n```/);
  assert.match(body, /\*\*After the change\*\*\n\n```\ncapture ok: checkout \/work\/app recorded\n```/);
  assert.equal((await f.stored())?.reproduction?.after, "capture ok: checkout /work/app recorded");
  assert.ok((await f.stored())?.reproduction?.provedAt);
});

test("a ticket that is not a bug hands off as before", async (t) => {
  const f = await bugFixture(t);
  await f.db.rows(`update project_tasks set external_metadata = '{}'::jsonb where id = 'ptask_1'`);
  const { prompt } = await f.begin();
  assert.doesNotMatch(prompt, /Reproduce it first/);
  assert.equal((await f.record({ recommendation: "proceed", inspected })).ok, true);
  const handed = await f.handoff();
  assert.equal(handed.ok, true, handed.error);
  const requested = (await f.store.forWorkstream("ws_1")).find((e) => e.type === "change.requested")?.payload as any;
  assert.equal(requested.body, "Records the checkout.");
});

test("follow-ups handed over with the pull request are recorded and cleaned", async (t) => {
  const f = await bugFixture(t);
  await f.db.rows(`update project_tasks set external_metadata = '{}'::jsonb where id = 'ptask_1'`);
  await f.begin();
  assert.equal((await f.record({ recommendation: "proceed", inspected })).ok, true);
  const handed = await f.commands.requestChange({
    token: "run-token",
    title: "Move webhooks",
    followUps: [" Share counters ", "", "Share counters", "Document 429s"],
  });
  assert.equal(handed.ok, true, handed.error);
  const requested = (await f.store.forWorkstream("ws_1")).find((e) => e.type === "change.requested")?.payload as any;
  assert.deepEqual(requested.followUps, ["Share counters", "Document 429s"]);
});

/** The ticket's discovery as the workflow's discovery node leaves it: no run, no workstream of its own. */
async function recordFromNode(f: Awaited<ReturnType<typeof fixture>>, discovery: Record<string, unknown>) {
  await f.db.rows(`update project_tasks set discovery = $1::jsonb where id = 'ptask_1'`, [
    JSON.stringify({ inspected: [], couldNotInspect: [], risks: [], summary: "", asked: [], packages: [], workstreamId: null, updatedAt: new Date().toISOString(), ...discovery }),
  ]);
}

test("a run told that a split waits on the user shows that decision on its workstream, and deciding clears it", async (t) => {
  const f = await fixture(t);
  await recordFromNode(f, { status: "split_proposed", recommendation: "split", summary: "Two independent risks.", packages });
  assert.equal((await f.projection()).attentions.length, 0, "the node's split reached no workstream");

  const prepared = await f.begin();
  assert.match(prepared.prompt, /Discovery is open/);
  assert.match(prepared.prompt, /Discovery needs a decision/);
  assert.match(prepared.prompt, /Make webhook delivery idempotent/);
  assert.equal(prepared.attention?.status, "split_proposed");
  // What the workstream source appends with the brief.
  await f.store.append("ws_1", [{ type: "discovery.recorded", payload: { ...prepared.attention } }], "system");
  const shown = await f.projection();
  assert.equal(shown.status, "needs_action");
  assert.deepEqual(shown.attentions.map((item) => item.title), ["Discovery needs a decision"]);

  await f.db.rows(`update runs set status = 'completed' where id = 'run_1'`);
  const decided = await f.decide({ decision: "split" });
  assert.equal(decided.ok, true, decided.error);
  assert.equal((await f.projection()).attentions.length, 0, "the decision clears it on every workstream of the ticket");
});

test("discovery that needs a person is never briefed as waiting: a run re-discovers, and the person may proceed anyway", async (t) => {
  const f = await fixture(t);
  await recordFromNode(f, { status: "needs_human", summary: "Which repository should this target?", unrequestable: "Which repository should this target?" });
  assert.equal((await f.stored())?.open, true);
  assert.equal((await f.stored())?.failed, false);

  // The person proceeds anyway: there is no split to record, but the risk can be accepted.
  const split = await f.decide({ decision: "split" });
  assert.equal(split.ok, false);
  assert.match(split.error ?? "", /no split/);
  const proceeded = await f.decide({ decision: "accept_risk" });
  assert.equal(proceeded.ok, true, proceeded.error);
  assert.equal((await f.stored())?.status, "risk_accepted");
  const accepted = (await f.begin()).prompt;
  assert.match(accepted, /could not settle this ticket on its own/);
  assert.doesNotMatch(accepted, /recommended splitting/);

  // Left undecided, the next run discovers again instead of being told a decision waits.
  await recordFromNode(f, { status: "needs_human", failed: true, summary: "Claude Code is not assigned to this project." });
  const again = await f.begin();
  assert.doesNotMatch(again.prompt, /Discovery is open/);
  assert.match(again.prompt, /Discovery comes first/);
  assert.equal(again.attention, null);
  assert.equal((await f.stored())?.status, "discovering");
});

/* Options: materially different approaches wait for the user's choice */

const NO_HAND_OPS = "No database operations by hand";
const approaches = [
  {
    title: "No-op migration plus a runbook",
    changes: "Marks P3009 as applied with an empty migration and documents the fix.",
    manualSteps: ["Run `prisma migrate resolve --applied 20261101_p3009` against dev", "Re-run the deploy pipeline"],
    repositories: ["iam-service"],
    size: "small",
    violates: [NO_HAND_OPS],
  },
  {
    title: "Resolve mode in the migration runner",
    changes: "Adds a resolve mode the deploy runs before migrating, so a failed migration is settled automatically.",
    repositories: ["iam-service", "migration-runner", "deploy-config"],
    size: "medium",
    risk: "Touches the shared migration runner used by every service.",
  },
];
const brief = `Fix the P3009 deploy block.\n\n## Constraints you stated\n\nThe user stated these. They hold for every approach; an approach that breaks one is the user's call, never yours.\n\n- "${NO_HAND_OPS}"`;

test("materially different approaches are recorded as options, and the run waits on the user's choice in the workstream", async (t) => {
  const f = await fixture(t);
  const { prompt } = await prepareDiscoveryRun(f.db, "ptask_1", "ws_1", brief);
  // The run is told about options and about the constraint it marks them against.
  assert.match(prompt, /`options`: there are materially different ways/);
  assert.match(prompt, /A single clear approach is `proceed`/);
  assert.ok(prompt.includes(`- "${NO_HAND_OPS}"`), prompt);
  assert.deepEqual((await f.stored())?.constraints, [NO_HAND_OPS]);

  const recorded = await f.record({ recommendation: "options", summary: "P3009 blocks deploys.", inspected, options: approaches });
  assert.equal(recorded.ok, true, recorded.error);
  const result = recorded.result as Record<string, any>;
  assert.equal(result.status, "options_proposed");
  assert.equal(result.decision, "pending", "the agent waits instead of stopping");
  assert.match(String(result.message), /autopilot discovery wait apv_/);

  const discovery = await f.stored();
  assert.equal(discovery?.open, true);
  assert.equal(discovery?.label, "Needs you · Choose an approach");
  assert.deepEqual(discovery?.options[0]?.violates, [NO_HAND_OPS]);
  assert.deepEqual(discovery?.options[1]?.manualSteps, []);

  // One needs-you item: the choice itself, carrying every option inline.
  const attentions = (await f.projection()).attentions;
  assert.equal(attentions.length, 1);
  assert.equal(attentions[0]!.approvalId, result.approvalId);
  const approval = await f.db.one<Row>(`select action, scope from approvals where id = $1`, [result.approvalId]);
  assert.equal(approval?.action, "discovery_choice");
  assert.equal(approval?.scope.options.length, 2);
  assert.deepEqual(approval?.scope.constraints, [NO_HAND_OPS]);

  // The conversation says what each option leaves by hand, and which breaks the constraint.
  const said = (await f.store.forWorkstream("ws_1")).find((event) => event.type === "discovery.recorded");
  const message = String((said?.payload as any)?.message);
  assert.match(message, /You would still do by hand: Run `prisma migrate resolve/);
  assert.match(message, /No manual steps/);
  assert.match(message, /Breaks your constraint: "No database operations by hand"/);
  assert.match(message, /Repositories: iam-service, migration-runner, deploy-config/);

  // Nobody has chosen yet: the agent keeps waiting, and a worker may not start a second run on it.
  const waiting = await f.commands.discoveryAccessStatus({ token: "run-token", approvalId: result.approvalId });
  assert.equal((waiting.result as any).decision, "pending");
  assert.match(String((waiting.result as any).message), /Nobody has chosen/);
  const pr = await f.commands.requestChange({ token: "run-token", title: "Fix" });
  assert.equal(pr.ok, false, "nothing is delivered while the choice is open");
  assert.match(pr.error ?? "", /Choose an approach/);

  // The user chooses option 2 on the card; the run is open, so the choice goes to the agent.
  const chose = await f.commands.execute(
    parseCommand({ type: "approval.resolve", payload: { approvalId: result.approvalId, decision: "approved", option: 2 } } as any),
    "Sjaak Meulen",
  );
  assert.equal(chose.ok, true, chose.error);
  const status = await f.commands.discoveryAccessStatus({ token: "run-token", approvalId: result.approvalId });
  assert.equal((status.result as any).decision, "allow");
  assert.match(String((status.result as any).message), /The user chose option 2:\n2\. Resolve mode in the migration runner/);
  assert.match(String((status.result as any).message), /Implement this approach/);

  const chosen = await f.stored();
  assert.equal(chosen?.status, "option_chosen");
  assert.equal(chosen?.open, false);
  assert.equal(chosen?.choice?.option, 2);
  assert.equal(chosen?.choice?.decidedBy, "Sjaak Meulen");
  assert.equal((await f.projection()).attentions.length, 0);
  // Discovery is settled: the agent does not record it again.
  assert.equal((await f.record({ recommendation: "proceed", inspected })).ok, false);
});

test("options need two approaches, and a constraint an option breaks must be one the user stated", async (t) => {
  const f = await fixture(t);
  await prepareDiscoveryRun(f.db, "ptask_1", "ws_1", brief);

  const one = await f.record({ recommendation: "options", inspected, options: [approaches[1]] });
  assert.equal(one.ok, false);
  assert.match(one.error ?? "", /record proceed/);
  const invented = await f.record({
    recommendation: "options",
    inspected,
    options: [{ ...approaches[0], violates: ["No downtime"] }, approaches[1]],
  });
  assert.equal(invented.ok, false);
  assert.match(invented.error ?? "", /not one of the user's constraints.*"No database operations by hand"/);
  const unverified = await f.record({ recommendation: "options", inspected, couldNotInspect: ["Dev database"], options: approaches });
  assert.equal(unverified.ok, false, "options are never offered on an unverified picture");
  // Quoting the constraint with different case still names the one the user stated.
  const quoted = await f.record({
    recommendation: "options",
    inspected,
    options: [{ ...approaches[0], violates: ["no database operations by hand"] }, approaches[1]],
  });
  assert.equal(quoted.ok, true, quoted.error);
  assert.deepEqual((await f.stored())?.options[0]?.violates, [NO_HAND_OPS]);
});

test("the user writes their own approach; a choice made after the run ended continues the work on it", async (t) => {
  const f = await fixture(t);
  await seedAccounts(f.db);
  await prepareDiscoveryRun(f.db, "ptask_1", "ws_1", brief);
  const result = (await f.record({ recommendation: "options", inspected, options: approaches })).result as Record<string, any>;
  // Starting the ticket again while the choice is open is refused with where to choose.
  const row = await f.db.one<Row>(`select * from project_tasks where id = 'ptask_1'`);
  assert.match(discoveryStartBlock(row!) ?? "", /waiting for your choice\. Choose one on the ticket/);

  await f.db.rows(`update runs set status = 'completed', finished_at = now() where id = 'run_1'`);
  await f.store.append("ws_1", [{ type: "run.completed", payload: { runId: "run_1", summary: "Waiting on a choice", images: [] } }], "worker");
  assert.equal((await f.projection()).attentions.some((item) => item.approvalId === result.approvalId), true, "still choosable");

  // An option that does not exist, or a choice with nothing chosen, is refused.
  for (const payload of [{ option: 3 }, {}]) {
    const refused = await f.commands.execute(
      parseCommand({ type: "approval.resolve", payload: { approvalId: result.approvalId, decision: "approved", ...payload } } as any),
      "Sjaak Meulen",
    );
    assert.equal(refused.ok, false, JSON.stringify(payload));
  }
  const own = await f.commands.execute(
    parseCommand({
      type: "approval.resolve",
      payload: { approvalId: result.approvalId, decision: "approved", note: "Add the resolve step to the deploy job only, behind a flag." },
    } as any),
    "Sjaak Meulen",
  );
  assert.equal(own.ok, true, own.error);
  const chosen = await f.stored();
  assert.equal(chosen?.choice?.option, null);
  assert.equal(chosen?.choice?.title, "Your own approach");

  const message = (await f.store.forWorkstream("ws_1")).filter((event) => event.type === "user.message").at(-1);
  assert.match(String((message?.payload as any)?.text), /wrote their own approach:\nAdd the resolve step/);
  assert.match(String((message?.payload as any)?.text), /constraints still hold: "No database operations by hand"/);
  const queued = await f.db.one<Row>(`select count(*)::int as n from runs where workstream_id = 'ws_1' and status = 'queued'`);
  assert.equal(queued?.n, 1, "the choice starts the work again");

  // The next run is briefed with the choice, not sent back into discovery.
  const { prompt } = await f.begin();
  assert.match(prompt, /## Discovery is done/);
  assert.match(prompt, /Add the resolve step to the deploy job only/);
  assert.equal((await f.stored())?.status, "option_chosen");
});

test("choosing on the ticket page reaches the run waiting on the choice, as the workstream's card does", async (t) => {
  const f = await fixture(t);
  await prepareDiscoveryRun(f.db, "ptask_1", "ws_1", brief);
  const result = (await f.record({ recommendation: "options", summary: "P3009 blocks deploys.", inspected, options: approaches })).result as Record<string, any>;

  // The ticket view lists every option in the card's own words.
  const view = await getProjectTaskView(f.db, "ptask_1");
  assert.equal(view?.discovery?.optionCards.length, 2);
  assert.equal(view?.discovery?.optionCards[1]?.manual, "No manual steps: nothing is left for a person to do by hand.");
  assert.equal(view?.discovery?.choiceLine, null);

  const chose = await f.commands.execute(
    parseCommand({ type: "projectTask.chooseDiscoveryOption", payload: { taskId: "ptask_1", option: 2 } } as any),
    "Sjaak Meulen",
  );
  assert.equal(chose.ok, true, chose.error);
  // The waiting run hears it through its own approval, as from the workstream.
  const status = await f.commands.discoveryAccessStatus({ token: "run-token", approvalId: result.approvalId });
  assert.equal((status.result as any).decision, "allow");
  assert.match(String((status.result as any).message), /The user chose option 2:\n2\. Resolve mode in the migration runner/);
  assert.equal((await f.projection()).attentions.length, 0);
  const after = await getProjectTaskView(f.db, "ptask_1");
  assert.equal(after?.discovery?.status, "option_chosen");
  assert.equal(after?.discovery?.choiceLine, "2. Resolve mode in the migration runner");

  // A choice is made once.
  const again = await f.commands.execute(
    parseCommand({ type: "projectTask.chooseDiscoveryOption", payload: { taskId: "ptask_1", option: 1 } } as any),
    "Sjaak Meulen",
  );
  assert.equal(again.ok, false);
});

test("options from the separate Discovery step wait on the ticket, and the choice starts engineering with that approach", async (t) => {
  const f = await fixture(t);
  await seedAccounts(f.db);
  // The Discovery step recorded the options on the ticket; no run waits on them.
  await f.db.rows(`delete from runs`);
  await f.db.rows(`update workstreams set archived = true`);
  await f.db.rows(`update project_tasks set status = 'planned', discovery = $1::jsonb where id = 'ptask_1'`, [
    JSON.stringify({ status: "options_proposed", summary: "P3009 blocks deploys.", inspected, recommendation: "options", options: approaches, constraints: [], workstreamId: null }),
  ]);
  const row = await f.db.one<Row>(`select * from project_tasks where id = 'ptask_1'`);
  assert.match(discoveryStartBlock(row!) ?? "", /Choose one on the ticket/);

  const refused = await f.commands.execute(
    parseCommand({ type: "projectTask.chooseDiscoveryOption", payload: { taskId: "ptask_1" } } as any),
    "Sjaak Meulen",
  );
  assert.equal(refused.ok, false, "nothing chosen is refused");
  const chose = await f.commands.execute(
    parseCommand({ type: "projectTask.chooseDiscoveryOption", payload: { taskId: "ptask_1", option: 1, text: "Only on staging first." } } as any),
    "Sjaak Meulen",
  );
  assert.equal(chose.ok, true, chose.error);
  const chosen = await f.stored();
  assert.equal(chosen?.status, "option_chosen");
  assert.equal(chosen?.choice?.option, 1);
  assert.equal(chosen?.choice?.text, "Only on staging first.");
  // The start went to engineering, and its run is briefed with the chosen approach.
  assert.equal((await f.db.one<Row>(`select status from project_tasks where id = 'ptask_1'`))?.status, "in_progress");
  const { prompt } = await prepareDiscoveryRun(f.db, "ptask_1", "ws_next");
  assert.match(prompt, /The user chose option 1:\n1\. /);
  assert.match(prompt, /The user added: Only on staging first\./);
});
