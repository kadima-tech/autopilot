import { bootDatabase, type Db } from "./index";
import { DEFAULT_PROFILE_ID } from "@autopilot/contracts";

/**
 * Copy an embedded (PGlite) install into a Postgres database.
 *
 * Rows travel as Postgres' own JSON rendering (`row_to_json` on the source,
 * `json_populate_recordset` on the target), so timestamps keep their
 * microseconds, jsonb keeps its exact numerics and no value passes through a
 * JavaScript number. Everything happens in one target transaction: an export
 * that fails or is interrupted leaves the target as empty as it was, and the
 * source is never written, so the remedy is always "run it again".
 */

export interface ColumnInfo {
  name: string;
  type: string;
}

export interface TableInfo {
  name: string;
  columns: ColumnInfo[];
  primaryKey: string[];
}

export interface ForeignKey {
  name: string;
  table: string;
  references: string;
  definition: string;
}

export interface SchemaInfo {
  tables: Map<string, TableInfo>;
  foreignKeys: ForeignKey[];
  /** `table.column` → owned sequence name. */
  sequences: Map<string, string>;
}

/** A rewrite of absolute paths under the source data directory. */
export interface PathRule {
  table: string;
  column: string;
  /** What the rule touches, for the report. */
  label: string;
  /** Rows the rule rewrites. $1 = source prefix. */
  predicate: string;
  /** The column's value after the rewrite. $1 = source prefix, $2 = target prefix. */
  expression: string;
}

export interface TablePlan {
  name: string;
  rows: number;
}

export interface FlaggedPaths {
  table: string;
  column: string;
  rows: number;
  samples: string[];
  note: string;
}

export interface LeftoverPaths {
  table: string;
  column: string;
  /** For events: the event type; otherwise null. */
  kind: string | null;
  rows: number;
}

export interface SequencePlan {
  table: string;
  column: string;
  sequence: string;
  /** The sequence position on the source (last value handed out), if it exists there. */
  sourcePosition: string | null;
}

export interface ExportPlan {
  sourcePrefix: string;
  targetPrefix: string;
  tables: TablePlan[];
  skippedLegacy: TablePlan[];
  /** Constraints that cannot be satisfied in table order (self-references, cycles). */
  deferredForeignKeys: ForeignKey[];
  sequences: SequencePlan[];
  rewrites: Array<{ rule: PathRule; rows: number }>;
  leftovers: LeftoverPaths[];
  flagged: FlaggedPaths[];
  warnings: string[];
}

export interface TableResult {
  name: string;
  rows: number;
  fingerprint: string;
}

export interface ExportResult {
  plan: ExportPlan;
  tables: TableResult[];
  sequences: Array<SequencePlan & { next: string }>;
  rewrites: Array<{ rule: PathRule; rows: number }>;
  durationMs: number;
}

export interface ExportOptions {
  /** Rows read from the source per statement. */
  batchRows?: number;
  /** Upper bound on one insert statement's JSON payload, in characters. */
  batchChars?: number;
  /** Truncate a target that already holds rows instead of refusing. */
  forceEmptyTarget?: boolean;
  log?: (message: string) => void;
  /** Test hook: runs after each table is copied, inside the target transaction. */
  afterTable?: (table: string) => Promise<void> | void;
}

/** Columns that point into a user's own checkout or config, not the data directory. */
const USER_PATH_NOTES: Record<string, string> = {
  "repos.source_path": "the repository's checkout on this machine; the target seeds the mirror from remote_url instead",
  "harness_profiles.source_path": "a harness config directory on this machine; re-create the profile on the target",
  "workstreams.external_path": "an imported Conductor workspace on this machine; only shown for reference",
  "repo_local_sources.path": "a checkout on someone's computer; only a worker on that computer reads it, as a seed",
};

/** Session settings that make the JSON rendering of a row identical on both servers. */
const RENDER_SETTINGS = ["timezone = 'UTC'", "intervalstyle = 'postgres'", "extra_float_digits = 1"];

export const quoteIdent = (name: string) => `"${name.replace(/"/g, '""')}"`;

/** Only the parameters a statement references: Postgres rejects a parameter it cannot type. */
function bind(sql: string, params: unknown[]): unknown[] {
  const highest = Math.max(0, ...[...sql.matchAll(/\$(\d+)/g)].map((m) => Number(m[1])));
  return params.slice(0, highest);
}

