import assert from "node:assert/strict";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { configureAttachmentStore } from "./attachments";
import test from "node:test";
import { DESIGN_MODE_DEFINITIONS, DESIGN_SKILL_PACKS } from "@autopilot/contracts";
import type { AppUpdater } from "./app-update";
import type { Db } from "../db";
import { CommandService } from "./commands";
import { DesignChatHandler } from "./chat/handlers/design";
import { DesignAgentService } from "./design-agent";
import { loadDesignReviewView, listDesignReviewSummaries, runDesignStage } from "./design-review";
import { EventStore } from "./store";
import { configureAccount, openMemoryDb, seedAccounts } from "../db/testing";
import { fakeRepos } from "./testing";

type Row = Record<string, any>;

function service(db: Db): CommandService {
  return new CommandService(db, new EventStore(db), fakeRepos(), {} as AppUpdater);
}

async function seed(
  db: Db,
  options: {
    configuration?: Record<string, unknown>;
    adapters?: string[];
    withTask?: boolean;
  } = {},
): Promise<void> {
  await db.rows(
    `insert into projects (id, name, slug, configuration)
     values ('proj_1','Checkout','checkout',$1::jsonb)`,
    [JSON.stringify(options.configuration ?? {})],
  );
  if (options.withTask) {
    await db.rows(
      `insert into project_tasks (id, project_id, title, objective, status, sort_order)
       values ('ptask_source','proj_1','Review the checkout empty state','Users need clearer next steps','backlog',0)`,
    );
  }
  const adapters = options.adapters ?? ["claude"];
  if (adapters.length > 0) {
    await db.rows(
      `insert into runtimes (id, name, status, token, capabilities)
       values ('rt_1','test','online','token',$1::jsonb)`,
      [
        JSON.stringify({
          adapters,
          models: adapters.map((adapter) => `${adapter}/default`),
          harnesses: adapters
            .filter((adapter) => adapter !== "scripted")
            .map((adapter) => ({ id: adapter, adapter, status: "ready" })),
        }),
      ],
    );
  }
}

async function start(
  commands: CommandService,
  extra: Record<string, unknown> = {},
): Promise<Awaited<ReturnType<CommandService["execute"]>>> {
  return commands.execute({
    type: "design.review.start",
    payload: {
      projectId: "proj_1",
      projectTaskId: "ptask_source",
      title: "Design the checkout review surface",
      brief: [
        "# Checkout review",
        "",
        "## Problem",
        "The checkout has no shared place to review a proposed design before implementation.",
        "",
        "## Success criteria",
        "- A reviewer can approve a brief, choose a direction and pin a spec.",
        "",
        "## Non-goals",
        "- No multi-reviewer approvals.",
      ].join("\n"),
      mode: "annotated-spec",
      ...extra,
    },
  } as any);
}

async function run(
  commands: CommandService,
  reviewId: string,
  stage: string,
  extra: Record<string, unknown> = {},
): Promise<Awaited<ReturnType<CommandService["execute"]>>> {
  return commands.execute({
    type: "design.stage.run",
    payload: { reviewId, stage, notes: "", ...extra },
  } as any);
}

async function gate(
  commands: CommandService,
  reviewId: string,
  gateId: string,
  versionId: string,
  extra: Record<string, unknown> = {},
): Promise<Awaited<ReturnType<CommandService["execute"]>>> {
  return commands.execute({
    type: "design.gate.decide",
    payload: { reviewId, gate: gateId, decision: "approved", versionId, note: "", ...extra },
  } as any);
}

function versionOf(result: Awaited<ReturnType<CommandService["execute"]>>): any {
  assert.equal(result.ok, true, result.error);
  return (result.result as any)?.version;
}

function reviewOf(result: Awaited<ReturnType<CommandService["execute"]>>): any {
  assert.equal(result.ok, true, result.error);
  return (result.result as any)?.review;
}

/** Start a review and take it through G1/G2 to a draft spec. */
async function advanceToSpec(db: Db, commands: CommandService) {
  const started = await start(commands);
  const reviewId = String(reviewOf(started).id);
  const brief = versionOf(await run(commands, reviewId, "brief"));
  reviewOf(await gate(commands, reviewId, "g1", brief.id));
  versionOf(await run(commands, reviewId, "critique"));
  const directions = versionOf(await run(commands, reviewId, "directions"));
  const directionId = directions.artifact.directions[0].id as string;
  reviewOf(await gate(commands, reviewId, "g2", directions.id, { directionId }));
  const spec = versionOf(await run(commands, reviewId, "spec"));
  return { reviewId, brief, directions, directionId, spec };
}

