import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { parseCommand } from "@autopilot/contracts";
import type { Db } from "../db";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import { CommandService } from "./commands";
import { NoteCaptureService, routeNote, type RouteProject } from "./note-capture";
import { getProjectNoteView, listProjectNoteViews } from "./project-notes";
import { transferProjectNote } from "./note-transfer";
import { EventStore } from "./store";

async function fixture(
  projects: Array<{ id: string; name: string; slug: string; description?: string }> = [
    { id: "p1", name: "Onboarding", slug: "onboarding" },
    { id: "p2", name: "Billing", slug: "billing" },
  ],
) {
  const client = new PGlite();
  await client.waitReady;
  await client.exec(SCHEMA);
  for (const migration of MIGRATIONS) await client.exec(migration);
  const db: Db = {
    rows: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query<T>(sql, params as any[])).rows,
    one: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query<T>(sql, params as any[])).rows[0] ?? null,
    exec: async (sql) => {
      await client.exec(sql);
    },
    tx: async (fn) => {
      await client.exec("BEGIN");
      try {
        const value = await fn(db);
        await client.exec("COMMIT");
        return value;
      } catch (error) {
        await client.exec("ROLLBACK");
        throw error;
      }
    },
    close: () => client.close(),
  };
  for (const project of projects) {
    await db.rows(
      `insert into projects(id,name,slug,description) values($1,$2,$3,$4)`,
      [project.id, project.name, project.slug, project.description ?? ""],
    );
  }
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const captures = new NoteCaptureService(db, store);
  commands.attachNoteCapture(captures);
  return { db, store, commands, captures, close: () => db.close() };
}