export function normalizePrefix(prefix: string): string {
  const trimmed = prefix.trim().replace(/\/+$/, "");
  if (!trimmed.startsWith("/")) throw new Error(`Path prefix must be absolute: ${prefix}`);
  return trimmed;
}

/** Fix the rendering settings for a source session (session-wide; the source is a private snapshot). */
export async function prepareSourceSession(source: Db): Promise<void> {
  for (const setting of RENDER_SETTINGS) await source.exec(`set ${setting}`);
}

async function prepareTxSession(tx: Db): Promise<void> {
  for (const setting of RENDER_SETTINGS) await tx.exec(`set local ${setting}`);
}

export async function describeSchema(db: Db): Promise<SchemaInfo> {
  const columns = await db.rows<{ table: string; column: string; type: string }>(
    `select c.relname as table, a.attname as column, format_type(a.atttypid, a.atttypmod) as type
       from pg_attribute a
       join pg_class c on c.oid = a.attrelid
       join pg_namespace n on n.oid = c.relnamespace
      where n.nspname = 'public' and c.relkind in ('r', 'p') and a.attnum > 0 and not a.attisdropped
      order by c.relname, a.attnum`,
  );
  const keys = await db.rows<{ table: string; column: string }>(
    `select c.relname as table, a.attname as column
       from pg_index i
       join pg_class c on c.oid = i.indrelid
       join pg_namespace n on n.oid = c.relnamespace
       cross join lateral unnest(i.indkey) with ordinality as k(attnum, ord)
       join pg_attribute a on a.attrelid = c.oid and a.attnum = k.attnum
      where n.nspname = 'public' and i.indisprimary
      order by c.relname, k.ord`,
  );
  const foreignKeys = await db.rows<ForeignKey>(
    `select con.conname as name, c.relname as table, f.relname as references, pg_get_constraintdef(con.oid) as definition
       from pg_constraint con
       join pg_class c on c.oid = con.conrelid
       join pg_class f on f.oid = con.confrelid
       join pg_namespace n on n.oid = c.relnamespace
      where con.contype = 'f' and n.nspname = 'public'
      order by c.relname, con.conname`,
  );
  const sequences = await db.rows<{ table: string; column: string; sequence: string }>(
    `select c.relname as table, a.attname as column, s.relname as sequence
       from pg_depend d
       join pg_class s on s.oid = d.objid and s.relkind = 'S'
       join pg_class c on c.oid = d.refobjid
       join pg_attribute a on a.attrelid = c.oid and a.attnum = d.refobjsubid
       join pg_namespace n on n.oid = c.relnamespace
      where d.deptype in ('a', 'i') and n.nspname = 'public'
      order by 1, 2`,
  );

  const tables = new Map<string, TableInfo>();
  for (const row of columns) {
    const table = tables.get(row.table) ?? { name: row.table, columns: [], primaryKey: [] };
    table.columns.push({ name: row.column, type: row.type });
    tables.set(row.table, table);
  }
  for (const row of keys) tables.get(row.table)?.primaryKey.push(row.column);
  return {
    tables,
    foreignKeys,
    sequences: new Map(sequences.map((row) => [`${row.table}.${row.column}`, row.sequence])),
  };
}

/** Tables in an order where every parent precedes its children, plus the constraints that order cannot satisfy. */
export function foreignKeyOrder(tables: string[], foreignKeys: ForeignKey[]): { order: string[]; deferred: ForeignKey[] } {
  const names = new Set(tables);
  const parents = new Map<string, Set<string>>(tables.map((name) => [name, new Set<string>()]));
  const deferred: ForeignKey[] = [];
  for (const fk of foreignKeys) {
    if (!names.has(fk.table) || !names.has(fk.references)) continue;
    if (fk.table === fk.references) deferred.push(fk);
    else parents.get(fk.table)!.add(fk.references);
  }

  const order: string[] = [];
  const placed = new Set<string>();
  const remaining = [...tables].sort();
  while (remaining.length > 0) {
    const next = remaining.find((name) => [...parents.get(name)!].every((parent) => placed.has(parent)));
    if (!next) {
      // A cycle: copy the rest alphabetically with every constraint among them deferred.
      const cyclic = new Set(remaining);
      for (const fk of foreignKeys) {
        if (fk.table !== fk.references && cyclic.has(fk.table) && cyclic.has(fk.references)) deferred.push(fk);
      }
      order.push(...remaining);
      break;
    }
    order.push(next);
    placed.add(next);
    remaining.splice(remaining.indexOf(next), 1);
  }
  return { order, deferred };
}