test("the three human gates enforce stage order and hand off exactly one ticket", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const started = await start(commands);
  const review = reviewOf(started);
  assert.notEqual(review.projectTaskId, "ptask_source", "the review belongs to the design ticket");
  assert.equal(review.designForTaskId, "ptask_source");
  const designTicket = await db.one<any>(`select kind, design_for_task_id, status from project_tasks where id = $1`, [
    review.projectTaskId,
  ]);
  assert.equal(designTicket?.kind, "design");
  assert.equal(designTicket?.design_for_task_id, "ptask_source");
  const featureTicket = await db.one<any>(`select needs_design from project_tasks where id = 'ptask_source'`);
  assert.equal(featureTicket?.needs_design, true);
  assert.equal(review.status, "in_progress");
  assert.equal(review.stage, "brief");
  assert.equal(review.awaitingGate, null);

  const g2Early = await gate(commands, review.id, "g2", "missing");
  assert.equal(g2Early.ok, false);
  assert.match(g2Early.error ?? "", /G2 is not the pending gate/);

  const brief = versionOf(await run(commands, review.id, "brief"));
  assert.equal(brief.stage, "brief");
  assert.equal(brief.version, 1);
  assert.equal(brief.status, "draft");
  assert.equal(reviewOf(await gate(commands, review.id, "g1", brief.id)).stage, "critique");

  const g1Again = await gate(commands, review.id, "g1", brief.id);
  assert.equal(g1Again.ok, false);

  versionOf(await run(commands, review.id, "critique"));
  const directions = versionOf(await run(commands, review.id, "directions"));
  const rerunCritique = await run(commands, review.id, "critique");
  assert.equal(rerunCritique.ok, true, "Critique can be re-run before G2");

  const noChoice = await gate(commands, review.id, "g2", directions.id);
  assert.equal(noChoice.ok, false);
  assert.match(noChoice.error ?? "", /requires choosing one direction/);

  const directionId = directions.artifact.directions[0].id as string;
  const g2 = reviewOf(await gate(commands, review.id, "g2", directions.id, { directionId }));
  assert.equal(g2.stage, "spec");
  assert.equal(g2.chosenDirectionId, directionId);

  const spec = versionOf(await run(commands, review.id, "spec"));
  assert.equal(spec.artifact.format, "markdown");
  const g3 = reviewOf(await gate(commands, review.id, "g3", spec.id));
  assert.equal(g3.status, "handed_off", "G3 pins the spec and hands off in one approval");
  assert.equal(g3.pinnedSpecVersionId, spec.id);
  assert.equal(g3.handoffProjectTaskId, "ptask_source", "the linked feature is the implementation ticket");
  assert.match(g3.pinnedSpec.artifact.body, /Chosen design \(G2\)/);
  assert.ok(g3.handoffVersionId);
  const handoffVersion = g3.versions.find((version: any) => version.stage === "handoff");
  assert.equal(handoffVersion.artifact.meta.pinnedSpecVersionId, spec.id);

  const again = await run(commands, review.id, "handoff");
  assert.equal(again.ok, false);
  assert.match(again.error ?? "", /already been handed off|handed off/i);

  const ticketRows = await db.rows(`select id, status, title, objective, kind, design_spec_version_id from project_tasks order by created_at asc`);
  assert.equal(ticketRows.length, 2, "no duplicate implementation ticket is created");
  const source = ticketRows.find((row: any) => row.id === "ptask_source");
  assert.equal(source?.status, "backlog", "the design approval does not move the feature ticket");
  assert.equal(source?.kind, "feature");
  assert.equal(source?.design_spec_version_id, spec.id);
  assert.match(String(source?.objective), /Pinned design spec/);
  const designRow = ticketRows.find((row: any) => row.kind === "design");
  assert.equal(designRow?.status, "done", "the design ticket reaches done");

  const workstreams = await db.rows(`select id from workstreams`);
  const runs = await db.rows(`select id from runs`);
  assert.equal(workstreams.length, 0, "handoff must not start a worker");
  assert.equal(runs.length, 0, "handoff must not start a worker");

  const approved = g3.gates.filter((entry: any) => entry.decision === "approved");
  assert.deepEqual(
    approved.map((entry: any) => entry.gate).sort(),
    ["g1", "g2", "g3"],
  );
});

test("a Spec rerun after G3 cannot move the pinned spec", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const { reviewId, spec } = await advanceToSpec(db, commands);
  const pinned = reviewOf(await gate(commands, reviewId, "g3", spec.id));
  assert.equal(pinned.pinnedSpecVersionId, spec.id);
  assert.equal(pinned.status, "handed_off");

  const rerun = await run(commands, reviewId, "spec");
  assert.equal(rerun.ok, false, "a handed-off review cannot produce a new draft");
  assert.match(rerun.error ?? "", /handed off/i);

  const after = await loadDesignReviewView(db, reviewId);
  assert.equal(after?.pinnedSpecVersionId, spec.id);
  assert.equal(after?.pinnedSpec?.version, 1);
  assert.equal(after?.pinnedSpec?.artifact.body, spec.artifact.body, "the approved artifact must not be edited");
  assert.equal(after?.stageVersions.spec.length, 1, "no new draft was inserted");

  const handoffVersion = after?.versions.find((version) => version.stage === "handoff");
  assert.equal(handoffVersion?.artifact.meta?.pinnedSpecVersionId, spec.id);
  const ticket = await db.one<any>(`select objective from project_tasks where id = 'ptask_source'`);
  assert.match(String(ticket?.objective), /version 1/);
});

test("modes and harnesses are offered only when a ready, allowed harness qualifies", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { adapters: [], withTask: true });
  const commands = service(db);

  const noHarness = await start(commands);
  assert.equal(noHarness.ok, false);
  assert.match(noHarness.error ?? "", /No harness is detected|Cannot start/);
  assert.equal((await db.rows(`select id from design_reviews`)).length, 0);

  const image = await start(commands, { mode: "generated-image" });
  assert.equal(image.ok, false);
  assert.match(image.error ?? "", /images|generated/i);
  assert.equal((await db.rows(`select id from design_reviews`)).length, 0);

  await db.rows(
    `insert into runtimes (id, name, status, token, capabilities)
     values ('rt_2','test-2','online','token',$1::jsonb)`,
    [
      JSON.stringify({
        adapters: ["claude", "codex"],
        models: ["claude/default", "codex/default"],
        harnesses: [
          { id: "claude", adapter: "claude", status: "ready" },
          { id: "codex", adapter: "codex", status: "ready" },
        ],
      }),
    ],
  );
  await db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [
    JSON.stringify({ allowedHarnesses: ["claude", "codex"], defaultHarness: "codex" }),
  ]);

  const { loadDesignCapabilities } = await import("./design-review");
  const capabilities = await loadDesignCapabilities(db, "proj_1");
  assert.equal(capabilities.modes.find((mode) => mode.id === "annotated-spec")?.available, true);
  assert.equal(capabilities.modes.find((mode) => mode.id === "html-prototype")?.available, true);
  const imageMode = capabilities.modes.find((mode) => mode.id === "generated-image");
  assert.equal(imageMode?.available, false);
  assert.match(imageMode?.reason ?? "", /No configured harness can generate images/);
  assert.deepEqual(
    capabilities.modes.find((mode) => mode.id === "annotated-spec")?.qualifiedHarnesses.map((h) => h.adapter).sort(),
    ["claude", "codex"],
  );

  const started = await start(commands);
  const reviewId = String(reviewOf(started).id);
  const codexBrief = versionOf(await run(commands, reviewId, "brief"));
  assert.equal(codexBrief.harness, "codex");
  assert.match(codexBrief.harnessReason, /Project default harness Codex/);

  const claudeBrief = versionOf(await run(commands, reviewId, "brief", { harness: "claude" }));
  assert.equal(claudeBrief.harness, "claude");
  assert.match(claudeBrief.harnessReason, /User override/);
  reviewOf(await gate(commands, reviewId, "g1", claudeBrief.id));

  const badOverride = await run(commands, reviewId, "critique", { harness: "grok" });
  assert.equal(badOverride.ok, false);
  assert.match(badOverride.error ?? "", /not a qualified design harness/);
  assert.equal(
    (await db.rows(`select id from design_versions where stage = 'critique'`)).length,
    0,
  );

  // The next review still asks for a mode nobody can produce.
  const unavailable = await start(commands, { mode: "generated-image" });
  assert.equal(unavailable.ok, false);
  assert.match(unavailable.error ?? "", /No configured harness can generate images/);
});

