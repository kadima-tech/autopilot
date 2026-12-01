import assert from "node:assert/strict";
import test from "node:test";
import type { ToolRole } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import {
  checkToolAccess,
  createToolDefinition,
  effectiveToolGrants,
  leaseHasPinnedTools,
  listToolDefinitions,
  pinLeaseTools,
  registerPluginTools,
  resolveLeaseToolGrants,
  resolveToolSecret,
  revokeToolGrant,
  builtinToolSeed,
  seedToolCatalog,
  SEED_VERSION,
  setToolGrant,
  toolSecretRefs,
  updateToolDefinition,
} from "./tools";

async function fixture() {
  const db = await openMemoryDb();
  await db.rows(`insert into projects(id,name,slug) values('p1','Alpha','alpha'),('p2','Beta','beta')`);
  return { db, close: () => db.close() };
}

function byKey<T extends { key: string }>(rows: T[], key: string): T {
  const found = rows.find((row) => row.key === key);
  assert.ok(found, `expected ${key}`);
  return found;
}

test("the seeded catalog keeps the tools each role already had", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const tools = await listToolDefinitions(f.db);
  assert.equal(tools.length, 19);
  const pr = byKey(tools, "pr.open");
  assert.equal(pr.currentVersion, 1);
  assert.equal(pr.executable, true);
  assert.equal(pr.versions.length, 1);
  assert.deepEqual(
    pr.grants.filter((grant) => !grant.revokedAt).map((grant) => `${grant.scopeKind}:${grant.scopeId}`).sort(),
    ["role:engineering"],
  );

  // The initiative record is the PM thread's alone.
  const initiative = byKey(tools, "planning.initiative");
  assert.deepEqual(initiative.grants.filter((grant) => !grant.revokedAt).map((grant) => grant.scopeId), ["pm"]);
  // Only the PM asks its workers questions; a breakout does not.
  const ask = byKey(tools, "planning.ask");
  assert.deepEqual(ask.grants.filter((grant) => !grant.revokedAt).map((grant) => grant.scopeId), ["pm"]);

  const pm = byKey(tools, "planning.plan");
  assert.ok(pm.grants.some((grant) => grant.scopeId === "pm" && !grant.revokedAt));
  assert.ok(!pm.grants.some((grant) => grant.scopeId === "breakout" && !grant.revokedAt));

  const refine = byKey(tools, "planning.refine");
  assert.ok(
    refine.grants.some((grant) => grant.scopeId === "breakout" && !grant.revokedAt),
    "a breakout works the refinement sessions it holds",
  );

  const config = byKey(tools, "planning.config");
  assert.equal(config.executable, true);
  assert.deepEqual(
    config.grants.filter((grant) => !grant.revokedAt).map((grant) => `${grant.scopeKind}:${grant.scopeId}`),
    ["role:pm"],
  );

  // The PM writes memory and a breakout searches it; workers only propose.
  const recall = byKey(tools, "planning.memory");
  assert.equal(recall.executable, true);
  assert.deepEqual(
    recall.grants.filter((grant) => !grant.revokedAt).map((grant) => `${grant.scopeKind}:${grant.scopeId}`).sort(),
    ["role:breakout", "role:pm"],
  );

  const memory = byKey(tools, "memory.propose");
  assert.equal(memory.executable, true);
  assert.deepEqual(
    memory.grants.filter((grant) => !grant.revokedAt).map((grant) => `${grant.scopeKind}:${grant.scopeId}`),
    ["role:engineering"],
  );

  // Discovery is the engineering run's own first phase: no other role has it.
  const discovery = byKey(tools, "discovery.record");
  assert.equal(discovery.executable, true);
  assert.deepEqual(
    discovery.grants.filter((grant) => !grant.revokedAt).map((grant) => `${grant.scopeKind}:${grant.scopeId}`),
    ["role:engineering"],
  );
});