/** The rewrites applied to the copied rows. Every text column is covered; jsonb only where the app reads a path back. */
export function pathRules(schema: SchemaInfo): PathRule[] {
  const rules: PathRule[] = [];
  for (const table of [...schema.tables.values()].sort((a, b) => a.name.localeCompare(b.name))) {
    for (const column of table.columns) {
      if (column.type !== "text" && !column.type.startsWith("character varying")) continue;
      const c = quoteIdent(column.name);
      rules.push({
        table: table.name,
        column: column.name,
        label: `${table.name}.${column.name}`,
        predicate: `(${c} = $1 or starts_with(${c}, $1 || '/'))`,
        expression: `$2 || substr(${c}, length($1) + 1)`,
      });
    }
  }
  if (schema.tables.get("events")?.columns.some((c) => c.name === "payload")) {
    const value = `(payload ->> 'worktree')`;
    rules.push({
      table: "events",
      column: "payload",
      label: "events.payload.worktree (run.leased)",
      predicate: `(type = 'run.leased' and jsonb_typeof(payload -> 'worktree') = 'string' and (${value} = $1 or starts_with(${value}, $1 || '/')))`,
      expression: `jsonb_set(payload, '{worktree}', to_jsonb($2 || substr(${value}, length($1) + 1)))`,
    });
  }
  return rules;
}

/** One SQL expression per column: the rewritten value where a rule applies, the column otherwise. */
function rewrittenColumns(table: TableInfo, rules: PathRule[]): Map<string, string> {
  const result = new Map<string, string>();
  for (const column of table.columns) {
    let expression = quoteIdent(column.name);
    for (const rule of rules) {
      if (rule.table !== table.name || rule.column !== column.name) continue;
      expression = `(case when ${rule.predicate} then ${rule.expression} else ${expression} end)`;
    }
    result.set(column.name, expression);
  }
  return result;
}

/**
 * An order-independent fingerprint of a table's contents.
 *
 * Each row is rendered with its columns in name order (an old install's columns
 * were appended by migrations, so physical order differs from a fresh schema),
 * hashed, and the hashes summed as exact numerics. Summing avoids sorting by a
 * text key, whose collation differs between PGlite and the server.
 */
export function fingerprintSql(table: TableInfo, expressions?: Map<string, string>): string {
  const columns = [...table.columns].map((c) => c.name).sort();
  const parts: string[] = [];
  for (let i = 0; i < columns.length; i += 90) {
    const chunk = columns.slice(i, i + 90).map((name) => expressions?.get(name) ?? quoteIdent(name));
    parts.push(`json_build_array(${chunk.join(", ")})::text`);
  }
  return `select count(*)::text as rows,
                 coalesce(sum(('x' || substr(h, 1, 16))::bit(64)::bigint::numeric), 0)::text as a,
                 coalesce(sum(('x' || substr(h, 17, 16))::bit(64)::bigint::numeric), 0)::text as b
            from (select md5(${parts.join(" || '|' || ")}) as h from ${quoteIdent(table.name)}) rows`;
}

async function fingerprint(db: Db, table: TableInfo, params: unknown[] = [], expressions?: Map<string, string>) {
  const sql = fingerprintSql(table, expressions);
  const row = await db.one<{ rows: string; a: string; b: string }>(sql, bind(sql, params));
  return { rows: Number(row?.rows ?? 0), fingerprint: `${row?.a ?? 0}:${row?.b ?? 0}` };
}

/**
 * Tables on the target that already hold rows. Booting an empty database
 * writes `schema_markers` and the default profile, so those alone do not count.
 */
export async function targetContents(target: Db): Promise<Array<{ table: string; rows: number }>> {
  const tables = await target.rows<{ name: string }>(
    `select c.relname as name from pg_class c join pg_namespace n on n.oid = c.relnamespace
      where n.nspname = 'public' and c.relkind in ('r', 'p') order by 1`,
  );
  const occupied: Array<{ table: string; rows: number }> = [];
  for (const { name } of tables) {
    if (name === "schema_markers") continue;
    const booted = name === "profiles" ? ` where id <> '${DEFAULT_PROFILE_ID}'` : "";
    const row = await target.one<{ n: string }>(`select count(*)::text as n from ${quoteIdent(name)}${booted}`);
    const rows = Number(row?.n ?? 0);
    if (rows > 0) occupied.push({ table: name, rows });
  }
  return occupied;
}

