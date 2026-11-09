import { existsSync, readFileSync } from "node:fs";
import path from "node:path";

/**
 * Load the checkout's `.env` for the API, no matter how the process started.
 *
 * `scripts/dev.mjs` already parses `.env` for `pnpm dev`, but the API is also
 * started directly (`pnpm dev:api`, `tsx src/server.ts`) and from desktop
 * shells. In those paths only the supervisor's environment reached the API, so
 * an editor value such as `GITHUB_OAUTH_CLIENT_ID` looked unset. Parsing the
 * file here makes every launch path agree, while an already-exported variable
 * always wins.
 */

/** Parse the same KEY=VALUE shape the dev supervisor accepts. */
export function parseEnvFile(contents: string): Record<string, string> {
  const values: Record<string, string> = {};
  for (const raw of contents.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    const stripped = line.startsWith("export ") ? line.slice("export ".length).trim() : line;
    const eq = stripped.indexOf("=");
    if (eq <= 0) continue;
    const key = stripped.slice(0, eq).trim();
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) continue;
    let value = stripped.slice(eq + 1).trim();
    if (
      (value.startsWith('"') && value.endsWith('"')) ||
      (value.startsWith("'") && value.endsWith("'"))
    ) {
      value = value.slice(1, -1);
    }
    values[key] = value;
  }
  return values;
}

/** Apply a file without overwriting variables the caller already exported. */
export function applyEnvFile(
  contents: string,
  env: NodeJS.ProcessEnv = process.env,
): string[] {
  const applied: string[] = [];
  for (const [key, value] of Object.entries(parseEnvFile(contents))) {
    // An exported value wins, but an empty shell variable is not a decision:
    // it is the common shape Finder/launchd leaves behind.
    if (key in env && env[key] !== "") continue;
    env[key] = value;
    applied.push(key);
  }
  return applied;
}

/**
 * Candidate `.env` locations: the working directory first, then the checkout
 * that contains this source file. The module path also works for a direct
 * `tsx apps/api/src/server.ts` launch from another directory.
 */
export function envFileCandidates(
  cwd: string = process.cwd(),
  moduleDir: string = import.meta.dirname,
): string[] {
  return Array.from(
    new Set([path.resolve(cwd, ".env"), path.resolve(moduleDir, "../../../.env")]),
  );
}

/**
 * Load every candidate `.env`, first file wins per key.
 *
 * Both the working directory and the checkout root are read so a direct
 * `pnpm dev:api` (cwd `apps/api`) still picks up the root file even if a small
 * local `.env` exists. Returns the first file that supplied at least one value.
 */
export function loadProjectEnv(
  env: NodeJS.ProcessEnv = process.env,
  candidates: string[] = envFileCandidates(),
): string | null {
  let first: string | null = null;
  for (const file of candidates) {
    if (!existsSync(file)) continue;
    try {
      const applied = applyEnvFile(readFileSync(file, "utf8"), env);
      if (applied.length > 0 && first === null) first = file;
    } catch {
      // An unreadable .env must not stop the API; the caller can still start
      // with explicit environment variables.
    }
  }
  return first;
}