test("a definition carries name, description, parameters and permission and starts unassigned", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const tool = await createToolDefinition(f.db, {
    key: "weather.lookup",
    name: "Look up weather",
    description: "Read the forecast for a location.",
    permission: "weather:read",
    parameters: [
      { name: "location", type: "string", description: "City or coordinates.", required: true },
      { name: "units", type: "string", description: "metric or imperial.", required: false },
    ],
    secretRef: "env:WEATHER_API_KEY",
  });

  assert.equal(tool.key, "weather.lookup");
  assert.equal(tool.currentVersion, 1);
  assert.equal(tool.versions[0]?.parameters.length, 2);
  assert.equal(tool.executable, false, "no runtime handler ships for a new key");
  assert.deepEqual(tool.grants, [], "a new tool is granted, not implicitly available");

  await assert.rejects(
    () =>
      createToolDefinition(f.db, {
        key: "weather.lookup",
        name: "Duplicate",
        description: "",
        permission: "weather:read",
        parameters: [],
      }),
    /already exists/,
  );
});

test("grants are scoped to a role or a project and resolve only endpoints the run has", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const pr = byKey(await listToolDefinitions(f.db), "pr.open");
  const image = byKey(await listToolDefinitions(f.db), "image.add");

  await setToolGrant(f.db, image.id, { scopeKind: "project", scopeId: "p1" });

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
  await setToolGrant(f.db, pr.id, { scopeKind: "project", scopeId: "p1" });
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

  const pr = byKey(await listToolDefinitions(f.db), "pr.open");
  const before = await resolveLeaseToolGrants(f.db, {
    projectId: "p1",
    role: "engineering",
    endpoints: { "pr.open": "http://api/pr" },
  });
  assert.equal(before.grants[0]?.version, 1);

  await pinLeaseTools(f.db, "lease-1", before);
  assert.equal(await leaseHasPinnedTools(f.db, "lease-1"), true);

  const updated = await updateToolDefinition(f.db, pr.id, {
    name: "Describe the pull request",
    description: "The platform opens it after this run commits.",
  });
  assert.equal(updated.previousVersion, 1);
  assert.equal(updated.currentVersion, 2);
  assert.equal(updated.affectedGrants, 1, "the role grant is still on v1");
  assert.equal(updated.tool.currentVersion, 2);
  assert.equal(updated.tool.permission, pr.permission, "an omitted field keeps its stored value");
  assert.deepEqual(updated.tool.parameters, pr.parameters, "editing the description does not wipe parameters");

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

  await setToolGrant(f.db, pr.id, { scopeKind: "role", scopeId: "engineering", version: 2 });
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

  const pr = byKey(await listToolDefinitions(f.db), "pr.open");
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
  await setToolGrant(f.db, pr.id, { scopeKind: "role", scopeId: "engineering", version: 1 });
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
  const refine = byKey(await listToolDefinitions(f.db), "planning.refine");
  await f.db.rows(
    `delete from tool_grants where tool_id = $1 and scope_kind = 'role' and scope_id = 'breakout'`,
    [refine.id],
  );

  // The operator revoked note capture for the breakout role. Revocation keeps
  // the row, which is why an upgrade can leave it alone.
  const note = byKey(await listToolDefinitions(f.db), "planning.note");
  const revoked = note.grants.find((grant) => grant.scopeId === "breakout" && !grant.revokedAt);
  assert.ok(revoked);
  await revokeToolGrant(f.db, revoked.id);

  await seedToolCatalog(f.db);

  const after = await listToolDefinitions(f.db);
  const upgraded = byKey(after, "planning.refine");
  assert.ok(
    upgraded.grants.some((grant) => grant.scopeId === "breakout" && !grant.revokedAt),
    "the breakout grant is added by the newer seed",
  );
  const stillRevoked = byKey(after, "planning.note").grants.find(
    (grant) => grant.scopeId === "breakout",
  );
  assert.ok(stillRevoked?.revokedAt, "a revoked grant stays revoked across the upgrade");
  assert.equal(
    after
      .find((tool) => tool.key === "planning.note")!
      .grants.filter((grant) => grant.scopeId === "breakout" && !grant.revokedAt).length,
    0,
    "an upgrade never recreates a grant the user revoked",
  );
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
  const initiative = byKey(await listToolDefinitions(f.db), "planning.initiative");
  await f.db.rows(`delete from tool_grants where tool_id = $1`, [initiative.id]);
  await f.db.rows(`delete from tool_versions where tool_id = $1`, [initiative.id]);
  await f.db.rows(`delete from tool_definitions where id = $1`, [initiative.id]);
  await f.db.rows(`update app_settings set value = '10'::jsonb where key = 'toolCatalogSeedVersion'`);

  await seedToolCatalog(f.db);

  const seeded = byKey(await listToolDefinitions(f.db), "planning.initiative");
  assert.ok(seeded.grants.some((grant) => grant.scopeId === "pm" && !grant.revokedAt));
});

