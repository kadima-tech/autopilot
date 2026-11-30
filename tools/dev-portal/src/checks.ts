/**
 * Checks on what a portal page says about the code. Each one turns a kind of
 * drift into a failing test: a renamed file, a removed script, a constant or
 * environment variable the code no longer has, an invalid example manifest.
 */
import { readdirSync } from "node:fs";
import path from "node:path";
import { PluginManifest, manifestProblem } from "@autopilot/contracts";
import { codeBlocks, codeSpans, links, type Located } from "./markdown";
import type { Problem } from "./problem";
import { abs, exists, isDirectory, readJson } from "./repo";
import { sourceWords } from "./corpus";
import { pnpmPackages } from "./components";

/** Top-level folders and files a backticked path may start with. */
const REPO_ROOTS = /^(apps|packages|plugins|crates|docs|scripts|tools|examples|skills|deploy|\.github)\//;
const ROOT_FILES = new Set([
  "AGENTS.md", "CLAUDE.md", "README.md", "CONTRIBUTING.md", "DESIGN.md", "MAINTENANCE.md",
  "Cargo.toml", "Cargo.lock", "package.json", "pnpm-workspace.yaml", "pnpm-lock.yaml", "docker-compose.yml", ".env.example",
]);

/** `a/{b,c}/d` → `a/b/d`, `a/c/d`. */
function expandBraces(value: string): string[] {
  const match = /\{([^{}]+)\}/.exec(value);
  if (!match) return [value];
  return match[1]!.split(",").flatMap((choice) => expandBraces(value.replace(match[0], choice.trim())));
}

/** True when a path, which may contain `*` segments, names at least one thing in the checkout. */
export function pathExists(value: string): boolean {
  const parts = value.replace(/\/$/, "").split("/");
  let candidates = [""];
  for (const part of parts) {
    const next: string[] = [];
    for (const base of candidates) {
      if (part.includes("*")) {
        if (!isDirectory(base || ".")) continue;
        const pattern = new RegExp(`^${part.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*")}$`);
        for (const entry of readdirSync(abs(base || "."))) if (pattern.test(entry)) next.push(base ? `${base}/${entry}` : entry);
      } else {
        const candidate = base ? `${base}/${part}` : part;
        if (exists(candidate)) next.push(candidate);
      }
    }
    candidates = next;
    if (candidates.length === 0) return false;
  }
  return true;
}

