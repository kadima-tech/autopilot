import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { bootSchema, type Db } from "../../db";
import { CHAT_TURNS_MARKER, migrateChatTurns } from "../../db/chat-turns-migration";
import { openMemoryDb, wrapPglite } from "../../db/testing";
import { LEGACY_PLANNING_TURNS } from "./legacy-schema.fixture";

const quiet = { log: () => {} };

/** The pre-C6 design stage table and the planning_actions foreign key, as the old SCHEMA created them. */
const LEGACY_DESIGN_EXECUTIONS = `
create table design_executions (
  id text primary key,
  review_id text not null references design_reviews(id) on delete cascade,
  stage text not null,
  status text not null default 'queued',
  harness text not null,
  request jsonb not null,
  notes text not null default '',
  progress text not null default '',
  error text,
  runtime_id text,
  lease_id text,
  epoch integer not null default 0,
  expires_at timestamptz,
  created_at timestamptz not null default now()
);
create unique index design_execution_active_idx on design_executions(review_id) where status in ('queued','running');
alter table planning_actions add constraint planning_actions_turn_id_fkey foreign key (turn_id) references planning_turns(id);`;

const STATUSES = ["completed", "failed", "cancelled", "completed", "running", "queued"];

/** A database as an install had it before chat_turns: current tables plus the two legacy turn tables, filled. */
async function legacyDb(): Promise<Db> {
  const client = new PGlite();
  await client.waitReady;
  const db = wrapPglite(client);
  await bootSchema(db);
  await db.exec(`
    ${LEGACY_PLANNING_TURNS}
    ${LEGACY_DESIGN_EXECUTIONS}
    insert into projects (id, name, slug) values ('p1', 'One', 'one');
    insert into planning_conversations (id, project_id, title, kind) values
      ('pm1', 'p1', 'PM', 'pm'), ('bo1', 'p1', 'Breakout', 'breakout'), ('mcp1', 'p1', 'External', 'mcp');
    insert into design_reviews (id, project_id, title, brief, mode) values
      ('dr1', 'p1', 'Checkout', 'Brief', 'annotated-spec'), ('dr2', 'p1', 'Profile', 'Brief', 'annotated-spec');
  `);
  // Six turns per conversation; only the newest may be active, as the old unique index required.
  for (const conversation of ["pm1", "bo1", "mcp1"]) {
    for (let i = 0; i < STATUSES.length; i += 1) {
      const status = conversation === "mcp1" ? "completed" : i === STATUSES.length - 1 ? STATUSES[i] : STATUSES[i % 4];
      await db.rows(
        `insert into planning_turns (id, conversation_id, request_key, status, adapter, model, runtime_id, lease_id, token, epoch, expires_at, error, created_at, finished_at)
         values ($1, $2, $3, $4, 'codex', 'codex/m', 'rt', 'please_1', $5, 2, now() + interval '1 minute', $6, now() - ($7 || ' minutes')::interval, null)`,
        [`pturn_${conversation}_${i}`, conversation, `req_${i}`, status, status === "running" ? "tok" : null, status === "failed" ? "boom" : null, String(60 - i)],
      );
    }
  }
  await db.rows(
    `insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason) values ('a1', 'pm1', 'pturn_pm1_0', 'r1', '{}'::jsonb, 'why')`,
  );
  for (const [i, review, status] of [[0, "dr1", "completed"], [1, "dr1", "failed"], [2, "dr1", "running"], [3, "dr2", "queued"]] as const) {
    await db.rows(
      `insert into design_executions (id, review_id, stage, status, harness, request, notes, progress, error, runtime_id, lease_id, epoch, created_at)
       values ($1, $2, 'brief', $3, 'claude', $4::jsonb, 'notes', 'Designing…', null, 'rt', 'dl', 1, now() - ($5 || ' minutes')::interval)`,
      [`designrun_${i}`, review, status, JSON.stringify({ model: "claude/opus", objective: `o${i}` }), String(10 - i)],
    );
  }
  return db;
}

async function legacySnapshot(db: Db) {
  return {
    planning: await db.rows(
      `select id, conversation_id, request_key, status, adapter, model, runtime_id, lease_id, token, epoch, error from planning_turns order by id`,
    ),
    design: await db.rows(
      `select id, review_id, stage, status, harness, request, notes, progress, runtime_id, lease_id, epoch from design_executions order by id`,
    ),
  };
}