function sameColumns(a: TableInfo, b: TableInfo): string | null {
  const left = new Map(a.columns.map((c) => [c.name, c.type]));
  const right = new Map(b.columns.map((c) => [c.name, c.type]));
  const missing = [...right.keys()].filter((name) => !left.has(name));
  const extra = [...left.keys()].filter((name) => !right.has(name));
  const retyped = [...right.entries()].filter(([name, type]) => left.has(name) && left.get(name) !== type).map(([name]) => name);
  if (missing.length + extra.length + retyped.length === 0) return null;
  const parts = [];
  if (missing.length) parts.push(`missing ${missing.join(", ")}`);
  if (extra.length) parts.push(`unexpected ${extra.join(", ")}`);
  if (retyped.length) parts.push(`different type for ${retyped.join(", ")}`);
  return `${a.name}: ${parts.join("; ")}`;
}

/**
 * Everything the export will do, read-only.
 *
 * `reference` carries the schema the target will have: the booted target
 * itself, or an in-memory database booted for a dry run.
 */
export async function planExport(source: Db, reference: Db, prefixes: { source: string; target: string }): Promise<ExportPlan> {
  const sourcePrefix = normalizePrefix(prefixes.source);
  const targetPrefix = normalizePrefix(prefixes.target);
  const sourceSchema = await describeSchema(source);
  const targetSchema = await describeSchema(reference);
  const warnings: string[] = [];

  const problems: string[] = [];
  for (const table of targetSchema.tables.values()) {
    const found = sourceSchema.tables.get(table.name);
    if (!found) {
      problems.push(`${table.name}: missing on the source`);
      continue;
    }
    const diff = sameColumns(found, table);
    if (diff) problems.push(diff);
  }
  const skippedLegacy: TablePlan[] = [];
  for (const name of [...sourceSchema.tables.keys()].sort()) {
    if (targetSchema.tables.has(name)) continue;
    if (name.endsWith("_legacy")) {
      const row = await source.one<{ n: string }>(`select count(*)::text as n from ${quoteIdent(name)}`);
      skippedLegacy.push({ name, rows: Number(row?.n ?? 0) });
    } else {
      problems.push(`${name}: exists on the source but not in this build's schema`);
    }
  }
  if (problems.length > 0) {
    throw new Error(
      `The source schema does not match this build's schema:\n  ${problems.join("\n  ")}\n` +
        "Start the current build on the source install once (or run `pnpm --filter @autopilot/api db:maintenance`) " +
        "so its migrations apply, stop it, and export again.",
    );
  }

  const { order, deferred } = foreignKeyOrder([...targetSchema.tables.keys()], targetSchema.foreignKeys);
  const tables: TablePlan[] = [];
  for (const name of order) {
    const row = await source.one<{ n: string }>(`select count(*)::text as n from ${quoteIdent(name)}`);
    tables.push({ name, rows: Number(row?.n ?? 0) });
  }

  const sequences: SequencePlan[] = [];
  for (const [key, sequence] of targetSchema.sequences) {
    const [table, column] = key.split(".") as [string, string];
    const sourceSequence = sourceSchema.sequences.get(key);
    let sourcePosition: string | null = null;
    if (sourceSequence) {
      const state = await source.one<{ last_value: string; is_called: boolean }>(
        `select last_value::text as last_value, is_called from ${quoteIdent(sourceSequence)}`,
      );
      if (state) sourcePosition = state.is_called ? state.last_value : String(BigInt(state.last_value) - 1n);
    }
    sequences.push({ table, column, sequence, sourcePosition });
  }

  const rules = pathRules(targetSchema);
  const rewrites: Array<{ rule: PathRule; rows: number }> = [];
  for (const rule of rules) {
    const row = await source.one<{ n: string }>(
      `select count(*)::text as n from ${quoteIdent(rule.table)} where ${rule.predicate}`,
      [sourcePrefix],
    );
    const rows = Number(row?.n ?? 0);
    if (rows > 0) rewrites.push({ rule, rows });
  }

  const leftovers: LeftoverPaths[] = [];
  const flagged: FlaggedPaths[] = [];
  for (const table of targetSchema.tables.values()) {
    const expressions = rewrittenColumns(table, rules);
    for (const column of table.columns) {
      const isText = column.type === "text" || column.type.startsWith("character varying");
      if (!isText && column.type !== "jsonb" && column.type !== "json" && !column.type.endsWith("[]")) continue;
      const after = expressions.get(column.name)!;
      const kind = table.name === "events" ? "type" : "null::text";
      const leftoverSql = `select ${kind} as kind, count(*)::text as n from ${quoteIdent(table.name)}
          where strpos((${after})::text, $1 || '/') > 0 group by 1 order by 1`;
      const rows = await source.rows<{ kind: string | null; n: string }>(leftoverSql, bind(leftoverSql, [sourcePrefix, targetPrefix]));
      for (const row of rows) leftovers.push({ table: table.name, column: column.name, kind: row.kind, rows: Number(row.n) });

      if (!isText) continue;
      const c = quoteIdent(column.name);
      const other = await source.one<{ n: string; samples: string[] | null }>(
        `select count(*)::text as n, (array_agg(distinct ${c}))[1:3] as samples from ${quoteIdent(table.name)}
          where ${c} ~ '^/[^\\n]*$' and not (${c} = $1 or starts_with(${c}, $1 || '/'))`,
        [sourcePrefix],
      );
      const count = Number(other?.n ?? 0);
      if (count > 0) {
        const key = `${table.name}.${column.name}`;
        flagged.push({
          table: table.name,
          column: column.name,
          rows: count,
          samples: other?.samples ?? [],
          note: USER_PATH_NOTES[key] ?? "an absolute path outside the data directory; check it exists on the target",
        });
      }
    }
  }

  if (sourceSchema.tables.has("repos")) {
    const outside = await source.one<{ n: string }>(
      `select count(*)::text as n from repos where not (mirror_path = $1 or starts_with(mirror_path, $1 || '/'))`,
      [sourcePrefix],
    );
    const localOnly = await source.rows<{ name: string }>(
      `select name from repos where coalesce(remote_url, '') = '' order by name`,
    );
    if (localOnly.length > 0) {
      warnings.push(
        `${localOnly.length} repo(s) have no remote_url (${localOnly.map((r) => r.name).join(", ")}): the target can only use ` +
          "their mirror if it is in the tarball; it cannot seed one from a checkout on this machine.",
      );
    }
    if (Number(outside?.n ?? 0) > 0) {
      warnings.push(
        `${outside?.n} repos.mirror_path value(s) are not under ${sourcePrefix}: the database was written by an install at ` +
          "another path. Pass the prefix it stored with --source-prefix (see the flagged paths below).",
      );
    }
  }

  return { sourcePrefix, targetPrefix, tables, skippedLegacy, deferredForeignKeys: deferred, sequences, rewrites, leftovers, flagged, warnings };
}