test("unregistered and unrunnable packs are never faked", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const { loadDesignCapabilities } = await import("./design-review");
  const capabilities = await loadDesignCapabilities(db, "proj_1");
  const elephant = capabilities.packs.find((pack) => pack.id === "elephant-goldfish");
  const shotgun = capabilities.packs.find((pack) => pack.id === "design-shotgun");
  const imagePack = capabilities.packs.find((pack) => pack.id === "image-explorations");
  assert.equal(elephant?.available, true);
  assert.equal(shotgun?.available, true);
  assert.equal(imagePack?.available, false);
  assert.match(imagePack?.reason ?? "", /images/i);
  assert.deepEqual(
    capabilities.packs.map((pack) => pack.registered),
    DESIGN_SKILL_PACKS.map(() => true),
  );

  const unknown = await start(commands, { packId: "not-registered" });
  assert.equal(unknown.ok, false);
  assert.match(unknown.error ?? "", /not registered/);
  assert.equal((await db.rows(`select id from design_reviews`)).length, 0);

  const wrongMode = await start(commands, { packId: "image-explorations" });
  assert.equal(wrongMode.ok, false);
  assert.match(wrongMode.error ?? "", /cannot produce/i);

  const started = await start(commands, { packId: "elephant-goldfish" });
  const review = reviewOf(started);
  assert.equal(review.packName, "Google Elephant-Goldfish Model");
  const brief = versionOf(await run(commands, review.id, "brief"));
  assert.match(brief.prompt, /Elephant-Goldfish/);
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  const critique = versionOf(await run(commands, review.id, "critique"));
  assert.match(critique.prompt, /Forget the author's framing/);
  const directions = versionOf(await run(commands, review.id, "directions"));
  assert.match(directions.prompt, /Run the Directions stage/, "stages outside the pack fall back to built-in prompts");

  // A legacy/unregistered pack id is shown unavailable and blocks new output,
  // rather than silently falling back to built-in prompts.
  await db.rows(
    `insert into design_reviews (id, project_id, title, brief, mode, pack_id, status, stage)
     values ('dreview_ghost','proj_1','Ghost review','brief','annotated-spec','ghost-pack','in_progress','brief')`,
  );
  const ghost = await loadDesignReviewView(db, "dreview_ghost");
  assert.equal(ghost?.packName, "Unregistered pack (ghost-pack)");
  const ghostRun = await run(commands, "dreview_ghost", "brief");
  assert.equal(ghostRun.ok, false);
  assert.match(ghostRun.error ?? "", /not registered/);
  assert.equal((await db.rows(`select id from design_versions where review_id = 'dreview_ghost'`)).length, 0);
});

test("reviews are attached to a project and ticket without creating a board column", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const started = await start(commands, { projectTaskId: "ptask_source" });
  const review = reviewOf(started);
  const summaries = await listDesignReviewSummaries(db, { projectTaskId: "ptask_source" });
  assert.equal(summaries.length, 1);
  assert.equal(summaries[0]?.designForTaskId, "ptask_source");
  assert.notEqual(summaries[0]?.projectTaskId, "ptask_source", "the summary is owned by the design ticket");
  assert.equal(summaries[0]?.status, "in_progress");
  assert.equal(summaries[0]?.packName, null);

  const source = await db.one<any>(`select status from project_tasks where id = 'ptask_source'`);
  assert.equal(source?.status, "backlog");
  const columns = await db.rows<any>(`select status, kind from project_tasks order by created_at asc`);
  assert.deepEqual(
    columns.map((row) => row.status),
    ["backlog", "backlog"],
    "the design ticket uses the existing backlog column",
  );
  assert.deepEqual(
    columns.map((row) => row.kind),
    ["feature", "design"],
  );

  assert.equal(DESIGN_MODE_DEFINITIONS.length, 3);
  assert.ok(review.versions.length === 0);
});

/**
 * Regression: the dispatcher fabricated `"<harness>/default"` as the model, which
 * is not a model any harness knows. OpenCode rejected the whole stage with
 * "Unexpected server error", so Critique never produced an artifact.
 */
test("a stage dispatches the operator's model, or none at all", async () => {
  const db = await seedAccounts(await openMemoryDb());
  await seed(db, { withTask: true });
  // The catalog is what makes a model "known" to design-review's validation.
  await db.rows(
    `update runtimes set capabilities = jsonb_set(capabilities, '{models}', $1::jsonb)`,
    [JSON.stringify(["claude/opus-4", "claude/default"])],
  );
  const commands = service(db);
  const reviewId = String(reviewOf(await start(commands)).id);

  const captured: Array<{ harness: string; model: string | null }> = [];
  const execution = { enqueue: async (request: { harness: string; model: string | null }) => void captured.push(request) };

  const chosen = await runDesignStage(db, { reviewId, stage: "brief", harness: "claude", model: "claude/opus-4" }, execution);
  assert.equal(chosen.ok, true, chosen.error);
  assert.equal(captured.at(-1)?.model, "claude/opus-4", "the chosen model travels with the lease");

  const implied = await runDesignStage(db, { reviewId, stage: "brief", harness: "claude" }, execution);
  assert.equal(implied.ok, true, implied.error);
  assert.equal(captured.at(-1)?.model, null, "no model means the harness default, never a fabricated one");

  // Unknown models are held to the harness catalog by design-review's own
  // validation; this test only pins that a *fabricated* one is never dispatched.
});

