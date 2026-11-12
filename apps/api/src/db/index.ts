import { mkdir, readFile, unlink, writeFile } from "node:fs/promises";
import path from "node:path";
import { PGlite } from "@electric-sql/pglite";
import pg from "pg";
import { migrateChatStore } from "./chat-store-migration";
import { migrateChatTurns } from "./chat-turns-migration";
import { MIGRATIONS, SCHEMA, splitSchema } from "./schema";
import { seedToolCatalog } from "../domain/tools";

export interface Db {
  rows<T = any>(sql: string, params?: unknown[]): Promise<T[]>;
  one<T = any>(sql: string, params?: unknown[]): Promise<T | null>;
  exec(sql: string): Promise<void>;
  tx<T>(fn: (db: Db) => Promise<T>): Promise<T>;
  close(): Promise<void>;
}

/**
 * PGlite is a single WASM instance, so all statements are serialised through
 * one chain. `tx` hands out an inner handle that bypasses the chain, otherwise
 * the transaction body would deadlock waiting for its own lock.
 */
let chain: Promise<unknown> = Promise.resolve();
function serialize<T>(fn: () => Promise<T>): Promise<T> {
  const run = chain.then(fn, fn);
  chain = run.then(
    () => undefined,
    () => undefined,
  );
  return run;
}

export function attachHelpers(base: Omit<Db, "one">): Db {
  return {
    ...base,
    one: async <T>(sql: string, params: unknown[] = []) => {
      const rows = await base.rows<T>(sql, params);
      return rows[0] ?? null;
    },
  };
}

/**
 * One process per data directory.
 *
 * PGlite is a single embedded instance with no cross-process locking. Two
 * processes over the same files (a stale dev server plus the desktop app, say)
 * corrupt each other's state, and the failure surfaces as an opaque WASM abort.
 * Refuse to start instead, and say which process already owns the directory.
 */
export async function acquireDataDirLock(dir: string): Promise<() => Promise<void>> {
  const lockPath = path.join(dir, "autopilot.lock");
  await mkdir(dir, { recursive: true });

  // Exclusive create, so two processes starting together cannot both read a
  // stale lock and both take it.
  for (let attempt = 0; ; attempt += 1) {
    try {
      await writeFile(lockPath, `${process.pid} ${new Date().toISOString()}\n`, { encoding: "utf8", flag: "wx" });
      break;
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "EEXIST" || attempt > 0) {
        if ((err as NodeJS.ErrnoException).code === "EEXIST") {
          throw new Error(`Another Autopilot process took ${lockPath} while this one was starting.`);
        }
        throw err;
      }
    }
    let pid = Number.NaN;
    try {
      pid = Number((await readFile(lockPath, "utf8")).trim().split(/\s+/)[0]);
    } catch {
      /* unreadable: treat as stale */
    }
    if (Number.isFinite(pid) && pid > 0 && pid !== process.pid && isProcessAlive(pid)) {
      throw new Error(
        `Another Autopilot process (pid ${pid}) is already using ${dir}. ` +
          "Two processes over one database corrupt it — stop the other one first.",
      );
    }
    await unlink(lockPath).catch(() => undefined);
  }
  // A racer that judged the same stale lock may have removed ours; whoever's pid
  // is in the file after the dust settles owns the directory.
  await new Promise((resolve) => setTimeout(resolve, 150));
  const owner = Number((await readFile(lockPath, "utf8").catch(() => "")).trim().split(/\s+/)[0]);
  if (owner !== process.pid) {
    throw new Error(`Another Autopilot process took ${lockPath} while this one was starting.`);
  }
  return async () => {
    try {
      const current = await readFile(lockPath, "utf8");
      if (Number(current.trim().split(/\s+/)[0]) === process.pid) await unlink(lockPath);
    } catch {
      /* already gone */
    }
  };
}

function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    // EPERM means it exists but belongs to someone else; ESRCH means it is gone.
    return (err as NodeJS.ErrnoException).code === "EPERM";
  }
}

/**
 * Tables first, then column migrations, then indexes: an index may reference a
 * column only a migration can add.
 */
export async function bootSchema(db: { exec(sql: string): Promise<unknown> }): Promise<void> {
  const schema = splitSchema(SCHEMA);
  // These lines are the difference between "it aborted" and knowing which phase.
  if (process.env.AUTOPILOT_DB_LOG) console.error("[db] applying tables");
  await db.exec(schema.tables);
  if (process.env.AUTOPILOT_DB_LOG) console.error(`[db] applying ${MIGRATIONS.length} migration(s)`);
  for (const migration of MIGRATIONS) await db.exec(migration);
  if (schema.indexes) {
    if (process.env.AUTOPILOT_DB_LOG) console.error("[db] applying indexes");
    await db.exec(schema.indexes);
  }
  if (process.env.AUTOPILOT_DB_LOG) console.error("[db] schema ready");
}