async function migratedSnapshot(db: Db) {
  return {
    planning: await db.rows(
      `select id, conversation_id, request_key, status, adapter, model, runtime_id, lease_id, token, epoch, error
         from chat_turns where surface in ('planning','breakout') order by id`,
    ),
    design: await db.rows(
      `select id, review_id, data->>'stage' as stage, status, adapter as harness, data->'request' as request,
              data->>'notes' as notes, progress, runtime_id, lease_id, epoch
         from chat_turns where surface = 'design' order by id`,
    ),
  };
}

const exists = async (db: Db, name: string) => Boolean((await db.one<{ t: string | null }>(`select to_regclass($1)::text as t`, [name]))?.t);

test("a fresh database has chat_turns, no legacy turn tables and nothing to move", async () => {
  const db = await openMemoryDb();
  try {
    assert.ok(await exists(db, "chat_turns"));
    for (const name of ["planning_turns", "design_executions", "planning_turns_legacy", "design_executions_legacy"]) {
      assert.equal(await exists(db, name), false, name);
    }
    assert.equal(await db.one(`select 1 from schema_markers where id = $1`, [CHAT_TURNS_MARKER]), null);
    assert.deepEqual(await migrateChatTurns(db, quiet), { planningMoved: 0, designMoved: 0 });
  } finally {
    await db.close();
  }
});

test("legacy turns move into chat_turns with every field, per surface, and the old tables are kept as legacy copies", async () => {
  const db = await legacyDb();
  try {
    const before = await legacySnapshot(db);
    assert.deepEqual(await migrateChatTurns(db, quiet), { planningMoved: 18, designMoved: 4 });
    assert.deepEqual(await migratedSnapshot(db), before);

    const surfaces = await db.rows(`select surface, chat_id, count(*)::int as n from chat_turns group by 1, 2 order by 1, 2`);
    assert.deepEqual(surfaces, [
      { surface: "breakout", chat_id: "bo1", n: 6 },
      { surface: "design", chat_id: "dr1", n: 3 },
      { surface: "design", chat_id: "dr2", n: 1 },
      { surface: "planning", chat_id: "mcp1", n: 6 },
      { surface: "planning", chat_id: "pm1", n: 6 },
    ]);
    const model = await db.one(`select model from chat_turns where id = 'designrun_0'`);
    assert.deepEqual(model, { model: "claude/opus" });

    for (const name of ["planning_turns", "design_executions"]) {
      assert.equal(await exists(db, name), false, `${name} is renamed`);
      assert.ok(await exists(db, `${name}_legacy`), `${name}_legacy is kept`);
    }
    assert.equal(await exists(db, "planning_one_active_turn"), false, "a downgrade can recreate the index");
    assert.equal(await exists(db, "design_execution_active_idx"), false);
    assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from planning_turns_legacy`))?.n, 18);

    // The planning_actions key into the legacy table is gone, so a new turn can record an action.
    await db.rows(
      `insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter) values ('pturn_new', 'planning', 'pm1', 'pm1', 'new', 'completed', 'codex')`,
    );
    await db.rows(`insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason) values ('a2', 'pm1', 'pturn_new', 'r2', '{}'::jsonb, 'why')`);

    // The one-active rule holds per chat in the new table.
    await assert.rejects(
      db.rows(`insert into chat_turns (id, surface, chat_id, conversation_id, request_key, adapter) values ('pturn_dup', 'planning', 'pm1', 'pm1', 'dup', 'codex')`),
      /chat_turns_one_active_idx/,
    );

    const marker = await db.one<{ detail: Record<string, { rows: number }> }>(`select detail from schema_markers where id = $1`, [CHAT_TURNS_MARKER]);
    assert.deepEqual(Object.values(marker!.detail).map((entry) => entry.rows).sort(), [18, 4]);
  } finally {
    await db.close();
  }
});

test("a second run is a no-op", async () => {
  const db = await legacyDb();
  try {
    await migrateChatTurns(db, quiet);
    const once = await db.rows(`select * from chat_turns order by id`);
    assert.deepEqual(await migrateChatTurns(db, quiet), { planningMoved: 0, designMoved: 0 });
    assert.deepEqual(await db.rows(`select * from chat_turns order by id`), once);
  } finally {
    await db.close();
  }
});

test("an interrupted migration leaves the legacy tables in place and resumes to the same result", async () => {
  const reference = await legacyDb();
  const db = await legacyDb();
  try {
    await migrateChatTurns(reference, quiet);
    const expected = await db.rows(`select id from planning_turns union all select id from design_executions order by 1`);

    let batches = 0;
    await assert.rejects(
      migrateChatTurns(db, {
        ...quiet,
        batch: 4,
        afterBatch: () => {
          batches += 1;
          if (batches === 2) throw new Error("killed");
        },
      }),
      /killed/,
    );
    assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from chat_turns`))?.n, 8, "two batches were committed");
    assert.ok(await exists(db, "planning_turns"), "nothing is renamed before the copy is verified");

    assert.deepEqual(await migrateChatTurns(db, { ...quiet, batch: 4 }), { planningMoved: 18, designMoved: 4 });
    assert.deepEqual((await db.rows(`select id from chat_turns order by id`)), expected);
    const strip = (rows: Record<string, unknown>[]) => rows.map(({ created_at: _c, expires_at: _e, ...rest }) => rest);
    assert.deepEqual(
      strip(await db.rows(`select * from chat_turns order by id`)),
      strip(await reference.rows(`select * from chat_turns order by id`)),
    );
  } finally {
    await db.close();
    await reference.close();
  }
});

