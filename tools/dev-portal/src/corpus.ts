/**
 * The words that occur in the code, so a page can be checked for naming an
 * identifier, constant or environment variable the code no longer has.
 */
import { REPO_ROOT, read, walk } from "./repo";
import { existsSync } from "node:fs";
import path from "node:path";

const SOURCE = /\.(ts|mts|tsx|mjs|cjs|js|rs|json|ya?ml|toml|sh|swift)$|(^|\/)Dockerfile[^/]*$|\.env\.example$/;
const ROOTS = ["apps", "packages", "plugins", "crates", "scripts", "tools", "examples", "deploy", "skills", ".github"];
const ROOT_FILES = ["package.json", "Cargo.toml", "docker-compose.yml", ".env.example", "pnpm-workspace.yaml"];

let words: Set<string> | null = null;

export function sourceWords(): Set<string> {
  if (words) return words;
  words = new Set();
  const files = [
    ...ROOTS.flatMap((root) => walk(root, (file) => SOURCE.test(file) && !file.startsWith("tools/dev-portal/"))),
    ...ROOT_FILES.filter((file) => existsSync(path.join(REPO_ROOT, file))),
  ];
  for (const file of files) {
    for (const match of read(file).matchAll(/[A-Za-z_][A-Za-z0-9_]*/g)) words.add(match[0]);
  }
  return words;
}