test("later design stages retain the selected harness, model and account", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db, { withTask: true, adapters: ["claude", "codex"] });
  await db.rows(`update runtimes set capabilities = jsonb_set(capabilities, '{models}', $1::jsonb)`,
    [JSON.stringify(["claude/default", "codex/default", "codex/gpt-5"])]);
  await db.rows(`insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config, settings)
    values ('prof_codex','codex','Codex','/test/codex','CODEX_HOME','{}','{}')`);
  await configureAccount(db, "prof_codex", "codex");
  const reviewId = String(reviewOf(await start(service(db))).id);
  const agent = new DesignAgentService(db, new EventStore(db), ".data");
  const first = await runDesignStage(db, { reviewId, stage: "brief", harness: "codex", model: "codex/gpt-5", profileId: "prof_codex" }, agent.execution);
  assert.equal(first.ok, true, first.error);
  await db.rows(`update chat_turns set status='completed' where review_id=$1`, [reviewId]);
  const captured: any[] = [];
  const execution = { enqueue: async (request: any) => { captured.push(request); } };
  const continued = await runDesignStage(db, { reviewId, stage: "brief" }, execution);
  assert.equal(continued.ok, true, continued.error);
  assert.equal(captured.at(-1).harness, "codex");
  assert.equal(captured.at(-1).model, "codex/gpt-5");
  assert.equal(captured.at(-1).profileId, "prof_codex");

  const changed = await runDesignStage(db, { reviewId, stage: "brief", harness: "claude" }, execution);
  assert.equal(changed.ok, true, changed.error);
  assert.equal(captured.at(-1).harness, "claude");
  assert.equal(captured.at(-1).model, null);
  assert.equal(captured.at(-1).profileId, null);

  await db.rows(`update projects set configuration=$1::jsonb`, [JSON.stringify({ allowedHarnesses: ["claude"] })]);
  const blocked = await runDesignStage(db, { reviewId, stage: "brief" }, execution);
  assert.equal(blocked.ok, false, "a removed selection must block instead of falling back");
  assert.equal(captured.length, 2);
});

test("discovery produces four visual designs and a studio transcript", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const review = reviewOf(await start(commands, { mode: "html-prototype" }));
  const brief = versionOf(await run(commands, review.id, "brief"));
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  versionOf(await run(commands, review.id, "critique"));
  const directions = versionOf(await run(commands, review.id, "directions"));

  assert.equal(directions.artifact.directions?.length, 4);
  assert.equal(directions.artifact.options?.length, 4);
  assert.ok(directions.artifact.options?.every((option: any) => typeof option.html === "string" && option.html.length > 0));

  const view = await loadDesignReviewView(db, review.id);
  assert.ok(view?.conversation?.some((entry) => entry.role === "user" && entry.kind === "brief"));
  assert.ok(view?.conversation?.some((entry) => entry.kind === "question"), "the brief's open questions are visible in the conversation");
  assert.ok(view?.conversation?.some((entry) => entry.stage === "directions" && entry.role === "agent"));
});

test("picking one design records G2 and pins the chosen option through handoff", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const review = reviewOf(await start(commands, { mode: "html-prototype" }));
  const brief = versionOf(await run(commands, review.id, "brief"));
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  versionOf(await run(commands, review.id, "critique"));
  const directions = versionOf(await run(commands, review.id, "directions"));
  const option = directions.artifact.options![2];

  const picked = await commands.execute({
    type: "design.design.pick",
    payload: { reviewId: review.id, optionId: option.id },
  } as any);
  assert.equal(picked.ok, true, picked.error);
  const handedOff = (picked.result as any).review;
  assert.equal(handedOff.status, "handed_off");
  assert.equal(handedOff.chosenDirectionId, option.id);
  assert.equal(handedOff.pinnedSpec.artifact.meta.optionId, option.id);
  assert.equal(handedOff.pinnedSpec.artifact.body, option.html, "the pinned spec uses the chosen visual");
  assert.ok(handedOff.gates.some((entry: any) => entry.gate === "g2" && entry.decision === "approved"));
  assert.ok(handedOff.gates.some((entry: any) => entry.gate === "g3" && entry.decision === "approved"));
  const specEntry = handedOff.conversation.find((entry: any) => entry.stage === "spec" && entry.role === "agent");
  assert.ok(specEntry, "the spec stage appears in the transcript");
  assert.doesNotMatch(specEntry.body, /<!doctype|<html|<style/i, "raw prototype markup never becomes transcript prose");
  assert.match(specEntry.body, /Spec tab of the canvas/);
  assert.equal((await db.rows(`select id from workstreams`)).length, 0, "handoff never starts engineering");
  const feature = await db.one<any>(`select design_spec_version_id from project_tasks where id = 'ptask_source'`);
  assert.equal(feature?.design_spec_version_id, handedOff.pinnedSpecVersionId);
});

test("a studio reply becomes the notes for a fresh set of designs", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const review = reviewOf(await start(commands));
  const brief = versionOf(await run(commands, review.id, "brief"));
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  versionOf(await run(commands, review.id, "critique"));
  versionOf(await run(commands, review.id, "directions"));

  const sent = await commands.execute({
    type: "design.message.send",
    payload: { reviewId: review.id, text: "Make the second option less dense and keep the ticket context." },
  } as any);
  assert.equal(sent.ok, true, sent.error);
  const next = (sent.result as any).review;
  assert.equal(next.stageVersions.directions.length, 2);
  assert.equal(next.stageVersions.directions.at(-1).notes, "Make the second option less dense and keep the ticket context.");
  assert.equal(next.stageVersions.directions.at(-1).artifact.options?.length, 4);
  assert.equal(next.awaitingGate, "g2");
  assert.ok(next.conversation.some((entry: any) => entry.role === "user" && entry.body.includes("less dense")));
});

