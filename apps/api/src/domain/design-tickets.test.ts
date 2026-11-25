import assert from "node:assert/strict";
import test from "node:test";
import { DEFAULT_DESIGN_PACK_ID, DEFAULT_PROJECT_WORKFLOW, PROJECT_TASK_STATUSES, parseCommand } from "@autopilot/contracts";
import type { Db } from "../db";
import { DESIGN_TURNS } from "./chat/turn-store";
import { CommandService } from "./commands";
import {
  clearDesignTicket,
  designWorkStarted,
  ensureDesignTicket,
  migrateLegacyDesignReviews,
  requestDesignTicket,
} from "./design-tickets";
import { findDesignTicketForFeature } from "./project-task-start";
import { getProjectTaskView, listProjectTaskViews } from "./project-tasks";
import { EventStore } from "./store";
import { DesignAgentService } from "./design-agent";
import { loadDesignReviewView } from "./design-review";
import { openMemoryDb, seedAccounts } from "../db/testing";

async function seedProject(db: Db): Promise<void> {
  await db.rows(
    `insert into projects (id, name, slug, configuration)
     values ('proj_1','Checkout','checkout','{}'::jsonb)`,
  );
  await db.rows(
    `insert into runtimes (id, name, status, token, capabilities)
     values ('rt_1','test','online','token',$1::jsonb)`,
    [
      JSON.stringify({
        adapters: ["claude"],
        models: ["claude/default"],
        harnesses: [{ id: "claude", adapter: "claude", status: "ready" }],
      }),
    ],
  );
}

function service(db: Db): CommandService {
  return new CommandService(db, new EventStore(db), {} as any, {} as any);
}

async function createFeature(
  commands: CommandService,
  extra: Record<string, unknown> = {},
): Promise<string> {
  const result = await commands.execute(
    parseCommand({
      type: "projectTask.create",
      payload: {
        projectId: "proj_1",
        title: "Checkout review surface",
        objective: "Review the checkout empty state before it ships.",
        ...extra,
      },
    }),
  );
  assert.equal(result.ok, true, result.error);
  return String((result.result as any).taskId);
}

async function updateFeature(
  commands: CommandService,
  taskId: string,
  patch: Record<string, unknown>,
): Promise<void> {
  const result = await commands.execute(
    parseCommand({ type: "projectTask.update", payload: { taskId, trigger: "status_edit", ...patch } }),
  );
  assert.equal(result.ok, true, result.error);
}

async function designTicketFor(db: Db, featureId: string): Promise<any> {
  const design = await findDesignTicketForFeature(db, featureId);
  assert.ok(design, "the feature must have exactly one design ticket");
  return design;
}

test("Needs design creates exactly one linked design ticket with intent and mode", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const commands = service(db);

  const featureId = await createFeature(commands);
  await updateFeature(commands, featureId, {
    needsDesign: true,
    designIntent: "iteration",
    designMode: "html-prototype",
  });
  const design = await designTicketFor(db, featureId);
  assert.equal(design.kind, "design");
  assert.equal(design.design_for_task_id, featureId);
  assert.equal(design.design_intent, "iteration");
  assert.equal(design.design_mode, "html-prototype");
  assert.equal(design.status, "backlog");

  const feature = await db.one<any>(`select needs_design from project_tasks where id = $1`, [featureId]);
  assert.equal(feature?.needs_design, true);
  const reviews = await db.rows<any>(
    `select * from design_reviews where project_task_id = $1`,
    [String(design.id)],
  );
  assert.equal(reviews.length, 1);
  assert.equal(reviews[0].design_for_task_id, featureId);
  assert.equal(reviews[0].intent, "iteration");
  assert.equal(reviews[0].mode, "html-prototype");
  assert.match(String(reviews[0].brief), /Current route|Components in scope/);

  // Re-applying the flag links the existing ticket instead of creating a second.
  await updateFeature(commands, featureId, { needsDesign: true, designMode: "html-prototype" });
  const again = await db.rows<any>(`select id from project_tasks where kind = 'design'`);
  assert.equal(again.length, 1);
  assert.equal((await db.rows(`select id from design_reviews`)).length, 1);

  const featureView = await getProjectTaskView(db, featureId);
  assert.equal(featureView?.kind, "feature");
  assert.equal(featureView?.needsDesign, true);
  assert.equal(featureView?.designTicket?.id, String(design.id));
  assert.equal(featureView?.designTicket?.stage, "brief");
  const designView = await getProjectTaskView(db, String(design.id));
  assert.equal(designView?.kind, "design");
  assert.equal(designView?.design?.intent, "iteration");
  assert.equal(designView?.design?.mode, "html-prototype");
  assert.equal(designView?.design?.featureTaskId, featureId);
});

