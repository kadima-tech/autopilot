import assert from "node:assert/strict";
import test from "node:test";
import type { ToolRole } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import {
  checkToolAccess,
  effectiveToolGrants,
  leaseHasPinnedTools,
  pinLeaseTools,
  registerPluginTools,
  resolveLeaseToolGrants,
  builtinToolSeed,
  seedToolCatalog,
  SEED_VERSION,
} from "./tools";
import { addToolVersion, grantTool, liveToolGrants, revokeToolGrant, storedTool } from "./testing";

async function fixture() {
  const db = await openMemoryDb();
  await db.rows(`insert into projects(id,name,slug) values('p1','Alpha','alpha'),('p2','Beta','beta')`);
  return { db, close: () => db.close() };
}

test("the seeded catalog keeps the tools each role already had", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const count = await f.db.one<{ n: number }>(`select count(*)::int as n from tool_definitions`);
  assert.equal(count?.n, 19);
  const pr = await storedTool(f.db, "pr.open");
  assert.equal(pr.currentVersion, 1);
  assert.equal(pr.versions, 1);
  assert.deepEqual(await liveToolGrants(f.db, "pr.open"), ["role:engineering"]);

  // The initiative record is the PM thread's alone.
  assert.deepEqual(await liveToolGrants(f.db, "planning.initiative"), ["role:pm"]);
  // Only the PM asks its workers questions; a breakout does not.
  assert.deepEqual(await liveToolGrants(f.db, "planning.ask"), ["role:pm"]);

  const plan = await liveToolGrants(f.db, "planning.plan");
  assert.ok(plan.includes("role:pm"));
  assert.ok(!plan.includes("role:breakout"));
  assert.ok((await liveToolGrants(f.db, "planning.refine")).includes("role:breakout"), "a breakout works the refinement sessions it holds");
  assert.deepEqual(await liveToolGrants(f.db, "planning.config"), ["role:pm"]);

  // The PM writes memory and a breakout searches it; workers only propose.
  assert.deepEqual(await liveToolGrants(f.db, "planning.memory"), ["role:breakout", "role:pm"]);
  assert.deepEqual(await liveToolGrants(f.db, "memory.propose"), ["role:engineering"]);

  // Discovery is the engineering run's own first phase: no other role has it.
  assert.deepEqual(await liveToolGrants(f.db, "discovery.record"), ["role:engineering"]);
});

test("grants are scoped to a role or a project and resolve only endpoints the run has", async (t) => {
  const f = await fixture();
  t.after(f.close);

  await grantTool(f.db, "image.add", "project", "p1");

  const alpha = await effectiveToolGrants(f.db, { projectId: "p1", role: "engineering" });
  const beta = await effectiveToolGrants(f.db, { projectId: "p2", role: "engineering" });
  assert.ok(alpha.some((grant) => grant.key === "pr.open" && grant.scopeKind === "role"));
  assert.ok(alpha.some((grant) => grant.key === "image.add" && grant.scopeKind === "project"));
  assert.ok(!beta.some((grant) => grant.key === "image.add" && grant.scopeKind === "project"));

  const local = await resolveLeaseToolGrants(f.db, {
    projectId: "p1",
    role: "engineering",
    endpoints: { "image.add": "http://api/image" },
  });
  assert.deepEqual(local.grants, [{ id: "image.add", url: "http://api/image", version: 1 }]);
  assert.ok(
    local.effective.some((grant) => grant.key === "pr.open"),
    "the effective grant still exists; the run simply has no review endpoint",
  );

  // A project grant wins over the role grant for the same tool.
  await grantTool(f.db, "pr.open", "project", "p1");
  const projectPr = (await effectiveToolGrants(f.db, { projectId: "p1", role: "engineering" })).find(
    (grant) => grant.key === "pr.open",
  );
  assert.equal(projectPr?.scopeKind, "project");

  // A different role does not see the role grants, but a project grant is an
  // explicit grant to every agent in that project.
  const design = await effectiveToolGrants(f.db, { projectId: "p1", role: "design" });
  assert.deepEqual(
    design.map((grant) => `${grant.key}:${grant.scopeKind}`).sort(),
    ["image.add:project", "pr.open:project"],
  );
  const betaDesign = await effectiveToolGrants(f.db, { projectId: "p2", role: "design" });
  assert.deepEqual(betaDesign, []);
});