async function copyTable(source: Db, tx: Db, table: TableInfo, options: Required<Pick<ExportOptions, "batchRows" | "batchChars">>) {
  const name = quoteIdent(table.name);
  const columns = table.columns.map((c) => quoteIdent(c.name)).join(", ");
  const insert = `insert into ${name} (${columns}) select ${columns} from json_populate_recordset(null::${name}, $1::json)`;
  const flush = async (rows: string[]) => {
    let chunk: string[] = [];
    let size = 0;
    for (const row of rows) {
      if (chunk.length > 0 && size + row.length > options.batchChars) {
        await tx.rows(insert, [`[${chunk.join(",")}]`]);
        chunk = [];
        size = 0;
      }
      chunk.push(row);
      size += row.length + 1;
    }
    if (chunk.length > 0) await tx.rows(insert, [`[${chunk.join(",")}]`]);
  };

  if (table.primaryKey.length === 0) {
    const rows = await source.rows<{ j: string }>(`select row_to_json(t)::text as j from ${name} t`);
    await flush(rows.map((r) => r.j));
    return rows.length;
  }

  const key = table.primaryKey.map((c) => `t.${quoteIdent(c)}`).join(", ");
  const cursorKey = table.primaryKey.map((c) => `k.${quoteIdent(c)}`).join(", ");
  let cursor: string | null = null;
  let copied = 0;
  for (;;) {
    const rows: Array<{ j: string }> =
      cursor === null
        ? await source.rows(`select row_to_json(t)::text as j from ${name} t order by ${key} limit $1`, [options.batchRows])
        : await source.rows(
            `select row_to_json(t)::text as j from ${name} t
              where (${key}) > (select ${cursorKey} from json_populate_record(null::${name}, $2::json) k)
              order by ${key} limit $1`,
            [options.batchRows, cursor],
          );
    if (rows.length === 0) break;
    await flush(rows.map((r) => r.j));
    copied += rows.length;
    cursor = rows[rows.length - 1]!.j;
    if (rows.length < options.batchRows) break;
  }
  return copied;
}