/**
 * Schema, then the data migrations that need queries and transactions.
 *
 * `seedTools` is opt-out for tools that create a schema-only database (the
 * Postgres export target): the application catalog is installed data, not
 * schema, and seeding it would make an empty target look occupied.
 */
export async function bootDatabase(db: Db, options: { seedTools?: boolean } = {}): Promise<void> {
  await bootSchema(db);
  await migrateChatStore(db);
  await migrateChatTurns(db);
  // Preserve the tool set an install had before the shared library existed.
  // The seed is idempotent and never re-adds a grant the user revoked.
  if (options.seedTools !== false) await seedToolCatalog(db);
  if (process.env.AUTOPILOT_DB_LOG) console.error("[db] data migrations done");
}

async function openPglite(dataDir: string): Promise<Db> {
  const dir = path.resolve(dataDir);
  const releaseLock = await acquireDataDirLock(dir);
  await mkdir(dir, { recursive: true });
  // Memory is configurable because a large install can otherwise abort inside
  // WASM while applying the schema, with no JS stack to diagnose.
  const memoryMb = Number(process.env.AUTOPILOT_DB_MEMORY_MB ?? 0);
  const options: Record<string, unknown> = {};
  if (memoryMb > 0) options.initialMemory = memoryMb * 1024 * 1024;

  // Recovery knobs for a database that aborts while starting up. Postgres can
  // skip damaged pages and checksum failures; without them a single torn page
  // from an unclean shutdown (or two processes on one directory) aborts the
  // whole server before any query runs.
  if (process.env.AUTOPILOT_DB_RECOVERY === "1") {
    options.postgresqlconf = [
      "zero_damaged_pages=on",
      "ignore_checksum_failure=on",
      "ignore_invalid_pages=on",
      "full_page_writes=off",
    ];
    console.error("[db] recovery mode: damaged pages will be zeroed");
  }

  const client = new PGlite(path.join(dir, "pgdata"), Object.keys(options).length > 0 ? (options as never) : undefined);
  await client.waitReady;

  const rawRows = async <T>(sql: string, params: unknown[] = []) => {
    const res = await client.query(sql, params as any[]);
    return res.rows as T[];
  };

  const db = attachHelpers({
    rows: <T>(sql: string, params: unknown[] = []) => serialize(() => rawRows<T>(sql, params)),
    exec: (sql: string) =>
      serialize(async () => {
        await client.exec(sql);
      }),
    tx: <T>(fn: (db: Db) => Promise<T>) =>
      serialize(async () => {
        await client.exec("BEGIN");
        const inner = attachHelpers({
          rows: <R>(sql: string, params: unknown[] = []) => rawRows<R>(sql, params),
          exec: async (sql: string) => {
            await client.exec(sql);
          },
          tx: <R>(f: (d: Db) => Promise<R>) => f(inner),
          close: async () => {},
        });
        try {
          const result = await fn(inner);
          await client.exec("COMMIT");
          return result;
        } catch (err) {
          await client.exec("ROLLBACK");
          throw err;
        }
      }),
    close: async () => {
      await client.close();
      await releaseLock();
    },
  });

  await bootDatabase(db);
  return db;
}

/** A Db over a Postgres URL, without booting the schema. */
export function connectPg(url: string): Db {
  const pool = new pg.Pool({ connectionString: url, max: 10 });
  return attachHelpers({
    rows: async <T>(sql: string, params: unknown[] = []) => {
      const res = await pool.query(sql, params as any[]);
      return res.rows as T[];
    },
    exec: async (sql: string) => {
      await pool.query(sql);
    },
    tx: async <T>(fn: (db: Db) => Promise<T>) => {
      const client = await pool.connect();
      try {
        await client.query("BEGIN");
        const inner = attachHelpers({
          rows: async <R>(sql: string, params: unknown[] = []) =>
            (await client.query(sql, params as any[])).rows as R[],
          exec: async (sql: string) => {
            await client.query(sql);
          },
          tx: <R>(f: (d: Db) => Promise<R>) => f(inner),
          close: async () => {},
        });
        const result = await fn(inner);
        await client.query("COMMIT");
        return result;
      } catch (err) {
        await client.query("ROLLBACK");
        throw err;
      } finally {
        client.release();
      }
    },
    close: async () => {
      await pool.end();
    },
  });
}

async function openPg(url: string): Promise<Db> {
  const db = connectPg(url);
  await bootDatabase(db);
  return db;
}

let singleton: Db | null = null;

export async function openDb(): Promise<Db> {
  if (singleton) return singleton;
  const url = process.env.DATABASE_URL?.trim();
  singleton = url ? await openPg(url) : await openPglite(process.env.DATA_DIR ?? ".data");
  return singleton;
}

export function toIso(value: unknown): string | null {
  if (!value) return null;
  if (value instanceof Date) return value.toISOString();
  return String(value);
}
