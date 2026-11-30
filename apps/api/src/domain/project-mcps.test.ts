import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { SCHEMA, MIGRATIONS } from "../db/schema";
import type { Db } from "../db";
import { leaseProjectMcp, listProjectMcps, recordProjectMcpReport, removeProjectMcp, saveProjectMcp } from "./project-mcps";

async function fixture() {
  const client = new PGlite();
  await client.waitReady;
  await client.exec(SCHEMA);
  for (const migration of MIGRATIONS) await client.exec(migration);
  const db: Db = {
    rows: async <T>(sql: string, params: unknown[] = []) => (await client.query<T>(sql, params as any[])).rows,
    one: async <T>(sql: string, params: unknown[] = []) => (await client.query<T>(sql, params as any[])).rows[0] ?? null,
    exec: async (sql) => { await client.exec(sql); },
    tx: async (fn) => {
      await client.exec("BEGIN");
      try { const value = await fn(db); await client.exec("COMMIT"); return value; }
      catch (error) { await client.exec("ROLLBACK"); throw error; }
    },
    close: () => client.close(),
  };
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one'),('p2','Two','two')`);
  return db;
}

const github = { name: "GitHub", description: "", transport: "stdio" as const, command: "npx", args: ["-y", "gh"], credentials: [], access: ["claude", "pm"] };

test("a project that manages no MCP servers leaves the harness its own configuration", async () => {
  const db = await fixture();
  assert.equal(await leaseProjectMcp(db, "p1", "claude", null), undefined);
  await db.close();
});

test("a started agent is leased exactly the servers granted to it", async () => {
  const db = await fixture();
  const saved = await saveProjectMcp(db, "p1", undefined, github);
  assert.ok(saved.ok, JSON.stringify(saved));
  const names = async (agent: string) => (await leaseProjectMcp(db, "p1", agent, null))?.servers.map((s) => s.name);
  assert.deepEqual(await names("claude"), ["GitHub"]);
  assert.deepEqual(await names("pm"), ["GitHub"]);
  assert.deepEqual(await names("codex"), [], "an agent not granted it sees none, and the harness's own are not used");
  // Changing the access changes what the next started agent sees.
  assert.ok((await saveProjectMcp(db, "p1", saved.mcp.id, { ...github, access: ["codex"] })).ok);
  assert.deepEqual(await names("claude"), []);
  assert.deepEqual(await names("codex"), ["GitHub"]);
  // Another project's agents never see it.
  assert.equal(await leaseProjectMcp(db, "p2", "codex", null), undefined);
  await db.close();
});

test("a server missing a credential is listed as such and never leased", async () => {
  const db = await fixture();
  const saved = await saveProjectMcp(db, "p1", undefined, { ...github, credentials: [{ envVar: "GITHUB_TOKEN", label: "Token" }] });
  assert.ok(saved.ok, JSON.stringify(saved));
  assert.equal(saved.mcp.status, "missing_credentials");
  assert.deepEqual(saved.mcp.credentials, [{ envVar: "GITHUB_TOKEN", label: "Token", stored: false }]);
  assert.deepEqual((await leaseProjectMcp(db, "p1", "claude", "key"))?.servers, []);
  await db.close();
});

test("a run's report makes a server unavailable until a later run clears it; removing deletes it", async () => {
  const db = await fixture();
  const saved = await saveProjectMcp(db, "p1", undefined, github);
  assert.ok(saved.ok, JSON.stringify(saved));
  await recordProjectMcpReport(db, "p1", [{ id: saved.mcp.id, error: "connection refused" }]);
  assert.equal((await listProjectMcps(db, "p1"))?.servers[0]?.status, "unavailable");
  await recordProjectMcpReport(db, "p1", [{ id: saved.mcp.id, error: null }]);
  assert.equal((await listProjectMcps(db, "p1"))?.servers[0]?.status, "configured");
  assert.ok((await removeProjectMcp(db, "p1", saved.mcp.id)).ok);
  assert.deepEqual((await listProjectMcps(db, "p1"))?.servers, []);
  await db.close();
});

test("access can only name agents the project can grant", async () => {
  const db = await fixture();
  const refused = await saveProjectMcp(db, "p1", undefined, { ...github, access: ["nonsense"] });
  assert.equal(refused.ok, false);
  await db.close();
});
