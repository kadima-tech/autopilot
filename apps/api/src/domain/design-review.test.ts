import assert from "node:assert/strict";
import test from "node:test";
import { DESIGN_MODE_DEFINITIONS, DESIGN_SKILL_PACKS } from "@autopilot/contracts";
import type { AppUpdater } from "./app-update";
import type { Db } from "../db";
import { CommandService } from "./commands";
import { DesignChatHandler } from "./chat/handlers/design";
import { DesignAgentService } from "./design-agent";
import { loadDesignReviewView, listDesignReviewSummaries, runDesignStage } from "./design-review";
import type { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { openMemoryDb } from "../db/testing";

type Row = Record<string, any>;

function fakeRepos(): RepoManager {
  return {
    ensureMirror: async () => "/tmp/autopilot-test/repo.git",
    setRemote: async () => {},
    createWorktree: async () => {},
    homePath: (workstreamId: string) => `/tmp/autopilot-test/${workstreamId}`,
    fetchBase: async () => ({ ref: "refs/heads/main" }),
  } as unknown as RepoManager;
}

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
  const db = await openMemoryDb();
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
  assert.match(g3.pinnedSpec.artifact.body, /Pin/);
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
  const db = await openMemoryDb();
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
  const db = await openMemoryDb();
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
  const db = await openMemoryDb();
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
  const db = await openMemoryDb();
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
  const db = await openMemoryDb();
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

test("discovery produces four visual designs and a studio transcript", async (t) => {
  const db = await openMemoryDb();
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
  const db = await openMemoryDb();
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
  const db = await openMemoryDb();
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
  const db = await openMemoryDb();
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

test("a harness artifact that fails validation blocks the review with a readable reason", async () => {
  const db = await openMemoryDb();
  await seed(db, { withTask: true });
  const commands = service(db);
  const reviewId = String(reviewOf(await start(commands)).id);

  const objectives: string[] = [];
  await runDesignStage(db, { reviewId, stage: "brief", harness: "claude" }, {
    enqueue: async (request: { objective: string }) => void objectives.push(request.objective),
  });
  assert.match(objectives[0]!, /annotations: an array of \{ id, target, note \} objects/);
  assert.match(objectives[0]!, /Do not write grounding or currentState/);

  const failed = await runDesignStage(db, { reviewId, stage: "brief", harness: "claude" }, {
    artifact: { kind: "brief", format: "markdown", title: "Brief", annotations: { spec: "x" } },
  });
  assert.equal(failed.ok, false);
  assert.match(failed.error!, /^Design review stopped before producing output: The design agent's output didn't match the expected format: 2 problems, e\.g\. /);
  assert.doesNotMatch(failed.error!, /"code"|invalid_type/);
  const review = await loadDesignReviewView(db, reviewId);
  assert.equal(review?.status, "blocked");
  assert.match(review!.lastError!, /^The design agent's output didn't match/);
  assert.match(review!.lastError!, /\n\n- body is missing\n- annotations should be a list, not an object$/);

  const echoed = await runDesignStage(db, { reviewId, stage: "brief", harness: "claude" }, {
    artifact: { kind: "brief", format: "markdown", title: "Brief", body: "Problem", grounding: { screens: [{ name: "Home" }] } },
  });
  assert.equal(echoed.ok, true, echoed.error);
});