test("a design request routed to Canvas creates the design ticket the Canvas view picks up", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const workflow = {
    ...DEFAULT_PROJECT_WORKFLOW,
    nodes: DEFAULT_PROJECT_WORKFLOW.nodes.filter((node) => node.id !== "design"),
    links: [
      { from: "planning", to: "canvas", trigger: "design.requested" },
      { from: "canvas", to: "engineering", trigger: "design.approved" },
    ],
  };
  await db.rows(`update projects set configuration = $2::jsonb where id = $1`, ["proj_1", JSON.stringify({ workflow })]);
  const featureId = await createFeature(service(db));
  const result = await requestDesignTicket(db, "proj_1", { featureTaskId: featureId, title: "Design: Checkout review surface" });
  assert.equal(result.ok, true, result.error);
  const design = await designTicketFor(db, featureId);
  assert.equal(design.kind, "design");
  assert.equal(String(design.id), result.designTaskId);
});

test("a feature is blocked by an unapproved design and approved designs stop blocking", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const commands = service(db);

  const featureId = await createFeature(commands, {
    needsDesign: true,
    title: "Checkout review surface",
  });
  const design = await designTicketFor(db, featureId);

  const feature = await getProjectTaskView(db, featureId);
  assert.equal(feature?.designBlock?.designTaskId, String(design.id));
  assert.equal(feature?.designBlock?.designTaskTitle, String(design.title));
  assert.equal(feature?.designBlock?.stage, "brief");
  assert.equal(feature?.designBlock?.awaitingGate, null);
  // The same derivation is on the board list payload, not just the detail read.
  const board = await listProjectTaskViews(db, ["proj_1"]);
  assert.equal(
    board.find((view) => view.id === featureId)?.designBlock?.designTaskId,
    String(design.id),
  );

  // A ticket with no design is never hidden.
  const plainId = await createFeature(commands, { title: "Plain checkout work" });
  assert.equal((await getProjectTaskView(db, plainId))?.designBlock, null);

  // The design ticket is not blocked by its own review.
  assert.equal((await getProjectTaskView(db, String(design.id)))?.designBlock, null);

  // Approval unblocks based on the review, even before a spec is attached to
  // the feature: the boundary says an approved design is shown unblocked.
  await db.rows(
    `update design_reviews set status = 'approved', stage = 'spec' where design_for_task_id = $1`,
    [featureId],
  );
  const approved = await getProjectTaskView(db, featureId);
  assert.equal(approved?.designBlock, null);
  assert.equal(approved?.designSpec, null);
});

test("clearing Needs design before work starts leaves no orphan", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const commands = service(db);
  const featureId = await createFeature(commands);
  await updateFeature(commands, featureId, { needsDesign: true });

  const design = await designTicketFor(db, featureId);
  assert.equal(await designWorkStarted(db, String(design.id)), false);

  await updateFeature(commands, featureId, { needsDesign: false });
  assert.equal((await db.rows(`select id from project_tasks where kind = 'design'`)).length, 0);
  assert.equal((await db.rows(`select id from design_reviews`)).length, 0);
  const feature = await db.one<any>(`select needs_design from project_tasks where id = $1`, [featureId]);
  assert.equal(feature?.needs_design, false);
});

test("clearing Needs design after work starts is refused instead of deleting history", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const commands = service(db);
  const featureId = await createFeature(commands);
  await updateFeature(commands, featureId, { needsDesign: true });
  const design = await designTicketFor(db, featureId);

  const started = await commands.execute(
    parseCommand({ type: "design.ticket.start", payload: { taskId: String(design.id) } }),
  );
  assert.equal(started.ok, true, started.error);
  assert.equal(await designWorkStarted(db, String(design.id)), true);

  const cleared = await clearDesignTicket(db, featureId);
  assert.equal(cleared.ok, false);
  assert.match(cleared.error ?? "", /already started/i);
  assert.equal((await db.rows(`select id from project_tasks where kind = 'design'`)).length, 1);
  assert.equal((await db.rows(`select id from design_reviews`)).length, 1);
});

test("moving a design ticket starts design and never creates engineering work", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const commands = service(db);
  const featureId = await createFeature(commands);
  await updateFeature(commands, featureId, { needsDesign: true });
  const design = await designTicketFor(db, featureId);

  const moved = await commands.execute(
    parseCommand({
      type: "projectTask.reorder",
      payload: {
        taskId: String(design.id),
        status: "in_progress",
        taskIds: [String(design.id)],
      },
    }),
  );
  assert.equal(moved.ok, true, moved.error);
  const after = await db.one<any>(`select status, kind from project_tasks where id = $1`, [String(design.id)]);
  assert.equal(after?.status, "in_review");
  assert.equal(after?.kind, "design");
  assert.ok(PROJECT_TASK_STATUSES.includes(after?.status), "the design ticket uses an existing status");
  assert.equal((await db.rows(`select id from workstreams`)).length, 0, "a board move must not create an engineering workstream");
  assert.equal((await db.rows(`select id from runs`)).length, 0);

  const views = await listProjectTaskViews(db, ["proj_1"]);
  assert.equal(views.length, 2);
  assert.equal(views.find((view) => view.id === String(design.id))?.kind, "design");
});

