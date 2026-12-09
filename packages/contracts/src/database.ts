import { readFileSync } from "node:fs";
import type { ToolParameter, ToolRole } from "./tools";

/**
 * The database schema both processes apply at boot, read from the same files
 * the Rust server compiles in (`autopilot_contracts::database`).
 */
const read = (file: string) => readFileSync(new URL(`../../../crates/contracts/data/database/${file}`, import.meta.url), "utf8");

export const SCHEMA = read("schema.sql");

/** Each migration in `migrations.sql`, in order: the text after each `-- migration` line. */
export const MIGRATIONS: string[] = splitMigrations(read("migrations.sql"));

export interface BuiltinTool {
  key: string;
  name: string;
  description: string;
  permission: string;
  parameters: ToolParameter[];
  roles: ToolRole[];
}

/** The tool catalog every install is seeded with, and the version an install records once it has it. */
export const BUILTIN_TOOL_SEED: { version: number; tools: BuiltinTool[] } = JSON.parse(read("builtin-tools.json"));

/** The demo project a fresh install starts with: its repository's files and the local runtime. */
export interface SeedProject {
  project: { id: string; name: string; slug: string };
  repo: { id: string; name: string; defaultBranch: string; commitMessage: string };
  runtime: { id: string; name: string; host: string; token: string; capabilities: Record<string, unknown> };
  files: Record<string, string>;
}

export const SEED_PROJECT: SeedProject = JSON.parse(read("seed-project.json"));

export function splitMigrations(sql: string): string[] {
  return sql
    .split(/^-- migration$/m)
    .slice(1)
    .map((migration) => migration.trim());
}

/**
 * Split the bootstrap SQL into tables and indexes.
 *
 * `create table if not exists` does not alter an existing table, so a column
 * added to a definition only reaches existing installs through a migration.
 * An index that mentions such a column must therefore be built *after* the
 * migrations, or boot dies with `column "…" does not exist` the moment anyone
 * upgrades. Indexes are hoisted out mechanically so the ordering never depends
 * on remembering where to put one.
 */
export function splitSchema(sql: string): { tables: string; indexes: string } {
  const indexes: string[] = [];
  const tables = sql.replace(/(^|\n)(create\s+(?:unique\s+)?index[\s\S]*?;)/gi, (_match, lead: string, statement: string) => {
    indexes.push(statement);
    return lead;
  });
  return { tables, indexes: indexes.join("\n") };
}