test("an edit appends a version and leaves existing grants pinned", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const before = await resolveLeaseToolGrants(f.db, {
    projectId: "p1",
    role: "engineering",
    endpoints: { "pr.open": "http://api/pr" },
  });
  assert.equal(before.grants[0]?.version, 1);

  await pinLeaseTools(f.db, "lease-1", before);
  assert.equal(await leaseHasPinnedTools(f.db, "lease-1"), true);

  await addToolVersion(f.db, "pr.open", {
    name: "Describe the pull request",
    description: "The platform opens it after this run commits.",
  });
  assert.equal((await storedTool(f.db, "pr.open")).currentVersion, 2);

  const after = await resolveLeaseToolGrants(f.db, {
    projectId: "p1",
    role: "engineering",
    endpoints: { "pr.open": "http://api/pr" },
  });
  assert.equal(after.grants[0]?.version, 1, "the grant keeps its version until explicitly moved");
  assert.equal(
    after.effective.find((grant) => grant.key === "pr.open")?.name,
    "Open pull request",
    "the effective grant reads the pinned version, not the new definition",
  );

  const pinned = await checkToolAccess(f.db, {
    leaseId: "lease-1",
    projectId: "p1",
    role: "engineering",
    toolKey: "pr.open",
  });
  assert.deepEqual(pinned, { ok: true, version: 1 }, "the running worker keeps the version it started with");

  await grantTool(f.db, "pr.open", "role", "engineering", 2);
  const moved = await checkToolAccess(f.db, {
    leaseId: "lease-1",
    projectId: "p1",
    role: "engineering",
    toolKey: "pr.open",
  });
  assert.deepEqual(moved, { ok: true, version: 1 }, "even a moved grant does not re-version a running worker");
});

test("revocation is live and removes the tool from the next resolution and call", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const pr = await storedTool(f.db, "pr.open");
  const resolved = await resolveLeaseToolGrants(f.db, {
    projectId: "p1",
    role: "engineering",
    endpoints: { "pr.open": "http://api/pr" },
  });
  await pinLeaseTools(f.db, "lease-2", resolved);

  const grant = pr.grants.find((entry) => entry.scopeKind === "role" && entry.scopeId === "engineering");
  assert.ok(grant);
  await revokeToolGrant(f.db, grant.id);

  const next = await effectiveToolGrants(f.db, { projectId: "p1", role: "engineering" });
  assert.ok(!next.some((entry) => entry.key === "pr.open"));
  const after = await resolveLeaseToolGrants(f.db, {
    projectId: "p1",
    role: "engineering",
    endpoints: { "pr.open": "http://api/pr" },
  });
  assert.deepEqual(after.grants, []);
  assert.deepEqual(
    await checkToolAccess(f.db, {
      leaseId: "lease-2",
      projectId: "p1",
      role: "engineering",
      toolKey: "pr.open",
    }),
    { ok: false, error: "This tool's access has been revoked." },
  );

  // Re-granting is explicit and restores access on the next use.
  await grantTool(f.db, "pr.open", "role", "engineering", 1);
  const restored = await checkToolAccess(f.db, {
    leaseId: "lease-2",
    projectId: "p1",
    role: "engineering",
    toolKey: "pr.open",
  });
  assert.deepEqual(restored, { ok: true, version: 1 });

  // A tool that was never pinned is refused rather than failing at call time.
  const image = await checkToolAccess(f.db, {
    leaseId: "lease-2",
    projectId: "p1",
    role: "engineering",
    toolKey: "image.add",
  });
  assert.equal(image.ok, false);
  assert.match(image.error ?? "", /not granted/);
});