/**
 * Boot the target's schema, then copy, verify and rewrite in one transaction.
 *
 * The caller has already checked the target is empty (`targetContents`) unless
 * it passed `forceEmptyTarget`.
 */
export async function runExport(
  source: Db,
  target: Db,
  prefixes: { source: string; target: string },
  options: ExportOptions = {},
): Promise<ExportResult> {
  const started = Date.now();
  const log = options.log ?? (() => undefined);
  const batchRows = Math.max(1, options.batchRows ?? 500);
  const batchChars = Math.max(1, options.batchChars ?? 8 * 1024 * 1024);

  if (!options.forceEmptyTarget) {
    const occupied = await targetContents(target);
    if (occupied.length > 0) {
      throw new Error(
        `The target database is not empty (${occupied.map((o) => `${o.table}: ${o.rows}`).join(", ")}). ` +
          "Point --to at a new database, or pass --force-empty-target to delete everything in it first.",
      );
    }
  }

  log("booting the schema on the target");
  // Schema only: the tool catalog is data and is copied from the source.
  await bootDatabase(target, { seedTools: false });
  const plan = await planExport(source, target, prefixes);
  for (const warning of plan.warnings) log(`warning: ${warning}`);
  const schema = await describeSchema(target);
  const rules = pathRules(schema);

  const sourceFingerprints = new Map<string, { rows: number; fingerprint: string }>();
  const expectedFinal = new Map<string, { rows: number; fingerprint: string }>();
  for (const { name } of plan.tables) {
    const table = schema.tables.get(name)!;
    sourceFingerprints.set(name, await fingerprint(source, table));
    expectedFinal.set(name, await fingerprint(source, table, [plan.sourcePrefix, plan.targetPrefix], rewrittenColumns(table, rules)));
  }

  const result = await target.tx(async (tx) => {
    await prepareTxSession(tx);
    const all = [...schema.tables.keys()].map(quoteIdent).join(", ");
    await tx.exec(`truncate table ${all} restart identity cascade`);
    for (const fk of plan.deferredForeignKeys) {
      await tx.exec(`alter table ${quoteIdent(fk.table)} drop constraint ${quoteIdent(fk.name)}`);
    }

    for (const { name, rows } of plan.tables) {
      const tableStarted = Date.now();
      const copied = await copyTable(source, tx, schema.tables.get(name)!, { batchRows, batchChars });
      if (copied !== rows) throw new Error(`${name}: read ${copied} row(s) from the source, expected ${rows}`);
      if (rows > 0) log(`copied ${name}: ${rows} row(s) in ${Date.now() - tableStarted}ms`);
      await options.afterTable?.(name);
    }

    for (const fk of plan.deferredForeignKeys) {
      await tx.exec(`alter table ${quoteIdent(fk.table)} add constraint ${quoteIdent(fk.name)} ${fk.definition}`);
    }

    const sequences: Array<SequencePlan & { next: string }> = [];
    for (const seq of plan.sequences) {
      const row = await tx.one<{ next: string }>(
        `select setval($1::regclass, greatest(coalesce(max(${quoteIdent(seq.column)}), 0), $2::bigint) + 1, false)::text as next
           from ${quoteIdent(seq.table)}`,
        [quoteIdent(seq.sequence), seq.sourcePosition ?? "0"],
      );
      sequences.push({ ...seq, next: row?.next ?? "1" });
    }

    for (const { name } of plan.tables) {
      const copied = await fingerprint(tx, schema.tables.get(name)!);
      const expected = sourceFingerprints.get(name)!;
      if (copied.rows !== expected.rows || copied.fingerprint !== expected.fingerprint) {
        throw new Error(
          `${name}: the copy does not match the source (rows ${copied.rows} vs ${expected.rows}, ` +
            `fingerprint ${copied.fingerprint} vs ${expected.fingerprint})`,
        );
      }
    }
    log(`verified ${plan.tables.length} table(s) against the source`);

    const rewrites: Array<{ rule: PathRule; rows: number }> = [];
    for (const rule of rules) {
      const changed = await tx.one<{ n: string }>(
        `with changed as (
           update ${quoteIdent(rule.table)} set ${quoteIdent(rule.column)} = ${rule.expression}
            where ${rule.predicate} returning 1
         ) select count(*)::text as n from changed`,
        [plan.sourcePrefix, plan.targetPrefix],
      );
      const rows = Number(changed?.n ?? 0);
      if (rows > 0) rewrites.push({ rule, rows });
    }
    return { sequences, rewrites };
  });

  const tables: TableResult[] = [];
  await target.tx(async (tx) => {
    await prepareTxSession(tx);
    for (const { name } of plan.tables) {
      const actual = await fingerprint(tx, schema.tables.get(name)!);
      const expected = expectedFinal.get(name)!;
      if (actual.rows !== expected.rows || actual.fingerprint !== expected.fingerprint) {
        throw new Error(
          `${name}: after the path rewrite the target does not match the source with the same rewrite applied ` +
            `(rows ${actual.rows} vs ${expected.rows}, fingerprint ${actual.fingerprint} vs ${expected.fingerprint})`,
        );
      }
      tables.push({ name, ...actual });
    }
  });

  return { plan, tables, sequences: result.sequences, rewrites: result.rewrites, durationMs: Date.now() - started };
}