async function waitForCapture(
  service: NoteCaptureService,
  id: string,
  statuses: string[],
  timeoutMs = 3000,
) {
  const started = Date.now();
  for (;;) {
    const capture = await service.get(id);
    if (capture && statuses.includes(capture.status)) return capture;
    if (Date.now() - started > timeoutMs) {
      throw new Error(`capture ${id} did not reach ${statuses.join("/")} (last: ${capture?.status ?? "missing"})`);
    }
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

const project = (
  id: string,
  name: string,
  slug: string,
  repoNames: string[] = [],
  description = "",
): RouteProject => ({ id, name, slug, description, organization: null, repoNames });

test("routing prefers a shorthand, then confident content, and asks when unsure", () => {
  const projects = [
    project("p1", "Mobile App", "mobile-app", ["cadence-mobile"]),
    project("p2", "Billing", "billing", ["cadence-billing"], "invoices and payments"),
  ];

  const shorthand = routeNote("Fix the nav bar #mobile-app", projects);
  assert.equal(shorthand.status, "filed");
  assert.equal(shorthand.projectId, "p1");
  assert.equal(shorthand.basis, "shorthand");
  assert.equal(shorthand.shorthand, "mobile-app");

  // A repository name is also a valid shorthand alias.
  const repoShorthand = routeNote("Check this #cadence-billing", projects);
  assert.equal(repoShorthand.status, "filed");
  assert.equal(repoShorthand.projectId, "p2");

  const inferred = routeNote("The mobile app needs a clearer nav bar", projects);
  assert.equal(inferred.status, "filed");
  assert.equal(inferred.projectId, "p1");
  assert.equal(inferred.basis, "content");
  assert.ok(inferred.confidence >= 0.5);

  const byDescription = routeNote("Add invoice reminders to the billing emails", projects);
  assert.equal(byDescription.status, "filed");
  assert.equal(byDescription.projectId, "p2");

  const unknown = routeNote("Something about #does-not-exist", projects);
  assert.equal(unknown.status, "needs_project");
  assert.equal(unknown.projectId, null);
  assert.match(unknown.reason ?? "", /No project matches #does-not-exist/);

  // An unknown token is not auto-filed from content, but content suggestions
  // still help the user resolve it.
  const unknownWithContent = routeNote("Billing invoice reminder #does-not-exist", projects);
  assert.equal(unknownWithContent.status, "needs_project");
  assert.equal(unknownWithContent.projectId, null);
  assert.ok(unknownWithContent.candidates.some((candidate) => candidate.projectId === "p2"));

  const ambiguous = routeNote("Neither project is named in this note at all", projects);
  assert.equal(ambiguous.status, "needs_project");
  assert.equal(ambiguous.projectId, null);
  assert.match(ambiguous.reason ?? "", /Choose where it should go/);

  const noProjects = routeNote("Anything", []);
  assert.equal(noProjects.status, "failed");
  assert.match(noProjects.reason ?? "", /no projects/i);
});

test("an ambiguous shorthand is never guessed", () => {
  const shared = [project("p1", "Alpha", "alpha", ["shared"]), project("p2", "Beta", "beta", ["shared"])];
  const decision = routeNote("Use the same idea here #shared", shared);
  assert.equal(decision.status, "needs_project");
  assert.match(decision.reason ?? "", /matches more than one project/i);
  assert.equal(decision.candidates.length, 2);
});

test("capture is accepted immediately, then files into the one notes store with its provenance", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { captures, db } = fixtureDb;

  const accepted = await captures.capture(
    { title: "Onboarding idea", body: "The onboarding checklist should explain the first run." },
    "local-user",
  );
  assert.equal(accepted.ok, true, accepted.ok ? undefined : accepted.error);
  if (!accepted.ok) return;
  assert.equal(accepted.capture.status, "pending");
  assert.equal(accepted.capture.projectId, null);

  const filed = await waitForCapture(captures, accepted.capture.id, ["filed", "needs_project", "failed"]);
  assert.equal(filed.status, "filed", filed.reason ?? filed.error ?? undefined);
  assert.equal(filed.projectId, "p1");
  assert.equal(filed.projectName, "Onboarding");
  assert.equal(filed.routing?.basis, "content");
  assert.ok(filed.projectNoteId);

  const note = await getProjectNoteView(db, "p1", filed.projectNoteId!);
  assert.ok(note);
  assert.equal(note.body, "The onboarding checklist should explain the first run.");
  assert.equal(note.title, "Onboarding idea");
  assert.equal(note.createdBy, "local-user");
  assert.equal(note.capturedVia, "global-capture");
  assert.equal(note.routing?.basis, "content");
  // The note keeps the capture moment, not the routing moment.
  assert.equal(note.createdAt, accepted.capture.createdAt);

  // A fresh service (the reload/restart path) reads the same persisted state.
  const reloaded = new NoteCaptureService(db, fixtureDb.store);
  const persisted = await reloaded.get(accepted.capture.id);
  assert.equal(persisted?.status, "filed");
  assert.equal(persisted?.projectNoteId, filed.projectNoteId);
});

test("an unknown shorthand asks, keeps the note, and resolves to a chosen project", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { captures, db } = fixtureDb;

  const accepted = await captures.capture({
    body: "Move the beta billing flow #not-a-project",
  });
  assert.equal(accepted.ok, true);
  if (!accepted.ok) return;

  const unresolved = await waitForCapture(captures, accepted.capture.id, ["needs_project", "failed", "filed"]);
  assert.equal(unresolved.status, "needs_project");
  assert.match(unresolved.reason ?? "", /No project matches #not-a-project/);
  assert.equal(unresolved.projectNoteId, null);
  assert.match(unresolved.body, /Move the beta billing flow/);

  const resolved = await captures.resolve(unresolved.id, "p2", "local-user");
  assert.equal(resolved.ok, true, resolved.ok ? undefined : resolved.error);
  if (!resolved.ok) return;
  assert.equal(resolved.capture.status, "filed");
  assert.equal(resolved.capture.projectId, "p2");
  assert.equal(resolved.capture.routing?.basis, "manual");

  const note = await getProjectNoteView(db, "p2", resolved.capture.projectNoteId!);
  assert.ok(note);
  assert.match(note.body, /#not-a-project/);
});

test("a failed route is readable, recoverable and resumes after a restart", async (t) => {
  const fixtureDb = await fixture([]);
  t.after(fixtureDb.close);
  const { captures, db, store } = fixtureDb;

  const accepted = await captures.capture({ body: "A note with nowhere to go yet" });
  assert.equal(accepted.ok, true);
  if (!accepted.ok) return;

  const failed = await waitForCapture(captures, accepted.capture.id, ["failed", "filed"]);
  assert.equal(failed.status, "failed");
  assert.match(failed.error ?? "", /no projects/i);
  assert.equal(failed.projectNoteId, null);
  assert.match(failed.body, /nowhere to go/);

  await db.rows(`insert into projects(id,name,slug) values('p9','Later','later')`);
  const retried = await captures.retry(failed.id);
  assert.equal(retried.ok, true, retried.ok ? undefined : retried.error);
  const filed = await waitForCapture(captures, failed.id, ["filed", "needs_project", "failed"]);
  assert.equal(filed.status, "filed");
  assert.equal(filed.projectId, "p9");

  // A control-plane restart finds pending rows in the database and resumes
  // them, rather than losing an accepted note.
  await db.rows(
    `insert into note_captures(id,title,body,status) values('ncap_restart','','Restarted note', 'pending')`,
  );
  const restarted = new NoteCaptureService(db, store);
  assert.equal(await restarted.recover(), 1);
  const resumed = await waitForCapture(restarted, "ncap_restart", ["filed", "needs_project", "failed"]);
  assert.equal(resumed.status, "filed");
});

test("transfer moves the note, preserves content/author/capture time and records both histories", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { captures, db, commands } = fixtureDb;

  const accepted = await captures.capture(
    { title: "Cross-project idea", body: "This belongs with onboarding." },
    "author-a",
  );
  assert.equal(accepted.ok, true);
  if (!accepted.ok) return;
  const filed = await waitForCapture(captures, accepted.capture.id, ["filed", "needs_project", "failed"]);
  assert.equal(filed.status, "filed");
  assert.equal(filed.projectId, "p1");

  const before = await getProjectNoteView(db, "p1", filed.projectNoteId!);
  assert.ok(before);

  const result = await transferProjectNote(db, {
    noteId: before.id,
    fromProjectId: "p1",
    targetProjectId: "p2",
    expectedRevision: before.revision,
    actorId: "local-user",
  });
  assert.equal(result.ok, true, result.ok ? undefined : result.error);
  if (!result.ok) return;

  assert.equal(result.note.projectId, "p2");
  assert.equal(result.note.body, before.body);
  assert.equal(result.note.title, before.title);
  assert.equal(result.note.createdBy, "author-a");
  assert.equal(result.note.createdAt, before.createdAt);
  assert.equal(result.note.revision, before.revision + 1);
  assert.equal(result.note.transfers?.length, 1);
  assert.equal(result.note.transfers?.[0]?.fromProjectId, "p1");
  assert.equal(result.note.transfers?.[0]?.fromProjectName, "Onboarding");
  assert.equal(result.note.transfers?.[0]?.toProjectId, "p2");
  assert.equal(result.note.transfers?.[0]?.toProjectName, "Billing");

  // The source no longer lists it; the destination does.
  assert.equal((await listProjectNoteViews(db, "p1", { includeArchived: true })).length, 0);
  assert.equal((await listProjectNoteViews(db, "p2", { includeArchived: true })).length, 1);
  assert.equal(await getProjectNoteView(db, "p1", before.id), null);

  // The capture tray follows the note to its new project.
  const movedCapture = await captures.get(filed.id);
  assert.equal(movedCapture?.projectId, "p2");

  // The command path emits note invalidations for both projects.
  const messages: any[] = [];
  fixtureDb.store.bus.on("message", (message) => messages.push(message));
  const second = await commands.execute(
    parseCommand({
      type: "projectNote.transfer",
      payload: { projectId: "p2", noteId: before.id, targetProjectId: "p1" },
    }),
  );
  assert.equal(second.ok, true, second.error);
  assert.ok(messages.some((message) => message.kind === "notes" && message.projectId === "p1"));
  assert.ok(messages.some((message) => message.kind === "notes" && message.projectId === "p2"));

  const promoted = await commands.execute(
    parseCommand({
      type: "projectNote.create",
      payload: { projectId: "p1", title: "Promotable", body: "Shape me" },
    }),
  );
  assert.equal(promoted.ok, true);
  const noteId = String(promoted.result?.noteId);
  await commands.execute(
    parseCommand({ type: "projectNote.shape", payload: { projectId: "p1", noteId } }),
  );
  await commands.execute(
    parseCommand({
      type: "projectNote.promote",
      payload: { projectId: "p1", noteId, title: "Ticket" },
    }),
  );
  const rejected = await commands.execute(
    parseCommand({
      type: "projectNote.transfer",
      payload: { projectId: "p1", noteId, targetProjectId: "p2" },
    }),
  );
  assert.equal(rejected.ok, false);
  assert.match(rejected.error ?? "", /promoted.*cannot move/i);
});
