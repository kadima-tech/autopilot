import assert from "node:assert/strict";
import test from "node:test";
import type { ProjectNoteView } from "@autopilot/contracts";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { PlanningService } from "./planning";
import { EventStore } from "./store";
import { CommandService } from "./commands";
import { effectiveToolGrants, seedToolCatalog } from "./tools";

/** What a refinement session needs the breakout lease to carry (plus memory search). */
const REFINEMENT_TOOLS = [
  "planning.action",
  "planning.context",
  "planning.focus",
  "planning.memory",
  "planning.note",
  "planning.refine",
];

async function fixture() {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one')`);
  await db.rows(
    `insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`,
    [JSON.stringify({ adapters: ["codex"], models: ["codex/default"] })],
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const service = new PlanningService(db, store, commands, "/tmp/autopilot-refinement-lease-tests", "http://localhost");
  const pm = await service.create("p1", "Project manager");
  const created = await commands.execute(
    {
      type: "projectNote.create",
      payload: { projectId: "p1", title: "Onboarding idea", body: "Make the first run obvious." },
    } as any,
    "local-user",
  );
  assert.equal(created.ok, true, created.error);
  const note = created.result?.note as ProjectNoteView;
  return { db, service, pm, note, close: () => db.close() };
}

/** Leave the catalog as a version-3 install had it, before the breakout grant. */
async function downgradeCatalog(db: Awaited<ReturnType<typeof fixture>>["db"]) {
  await db.rows(`update app_settings set value = '3'::jsonb where key = 'toolCatalogSeedVersion'`);
  await db.rows(
    `delete from tool_grants
      where tool_id = (select id from tool_definitions where key = 'planning.refine')
        and scope_kind = 'role' and scope_id = 'breakout'`,
  );
}

async function refinementLease(f: Awaited<ReturnType<typeof fixture>>) {
  const started = await f.service.startRefinementSession(f.pm.id, { noteIds: [f.note.id] });
  await f.service.message(started.breakout.conversationId, {
    text: "Work this refinement session",
    requestId: "refinement-lease",
  });
  const lease = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(lease.purpose, "breakout");
  assert.match(lease.task.objective, new RegExp(started.session.id));
  return { started, lease, grants: lease.chat!.toolGrants.map((grant) => grant.id).sort() };
}

test("a breakout worker's lease carries every tool a refinement session needs", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const { grants } = await refinementLease(f);
  assert.deepEqual(grants, REFINEMENT_TOOLS);
  assert.ok(!grants.includes("planning.plan"), "a breakout cannot rewrite the shared plan");
  assert.ok(!grants.includes("planning.config"), "a breakout cannot ask for configuration");
});

test("an install whose catalog seed predates the grant gains it after the upgrade", async (t) => {
  const f = await fixture();
  t.after(f.close);

  await downgradeCatalog(f.db);
  const before = await effectiveToolGrants(f.db, { projectId: "p1", role: "breakout" });
  assert.ok(
    !before.some((grant) => grant.key === "planning.refine"),
    "the old catalog has no breakout refinement grant",
  );

  await seedToolCatalog(f.db);
  const { grants } = await refinementLease(f);
  assert.deepEqual(grants, REFINEMENT_TOOLS);
});
