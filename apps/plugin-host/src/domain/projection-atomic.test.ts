import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import test from "node:test";
import pg from "pg";
import { parseEvent, type StoredEvent } from "@autopilot/contracts";
import { bootDatabase, connectPg, type Db } from "../db";
import { openMemoryDb } from "../db/testing";
import { PROJECTION_EVENT_FILTER, project, refreshWorkstream } from "./projector";
import { EventStore } from "./store";

const ROUNDS = 5;
const CONCURRENT = 30;

/** A fresh database on the server `TEST_DATABASE_URL` names, dropped afterwards. */
async function freshPostgres(t: test.TestContext, url: string): Promise<Db> {
  const name = `autopilot_test_${randomBytes(4).toString("hex")}`;
  const admin = new pg.Client({ connectionString: url });
  await admin.connect();
  await admin.query(`create database ${name}`);
  const target = new URL(url);
  target.pathname = `/${name}`;
  const db = connectPg(target.toString());
  t.after(async () => {
    await db.close();
    await admin.query(`drop database ${name} with (force)`);
    await admin.end();
  });
  await bootDatabase(db, { seedTools: false });
  return db;
}

async function seed(db: Db) {
  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'P', 'p')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_1', 'proj_1', 'W', 'ws/w')`);
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1', 'ws_1', 'T')`);
  await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ('run_1', 'task_1', 'ws_1', 'scripted', 'running')`);
}

/** What a rebuild from the whole log produces, and what the table holds. */
async function projectedAndStored(db: Db) {
  const events = await db.rows<StoredEvent>(
    `select seq, workstream_id as "workstreamId", run_id as "runId", type, payload, actor_id as "actorId", created_at as "createdAt"
       from events where workstream_id = 'ws_1' and ${PROJECTION_EVENT_FILTER} order by seq asc`,
  );
  const rebuilt = project(events);
  const row = await db.one<{ status: string; stats: unknown; version: string }>(`select status, stats, version from workstreams where id = 'ws_1'`);
  return {
    rebuilt: { status: rebuilt.status, stats: rebuilt.stats, version: Number(events.at(-1)?.seq ?? 0) },
    stored: { status: row!.status, stats: typeof row!.stats === "string" ? JSON.parse(row!.stats) : row!.stats, version: Number(row!.version) },
  };
}

async function appendConcurrently(db: Db) {
  const store = new EventStore(db);
  await store.append("ws_1", [
    parseEvent({ type: "run.queued", payload: { runId: "run_1", taskId: "task_1", attempt: 1, adapter: "scripted", model: "" } }),
    parseEvent({ type: "run.started", payload: { runId: "run_1", adapter: "scripted", model: "" } }),
  ]);
  const published: Array<{ version: number; stepsDone: number }> = [];
  store.bus.on("message", (message) => {
    if (message.kind === "workstream") published.push({ version: message.workstream.version, stepsDone: message.workstream.stats.stepsDone });
  });
  for (let round = 0; round < ROUNDS; round += 1) {
    await Promise.all(
      Array.from({ length: CONCURRENT }, (_, i) =>
        store.append("ws_1", [
          parseEvent({ type: "run.progress", payload: { runId: "run_1", message: `step ${i}`, step: round * CONCURRENT + i + 1, total: ROUNDS * CONCURRENT } }),
        ]),
      ),
    );
    const { rebuilt, stored } = await projectedAndStored(db);
    assert.deepEqual(stored, rebuilt, `round ${round}: the projection equals a rebuild from the log`);
  }
  return published;
}

test("concurrent appends to one workstream leave the projection equal to a rebuild (Postgres)", async (t) => {
  const url = process.env.TEST_DATABASE_URL;
  if (!url) return t.skip("set TEST_DATABASE_URL to a Postgres server to run this");
  const db = await freshPostgres(t, url);
  await seed(db);
  const published = await appendConcurrently(db);
  const versions = published.map((p) => p.version);
  assert.equal(new Set(versions).size, versions.length, "every published view carries its own version");
});

test("concurrent appends to one workstream leave the projection equal to a rebuild (PGlite)", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seed(db);
  await appendConcurrently(db);
});

test("a rebuild reproduces the stored projection and its version", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seed(db);
  await appendConcurrently(db);
  const before = await projectedAndStored(db);
  await db.rows(`update workstreams set status = 'queued', stats = '{}'::jsonb, version = 0 where id = 'ws_1'`);
  await refreshWorkstream(db, "ws_1");
  assert.deepEqual((await projectedAndStored(db)).stored, before.stored);
});