test("turns an older build wrote after a downgrade are moved, merged into the legacy copy, and win over stale copies", async () => {
  const db = await legacyDb();
  try {
    await migrateChatTurns(db, quiet);
    // An older build recreates both tables and keeps writing: one new turn per
    // surface, and one row it had before is now finished.
    await db.exec(LEGACY_PLANNING_TURNS);
    await db.exec(LEGACY_DESIGN_EXECUTIONS.replace(/alter table planning_actions[^;]*;/, ""));
    await db.rows(`insert into planning_turns (id, conversation_id, request_key, status, adapter, model) values ('pturn_old', 'pm1', 'old', 'queued', 'codex', 'm')`);
    await db.rows(`insert into design_executions (id, review_id, stage, status, harness, request) values ('designrun_old', 'dr2', 'brief', 'queued', 'claude', '{}'::jsonb)`);

    assert.deepEqual(await migrateChatTurns(db, quiet), { planningMoved: 1, designMoved: 1 });
    assert.equal(await exists(db, "planning_turns"), false);
    assert.equal(await exists(db, "design_executions"), false);
    assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from planning_turns_legacy`))?.n, 19);
    assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from design_executions_legacy`))?.n, 5);

    // The new build's active turns on those chats were replaced by the older build's.
    const active = await db.rows(`select id, status from chat_turns where chat_id in ('pm1','dr2') and status in ('queued','running') order by id`);
    assert.deepEqual(active, [{ id: "designrun_old", status: "queued" }, { id: "pturn_old", status: "queued" }]);
    const superseded = await db.one<{ status: string; error: string }>(`select status, error from chat_turns where id = 'designrun_3'`);
    assert.equal(superseded?.status, "failed");
    assert.match(superseded?.error ?? "", /older Autopilot build/);
  } finally {
    await db.close();
  }
});

test("deleting a conversation or a review still deletes its turns", async () => {
  const db = await legacyDb();
  try {
    await migrateChatTurns(db, quiet);
    await db.rows(`delete from planning_actions`);
    await db.rows(`delete from planning_conversations where id = 'bo1'`);
    await db.rows(`delete from design_reviews where id = 'dr1'`);
    const left = await db.rows(`select chat_id, count(*)::int as n from chat_turns group by 1 order by 1`);
    assert.deepEqual(left, [{ chat_id: "dr2", n: 1 }, { chat_id: "mcp1", n: 6 }, { chat_id: "pm1", n: 6 }]);
  } finally {
    await db.close();
  }
});

test("chat_turns_all reads workstream runs beside stored turns", async () => {
  const db = await openMemoryDb();
  try {
    await db.exec(`
      insert into projects (id, name, slug) values ('p1', 'One', 'one');
      insert into workstreams (id, project_id, title, branch) values ('ws1', 'p1', 'Work', 'b1');
      insert into tasks (id, workstream_id, title) values ('t1', 'ws1', 'Task');
      insert into runs (id, task_id, workstream_id, adapter, model, status) values ('run1', 't1', 'ws1', 'codex', null, 'running');
      insert into planning_conversations (id, project_id, title) values ('pm1', 'p1', 'PM');
      insert into chat_turns (id, surface, chat_id, conversation_id, request_key, adapter, model) values ('pt1', 'planning', 'pm1', 'pm1', 'k', 'codex', 'm');
    `);
    const rows = await db.rows(`select id, surface, chat_id, status, adapter, model from chat_turns_all order by id`);
    assert.deepEqual(rows, [
      { id: "pt1", surface: "planning", chat_id: "pm1", status: "queued", adapter: "codex", model: "m" },
      { id: "run1", surface: "workstream", chat_id: "ws1", status: "running", adapter: "codex", model: "" },
    ]);
  } finally {
    await db.close();
  }
});