/** A backticked span that reads as a repository path, cleaned of line numbers and anchors; null otherwise. */
export function repoPath(span: string): string | null {
  if (/\s/.test(span) || /[<>…$]|\.\.\./.test(span)) return null;
  // JSON-RPC method names (`tools/list`) look like paths under `tools/`.
  if (/^(tools|resources|prompts|notifications)\/[a-z]+$/.test(span) && !isDirectory(span)) return null;
  const cleaned = span.replace(/[#?].*$/, "").replace(/:\d+(-\d+)?$/, "").replace(/[.,;:]$/, "");
  if (ROOT_FILES.has(cleaned)) return cleaned;
  return REPO_ROOTS.test(cleaned) ? cleaned : null;
}

/**
 * Names a page mentions that are not ours to check (another repository's
 * paths, a third-party API's identifiers), declared on the page itself:
 * `<!-- docs-check: external github_repos -->`.
 */
export function externalNames(markdown: string): Set<string> {
  const names = new Set<string>();
  for (const match of markdown.matchAll(/<!-- docs-check: external ([^>]*?) -->/g)) {
    for (const name of match[1]!.split(/\s+/)) if (name) names.add(name);
  }
  return names;
}

export function checkPaths(file: string, markdown: string): Problem[] {
  const problems: Problem[] = [];
  const external = externalNames(markdown);
  for (const span of codeSpans(markdown)) {
    const candidate = repoPath(span.value);
    if (!candidate || external.has(span.value)) continue;
    if (!expandBraces(candidate).every(pathExists)) {
      problems.push({ file, line: span.line, message: `\`${span.value}\` names a path that does not exist.` });
    }
  }
  for (const link of links(markdown)) {
    if (/^[a-z][a-z0-9+.-]*:/i.test(link.value) || link.value.startsWith("#")) continue;
    const target = decodeURIComponent(link.value.replace(/[#?].*$/, ""));
    if (!target) continue;
    const resolved = path.posix.normalize(path.posix.join(path.posix.dirname(file), target));
    if (resolved.startsWith("..") || !exists(resolved)) {
      problems.push({ file, line: link.line, message: `The link to \`${link.value}\` points at nothing in the repository.` });
    }
  }
  return problems;
}

/** Things a span may hold that are identifiers: `MCP_SCOPES`, `resolveLayout`, `HarnessView.found`, `registry::harness`. */
function identifiers(span: string): string[] {
  if (/\s|\/|["'(){}[\]<>=,`]/.test(span)) return [];
  if (!/^[A-Za-z_][\w]*((\.|::)[A-Za-z_]\w*)*(\(\))?$/.test(span)) return [];
  return span
    .replace(/\(\)$/, "")
    .split(/\.|::/)
    // Only names that cannot be plain words: SCREAMING_CASE, snake_case, camelCase, PascalCase with a second capital.
    .filter((word) => word.length >= 4 && (/_/.test(word) || /[a-z][A-Z]/.test(word) || /^[A-Z][A-Z0-9]+$/.test(word)));
}

/** Environment assignments at the start of a shell line: `PORT=3055 DATA_DIR=… pnpm dev`. */
function assignments(block: string): Array<{ name: string; offset: number }> {
  const found: Array<{ name: string; offset: number }> = [];
  block.split("\n").forEach((line, offset) => {
    const leading = /^\s*(?:\$\s+)?((?:[A-Z][A-Z0-9_]*=\S*\s+)+)/.exec(line);
    if (!leading) return;
    for (const match of leading[1]!.matchAll(/([A-Z][A-Z0-9_]*)=/g)) found.push({ name: match[1]!, offset });
  });
  return found;
}

/** Every identifier and environment variable a page names must occur somewhere in the code. */
export function checkIdentifiers(file: string, markdown: string): Problem[] {
  const words = sourceWords();
  const external = externalNames(markdown);
  const problems: Problem[] = [];
  const report = (name: string, line: number) =>
    !external.has(name) &&
    problems.push({ file, line, message: `\`${name}\` does not occur anywhere in the code. Was it renamed or removed?` });
  for (const span of codeSpans(markdown)) {
    for (const name of identifiers(span.value)) if (!words.has(name)) report(name, span.line);
    for (const { name } of assignments(span.value)) if (!words.has(name)) report(name, span.line);
  }
  for (const block of codeBlocks(markdown)) {
    if (!/^(sh|bash|shell|console|zsh|text)?\b/.test(block.value.info) || /^(json|ts|rust|toml|yaml)/.test(block.value.info)) continue;
    for (const { name, offset } of assignments(block.value.body)) if (!words.has(name)) report(name, block.line + 1 + offset);
  }
  return problems;
}

const PNPM_BUILTINS = new Set(["install", "i", "add", "remove", "rm", "update", "up", "exec", "dlx", "why", "list", "ls", "store", "outdated", "create", "init", "link", "publish", "-r", "--recursive"]);

interface PnpmCall {
  filter: string | null;
  script: string;
}

function pnpmCalls(text: string): PnpmCall[] {
  const calls: PnpmCall[] = [];
  for (const match of text.matchAll(/(?:^|[\s;&|(`])pnpm\s+((?:--filter|-F)\s+(\S+)\s+)?(?:run\s+)?([A-Za-z][\w:.-]*|-r)/g)) {
    calls.push({ filter: match[2] ?? null, script: match[3]! });
  }
  return calls;
}

function packageScripts(): Map<string, { folder: string; scripts: Set<string> }> {
  const byName = new Map<string, { folder: string; scripts: Set<string> }>();
  for (const folder of pnpmPackages()) {
    const pkg = readJson<{ name: string; scripts?: Record<string, string> }>(`${folder}/package.json`);
    byName.set(pkg.name, { folder, scripts: new Set(Object.keys(pkg.scripts ?? {})) });
  }
  return byName;
}

/** Every `pnpm <script>` a page tells you to run must be a script that exists. */
export function checkScripts(file: string, markdown: string): Problem[] {
  const root = new Set(Object.keys(readJson<{ scripts: Record<string, string> }>("package.json").scripts));
  const packages = packageScripts();
  const problems: Problem[] = [];
  const check = (call: PnpmCall, line: number) => {
    if (PNPM_BUILTINS.has(call.script)) return;
    if (!call.filter) {
      if (!root.has(call.script)) problems.push({ file, line, message: `\`pnpm ${call.script}\` is not a script in package.json.` });
      return;
    }
    if (call.filter.includes("*")) return;
    const target = packages.get(call.filter) ?? [...packages.values()].find((pkg) => `./${pkg.folder}` === call.filter || pkg.folder === call.filter);
    if (!target) problems.push({ file, line, message: `\`pnpm --filter ${call.filter}\`: no workspace package is called that.` });
    else if (!target.scripts.has(call.script)) {
      problems.push({ file, line, message: `\`pnpm --filter ${call.filter} ${call.script}\`: ${target.folder}/package.json has no "${call.script}" script.` });
    }
  };
  for (const span of codeSpans(markdown)) for (const call of pnpmCalls(span.value)) check(call, span.line);
  for (const block of codeBlocks(markdown)) {
    block.value.body.split("\n").forEach((text, offset) => {
      for (const call of pnpmCalls(text)) check(call, block.line + 1 + offset);
    });
  }
  return problems;
}

/** A JSON block that is a plugin manifest must be one this build accepts. */
export function checkManifestExamples(file: string, markdown: string): Problem[] {
  const problems: Problem[] = [];
  for (const block of codeBlocks(markdown) as Array<Located<{ info: string; body: string }>>) {
    if (!block.value.info.startsWith("json") || !block.value.body.includes('"manifestVersion"')) continue;
    let value: unknown;
    try {
      value = JSON.parse(block.value.body);
    } catch (error) {
      problems.push({ file, line: block.line, message: `This plugin manifest is not valid JSON: ${(error as Error).message}` });
      continue;
    }
    const parsed = PluginManifest.safeParse(value);
    if (!parsed.success) {
      problems.push({ file, line: block.line, message: `This plugin manifest would be refused: ${parsed.error.issues.map((i) => `${i.path.join(".")}: ${i.message}`).join("; ")}` });
    } else {
      const problem = manifestProblem(parsed.data);
      if (problem) problems.push({ file, line: block.line, message: `This plugin manifest would be refused: ${problem}` });
    }
  }
  return problems;
}

export const PAGE_CHECKS = {
  paths: checkPaths,
  identifiers: checkIdentifiers,
  scripts: checkScripts,
  manifests: checkManifestExamples,
} as const;