test("an upgrade adds a grant the old seed never had without reviving a revoked one", async (t) => {
  const f = await fixture();
  t.after(f.close);

  // An install seeded at version 3 never had refine for the breakout role:
  // the grant row is absent, exactly like a grant that was never issued.
  await f.db.rows(`update app_settings set value = '3'::jsonb where key = 'toolCatalogSeedVersion'`);
  const refine = await storedTool(f.db, "planning.refine");
  await f.db.rows(
    `delete from tool_grants where tool_id = $1 and scope_kind = 'role' and scope_id = 'breakout'`,
    [refine.id],
  );

  // The operator revoked note capture for the breakout role. Revocation keeps
  // the row, which is why an upgrade can leave it alone.
  const note = await storedTool(f.db, "planning.note");
  const revoked = note.grants.find((grant) => grant.scopeId === "breakout" && !grant.revokedAt);
  assert.ok(revoked);
  await revokeToolGrant(f.db, revoked.id);

  await seedToolCatalog(f.db);

  assert.ok(
    (await liveToolGrants(f.db, "planning.refine")).includes("role:breakout"),
    "the breakout grant is added by the newer seed",
  );
  const breakoutNote = (await storedTool(f.db, "planning.note")).grants.filter((grant) => grant.scopeId === "breakout");
  assert.equal(breakoutNote.length, 1, "an upgrade never recreates a grant the user revoked");
  assert.ok(breakoutNote[0]?.revokedAt, "a revoked grant stays revoked across the upgrade");
});

test("the built-in tools are pinned to the seed version that installs them", () => {
  assert.deepEqual(
    { version: SEED_VERSION, tools: builtinToolSeed() },
    {
      version: 13,
      tools: [
        "desktop:engineering",
        "discovery.record:engineering",
        "image.add:engineering",
        "investigate:engineering",
        "memory.propose:engineering",
        "planning.action:breakout,pm",
        "planning.ask:pm",
        "planning.config:pm",
        "planning.context:breakout,pm",
        "planning.focus:breakout,pm",
        "planning.initiative:pm",
        "planning.memory:breakout,pm",
        "planning.note:breakout,pm",
        "planning.plan:pm",
        "planning.refine:breakout,pm",
        "playbook.record:engineering",
        "pr.open:engineering",
        "repo.switch:engineering",
        "workstream.status:engineering",
      ],
    },
    "The built-in tools changed: bump SEED_VERSION in tools.ts and update this list, or existing installs never receive the change.",
  );
});

test("an install seeded before the initiative tool existed gains it for the PM", async (t) => {
  const f = await fixture();
  t.after(f.close);

  // As an install seeded at version 10, before planning.initiative was a built-in.
  const initiative = await storedTool(f.db, "planning.initiative");
  await f.db.rows(`delete from tool_grants where tool_id = $1`, [initiative.id]);
  await f.db.rows(`delete from tool_versions where tool_id = $1`, [initiative.id]);
  await f.db.rows(`delete from tool_definitions where id = $1`, [initiative.id]);
  await f.db.rows(`update app_settings set value = '10'::jsonb where key = 'toolCatalogSeedVersion'`);

  await seedToolCatalog(f.db);

  assert.deepEqual(await liveToolGrants(f.db, "planning.initiative"), ["role:pm"]);
});

test("a plugin tool asking for a new role gains it without reviving a revoked grant", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const entry = { key: "acme.draw", pluginId: "acme", name: "Draw", description: "Draws.", usage: "draw", permission: "design:write", parameters: [], roles: ["pm", "breakout"] as ToolRole[] };
  await registerPluginTools(f.db, [entry]);
  const breakout = (await storedTool(f.db, "acme.draw")).grants.find((grant) => grant.scopeId === "breakout");
  assert.ok(breakout);
  await revokeToolGrant(f.db, breakout.id);

  // A later version asks for the canvas role too.
  await registerPluginTools(f.db, [{ ...entry, roles: ["pm", "breakout", "canvas"] }]);
  const grants = (await storedTool(f.db, "acme.draw")).grants;
  assert.ok(grants.some((grant) => grant.scopeId === "canvas" && !grant.revokedAt), "the new role is granted");
  assert.ok(grants.find((grant) => grant.scopeId === "breakout")?.revokedAt, "the revoked grant stays revoked");
  assert.equal(grants.filter((grant) => grant.scopeId === "pm").length, 1, "an existing grant is not duplicated");
});