test("a studio message is stored with its turn and rendered once before the response", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const store = new EventStore(db);
  const commands = new CommandService(db, store, fakeRepos(), {} as AppUpdater);

  const review = reviewOf(await start(commands));
  const brief = versionOf(await run(commands, review.id, "brief"));
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  versionOf(await run(commands, review.id, "critique"));
  versionOf(await run(commands, review.id, "directions"));

  // Production attaches the queue; the next reply is a real turn rather than a
  // synchronous template run.
  const agent = new DesignAgentService(db, store, "/tmp/autopilot-test");
  commands.attachDesignExecution(agent.execution);
  const text = "Make the second option less dense and keep the ticket context.";
  const sent = await commands.execute({
    type: "design.message.send",
    payload: { reviewId: review.id, text },
  } as any);
  assert.equal(sent.ok, true, sent.error);

  const turns = await db.rows<Row>(`select id, created_at, data from chat_turns where review_id = $1`, [review.id]);
  assert.equal(turns.length, 1, "one message queues one design turn");
  const turn = turns[0]!;
  const message = await db.one<Row>(
    `select seq, turn_id, payload, created_at from events
      where chat_surface = 'design' and chat_id = $1 and type = 'user.message'`,
    [review.id],
  );
  assert.ok(message, "the message is in the shared event store");
  assert.equal(message.turn_id, turn.id);
  assert.equal((message.payload as Record<string, unknown>).text, text);

  const reviewView = await loadDesignReviewView(db, review.id);
  const note = reviewView?.conversation?.find((entry) => entry.role === "user" && entry.body === text);
  assert.ok(note, "the review record exposes the message for the fallback transcript");
  assert.equal(note.turnId, turn.id);
  assert.ok(
    Math.abs(Date.parse(note.createdAt) - Date.parse(String(message.created_at))) < 1000,
    "the note carries the send time",
  );

  // A late response row is after the message, and the derived note does not
  // show a second copy of it beside the stored event.
  await store.appendChat({ surface: "design", id: review.id }, turn.id, "agent.message", { text: "Reworked the options." });
  const handler = new DesignChatHandler(db, store, commands, () => null, agent);
  const projected = await handler.project({ surface: "design", id: review.id }, { limit: 200, turn: null });
  assert.equal(projected.entries.filter((entry) => entry.text === text).length, 1);
  assert.ok(
    projected.entries.findIndex((entry) => entry.text === text) <
      projected.entries.findIndex((entry) => entry.text === "Reworked the options."),
  );

  const refused = await commands.execute({
    type: "design.message.send",
    payload: { reviewId: review.id, text: "A second message while the first turn is still running." },
  } as any);
  assert.equal(refused.ok, false, "a busy review reports the failed send");
  assert.equal((await db.one<Row>(`select count(*)::int as n from events where chat_surface = 'design' and chat_id = $1 and type = 'user.message'`, [review.id]))?.n, 1);
  assert.equal((await db.one<Row>(`select count(*)::int as n from chat_turns where review_id = $1`, [review.id]))?.n, 1);
});

test("a later design turn still carries the images attached to an earlier one", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  configureAttachmentStore(await mkdtemp(path.join(tmpdir(), "autopilot-design-attach-")));
  await seed(db, { withTask: true });
  const store = new EventStore(db);
  const commands = new CommandService(db, store, fakeRepos(), {} as AppUpdater);
  const reviewId = String(reviewOf(await start(commands)).id);
  const agent = new DesignAgentService(db, store, "/tmp/autopilot-test");
  commands.attachDesignExecution(agent.execution);

  const png = { name: "before.png", mimeType: "image/png", data: Buffer.from("not-really-a-png").toString("base64") };
  const first = await commands.execute({
    type: "design.message.send",
    payload: { reviewId, text: "Adjust it to match this screenshot.", harness: "claude", attachments: [png] },
  } as any);
  assert.equal(first.ok, true, first.error);
  const firstLease = await agent.lease("rt_1", ["claude"]);
  assert.deepEqual(firstLease?.task.attachments?.map((image) => image.name), ["before.png"]);
  await db.rows(`update chat_turns set status = 'completed' where review_id = $1`, [reviewId]);

  const second = await commands.execute({
    type: "design.message.send",
    payload: { reviewId, text: "Now some feedback on the new design.", harness: "claude" },
  } as any);
  assert.equal(second.ok, true, second.error);
  const lease = await agent.lease("rt_1", ["claude"]);
  assert.deepEqual(lease?.task.attachments?.map((image) => image.name), ["before.png"]);
  assert.match(lease?.task.objective ?? "", /attached earlier in this conversation[^:]*: "before\.png"/);
});

test("a design turn runs on the account the composer chose", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  await db.rows(
    `insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config, settings)
     values ('prof_home','claude','Home','/Users/me/.claude-home','CLAUDE_CONFIG_DIR','{}','{}')`,
  );
  await configureAccount(db, "prof_home", "claude");
  const store = new EventStore(db);
  const commands = new CommandService(db, store, fakeRepos(), {} as AppUpdater);
  const reviewId = String(reviewOf(await start(commands)).id);

  const orphan = await runDesignStage(db, { reviewId, stage: "brief", profileId: "prof_home" }, { enqueue: async () => {} });
  assert.equal(orphan.ok, false);
  assert.match(String(orphan.error), /Choose the harness/);

  const agent = new DesignAgentService(db, store, "/tmp/autopilot-test");
  commands.attachDesignExecution(agent.execution);
  const sent = await commands.execute({
    type: "design.message.send",
    payload: { reviewId, text: "Use my home account.", harness: "claude", profileId: "prof_home" },
  } as any);
  assert.equal(sent.ok, true, sent.error);
  const turn = await db.one<Row>(`select profile_id from chat_turns where review_id = $1`, [reviewId]);
  assert.equal(turn?.profile_id, "prof_home");
  const lease = await agent.lease("rt_1", ["claude"]);
  assert.equal((lease?.profile as any)?.sourcePath, "/Users/me/.claude-home");
});

