import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdir, readdir, readFile, rename, rm } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { PLUGIN_MANIFEST_FILE, PluginManifest, type PluginSource } from "@autopilot/contracts";

const run = promisify(execFile);

/** A folder name for a revision: what git allows in a ref is wider than what is safe in a path. */
function safe(value: string): string {
  return value.replace(/[^A-Za-z0-9._-]+/g, "_").slice(0, 120) || "rev";
}

/** Where an installed plugin's code lives on the control plane. */
export function pluginDir(dataDir: string, id: string, source: PluginSource): string | null {
  if (source.kind === "path") return path.resolve(String((source as { path: string }).path));
  if (source.kind === "git") return path.join(dataDir, "plugins", safe(id), safe(String((source as { rev: string }).rev)));
  return null;
}

/**
 * Fetch one revision of a git source into `dir`. Git runs without the
 * control plane's environment, so no token of ours is offered to the remote
 * and no credential helper is consulted; a plugin source must be readable
 * without credentials.
 */
async function fetchGit(url: string, rev: string, dir: string): Promise<void> {
  const staging = `${dir}.fetching`;
  await rm(staging, { recursive: true, force: true });
  await mkdir(staging, { recursive: true });
  const git = (args: string[]) =>
    run("git", args, {
      cwd: staging,
      timeout: 120_000,
      env: { PATH: process.env.PATH ?? "", GIT_TERMINAL_PROMPT: "0", GIT_CONFIG_NOSYSTEM: "1", HOME: staging },
    });
  try {
    await git(["init", "--quiet"]);
    await git(["fetch", "--quiet", "--depth", "1", url, rev]);
    await git(["checkout", "--quiet", "FETCH_HEAD"]);
    await rm(path.join(staging, ".git"), { recursive: true, force: true });
    await rm(dir, { recursive: true, force: true });
    await mkdir(path.dirname(dir), { recursive: true });
    await rename(staging, dir);
  } catch (error) {
    await rm(staging, { recursive: true, force: true });
    const detail = error instanceof Error ? error.message.split("\n")[0] : String(error);
    throw new Error(`Could not fetch ${url} at ${rev}: ${detail}`);
  }
}

/**
 * Make a source's code present on the control plane and read its manifest.
 * The manifest's own `source` is replaced by the one it was fetched from, so
 * what is stored is where the code actually came from.
 */
export async function fetchPlugin(dataDir: string, source: PluginSource): Promise<PluginManifest> {
  let dir: string;
  if (source.kind === "path") {
    dir = path.resolve(String((source as { path: string }).path));
    if (!existsSync(dir)) throw new Error(`There is no folder at ${dir}`);
  } else if (source.kind === "git") {
    const { url, rev } = source as { url: string; rev: string };
    // The id is only known once the manifest is read, so the fetch lands in a
    // holding folder first and moves to the plugin's own.
    const holding = path.join(dataDir, "plugins", ".incoming", safe(`${url}@${rev}`));
    await fetchGit(url, rev, holding);
    const id = (await readManifest(holding)).id;
    dir = pluginDir(dataDir, id, source) as string;
    await rm(dir, { recursive: true, force: true });
    await mkdir(path.dirname(dir), { recursive: true });
    await rename(holding, dir);
  } else {
    throw new Error(`This Autopilot cannot fetch a plugin from a "${source.kind}" source`);
  }
  return { ...(await readManifest(dir)), source };
}

async function readManifest(dir: string): Promise<PluginManifest> {
  const file = path.join(dir, PLUGIN_MANIFEST_FILE);
  let raw: unknown;
  try {
    raw = JSON.parse(await readFile(file, "utf8"));
  } catch {
    throw new Error(`The source has no readable ${PLUGIN_MANIFEST_FILE} at its root`);
  }
  const parsed = PluginManifest.safeParse(raw);
  if (!parsed.success) {
    throw new Error(`${PLUGIN_MANIFEST_FILE} is not a valid manifest: ${parsed.error.issues[0]?.message ?? "unknown problem"}`);
  }
  return parsed.data;
}

const PACKAGE_MAX_FILES = 200;
const PACKAGE_MAX_BYTES = 2 * 1024 * 1024;
const PACKAGE_SKIPS = new Set([".git", "node_modules", "target"]);

/**
 * A plugin's folder as files a worker can write out and load. Bounded, so a
 * plugin cannot make every worker download a repository's worth of data.
 */
export async function readPluginFiles(dir: string): Promise<Array<{ path: string; content: string }>> {
  const files: Array<{ path: string; content: string }> = [];
  let bytes = 0;
  const walk = async (relative: string): Promise<void> => {
    for (const entry of await readdir(path.join(dir, relative), { withFileTypes: true })) {
      if (PACKAGE_SKIPS.has(entry.name)) continue;
      const child = relative ? `${relative}/${entry.name}` : entry.name;
      if (entry.isDirectory()) {
        await walk(child);
      } else if (entry.isFile()) {
        const content = await readFile(path.join(dir, child));
        bytes += content.length;
        if (files.length >= PACKAGE_MAX_FILES || bytes > PACKAGE_MAX_BYTES) {
          throw new Error(`Its folder is too large to send to workers (over ${PACKAGE_MAX_FILES} files or ${PACKAGE_MAX_BYTES / 1024 / 1024} MB)`);
        }
        files.push({ path: child, content: content.toString("base64") });
      }
    }
  };
  await walk("");
  return files;
}