export function formatPlan(plan: ExportPlan, result?: ExportResult): string {
  const lines: string[] = [];
  const done = new Map(result?.tables.map((t) => [t.name, t]) ?? []);
  lines.push(`Tables (foreign-key order), rows${result ? " and fingerprint after the rewrite" : ""}:`);
  for (const table of plan.tables) {
    const after = done.get(table.name);
    lines.push(`  ${table.name.padEnd(28)} ${String(table.rows).padStart(8)}${after ? `  ${after.fingerprint}` : ""}`);
  }
  const total = plan.tables.reduce((sum, t) => sum + t.rows, 0);
  lines.push(`  ${"total".padEnd(28)} ${String(total).padStart(8)}`);
  if (plan.skippedLegacy.length > 0) {
    lines.push("Skipped legacy archives (already merged into events/chat_turns at upgrade):");
    for (const table of plan.skippedLegacy) lines.push(`  ${table.name.padEnd(28)} ${String(table.rows).padStart(8)}`);
  }
  if (plan.deferredForeignKeys.length > 0) {
    lines.push(`Self-referencing constraints re-added after the copy: ${plan.deferredForeignKeys.map((fk) => `${fk.table}.${fk.name}`).join(", ")}`);
  }
  lines.push("Sequences:");
  const sequences = result?.sequences ?? plan.sequences;
  for (const seq of sequences) {
    const next = "next" in seq ? ` next value ${(seq as { next: string }).next}` : "";
    lines.push(`  ${seq.table}.${seq.column} (${seq.sequence}) source position ${seq.sourcePosition ?? "none"}${next}`);
  }
  lines.push(`Path rewrites ${plan.sourcePrefix} -> ${plan.targetPrefix}:`);
  const rewrites = result?.rewrites ?? plan.rewrites;
  if (rewrites.length === 0) lines.push("  none");
  for (const { rule, rows } of rewrites) lines.push(`  ${rule.label.padEnd(40)} ${String(rows).padStart(8)} row(s)`);
  if (plan.leftovers.length > 0) {
    lines.push("Mentions of the old data directory left as written (transcripts, logs, free text):");
    for (const left of plan.leftovers) {
      lines.push(`  ${`${left.table}.${left.column}${left.kind ? ` [${left.kind}]` : ""}`.padEnd(40)} ${String(left.rows).padStart(8)} row(s)`);
    }
  }
  if (plan.flagged.length > 0) {
    lines.push("Absolute paths outside the data directory (kept as is; they will not exist on the target):");
    for (const flag of plan.flagged) {
      lines.push(`  ${`${flag.table}.${flag.column}`.padEnd(40)} ${String(flag.rows).padStart(8)} row(s): ${flag.note}`);
      for (const sample of flag.samples) lines.push(`      e.g. ${sample}`);
    }
  }
  for (const warning of plan.warnings) lines.push(`WARNING: ${warning}`);
  return lines.join("\n");
}