test("start pauses at G1/G2/G3, pinning hands the spec to the linked feature, and no worker starts", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const commands = service(db);
  const featureId = await createFeature(commands);
  await updateFeature(commands, featureId, { needsDesign: true });
  const design = await designTicketFor(db, featureId);
  const designId = String(design.id);
  const designReviewRow = await db.one<any>(
    `select id from design_reviews where project_task_id = $1`,
    [designId],
  );
  const reviewId = String(designReviewRow.id);

  const start = async () =>
    commands.execute(parseCommand({ type: "design.ticket.start", payload: { taskId: designId } }));
  const gate = async (gateId: string, versionId: string, extra: Record<string, unknown> = {}) =>
    commands.execute(
      parseCommand({
        type: "design.gate.decide",
        payload: { reviewId, gate: gateId, decision: "approved", versionId, ...extra },
      }),
    );

  const first = await start();
  assert.equal(first.ok, true, first.error);
  let review = (first.result as any).review;
  assert.equal(review.nextStage, "brief");
  assert.equal(review.awaitingGate, "g1");
  let ticket = await getProjectTaskView(db, designId);
  assert.equal(ticket?.status, "in_review", "the ticket pauses at the human gate");
  assert.equal(ticket?.design?.awaitingGate, "g1");
  let feature = await getProjectTaskView(db, featureId);
  assert.equal(feature?.designBlock?.stage, "brief");
  assert.equal(feature?.designBlock?.awaitingGate, "g1");

  const blocked = await start();
  assert.equal(blocked.ok, false);
  assert.match(blocked.error ?? "", /G1 is pending/i);

  const brief = review.stageVersions.brief[0];
  assert.equal((await gate("g1", brief.id)).ok, true);
  const critique = (await start()) as any;
  assert.equal(critique.ok, true, critique.error);
  const directions = (await start()) as any;
  assert.equal(directions.ok, true, directions.error);
  review = directions.result.review;
  assert.equal(review.awaitingGate, "g2");
  ticket = await getProjectTaskView(db, designId);
  assert.equal(ticket?.status, "in_review");

  const directionId = review.stageVersions.directions.at(-1).artifact.directions[0].id;
  const g2 = await gate("g2", review.stageVersions.directions.at(-1).id, { directionId });
  assert.equal(g2.ok, true, (g2 as any).error);
  const specRun = (await start()) as any;
  assert.equal(specRun.ok, true, specRun.error);
  review = specRun.result.review;
  assert.equal(review.awaitingGate, "g3");
  const spec = review.stageVersions.spec.at(-1);

  const g3 = await gate("g3", spec.id);
  assert.equal(g3.ok, true, (g3 as any).error);
  review = (g3.result as any).review;
  assert.equal(review.status, "handed_off");
  assert.equal(review.pinnedSpecVersionId, spec.id);
  assert.equal(review.handoffProjectTaskId, featureId);
  assert.ok(review.handoffVersionId);
  assert.ok(review.versions.some((version: any) => version.stage === "handoff"));

  ticket = await getProjectTaskView(db, designId);
  assert.equal(ticket?.status, "done", "the design ticket reaches done at G3");
  feature = await getProjectTaskView(db, featureId);
  assert.equal(feature?.designBlock, null, "approving the design unblocks the feature automatically");
  assert.equal(feature?.designSpec?.versionId, spec.id);
  assert.match(String(feature?.designSpec?.body), /Chosen design \(G2\)/);
  assert.equal(feature?.designSpec?.version, 1);
  assert.equal(feature?.status, "backlog", "G3 does not move the implementation ticket");

  assert.equal((await db.rows(`select id from project_tasks`)).length, 2, "no duplicate implementation ticket");
  assert.equal((await db.rows(`select id from workstreams`)).length, 0);
  assert.equal((await db.rows(`select id from runs`)).length, 0);
});

