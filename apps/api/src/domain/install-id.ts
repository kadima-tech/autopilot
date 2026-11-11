import { randomUUID } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";

export const INSTALL_ID_FILE = "install-id";

/**
 * A random id stored in the data directory. A runtime that can read the same
 * value at the same path shares this control plane's filesystem, which leases
 * require: worktrees live under DATA_DIR and are handed over by path.
 */
export async function ensureInstallId(dataDir: string): Promise<{ path: string; id: string }> {
  const file = path.join(path.resolve(dataDir), INSTALL_ID_FILE);
  const existing = await readFile(file, "utf8").then((value) => value.trim(), () => "");
  if (existing) return { path: file, id: existing };
  const id = randomUUID();
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, `${id}\n`, "utf8");
  return { path: file, id };
}
