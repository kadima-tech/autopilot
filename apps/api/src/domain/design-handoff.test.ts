import assert from "node:assert/strict";
import { mkdtemp, readFile, readdir, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { Db } from "../db";
import { buildWorkerKickoffTask, pinnedSpecMarker } from "./design-handoff";
import { openMemoryDb } from "../db/testing";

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
  const db = await openMemoryDb();
  t.after(async () => db.close());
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

test("without a worktree on the control plane the pinned design travels inline and nothing is written", async (t) => {
  const db = await openMemoryDb();
  t.after(async () => db.close());
  await seed(db);
  const before = process.cwd();
  const elsewhere = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-inline-"));
  process.chdir(elsewhere);
  t.after(async () => {
    process.chdir(before);
    await rm(elsewhere, { recursive: true, force: true });
  });

  const task = await buildWorkerKickoffTask(db, "ptask_feature", null, { objective: "Build it." }, { includeBody: true });
  const relative = path.join(".autopilot", "design", "dreview_1", "dver_spec-v2.md");
  assert.equal(task.design?.relativePath, relative);
  assert.equal(task.design?.path, relative, "the worker replaces it with the path in its own checkout");
  assert.equal(task.design?.body, "# Checkout spec\n\nThe approved pinned design.");
  assert.deepEqual(await readdir(elsewhere), []);

  await assert.rejects(buildWorkerKickoffTask(db, "ptask_feature", null, { objective: "Build it." }), /has no worktree to materialise the artifact in/);
});

test("a ticket without design keeps today's kick-off object unchanged", async (t) => {
  const db = await openMemoryDb();
  t.after(async () => db.close());
  await seed(db);
  const worktree = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-handoff-"));
  t.after(async () => rm(worktree, { recursive: true, force: true }));

  const input = { title: "Fix checkout", objective: "No design here.", risk: "low", attachments: [] };
  const task = await buildWorkerKickoffTask(db, "ptask_plain", worktree, input);

  assert.equal(task, input, "no design means no new fields and no rewrite");
  assert.equal(task.design, undefined);
});

test("a missing pinned artifact fails fast with the exact broken reference", async (t) => {
  const db = await openMemoryDb();
  t.after(async () => db.close());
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
  const db = await openMemoryDb();
  t.after(async () => db.close());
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

test("a ticket that kept only the marker in its text still resolves its pinned design", async (t) => {
  const db = await openMemoryDb();
  t.after(async () => db.close());
  await seed(db);
  const worktree = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-handoff-"));
  t.after(async () => rm(worktree, { recursive: true, force: true }));
  await db.rows(
    `update project_tasks set objective = $1 where id = 'ptask_plain'`,
    [`Synced from a tracker.\n\n${pinnedSpecMarker("dreview_1", "dver_spec")}`],
  );

  const task = await buildWorkerKickoffTask(db, "ptask_plain", worktree, { objective: "Build it." });
  assert.equal(task.design?.versionId, "dver_spec");

  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_2','Other','other','{}'::jsonb)`);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_other','proj_2','Elsewhere',$1,'backlog',0)`,
    [pinnedSpecMarker("dreview_1", "dver_spec")],
  );
  const foreign = await buildWorkerKickoffTask(db, "ptask_other", worktree, { objective: "Build it." });
  assert.equal(foreign.design, undefined, "a marker naming another project's review is ignored");
});

test("a written spec travels with the visual mock of the option the reviewer chose", async (t) => {
  const db = await openMemoryDb();
  t.after(async () => db.close());
  await seed(db);
  const worktree = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-handoff-"));
  t.after(async () => rm(worktree, { recursive: true, force: true }));
  const directions = (html: string) =>
    JSON.stringify({
      kind: "directions",
      format: "markdown",
      title: "Designs",
      body: "",
      options: [
        { id: "opt_a", name: "A", summary: "Not chosen", html: "<p>other</p>" },
        { id: "opt_b", name: "B", summary: "Chosen", html },
      ],
    });
  await db.rows(
    `insert into design_versions (id, review_id, stage, version, artifact, mode, harness, harness_reason, status)
     values ('dver_dir1','dreview_1','directions',1,$1::jsonb,'annotated-spec','claude','test','approved'),
            ('dver_dir2','dreview_1','directions',2,$2::jsonb,'annotated-spec','claude','test','draft')`,
    [directions("<button>Voice</button>"), directions("<p>a later redraw</p>")],
  );
  await db.rows(`update design_versions set artifact = artifact || $1::jsonb where id = 'dver_spec'`, [
    JSON.stringify({ meta: { optionId: "opt_b", directionId: "opt_b", iteration: 1 } }),
  ]);

  const task = await buildWorkerKickoffTask(db, "ptask_feature", worktree, { objective: "Build it." }, { includeBody: true });

  const mock = task.design?.mock;
  const relative = path.join(".autopilot", "design", "dreview_1", "dver_spec-v2-mock.html");
  assert.equal(mock?.path, path.join(worktree, relative));
  assert.equal(
    await readFile(String(mock?.path), "utf8"),
    "<button>Voice</button>",
    "the version the spec was compiled from, not a later redraw",
  );
  assert.equal(mock?.relativePath, relative);
  assert.equal(mock?.body, "<button>Voice</button>");
});