test("new-feature and iteration intents compile different brief, critique and spec artifacts", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const commands = service(db);

  async function runToSpec(featureId: string): Promise<any> {
    const ensured = await ensureDesignTicket(db, { featureTaskId: featureId });
    assert.equal(ensured.ok, true, ensured.error);
    const designId = String(ensured.designTaskId);
    const start = async () =>
      commands.execute(parseCommand({ type: "design.ticket.start", payload: { taskId: designId } }));
    const first = (await start()) as any;
    assert.equal(first.ok, true, first.error);
    let review = first.result.review;
    const brief = review.stageVersions.brief[0];
    await commands.execute(
      parseCommand({
        type: "design.gate.decide",
        payload: { reviewId: review.id, gate: "g1", decision: "approved", versionId: brief.id },
      }),
    );
    const critique = (await start()) as any;
    assert.equal(critique.ok, true, critique.error);
    const directions = (await start()) as any;
    assert.equal(directions.ok, true, directions.error);
    review = directions.result.review;
    const directionsVersion = review.stageVersions.directions.at(-1);
    const directionId = directionsVersion.artifact.directions[0].id;
    await commands.execute(
      parseCommand({
        type: "design.gate.decide",
        payload: {
          reviewId: review.id,
          gate: "g2",
          decision: "approved",
          versionId: directionsVersion.id,
          directionId,
        },
      }),
    );
    const spec = (await start()) as any;
    assert.equal(spec.ok, true, spec.error);
    return spec.result.review;
  }

  const newFeatureId = await createFeature(commands, {
    title: "New checkout flow",
    objective: "Give checkout a new review step.",
  });
  const newReview = await runToSpec(newFeatureId);
  const newBrief = newReview.stageVersions.brief[0].artifact.body;
  const newCritique = newReview.stageVersions.critique[0].artifact.body;
  const newSpec = newReview.stageVersions.spec[0].artifact.body;
  assert.match(newBrief, /Existing patterns to reuse/);
  assert.match(newCritique, /missing states/i);
  assert.match(newCritique, /pattern conflict/i);
  assert.doesNotMatch(newSpec, /Existing surface this changes|Stage rail|Gate bar/, "the spec describes the feature, not the design tool");

  const iterationId = await createFeature(commands, {
    title: "Checkout empty state iteration",
    objective: "Make the current empty state actionable.",
  });
  await updateFeature(commands, iterationId, {
    designIntent: "iteration",
    designContext: {
      route: "/checkout",
      components: ["CheckoutSummary", "EmptyState"],
      screens: ["empty cart", "payment error"],
      patterns: ["inline banner"],
      evidence: "40% of sessions leave the empty state without adding an item.",
    },
  });
  const iterationReview = await runToSpec(iterationId);
  const iterationBrief = iterationReview.stageVersions.brief[0].artifact.body;
  const iterationCritique = iterationReview.stageVersions.critique[0].artifact.body;
  const iterationSpec = iterationReview.stageVersions.spec[0].artifact.body;
  assert.match(iterationBrief, /Current surface and evidence/);
  assert.match(iterationBrief, /\/checkout/);
  assert.match(iterationBrief, /CheckoutSummary/);
  assert.match(iterationBrief, /40% of sessions/);
  assert.match(iterationCritique, /evidence/i);
  assert.match(iterationCritique, /regress/i);
  assert.match(iterationSpec, /Existing surface this changes/);
  assert.match(iterationSpec, /40% of sessions/);
});

test("legacy project-level reviews are migrated to design tickets instead of stranded", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_legacy','proj_1','Legacy feature','Legacy objective','backlog',0)`,
  );
  await db.rows(
    `insert into design_reviews
       (id, project_id, project_task_id, title, brief, mode, pack_id, status, stage)
     values ('dreview_legacy','proj_1','ptask_legacy','Legacy design review','# Legacy brief','annotated-spec',null,'in_progress','brief')`,
  );

  const first = await migrateLegacyDesignReviews(db);
  assert.equal(first, 1);
  const second = await migrateLegacyDesignReviews(db);
  assert.equal(second, 0, "migration is idempotent");

  const design = await designTicketFor(db, "ptask_legacy");
  const review = await db.one<any>(`select * from design_reviews where id = 'dreview_legacy'`);
  assert.equal(review?.project_task_id, String(design.id));
  assert.equal(review?.design_for_task_id, "ptask_legacy");
  const feature = await db.one<any>(`select needs_design from project_tasks where id = 'ptask_legacy'`);
  assert.equal(feature?.needs_design, true);

  // The old project-wide read route still resolves the migrated record.
  const { listDesignReviewSummaries } = await import("./design-review");
  const summaries = await listDesignReviewSummaries(db, { projectId: "proj_1" });
  assert.equal(summaries.length, 1);
  assert.equal(summaries[0]?.id, "dreview_legacy");
  assert.equal(summaries[0]?.projectTaskId, String(design.id));

  // A legacy start without a feature is now rejected with the migration path.
  const legacyStart = await service(db).execute(
    parseCommand({
      type: "design.review.start",
      payload: {
        projectId: "proj_1",
        title: "No feature",
        brief: "No ticket",
        mode: "annotated-spec",
      },
    }),
  );
  assert.equal(legacyStart.ok, false);
  assert.match(legacyStart.error ?? "", /feature-scoped/i);
});