test("a harness artifact that fails validation blocks the review with a readable reason", async () => {
  const db = await seedAccounts(await openMemoryDb());
  await seed(db, { withTask: true });
  const commands = service(db);
  const reviewId = String(reviewOf(await start(commands)).id);

  const objectives: string[] = [];
  await runDesignStage(db, { reviewId, stage: "brief", harness: "claude" }, {
    enqueue: async (request: { objective: string }) => void objectives.push(request.objective),
  });
  assert.match(objectives[0]!, /kind must be "brief" and format must be "markdown"/);
  assert.match(objectives[0]!, /Do not write grounding or currentState/);

  // Annotations keyed by section are repaired into a list, so only the missing body is reported.
  const failed = await runDesignStage(db, { reviewId, stage: "brief", harness: "claude" }, {
    artifact: { kind: "brief", format: "markdown", title: "Brief", annotations: { spec: "x" } },
  });
  assert.equal(failed.ok, false);
  assert.match(failed.error!, /^Design review stopped before producing output: The design agent's output didn't match the expected format: 1 problem, e\.g\. body is missing/);
  assert.doesNotMatch(failed.error!, /"code"|invalid_type/);
  const review = await loadDesignReviewView(db, reviewId);
  assert.equal(review?.status, "blocked");
  assert.match(review!.lastError!, /^The design agent's output didn't match/);
  assert.match(review!.lastError!, /\n\n- body is missing$/);

  const echoed = await runDesignStage(db, { reviewId, stage: "brief", harness: "claude" }, {
    artifact: { kind: "brief", format: "markdown", title: "Brief", body: "Problem", grounding: { screens: [{ name: "Home" }] } },
  });
  assert.equal(echoed.ok, true, echoed.error);
});

test("an iteration can ask for a different count and change it between sets", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const review = reviewOf(await start(commands, { mode: "html-prototype", designCount: 2 }));
  assert.equal(review.designCount, 2);
  const brief = versionOf(await run(commands, review.id, "brief"));
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  versionOf(await run(commands, review.id, "critique"));
  const first = versionOf(await run(commands, review.id, "directions", { count: 2 }));
  assert.equal(first.artifact.directions?.length, 2);
  assert.equal(first.artifact.options?.length, 2);
  assert.equal(first.artifact.meta?.requestedCount, 2);
  assert.equal(first.artifact.meta?.producedCount, 2);

  let view = await loadDesignReviewView(db, review.id);
  assert.equal(view?.session.stage, "select");
  assert.equal(view?.session.requestedCount, 2);
  assert.equal(view?.session.producedCount, 2);
  assert.equal(view?.session.iteration, 1);

  // The next-request command edits unstarted work, not the earlier set.
  const changed = await commands.execute({
    type: "design.count.set",
    payload: { reviewId: review.id, count: 1 },
  } as any);
  assert.equal(changed.ok, true, changed.error);
  assert.equal((changed.result as any).review.session.requestedCount, 1);

  const second = versionOf(await run(commands, review.id, "directions", { count: 1 }));
  assert.equal(second.artifact.directions?.length, 1);
  assert.equal(second.artifact.options?.length, 1);
  view = await loadDesignReviewView(db, review.id);
  assert.equal(view?.session.requestedCount, 1);
  assert.equal(view?.session.producedCount, 1);
  assert.equal(view?.session.iteration, 2);
  assert.equal(view?.stageVersions.directions.length, 2, "the earlier set remains in history");
  assert.equal(view?.stageVersions.directions[0]?.artifact.directions?.length, 2);
  assert.equal(view?.stageVersions.directions[1]?.artifact.directions?.length, 1);
});

test("keeping and discarding explicit directions carries forward and survives a reread", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const review = reviewOf(await start(commands, { mode: "html-prototype", designCount: 3 }));
  const brief = versionOf(await run(commands, review.id, "brief"));
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  versionOf(await run(commands, review.id, "critique"));
  const directions = versionOf(await run(commands, review.id, "directions", { count: 3 }));
  const [kept, discarded, unselected] = directions.artifact.directions as any[];

  for (const [direction, decision] of [
    [kept, "keep"],
    [discarded, "discard"],
  ] as const) {
    const decided = await commands.execute({
      type: "design.direction.decide",
      payload: { reviewId: review.id, directionId: direction.id, decision },
    } as any);
    assert.equal(decided.ok, true, decided.error);
  }

  let view = await loadDesignReviewView(db, review.id);
  assert.equal(view?.session.stage, "select");
  assert.equal(view?.session.selections.length, 2);
  assert.equal(
    view?.session.carriedForward.map((entry) => entry.directionId).join(","),
    kept.id,
  );
  // A discarded direction and an undecided one stay visible in the set.
  assert.ok(view?.session.selections.some((entry) => entry.directionId === discarded.id && entry.decision === "discard"));
  assert.ok(!view?.session.selections.some((entry) => entry.directionId === unselected.id));

  const refuseDiscarded = await gate(commands, review.id, "g2", directions.id, {
    directionId: discarded.id,
  });
  assert.equal(refuseDiscarded.ok, false);
  assert.match(refuseDiscarded.error ?? "", /discarded/);

  const chosen = reviewOf(
    await gate(commands, review.id, "g2", directions.id, { directionId: kept.id }),
  );
  assert.equal(chosen.session.stage, "prototype");
  assert.equal(chosen.session.carriedForward[0]?.directionId, kept.id);
  assert.equal(chosen.stageVersions.directions[0].artifact.directions.length, 3, "discarded directions remain in the artifact");

  const locked = await commands.execute({
    type: "design.direction.decide",
    payload: { reviewId: review.id, directionId: unselected.id, decision: "keep" },
  } as any);
  assert.equal(locked.ok, false);
  assert.match(locked.error ?? "", /locked/);
  view = await loadDesignReviewView(db, review.id);
  assert.equal(view?.session.selections.length, 2, "G2 froze the carry-forward decisions");
});

