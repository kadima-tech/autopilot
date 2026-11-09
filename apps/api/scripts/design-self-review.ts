/**
 * Run the design review flow over its own project Design entry view.
 *
 * This is a real run of the same commands the API and UI use, against an
 * in-memory control plane. It records the fixed artifacts under
 * docs/archive/design-self-review/ so the v1 run stays reviewable without a live app.
 *
 *   pnpm --filter @autopilot/api design:self-review
 */
import { mkdir, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { PGlite } from "@electric-sql/pglite";
import { MIGRATIONS, SCHEMA } from "../src/db/schema";
import type { Db } from "../src/db";
import type { AppUpdater } from "../src/domain/app-update";
import { CommandService } from "../src/domain/commands";
import {
  loadDesignCapabilities,
  loadDesignReviewView,
} from "../src/domain/design-review";
import type { RepoManager } from "../src/domain/repo-manager";
import { EventStore } from "../src/domain/store";

const OUT = resolve(dirname(fileURLToPath(import.meta.url)), "../../../docs/archive/design-self-review");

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

function fakeRepos(): RepoManager {
  return {
    ensureMirror: async () => "/tmp/autopilot-design-self-review/repo.git",
    setRemote: async () => {},
    createWorktree: async () => {},
    homePath: (workstreamId: string) => `/tmp/autopilot-design-self-review/${workstreamId}`,
    fetchBase: async () => ({ ref: "refs/heads/main" }),
  } as unknown as RepoManager;
}

const brief = `# Design entry view

## Problem
Autopilot has project planning and engineering surfaces, but no design review surface. A design decision is either discussed outside the product or turned directly into implementation. There is no fixed artifact for a brief, no adversarial critique, no explicit direction choice, and no pinned spec that an implementation ticket can point at.

## What the review must decide
Design one project-level Design surface, plus an entry from any planning ticket, that runs Brief → Critique → Directions → Spec → Handoff with exactly three human gates. The first real run of the flow should review this Design entry view itself.

## Users
- A project owner deciding what to build before spawning an engineer.
- A reviewer opening a ticket and asking for design work.
- An implementer who needs the approved spec, not a later draft.

## Current behaviour
- Planning tasks carry objectives and workstreams, but no design record.
- Design conversations happen in chat or a separate tool.
- Nothing marks a spec as approved or pinned.
- Output modes are not gated by what the machine can actually produce.

## Success criteria
- The project Design tab lists versioned reviews attached to the project.
- Any planning ticket has a Start design review action that resolves to the same review record.
- Stage order and the three gates are enforced by the API, not only the UI.
- Re-running a stage creates a new version; an approved version is immutable.
- G3 pins one spec version; Handoff uses that exact version and creates exactly one planning ticket.
- Unsupported output modes and packs are visibly unavailable with a reason.
- No worker is started by the design flow.

## Non-goals for v1
- No multi-reviewer approvals, comments or share links.
- No Figma import/export, design-system rewrite or arbitrary third-party skill installation.
- No auto-implementation and no worker start.
- No second design application.

## Constraints
- One decision maker per review.
- Fixed stages: Brief, Critique, Directions, Spec, Handoff; fixed artifacts.
- Exactly three gates: G1 brief approved, G2 direction chosen, G3 spec approved.
- Harness choice is per stage, with an override among qualified harnesses only.
- Image output is unavailable unless a configured harness can generate images.

## Evidence / signals
- API tests exercise gates, pinning, capability offering and unavailable packs.
- The review can complete its own Design entry run end to end.
- A handoff ticket exists without a workstream or run row.

## Open questions
- How much of the artifact UI belongs in the project Design tab versus the ticket overlay?
- Should a post-G3 spec draft be runnable at all, or only visible in history?
- Which empty/error states must the first implementation cover?
`;

async function main() {
  const { db, client } = await makeDb();
  try {
    await db.rows(
      `insert into projects (id, name, slug, description, configuration)
       values ('proj_autopilot','Autopilot','autopilot','The self-hosted agent workbench', $1::jsonb)`,
      [
        JSON.stringify({
          allowedHarnesses: ["claude", "codex"],
          defaultHarness: "claude",
        }),
      ],
    );
    await db.rows(
      `insert into project_tasks (id, project_id, title, objective, status, sort_order)
       values ('ptask_design_entry','proj_autopilot','Design entry view','Give projects a real design review surface before implementation.', 'backlog', 0)`,
    );
    await db.rows(
      `insert into runtimes (id, name, status, token, capabilities)
       values ('rt_self','self-hosted','online','self-review-token',$1::jsonb)`,
      [
        JSON.stringify({
          adapters: ["claude", "codex"],
          models: ["claude/default", "codex/default"],
          harnesses: [
            { id: "claude", adapter: "claude", status: "ready", detail: "self-hosted probe" },
            { id: "codex", adapter: "codex", status: "ready", detail: "self-hosted probe" },
          ],
        }),
      ],
    );

    const commands = new CommandService(db, new EventStore(db), fakeRepos(), {} as AppUpdater);
    const capabilities = await loadDesignCapabilities(db, "proj_autopilot");

    const started = await commands.execute({
      type: "design.review.start",
      payload: {
        projectId: "proj_autopilot",
        projectTaskId: "ptask_design_entry",
        title: "Design review flow v1 — Design entry view",
        brief,
        mode: "annotated-spec",
        packId: "design-shotgun",
      },
    } as any);
    if (!started.ok) throw new Error(started.error ?? "could not start the review");
    const reviewId = String((started.result as any)?.review?.id);
    const review = async () => {
      const current = await loadDesignReviewView(db, reviewId);
      if (!current) throw new Error("review disappeared");
      return current;
    };

    const run = async (stage: string) => {
      const result = await commands.execute({
        type: "design.stage.run",
        payload: { reviewId, stage, notes: "" },
      } as any);
      if (!result.ok) throw new Error(`${stage}: ${result.error}`);
      return (result.result as any)?.version as any;
    };

    const briefVersion = await run("brief");
    let decision = await commands.execute({
      type: "design.gate.decide",
      payload: { reviewId, gate: "g1", decision: "approved", versionId: briefVersion.id, note: "Problem, non-goals and success criteria are explicit." },
    } as any);
    if (!decision.ok) throw new Error(decision.error);

    await run("critique");
    const directionsVersion = await run("directions");
    const chosen = directionsVersion.artifact.directions?.[0];
    if (!chosen) throw new Error("directions artifact has no variants");
    decision = await commands.execute({
      type: "design.gate.decide",
      payload: {
        reviewId,
        gate: "g2",
        decision: "approved",
        versionId: directionsVersion.id,
        directionId: chosen.id,
        note: `Chose ${chosen.name}: keeps the review in the existing project surface.`,
      },
    } as any);
    if (!decision.ok) throw new Error(decision.error);

    const specVersion = await run("spec");
    decision = await commands.execute({
      type: "design.gate.decide",
      payload: { reviewId, gate: "g3", decision: "approved", versionId: specVersion.id, note: "Approved and pinned for handoff." },
    } as any);
    if (!decision.ok) throw new Error(decision.error);

    await run("handoff");
    const final = await review();
    const ticket = final.handoffProjectTaskId
      ? await db.one<any>(`select id, title, status from project_tasks where id = $1`, [final.handoffProjectTaskId])
      : null;

    await mkdir(OUT, { recursive: true });
    const versionFor = (stage: string) => final.versions.filter((entry) => entry.stage === stage).at(-1)!;
    for (const stage of ["brief", "critique", "directions", "spec", "handoff"] as const) {
      const version = versionFor(stage);
      await writeFile(resolve(OUT, `${stage}.md`), `${version.artifact.body}\n`, "utf8");
    }
    const record = {
      review: {
        id: final.id,
        title: final.title,
        projectId: final.projectId,
        projectTaskId: final.projectTaskId,
        status: final.status,
        mode: final.mode,
        packId: final.packId,
        pinnedSpecVersionId: final.pinnedSpecVersionId,
        handoffProjectTaskId: final.handoffProjectTaskId,
      },
      versions: final.versions.map((version) => ({
        id: version.id,
        stage: version.stage,
        version: version.version,
        status: version.status,
        harness: version.harness,
        harnessReason: version.harnessReason,
        format: version.artifact.format,
      })),
      gates: final.gates.map((entry) => ({
        gate: entry.gate,
        decision: entry.decision,
        versionId: entry.versionId,
        directionId: entry.directionId,
        note: entry.note,
      })),
      handoffTicket: ticket,
      handoffVersionId: final.handoffVersionId,
      capabilities: {
        modes: capabilities.modes.map((mode) => ({
          id: mode.id,
          available: mode.available,
          reason: mode.reason,
        })),
        packs: capabilities.packs.map((pack) => ({
          id: pack.id,
          available: pack.available,
          reason: pack.reason,
        })),
      },
      workstreamsCreated: (await db.rows(`select id from workstreams`)).length,
      runsCreated: (await db.rows(`select id from runs`)).length,
    };
    await writeFile(resolve(OUT, "run.json"), `${JSON.stringify(record, null, 2)}\n`, "utf8");
    console.log(`Self-review completed: ${final.id}`);
    console.log(`Artifacts written to ${OUT}`);
    console.log(`Pinned spec: ${final.pinnedSpecVersionId}`);
    console.log(`Implementation ticket: ${final.handoffProjectTaskId}`);
  } finally {
    await client.close();
  }
}

await main();