test("queued design work locks the workflow and cannot be silently deleted", async t => {
  const { db, commands, designId, featureId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  assert.equal(await designWorkStarted(db, designId), true);
  const changed = await commands.execute(parseCommand({ type: "projectTask.update", payload: { taskId: designId, designPackId: "design-shotgun" } }));
  assert.equal(changed.ok, false); assert.match(changed.error!, /feedback in Design/);
  const cleared = await clearDesignTicket(db, featureId);
  assert.equal(cleared.ok, false);
  assert.equal((await db.rows(`select * from ${DESIGN_TURNS}`)).length, 1);
});

test("requesting changes records the decision and queues an iteration with the feedback", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  await finishDesign(agent, "brief");
  const review = (await db.one<any>(`select id from design_reviews`))!;
  const version = (await db.one<any>(`select id from design_versions`))!;
  const result = await commands.execute(parseCommand({ type: "design.gate.decide", payload: { reviewId: review.id, gate: "g1", decision: "rejected", versionId: version.id, note: "Focus on returning users first" } }));
  assert.equal(result.ok, true, result.error);
  const job = (await db.one<any>(`select request,notes from ${DESIGN_TURNS} where status='queued'`))!;
  assert.equal(job.notes, "Focus on returning users first");
  assert.match(job.request.objective, /Focus on returning users first/);
  await finishDesign(agent, "brief", "# Brief for returning users");
  assert.equal((await db.rows(`select * from design_versions`)).length, 2);
  assert.equal((await db.one<any>(`select decision from design_gate_decisions`))!.decision, "rejected");
});

test("platform restart fails in-flight design work and preserves queued work for dispatch", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  await agent.recover();
  assert.equal((await db.one<any>(`select status from ${DESIGN_TURNS}`))!.status, "queued");
  await agent.lease("rt_1", ["claude"]);
  await agent.recover();
  const job = (await db.one<any>(`select status,error from ${DESIGN_TURNS}`))!;
  assert.equal(job.status, "failed"); assert.match(job.error, /restarted/); assert.equal(agent.activeCount, 0);
});


function runtimeArtifact(stage: string, body = "# A real design output") {
  return { kind: stage, format: "markdown", title: `${stage} output`, body,
    ...(stage === "directions" ? { directions: ["surface", "workflow", "delegation", "conversation"].map(id => ({ id, name: id, summary: `Explore ${id}`, tradeoffs: ["Requires a usability test"], bestFor: "Design reviewers", impact: { reuse: [], change: [], add: [id], newPatternJustification: `No existing pattern covers ${id}.` } })) } : {}),
    ...(stage === "spec" ? { impact: { reuse: [], change: [], add: [] } } : {}) };
}

async function agentSetup(t: any, settings: Record<string, unknown> = {}) {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const commands = service(db);
  const agent = new DesignAgentService(db, new EventStore(db), ".data/test-design");
  commands.attachDesignExecution(agent.execution);
  const featureId = await createFeature(commands, { needsDesign: true, ...settings });
  const design = await designTicketFor(db, featureId);
  return { db, commands, agent, featureId, designId: String(design.id) };
}

async function finishDesign(agent: DesignAgentService, stage: string, body?: string) {
  const lease = await agent.lease("rt_1", ["claude"]);
  assert.ok(lease);
  assert.equal(lease.purpose, "design");
  assert.equal(lease.workspace?.branch, "");
  // A design run may ask for tool approvals, but holds no engineering or PM mutation tools.
  assert.deepEqual(lease.chat?.toolGrants, [], "design has no engineering or PM mutation tools");
  assert.ok(!lease.tools?.openChangeUrl && !lease.tools?.planningUrl && !lease.tools?.imageUrl, "design has no engineering or PM mutation tools");
  const request = { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch };
  await agent.handle("rt_1", { type: "design.complete", ...request, status: "completed", artifact: runtimeArtifact(stage, body) });
  return { lease, request };
}