test("secrets are referenced, resolve from the existing store and never appear in a view", async (t) => {
  const f = await fixture();
  t.after(f.close);

  await f.db.rows(
    `insert into project_integrations (id, project_id, provider, name, config)
     values ('int1','p1','linear','Linear','{"apiKey":"super-secret-value","teamId":"team-1"}')`,
  );

  const refs = await toolSecretRefs(f.db, "p1");
  const linear = refs.find((ref) => ref.ref === "integration:linear:apiKey");
  assert.ok(linear);
  assert.equal(linear.available, true);
  assert.ok(!JSON.stringify(refs).includes("super-secret-value"), "the value never leaves the server");

  const tool = await createToolDefinition(f.db, {
    key: "linear.issue",
    name: "Read Linear issue",
    description: "Read an issue from the project's Linear team.",
    permission: "integration:read",
    parameters: [{ name: "id", type: "string", description: "Issue id.", required: true, secret: false }],
    secretRef: "integration:linear:apiKey",
  });
  assert.equal(tool.secretRef, "integration:linear:apiKey");
  assert.ok(!JSON.stringify(tool).includes("super-secret-value"), "a definition view carries the ref, not the value");
  assert.ok(!tool.versions.some((version) => JSON.stringify(version).includes("super-secret-value")));

  const listed = await listToolDefinitions(f.db, { projectId: "p1" });
  assert.ok(!JSON.stringify(listed).includes("super-secret-value"));
  assert.equal(listed.find((entry) => entry.key === "linear.issue")?.secretAvailable, true);

  // The server can resolve it internally for a runtime; the public shape never does.
  const resolved = await resolveToolSecret(f.db, "p1", "integration:linear:apiKey");
  assert.equal(resolved.available, true);

  // Availability is per project: Beta has no Linear connection.
  const beta = await listToolDefinitions(f.db, { projectId: "p2" });
  const betaTool = beta.find((entry) => entry.key === "linear.issue");
  assert.equal(betaTool?.secretAvailable, false);
});

test("a definition cannot smuggle a literal secret into a secret parameter", async (t) => {
  const f = await fixture();
  t.after(f.close);

  await assert.rejects(
    () =>
      createToolDefinition(f.db, {
        key: "leaky.tool",
        name: "Leaky",
        description: "",
        permission: "test:write",
        parameters: [{ name: "apiKey", type: "string", description: "", required: true, secret: true }],
      }),
    /secret reference/,
  );
});

test("a plugin tool asking for a new role gains it without reviving a revoked grant", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const entry = { key: "acme.draw", pluginId: "acme", name: "Draw", description: "Draws.", usage: "draw", permission: "design:write", parameters: [], roles: ["pm", "breakout"] as ToolRole[] };
  await registerPluginTools(f.db, [entry]);
  const breakout = byKey(await listToolDefinitions(f.db), "acme.draw").grants.find((grant) => grant.scopeId === "breakout");
  assert.ok(breakout);
  await revokeToolGrant(f.db, breakout.id);

  // A later version asks for the canvas role too.
  await registerPluginTools(f.db, [{ ...entry, roles: ["pm", "breakout", "canvas"] }]);
  const grants = byKey(await listToolDefinitions(f.db), "acme.draw").grants;
  assert.ok(grants.some((grant) => grant.scopeId === "canvas" && !grant.revokedAt), "the new role is granted");
  assert.ok(grants.find((grant) => grant.scopeId === "breakout")?.revokedAt, "the revoked grant stays revoked");
  assert.equal(grants.filter((grant) => grant.scopeId === "pm").length, 1, "an existing grant is not duplicated");
});
