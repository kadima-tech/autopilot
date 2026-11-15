import "./env-bootstrap";
import { existsSync } from "node:fs";
import { cp, mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { PGlite } from "@electric-sql/pglite";
import { formatFilePlan, formatBytes, planDataFiles, writeDataTarball } from "./db/export-files";
import {
  formatPlan,
  normalizePrefix,
  planExport,
  prepareSourceSession,
  runExport,
  targetContents,
} from "./db/export-to-postgres";
import { acquireDataDirLock, connectPg } from "./db";
import { openMemoryDb, wrapPglite } from "./db/testing";

/**
 * Move an embedded install to Postgres.
 *
 *   pnpm --filter @autopilot/api db:export-to-postgres --dry-run --to postgres://…
 *   pnpm --filter @autopilot/api db:export-to-postgres --to postgres://… --files-out ~/autopilot-data.tgz
 *
 * Steps and the cluster side are in docs/deployment.md ("Move an existing
 * install to the cluster").
 */
const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const INVOKED_FROM = process.env.INIT_CWD ?? process.cwd();

const USAGE = `Usage: db:export-to-postgres --to <postgres url> [options]

  --from <dir>              data directory to export (default: DATA_DIR, else <repo>/.data)
  --to <url>                target Postgres; must be empty (optional with --dry-run)
  --target-data-dir <dir>   DATA_DIR of the target API (default /data)
  --source-prefix <dir>     data directory the database recorded in its paths (default: --from)
  --files-out <file>        tarball of the files the target needs (default ./autopilot-data.tgz)
  --skip-files              do not write the tarball
  --skip-worktree-check     do not look for uncommitted changes in worktrees
  --force-empty-target      delete everything in the target database first
  --dry-run                 report what would be copied, rewritten and shipped; write nothing
  --batch-rows <n>          rows read per statement (default 500)`;

function resolveFrom(value: string | undefined): string {
  const configured = value?.trim() || process.env.DATA_DIR?.trim();
  // Relative to the repository, not to apps/api where pnpm --filter runs.
  return path.resolve(configured ? path.resolve(REPO_ROOT, configured) : path.join(REPO_ROOT, ".data"));
}

function redact(url: string): string {
  try {
    const parsed = new URL(url);
    if (parsed.password) parsed.password = "***";
    return parsed.toString();
  } catch {
    return "<postgres url>";
  }
}

async function main(): Promise<void> {
  const { values } = parseArgs({
    args: process.argv.slice(2).filter((arg) => arg !== "--"),
    options: {
      from: { type: "string" },
      to: { type: "string" },
      "target-data-dir": { type: "string", default: "/data" },
      "source-prefix": { type: "string" },
      "files-out": { type: "string", default: "autopilot-data.tgz" },
      "skip-files": { type: "boolean", default: false },
      "skip-worktree-check": { type: "boolean", default: false },
      "force-empty-target": { type: "boolean", default: false },
      "dry-run": { type: "boolean", default: false },
      "batch-rows": { type: "string", default: "500" },
      help: { type: "boolean", default: false },
    },
  });
  if (values.help) {
    console.log(USAGE);
    return;
  }
  const dryRun = values["dry-run"];
  const from = resolveFrom(values.from);
  const to = values.to?.trim();
  if (!to && !dryRun) throw new Error(`--to is required.\n${USAGE}`);
  const prefixes = {
    source: normalizePrefix(values["source-prefix"] ?? from),
    target: normalizePrefix(values["target-data-dir"]),
  };
  const filesOut = path.resolve(INVOKED_FROM, values["files-out"]);
  const log = (message: string) => console.log(`[export] ${message}`);

  if (!existsSync(path.join(from, "pgdata"))) {
    throw new Error(`No database at ${path.join(from, "pgdata")}. Pass --from <data dir> (the desktop app uses <repo>/.data).`);
  }
  log(`${dryRun ? "dry run: " : ""}${from} -> ${to ? redact(to) : "(no target)"}; paths ${prefixes.source} -> ${prefixes.target}`);

  // Held for the whole export: an API that starts mid-way would write rows the export never sees.
  const releaseLock = await acquireDataDirLock(from).catch((error: Error) => {
    throw new Error(`${error.message}\nStop the Autopilot app (and any dev server on this data directory) before exporting.`);
  });

  // PGlite has no read-only mode: opening a data directory replays the WAL and
  // checkpoints on close. Reading a private copy keeps the install untouched.
  const scratch = await mkdtemp(path.join(os.tmpdir(), "autopilot-export-"));
  const cleanups: Array<() => Promise<unknown>> = [() => rm(scratch, { recursive: true, force: true }), releaseLock];
  try {
    const snapshotStarted = Date.now();
    await cp(path.join(from, "pgdata"), path.join(scratch, "pgdata"), { recursive: true });
    await rm(path.join(scratch, "pgdata", "postmaster.pid"), { force: true });
    log(`snapshot of the source database taken in ${Date.now() - snapshotStarted}ms`);

    const memoryMb = Number(process.env.AUTOPILOT_DB_MEMORY_MB ?? 0);
    const client = new PGlite(path.join(scratch, "pgdata"), memoryMb > 0 ? { initialMemory: memoryMb * 1024 * 1024 } : undefined);
    await client.waitReady;
    const source = wrapPglite(client);
    cleanups.unshift(() => source.close());
    await prepareSourceSession(source);

    const target = to ? connectPg(to) : null;
    if (target) cleanups.unshift(() => target.close());

    if (dryRun) {
      const reference = await openMemoryDb();
      cleanups.unshift(() => reference.close());
      const plan = await planExport(source, reference, prefixes);
      console.log(formatPlan(plan));
      if (target) {
        const occupied = await targetContents(target);
        console.log(
          occupied.length === 0
            ? "Target: empty."
            : `Target: NOT empty (${occupied.map((o) => `${o.table}: ${o.rows}`).join(", ")}); the export would refuse without --force-empty-target.`,
        );
      }
    } else {
      const result = await runExport(source, target!, prefixes, {
        forceEmptyTarget: values["force-empty-target"],
        batchRows: Number(values["batch-rows"]),
        log,
      });
      console.log(formatPlan(result.plan, result));
      const rows = result.tables.reduce((sum, t) => sum + t.rows, 0);
      log(`exported ${rows} row(s) in ${result.tables.length} table(s) in ${result.durationMs}ms; counts and fingerprints match`);
    }

    const files = await planDataFiles(from, prefixes, { checkWorktrees: !values["skip-worktree-check"] });
    console.log(formatFilePlan(files));
    if (dryRun || values["skip-files"]) {
      console.log(`Tarball: ${dryRun ? "would be written to" : "skipped; would go to"} ${filesOut}`);
    } else {
      const started = Date.now();
      const bytes = await writeDataTarball(files, filesOut);
      log(`wrote ${filesOut} (${formatBytes(bytes)}) in ${Date.now() - started}ms`);
      console.log(
        [
          "",
          "Next (docs/deployment.md, \"Move an existing install to the cluster\"):",
          `  scp ${filesOut} <autopilot node>:/tmp/autopilot-data.tgz`,
          "  # on that node, with the API stopped:",
          "  docker run --rm -v autopilot_autopilot_data:/data -v /tmp/autopilot-data.tgz:/in.tgz:ro alpine \\",
          "    sh -c 'tar xzf /in.tgz -C /data && chown 1000:1000 /data && chown -R 1000:1000 /data/attachments /data/repos /data/seed'",
        ].join("\n"),
      );
    }
  } finally {
    for (const cleanup of cleanups) await cleanup().catch(() => undefined);
  }
}

main().catch((error) => {
  console.error("[export] failed:", error instanceof Error ? error.message : error);
  process.exit(1);
});