test("In Progress queues one real design job, uses the composed default, and fences runtime writes", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  const jobs = await db.rows<any>(`select * from ${DESIGN_TURNS}`);
  assert.equal(jobs.length, 1);
  assert.equal(jobs[0].status, "queued");
  assert.match(jobs[0].request.objective, /Elephant-Goldfish/);
  assert.equal((await db.rows(`select * from design_versions`)).length, 0, "no fabricated output before runtime completion");
  assert.equal((await db.rows(`select * from workstreams`)).length, 0);
  assert.equal((await db.one<any>(`select design_pack_id from project_tasks where id=$1`, [designId]))?.design_pack_id, DEFAULT_DESIGN_PACK_ID);
  const duplicate = await commands.execute(parseCommand({ type: "design.ticket.start", payload: { taskId: designId } }));
  assert.equal(duplicate.ok, false);
  assert.equal((await db.rows(`select * from ${DESIGN_TURNS}`)).length, 1);
  const lease = await agent.lease("rt_1", ["claude"]);
  assert.ok(lease);
  const message = { type: "design.complete" as const, runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed" as const, artifact: runtimeArtifact("brief") };
  await assert.rejects(() => agent.handle("other-runtime", message), /Stale design lease/);
  await assert.rejects(() => agent.handle("rt_1", { ...message, epoch: lease.epoch + 1 }), /Stale design lease/);
  await agent.handle("rt_1", message);
  await assert.rejects(() => agent.handle("rt_1", message), /Stale design lease/);
  const version = await db.one<any>(`select * from design_versions`);
  assert.equal(version.generator, "harness-v2");
  assert.equal(version.artifact.body, "# A real design output");
  assert.equal((await db.one<any>(`select status from project_tasks where id=$1`, [designId]))?.status, "in_review");
});

test("a design turn records its agent stream as design chat rows, fenced by the lease", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  const lease = (await agent.lease("rt_1", ["claude"]))!;
  const fence = { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch };
  const event = (type: string, payload: Record<string, unknown>) => ({ type: "design.event" as const, ...fence, event: { type, payload } });
  await agent.handle("rt_1", event("agent.thinking", { text: "Reading the brief" }));
  await agent.handle("rt_1", event("tool.call", { name: "write", args: {}, output: "ok" }));
  await agent.handle("rt_1", event("run.progress", { message: "Drafting" }));
  await agent.handle("rt_1", event("agent.message", { text: "Brief written" }));
  await agent.handle("rt_1", event("session.started", { sessionId: "s" }));
  await assert.rejects(() => agent.handle("other-runtime", event("agent.message", { text: "forged" })), /Stale design lease/);

  const rows = await db.rows<any>(`select workstream_id, chat_surface, chat_id, turn_id, type from events order by seq`);
  assert.deepEqual(rows.map((row) => row.type), ["agent.thinking", "tool.call", "run.progress", "agent.message"]);
  for (const row of rows) {
    assert.deepEqual(
      { ws: row.workstream_id, surface: row.chat_surface, chat: row.chat_id, turn: row.turn_id },
      { ws: null, surface: "design", chat: lease.workstreamId, turn: lease.runId },
    );
  }
  assert.equal((await db.one<any>(`select progress from ${DESIGN_TURNS} where id=$1`, [lease.runId]))?.progress, "Drafting");
});

test("board dragging routes design to its own agent queue", async t => {
  const { db, commands, designId } = await agentSetup(t);
  const result = await commands.execute(parseCommand({ type: "projectTask.reorder", payload: { taskId: designId, status: "in_progress", taskIds: [designId] } }));
  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, true);
  assert.equal((await db.rows(`select * from ${DESIGN_TURNS}`)).length, 1);
  assert.equal((await db.rows(`select * from runs`)).length, 0);
});