test("a kept direction yields a linked clickable prototype without pinning G3", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const review = reviewOf(await start(commands, { mode: "html-prototype", designCount: 2 }));
  const brief = versionOf(await run(commands, review.id, "brief"));
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  versionOf(await run(commands, review.id, "critique"));
  const directions = versionOf(await run(commands, review.id, "directions", { count: 2 }));
  const option = directions.artifact.options![0];
  const kept = await commands.execute({
    type: "design.direction.decide",
    payload: { reviewId: review.id, directionId: option.id, decision: "keep" },
  } as any);
  assert.equal(kept.ok, true, kept.error);

  const built = await commands.execute({
    type: "design.prototype.run",
    payload: { reviewId: review.id, directionId: option.id },
  } as any);
  assert.equal(built.ok, true, built.error);
  const result = built.result as any;
  const prototype = result.version;
  assert.equal(prototype.stage, "spec");
  assert.equal(prototype.artifact.format, "html");
  assert.equal(prototype.artifact.prototype.prototype, true);
  assert.equal(prototype.artifact.prototype.directionId, option.id);
  assert.equal(prototype.artifact.prototype.sourceVersionId, directions.id);
  assert.equal(prototype.artifact.prototype.iteration, directions.version);
  assert.ok(result.review.session.prototype.clickable);
  assert.equal(result.review.session.prototype.state, "available");
  assert.equal(result.review.session.prototype.directionId, option.id);
  assert.equal(result.review.awaitingGate, "g3", "G3 still waits for the reviewer");
  assert.ok(!result.review.gates.some((entry: any) => entry.gate === "g3"));

  const pinned = reviewOf(await gate(commands, review.id, "g3", prototype.id));
  assert.equal(pinned.status, "handed_off");
  assert.equal(pinned.pinnedSpecVersionId, prototype.id);
  assert.equal(pinned.pinnedSpec.artifact.prototype.directionId, option.id);
  assert.equal(pinned.session.prototype.state, "available");
  assert.equal((await db.rows(`select id from workstreams`)).length, 0, "no engineering work starts");
});

test("a prototype that cannot be clickable is reported, never faked", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);

  const review = reviewOf(await start(commands, { mode: "annotated-spec", designCount: 1 }));
  const brief = versionOf(await run(commands, review.id, "brief"));
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  versionOf(await run(commands, review.id, "critique"));
  const directions = versionOf(await run(commands, review.id, "directions", { count: 1 }));
  const option = directions.artifact.options![0];
  await commands.execute({
    type: "design.direction.decide",
    payload: { reviewId: review.id, directionId: option.id, decision: "keep" },
  } as any);

  const refused = await commands.execute({
    type: "design.prototype.run",
    payload: { reviewId: review.id, directionId: option.id },
  } as any);
  assert.equal(refused.ok, false);
  assert.match(refused.error ?? "", /interactive HTML prototype/i);
  let view = await loadDesignReviewView(db, review.id);
  assert.equal(view?.session.prototype.state, "unavailable");
  assert.match(view?.session.prototype.reason ?? "", /annotated low-fi spec|interactive HTML prototype/i);
  assert.equal(view?.session.prototype.clickable, false);

  // A harness can return HTML that has no control at all. It is a static
  // proposal and must not be labelled clickable.
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_html', 'proj_1', 'Prototype the checkout', 'Show the flow', 'backlog', 1)`,
  );
  const htmlReview = reviewOf(
    await commands.execute({
      type: "design.review.start",
      payload: {
        projectId: "proj_1",
        projectTaskId: "ptask_html",
        title: "Prototype the checkout flow",
        brief: "# Checkout\n\n## Problem\nReview a flow before building it.",
        mode: "html-prototype",
        designCount: 1,
      },
    } as any),
  );
  const htmlBrief = versionOf(await run(commands, htmlReview.id, "brief"));
  reviewOf(await gate(commands, htmlReview.id, "g1", htmlBrief.id));
  versionOf(await run(commands, htmlReview.id, "critique"));
  const htmlDirections = versionOf(await run(commands, htmlReview.id, "directions", { count: 1 }));
  const htmlOption = htmlDirections.artifact.options![0];
  await commands.execute({
    type: "design.direction.decide",
    payload: { reviewId: htmlReview.id, directionId: htmlOption.id, decision: "keep" },
  } as any);
  reviewOf(
    await gate(commands, htmlReview.id, "g2", htmlDirections.id, {
      directionId: htmlOption.id,
    }),
  );
  const staticSpec = await runDesignStage(
    db,
    { reviewId: htmlReview.id, stage: "spec", prototype: true },
    {
      artifact: {
        kind: "spec",
        format: "html",
        title: "Static picture",
        body: "<!doctype html><html><body><p>A static proposal.</p></body></html>",
        annotations: [{ id: "A1", target: "Screen", note: "A screen." }],
        impact: { reuse: [], change: ["The checkout flow"], add: [] },
      },
    },
  );
  assert.equal(staticSpec.ok, true, staticSpec.error);
  view = await loadDesignReviewView(db, htmlReview.id);
  assert.equal(view?.session.prototype.state, "unavailable");
  assert.match(view?.session.prototype.reason ?? "", /no clickable controls/i);
  assert.equal(view?.session.prototype.clickable, false);

  // A prototype whose recorded source direction no longer resolves is broken,
  // not a working link.
  await db.rows(
    `insert into design_versions (id, review_id, stage, version, artifact, mode, harness, harness_reason, status)
     values ('dver_broken', $1, 'spec', 2, $2::jsonb, 'html-prototype', 'claude', 'test', 'draft')`,
    [
      htmlReview.id,
      JSON.stringify({
        kind: "spec",
        format: "html",
        title: "Broken link",
        body: "<!doctype html><html><body><button>Continue</button></body></html>",
        prototype: {
          prototype: true,
          label: "Prototype",
          directionId: htmlOption.id,
          directionName: htmlOption.name,
          sourceVersionId: "dver_missing",
          sourceVersion: 9,
          iteration: 9,
        },
      }),
    ],
  );
  view = await loadDesignReviewView(db, htmlReview.id);
  assert.equal(view?.session.prototype.state, "broken");
  assert.match(view?.session.prototype.reason ?? "", /not linked/i);
  assert.equal(view?.session.prototype.clickable, false);
});

