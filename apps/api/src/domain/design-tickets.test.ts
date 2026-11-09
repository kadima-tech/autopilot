import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { PROJECT_TASK_STATUSES, parseCommand } from "@autopilot/contracts";
import type { Db } from "../db";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import { CommandService } from "./commands";
import {
  clearDesignTicket,
  designWorkStarted,
  ensureDesignTicket,
  findDesignTicketForFeature,
  migrateLegacyDesignReviews,
} from "./design-tickets";
import { getProjectTaskView, listProjectTaskViews } from "./project-tasks";
import { EventStore } from "./store";

async function makeDb(): Promise<{ db: Db; client: PGlite }> {
  const client = new PGlite();
  await client.waitReady;
  const db = {
    rows: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query(sql, params as any[])).rows as T[],
    one: async <T>(sql: string, params: unknown[] = []) => {
      const rows = (await client.query(sql, params as any[])).rows as T[];
      return rows[0] ?? null;
    },
    exec: async (sql: string) => {
      await client.exec(sql);
    },
    tx: async <T>(fn: (inner: Db) => Promise<T>) => fn(db as Db),
    close: async () => {},
  } as Db;
  await db.exec(SCHEMA);
  for (const migration of MIGRATIONS) await db.exec(migration);
  return { db, client };
}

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
    parseCommand({ type: "projectTask.update", payload: { taskId, ...patch } }),
  );
  assert.equal(result.ok, true, result.error);
}

async function designTicketFor(db: Db, featureId: string): Promise<any> {
  const design = await findDesignTicketForFeature(db, featureId);
  assert.ok(design, "the feature must have exactly one design ticket");
  return design;
}

test("Needs design creates exactly one linked design ticket with intent and mode", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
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

test("clearing Needs design before work starts leaves no orphan", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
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
  const { db, client } = await makeDb();
  t.after(async () => client.close());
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

test("design tickets reuse the same status columns and never start a worker", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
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
  assert.equal(after?.status, "in_progress");
  assert.equal(after?.kind, "design");
  assert.ok(PROJECT_TASK_STATUSES.includes(after?.status), "the design ticket uses an existing status");
  assert.equal((await db.rows(`select id from workstreams`)).length, 0, "a board move must not spawn a worker");
  assert.equal((await db.rows(`select id from runs`)).length, 0);

  const views = await listProjectTaskViews(db, ["proj_1"]);
  assert.equal(views.length, 2);
  assert.equal(views.find((view) => view.id === String(design.id))?.kind, "design");
});

test("start pauses at G1/G2/G3, pinning hands the spec to the linked feature, and no worker starts", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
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
  const feature = await getProjectTaskView(db, featureId);
  assert.equal(feature?.designSpec?.versionId, spec.id);
  assert.match(String(feature?.designSpec?.body), /Pin/);
  assert.equal(feature?.designSpec?.version, 1);
  assert.equal(feature?.status, "backlog", "G3 does not move the implementation ticket");

  assert.equal((await db.rows(`select id from project_tasks`)).length, 2, "no duplicate implementation ticket");
  assert.equal((await db.rows(`select id from workstreams`)).length, 0);
  assert.equal((await db.rows(`select id from runs`)).length, 0);
});

test("new-feature and iteration intents compile different brief, critique and spec artifacts", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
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
  assert.match(newSpec, /Existing patterns reused/);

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
  assert.match(iterationSpec, /Changes vs stays/);
  assert.match(iterationSpec, /40% of sessions/);
});

test("legacy project-level reviews are migrated to design tickets instead of stranded", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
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