test("human gates continue the agent through critique and shotgun directions; feedback preserves history", async t => {
  const { db, commands, agent, designId, featureId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  await finishDesign(agent, "brief");
  let review = await loadDesignReviewView(db, String((await db.one<any>(`select id from design_reviews`))!.id));
  assert.ok(review);
  const decide = async (gate: string, versionId: string, extra = {}) => {
    const result = await commands.execute(parseCommand({ type: "design.gate.decide", payload: { reviewId: review!.id, gate, decision: "approved", versionId, ...extra } }));
    assert.equal(result.ok, true, result.error);
  };
  await decide("g1", review.versions[0].id);
  await finishDesign(agent, "critique");
  const queued = await db.one<any>(`select request from ${DESIGN_TURNS} where status='queued'`);
  assert.match(queued.request.prompt, /Design Shotgun/);
  await finishDesign(agent, "directions");
  review = (await loadDesignReviewView(db, review.id))!;
  assert.equal(review.awaitingGate, "g2");
  const directions = review.stageVersions.directions[0];
  await decide("g2", directions.id, { directionId: "workflow" });
  await finishDesign(agent, "spec", "# First spec");
  review = (await loadDesignReviewView(db, review.id))!;
  const firstSpec = review.stageVersions.spec[0];
  const feedback = `Feedback on ${firstSpec.id}: make the output canvas larger`;
  const iteration = await commands.execute(parseCommand({ type: "design.stage.run", payload: { reviewId: review.id, stage: "spec", notes: feedback } }));
  assert.equal(iteration.ok, true, iteration.error);
  const premature = await commands.execute(parseCommand({ type: "design.gate.decide", payload: { reviewId: review.id, gate: "g3", decision: "approved", versionId: firstSpec.id } }));
  assert.equal(premature.ok, false, "cannot approve while a replacement is in flight");
  const specJob = await db.one<any>(`select request from ${DESIGN_TURNS} where status='queued'`);
  assert.match(specJob.request.objective, /make the output canvas larger/);
  assert.match(specJob.request.objective, /First spec/);
  await finishDesign(agent, "spec", "# Larger output canvas");
  review = (await loadDesignReviewView(db, review.id))!;
  assert.equal(review.stageVersions.spec.length, 2);
  assert.equal(review.stageVersions.spec[0].artifact.body, "# First spec");
  assert.equal(review.stageVersions.spec[1].notes, feedback);
  await decide("g3", review.stageVersions.spec[1].id);
  review = (await loadDesignReviewView(db, review.id))!;
  assert.equal(review.status, "handed_off");
  assert.equal(review.pinnedSpec?.artifact.body, "# Larger output canvas");
  assert.equal((await db.one<any>(`select design_spec_version_id from project_tasks where id=$1`, [featureId]))?.design_spec_version_id, review.pinnedSpecVersionId);
  assert.equal((await db.rows(`select * from workstreams`)).length, 0);
});

test("invalid agent artifacts fail visibly without substituting template output", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  const lease = (await agent.lease("rt_1", ["claude"]))!;
  await agent.handle("rt_1", { type: "design.complete", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed", artifact: runtimeArtifact("spec") });
  assert.equal((await db.rows(`select * from design_versions`)).length, 0);
  const job = await db.one<any>(`select status,error from ${DESIGN_TURNS}`);
  assert.equal(job.status, "failed");
  assert.match(job.error, /wrong stage/);
  assert.equal(agent.activeCount, 0);
  assert.equal((await db.one<any>(`select status from design_reviews`))?.status, "blocked");
});

test("a design turn that needs the reviewer completes with inline questions, and the answer reruns the stage", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  const lease = (await agent.lease("rt_1", ["claude"]))!;
  const questions = [
    { id: "tier", prompt: "Which plan tier is this for?", options: ["Free", "Pro"], assumption: "Pro" },
    { id: "who", prompt: "Who approves a production release?" },
  ];
  await agent.handle("rt_1", { type: "design.complete", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed", artifact: { questions } });
  assert.equal(agent.activeCount, 0);
  assert.equal((await db.rows(`select * from design_versions`)).length, 0);
  const job = (await db.one<any>(`select status,error from ${DESIGN_TURNS}`))!;
  assert.equal(job.status, "completed");
  assert.equal(job.error, null);
  const reviewId = String((await db.one<any>(`select id from design_reviews`))!.id);
  let review = (await loadDesignReviewView(db, reviewId))!;
  assert.equal(review.status, "in_progress");
  assert.equal(review.lastError, null);
  assert.deepEqual(review.executions?.[0]?.questions, questions);
  const asked = review.conversation?.find((entry) => entry.kind === "question");
  assert.ok(asked);
  assert.equal(asked.answered, false);
  assert.equal(asked.turnId, lease.runId);
  assert.match(asked.body, /1\. Which plan tier is this for\?\n {3}Options: Free · Pro\n {3}If unanswered: Pro\n2\. Who approves/);
  assert.equal((await db.one<any>(`select status from project_tasks where id=$1`, [designId]))?.status, "in_review");

  const answer = "Answers to your questions:\n\n1. Which plan tier is this for?\n   Pro";
  const sent = await commands.execute(parseCommand({ type: "design.message.send", payload: { reviewId, text: answer } }));
  assert.equal(sent.ok, true, sent.error);
  const rerun = (await db.one<any>(`select request from ${DESIGN_TURNS} where status='queued'`))!;
  assert.equal(rerun.request.stage, "brief");
  assert.match(rerun.request.objective, /Which plan tier is this for\?\\n {3}Pro/);
  review = (await loadDesignReviewView(db, reviewId))!;
  assert.equal(review.conversation?.find((entry) => entry.kind === "question")?.answered, true);
});

test("a design turn that ends with a reply and no artifact asks it as one question; silence fails", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  let lease = (await agent.lease("rt_1", ["claude"]))!;
  await agent.handle("rt_1", { type: "design.complete", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed", summary: "Should releases need a second approver?" });
  const reviewId = String((await db.one<any>(`select id from design_reviews`))!.id);
  const review = (await loadDesignReviewView(db, reviewId))!;
  assert.deepEqual(review.executions?.[0]?.questions, [{ id: "reply", prompt: "Should releases need a second approver?" }]);

  const sent = await commands.execute(parseCommand({ type: "design.message.send", payload: { reviewId, text: "Yes" } }));
  assert.equal(sent.ok, true, sent.error);
  lease = (await agent.lease("rt_1", ["claude"]))!;
  await agent.handle("rt_1", { type: "design.complete", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed", summary: "" });
  const job = (await db.one<any>(`select status,error from ${DESIGN_TURNS} where id=$1`, [lease.runId]))!;
  assert.equal(job.status, "failed");
  assert.match(job.error, /without writing design-artifact.json or asking a question/);
});

test("an invalid questions file fails with a readable message", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  const lease = (await agent.lease("rt_1", ["claude"]))!;
  await agent.handle("rt_1", { type: "design.complete", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed", artifact: { questions: [{ id: "q1" }] } });
  const job = (await db.one<any>(`select status,error from ${DESIGN_TURNS}`))!;
  assert.equal(job.status, "failed");
  assert.match(job.error, /questions\[0\]\.prompt is missing/);
});

test("the design methodology can be replaced before work begins", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { designPackId: "design-shotgun" });
  await updateFeature(commands, designId, { status: "in_progress" });
  await finishDesign(agent, "brief");
  const review = (await db.one<any>(`select * from design_reviews`))!;
  assert.equal(review.pack_id, "design-shotgun");
  const version = (await db.one<any>(`select * from design_versions`))!;
  assert.match(version.prompt, /Run the Brief stage/);
});

test("runtime expiry releases design capacity and rejects late artifacts", async t => {
  const { db, commands, agent, designId } = await agentSetup(t);
  await updateFeature(commands, designId, { status: "in_progress" });
  const lease = (await agent.lease("rt_1", ["claude"]))!;
  await db.rows(`update chat_turns set expires_at=now()-interval '1 second' where surface='design'`);
  assert.deepEqual(await agent.expire(), ["rt_1"]);
  assert.equal(agent.activeCount, 0);
  await assert.rejects(() => agent.handle("rt_1", { type: "design.complete", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed", artifact: runtimeArtifact("brief") }), /Stale design lease/);
  assert.equal((await db.rows(`select * from design_versions`)).length, 0);
});


test("alternative packs can use two directions and HTML specs must carry written design annotations", async t => {
  const { db, commands, agent, designId } = await agentSetup(t, { designMode: "html-prototype", designPackId: "elephant-goldfish" });
  await updateFeature(commands, designId, { status: "in_progress" });
  await finishDesign(agent, "brief");
  let review = (await loadDesignReviewView(db, String((await db.one<any>(`select id from design_reviews`))!.id)))!;
  const approve = async (gate: string, versionId: string, directionId?: string) => {
    const result = await commands.execute(parseCommand({ type: "design.gate.decide", payload: { reviewId: review.id, gate, versionId, decision: "approved", ...(directionId ? { directionId } : {}) } }));
    assert.equal(result.ok, true, result.error);
  };
  await approve("g1", review.stageVersions.brief[0].id);
  await finishDesign(agent, "critique");
  const complete = async (artifact: unknown) => {
    const lease = (await agent.lease("rt_1", ["claude"]))!;
    assert.ok(lease);
    await agent.handle("rt_1", { type: "design.complete", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed", artifact });
  };
  const directions = runtimeArtifact("directions");
  directions.directions = directions.directions!.slice(0, 2);
  await complete(directions);
  review = (await loadDesignReviewView(db, review.id))!;
  assert.equal(review.stageVersions.directions[0].artifact.directions!.length, 2);
  await approve("g2", review.stageVersions.directions[0].id, "surface");
  const html = { kind: "spec", format: "html", title: "Checkout prototype", body: "<!doctype html><h1>Checkout</h1>", impact: { reuse: [], change: [], add: [] } };
  await complete(html);
  review = (await loadDesignReviewView(db, review.id))!;
  assert.equal(review.stageVersions.spec.length, 0);
  assert.match(review.lastError!, /design-spec annotations/);
  const retry = await commands.execute(parseCommand({ type: "design.stage.run", payload: { reviewId: review.id, stage: "spec" } }));
  assert.equal(retry.ok, true, retry.error);
  await complete({ ...html, annotations: [{ id: "A1", target: "Checkout", note: "Keep the summary visible. Include loading, empty and error states. Accept when keyboard users can complete checkout." }] });
  review = (await loadDesignReviewView(db, review.id))!;
  assert.equal(review.awaitingGate, "g3");
  assert.equal(review.stageVersions.spec[0].artifact.format, "html");
  assert.equal(review.stageVersions.spec[0].artifact.annotations!.length, 1);
});
