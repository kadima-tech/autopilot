import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import type { Db } from "../db";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import { buildWorkerKickoffTask } from "./design-handoff";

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

async function seed(db: Db): Promise<void> {
  await db.rows(
    `insert into projects (id, name, slug, configuration)
     values ('proj_1','Checkout','checkout','{}'::jsonb)`,
  );
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_feature','proj_1','Implement pinned checkout review','Build the approved design.','backlog',0)`,
  );
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_plain','proj_1','Ship an unrelated fix','No design attached.','backlog',1)`,
  );
  await db.rows(
    `insert into design_reviews
       (id, project_id, design_for_task_id, title, brief, mode, status, stage, pinned_spec_version_id)
     values ('dreview_1','proj_1','ptask_feature','Checkout review spec','Review checkout.','annotated-spec','handed_off','handoff','dver_spec')`,
  );
  await db.rows(
    `insert into design_versions
       (id, review_id, stage, version, artifact, mode, harness, harness_reason, status, approved_at)
     values ('dver_spec','dreview_1','spec',2,$1::jsonb,'annotated-spec','claude','test','approved',now())`,
    [
      JSON.stringify({
        kind: "spec",
        format: "markdown",
        title: "Checkout review spec",
        body: "# Checkout spec\n\nThe approved pinned design.",
        annotations: [],
      }),
    ],
  );
  await db.rows(
    `update project_tasks
        set needs_design = true, design_spec_version_id = 'dver_spec', design_spec_review_id = 'dreview_1'
      where id = 'ptask_feature'`,
  );
}

test("a ticket with an approved pinned design gets an authoritative reference and a readable artifact", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
  await seed(db);
  const worktree = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-handoff-"));
  t.after(async () => rm(worktree, { recursive: true, force: true }));

  const input = { title: "Implement checkout", objective: "Build the approved design.", risk: "low" };
  const task = await buildWorkerKickoffTask(db, "ptask_feature", worktree, input);

  assert.equal(task.title, input.title);
  assert.equal(task.objective, input.objective, "the spec is referenced, not pasted into the objective");
  assert.ok(task.design, "the kick-off carries the design reference");
  assert.equal(task.design?.reviewId, "dreview_1");
  assert.equal(task.design?.versionId, "dver_spec");
  assert.equal(task.design?.version, 2);
  assert.equal(task.design?.mode, "annotated-spec");
  assert.equal(task.design?.format, "markdown");
  assert.equal(
    task.design?.path,
    path.join(worktree, ".autopilot", "design", "dreview_1", "dver_spec-v2.md"),
  );
  assert.equal(
    await readFile(String(task.design?.path), "utf8"),
    "# Checkout spec\n\nThe approved pinned design.",
    "the worker can read the exact pinned artifact from its worktree",
  );
});

test("a ticket without design keeps today's kick-off object unchanged", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
  await seed(db);
  const worktree = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-handoff-"));
  t.after(async () => rm(worktree, { recursive: true, force: true }));

  const input = { title: "Fix checkout", objective: "No design here.", risk: "low", attachments: [] };
  const task = await buildWorkerKickoffTask(db, "ptask_plain", worktree, input);

  assert.equal(task, input, "no design means no new fields and no rewrite");
  assert.equal(task.design, undefined);
});

test("a missing pinned artifact fails fast with the exact broken reference", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
  await seed(db);
  const worktree = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-handoff-"));
  t.after(async () => rm(worktree, { recursive: true, force: true }));
  await db.rows(`update project_tasks set design_spec_version_id = 'dver_missing' where id = 'ptask_feature'`);

  await assert.rejects(
    () => buildWorkerKickoffTask(db, "ptask_feature", worktree, { title: "x", objective: "y", risk: "low" }),
    /pinned design reference.*dver_missing.*could not be read.*Re-attach the approved pinned spec/s,
  );
});

test("a version that is not the review pin is refused instead of handing over a draft", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => client.close());
  await seed(db);
  const worktree = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-handoff-"));
  t.after(async () => rm(worktree, { recursive: true, force: true }));
  await db.rows(
    `insert into design_versions
       (id, review_id, stage, version, artifact, mode, harness, harness_reason, status)
     values ('dver_draft','dreview_1','spec',3,$1::jsonb,'annotated-spec','claude','test','draft')`,
    [JSON.stringify({ kind: "spec", format: "markdown", title: "Draft", body: "# Draft" })],
  );
  await db.rows(`update project_tasks set design_spec_version_id = 'dver_draft' where id = 'ptask_feature'`);

  await assert.rejects(
    () => buildWorkerKickoffTask(db, "ptask_feature", worktree, { title: "x", objective: "y", risk: "low" }),
    /not the review's pinned version.*dver_spec.*Refusing|Re-attach the approved pinned spec/s,
  );
});