test("iterations retain conversation, selection notes and kept visual options", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const commands = service(db);
  const review = reviewOf(await start(commands, { mode: "html-prototype", designCount: 3 }));
  const brief = versionOf(await run(commands, review.id, "brief"));
  reviewOf(await gate(commands, review.id, "g1", brief.id));
  versionOf(await run(commands, review.id, "critique"));
  const first = versionOf(await run(commands, review.id, "directions", { count: 3, notes: "Keep our existing compact navigation." }));
  const kept = first.artifact.directions![0];
  const discarded = first.artifact.directions![1];
  for (const [direction, decision, note] of [
    [kept, "keep", "This hierarchy works"],
    [discarded, "discard", "Too much whitespace"],
  ] as const) {
    const result = await commands.execute({ type: "design.direction.decide", payload: { reviewId: review.id, directionId: direction.id, decision, note } } as any);
    assert.equal(result.ok, true, result.error);
  }
  let objective = "";
  const queued = await runDesignStage(db, { reviewId: review.id, stage: "directions", notes: "Try another arrangement" }, {
    enqueue: async request => { objective = request.objective; },
  });
  assert.equal(queued.ok, true, queued.error);
  // The context is the last top-level JSON block; the output contract template comes before it.
  const context = JSON.parse(objective.slice(objective.lastIndexOf("\n{\n") + 1));
  assert.ok(context.conversation.some((entry: any) => entry.body === "Keep our existing compact navigation."));
  assert.equal(context.directionSelections.find((entry: any) => entry.directionId === discarded.id).note, "Too much whitespace");
  assert.match(objective, /Preserve the kept directions and their HTML unchanged/);
  const revised = structuredClone(first.artifact);
  revised.directions![0].summary = "Agent accidentally changed a kept design";
  revised.options![0].html = "<p>Changed</p>";
  const completed = await runDesignStage(db, { reviewId: review.id, stage: "directions" }, { artifact: revised });
  assert.equal(completed.ok, true, completed.error);
  assert.deepEqual(completed.version?.artifact.directions?.[0], kept);
  assert.deepEqual(completed.version?.artifact.options?.[0], first.artifact.options![0]);
  const reread = await loadDesignReviewView(db, review.id);
  assert.equal(reread?.session.carriedForward[0]?.directionId, kept.id);
  assert.equal(reread?.session.carriedForward[0]?.note, "This hierarchy works");
});

test("a design run's script waits on the same tool approval as an engineering run, and auto-approve releases it", async (t) => {
  // Issue #477: the design lease carried no approval endpoint, so headless
  // Claude refused `python3 g.py` (the script that writes design-artifact.json)
  // with nobody to ask.
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seed(db, { withTask: true });
  const store = new EventStore(db);
  const commands = new CommandService(db, store, fakeRepos(), {} as AppUpdater);
  const reviewId = String(reviewOf(await start(commands)).id);
  const agent = new DesignAgentService(db, store, "/tmp/autopilot-test", "http://control");
  commands.attachDesignExecution(agent.execution);
  const sent = await commands.execute({
    type: "design.message.send",
    payload: { reviewId, text: "Build the directions.", harness: "claude" },
  } as any);
  assert.equal(sent.ok, true, sent.error);

  const lease = await agent.lease("rt_1", ["claude"]);
  const tools = lease?.tools;
  assert.equal(tools?.approvalUrl, "http://control/api/agent/tools/approval");
  assert.equal(tools?.openChangeUrl, null);
  assert.deepEqual(lease?.chat?.toolGrants, [], "the approval endpoint grants no tool verbs");
  const token = String(tools?.token);

  const ask = (command: string) => commands.requestToolApproval({ token, tool: "Bash", input: { command } });
  const asked = await ask("python3 /tmp/gen/g.py");
  assert.equal(asked.ok, true, asked.error);
  const { decision, approvalId } = asked.result as { decision: string; approvalId: string };
  assert.equal(decision, "pending");
  const row = await db.one<Row>(`select workstream_id, review_id, run_id from approvals where id = $1`, [approvalId]);
  assert.deepEqual(row, { workstream_id: null, review_id: reviewId, run_id: lease?.runId });

  // The card is in the design conversation, decided there like a workstream's.
  const handler = new DesignChatHandler(db, store, commands, () => null, agent);
  const ref = { surface: "design" as const, id: reviewId };
  const card = (await handler.project(ref, { limit: 50, turn: null })).entries.find((entry) => entry.widget?.type === "approval");
  assert.equal((card?.widget?.data as any)?.approvalId, approvalId);
  await handler.decide(ref, { widget: "approval", targetId: approvalId, decision: "approved" } as any);
  assert.deepEqual((await commands.toolApprovalStatus({ token, approvalId })).result, { decision: "allow", note: undefined });

  // A second, different command asks again; "auto-approve all" releases it and every later one.
  const next = await ask("node build.mjs");
  const nextId = (next.result as { approvalId: string }).approvalId;
  const auto = await commands.execute({ type: "approval.resolve", payload: { approvalId: nextId, decision: "approved", autoApprove: true } } as any);
  assert.equal(auto.ok, true, auto.error);
  assert.deepEqual((await ask("python3 other.py")).result, { decision: "allow" });

  // A finished design turn cannot ask any more.
  await db.rows(`update chat_turns set status = 'completed' where id = $1`, [lease?.runId]);
  const late = await ask("python3 late.py");
  assert.equal(late.ok, false);
});
