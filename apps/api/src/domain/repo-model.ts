import { chmod, mkdir, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import type {
  RepositoryConventions,
  RepositoryEntryPoint,
  RepositoryKeyFile,
  RepositoryModel,
  RepositoryModelMismatchReport,
  RepositoryModelReference,
  RepositoryModelStatus,
  RepositoryModule,
  RepositoryModuleKind,
  RepositoryRootDirectory,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import type { RepoManager } from "./repo-manager";
import { excludeScratchDir } from "./scratch";

type Row = Record<string, any>;

const MAX_MODULES = 60;
const MAX_ROOT_DIRS = 30;
const MAX_TOP_LEVEL_FILES = 40;
const MAX_ENTRY_POINTS = 40;
const MAX_KEY_FILES = 40;
const MAX_LANGUAGES = 8;
const MAX_MANIFEST_BYTES = 256 * 1024;
const MAX_COMMAND = 240;
const MAX_MISMATCH_PATHS = 20;
const MAX_MISMATCH_DETAIL = 2000;
const MODULE_ENTRY_CANDIDATES = [
  "src/index.ts",
  "src/index.tsx",
  "src/main.ts",
  "src/main.tsx",
  "src/server.ts",
  "src/app.ts",
  "src/cli.ts",
  "index.ts",
  "index.js",
  "main.ts",
  "main.js",
  "src/index.js",
  "src/main.js",
  "src/lib.rs",
  "src/main.rs",
  "main.py",
  "manage.py",
];

/**
 * Paths a repository map must never contain.
 *
 * The model stores paths, not bodies, but a name like `.env.production` or
 * `service-account.json` is itself sensitive. These files are counted and then
 * dropped before any list is built, so they cannot leak through layout, key
 * files, entry points or convention notes.
 */
const SENSITIVE_EXTENSIONS = /\.(pem|key|p12|pfx|jks|keystore|asc|ppk|kdbx|tfstate)$/i;
const SENSITIVE_BASENAMES = new Set([
  ".npmrc",
  ".netrc",
  ".yarnrc",
  ".yarnrc.yml",
  ".pypirc",
  "credentials",
  "credentials.json",
  "auth.json",
  "token.json",
  "tokens.json",
  "secrets.json",
  "secret.json",
]);

function isSensitivePath(file: string): boolean {
  const lower = file.toLowerCase();
  const segments = lower.split("/");
  const base = segments[segments.length - 1] ?? "";
  // Every .env variant, including .env.example: a template can still be
  // mistaken for a place to paste a live value, and excluding all of them is
  // simpler to hold than a filename allowlist.
  if (base.startsWith(".env")) return true;
  if (SENSITIVE_BASENAMES.has(base)) return true;
  if (/^id_(rsa|dsa|ecdsa|ed25519)(\.|$)/.test(base)) return true;
  if (SENSITIVE_EXTENSIONS.test(base)) return true;
  if (/^(service[-_]?account|firebase-adminsdk).*\.json$/.test(base)) return true;
  if (/^secrets?([.-].*)?\.(json|ya?ml|toml|ini|txt|env)$/i.test(base)) return true;
  if (segments.some((part) => part === ".ssh" || part === ".aws" || part === ".gnupg")) return true;
  if (segments.some((part) => part === "credentials" || part === ".secrets" || part === "secrets")) return true;
  if (lower.includes("gcloud/") && (base === "credentials.db" || base === "access_tokens.db")) return true;
  return false;
}

const BINARY_EXTENSIONS = new Set([
  "png",
  "jpg",
  "jpeg",
  "gif",
  "webp",
  "avif",
  "ico",
  "icns",
  "bmp",
  "tiff",
  "mp4",
  "mov",
  "webm",
  "mp3",
  "wav",
  "ogg",
  "flac",
  "woff",
  "woff2",
  "ttf",
  "otf",
  "eot",
  "pdf",
  "zip",
  "gz",
  "tgz",
  "bz2",
  "xz",
  "7z",
  "rar",
  "jar",
  "war",
  "class",
  "so",
  "dylib",
  "dll",
  "exe",
  "o",
  "a",
  "wasm",
  "db",
  "sqlite",
  "sqlite3",
]);

const GENERATED_DIRS = /(^|\/)(node_modules|dist|build|out|coverage|\.next|\.nuxt|\.svelte-kit|target|vendor|Pods|DerivedData|\.turbo|\.cache)\//;

function extensionOf(file: string): string {
  const base = path.posix.basename(file).toLowerCase();
  const dot = base.lastIndexOf(".");
  if (dot <= 0) return "(none)";
  return base.slice(dot);
}

function isBinaryPath(file: string): boolean {
  return BINARY_EXTENSIONS.has(extensionOf(file).replace(/^\./, ""));
}

function shortSha(sha: string): string {
  return sha.slice(0, 7);
}

function dirOf(file: string): string {
  const dir = path.posix.dirname(file);
  return dir === "." ? "" : dir;
}

function baseOf(file: string): string {
  return path.posix.basename(file);
}

function isTestPath(file: string): boolean {
  return /(\.(test|spec)\.[^.]+$)|((^|\/)(__tests__|tests?)\/)/i.test(file);
}

function redactCommand(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (!trimmed) return null;
  // Scripts are configuration, not source bodies, but a deploy script can
  // still carry a literal token. Only a whitelist of keys is read and the
  // value is redacted before it is stored.
  const redacted = trimmed
    .replace(
      /(--?[a-z0-9-]*(?:token|password|secret|api[-_]?key|access[-_]?key|private[-_]?key|credential)[a-z0-9-]*\s+)(\S+)/gi,
      "$1[redacted]",
    )
    .replace(
      /((?:TOKEN|PASSWORD|SECRET|API[_-]?KEY|ACCESS[_-]?KEY|PRIVATE[_-]?KEY|CREDENTIALS?)[A-Z0-9_]*\s*=\s*)(\S+)/gi,
      "$1[redacted]",
    )
    .replace(/(\/\/[^:\s]+:)[^@\s]+@/g, "$1[redacted]@");
  return redacted.length > MAX_COMMAND ? `${redacted.slice(0, MAX_COMMAND)}…` : redacted;
}

function parseJsonObject(text: string | null): Record<string, any> | null {
  if (!text) return null;
  try {
    const value = JSON.parse(text);
    return value && typeof value === "object" && !Array.isArray(value) ? value : null;
  } catch {
    return null;
  }
}

function workspaceGlobs(text: string | null): string[] {
  if (!text) return [];
  const globs: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const match = /^\s*-\s*["']?([^"'#]+?)["']?\s*$/.exec(line);
    if (!match) continue;
    const value = match[1]?.trim();
    if (value) globs.push(value);
    if (globs.length >= 12) break;
  }
  return globs;
}

function moduleKind(directory: string, isRoot: boolean, isWorkspaceRoot: boolean): RepositoryModuleKind {
  if (isRoot) return isWorkspaceRoot ? "workspace" : "app";
  const first = directory.split("/")[0] ?? "";
  switch (first) {
    case "apps":
      return "app";
    case "packages":
      return "package";
    case "workers":
      return "worker";
    case "services":
      return "service";
    case "libs":
    case "lib":
      return "library";
    case "tools":
    case "scripts":
      return "tool";
    default:
      return "other";
  }
}

function entryKind(file: string, moduleKind?: RepositoryModuleKind): RepositoryEntryPoint["kind"] {
  if (isTestPath(file)) return "test";
  const base = baseOf(file).toLowerCase();
  if (base.startsWith("server.") || base.includes(".server.")) return "server";
  if (base.startsWith("cli.")) return "cli";
  if (base.startsWith("worker.") || /(^|\/)workers?\//.test(file)) return "worker";
  if (base.startsWith("index.") || base.startsWith("main.") || base.startsWith("app.")) {
    // `index.ts` is an application entry in apps/ and a library entry in
    // packages/; the manifest directory is the context that distinguishes them.
    return moduleKind === "package" || moduleKind === "library" || moduleKind === "tool" ? "library" : "app";
  }
  if (base === "lib.rs") return "library";
  if (file.startsWith("scripts/") || /\.(sh|bash)$/.test(base)) return "script";
  return "library";
}

function purposeForDirectory(name: string): string | null {
  const purposes: Record<string, string> = {
    apps: "applications and runnable surfaces",
    packages: "shared packages and contracts",
    workers: "background runtime workers",
    services: "services",
    libs: "shared libraries",
    lib: "shared libraries",
    docs: "documentation",
    scripts: "repository tooling and automation",
    skills: "agent skills",
    tests: "tests",
    test: "tests",
    src: "source",
    infra: "infrastructure",
    deploy: "deployment",
    migrations: "database migrations",
    config: "configuration",
    public: "static assets",
    assets: "static assets",
    examples: "examples",
    e2e: "end-to-end tests",
    ".github": "CI and repository automation",
  };
  return purposes[name] ?? null;
}

interface PartitionedFiles {
  analyzed: string[];
  excluded: { sensitive: number; binary: number; generated: number };
}

function partitionFiles(files: string[]): PartitionedFiles {
  const analyzed: string[] = [];
  const seen = new Set<string>();
  const excluded = { sensitive: 0, binary: 0, generated: 0 };
  for (const raw of files) {
    const file = raw.replace(/^\.\//, "").replace(/^\/+/, "");
    if (!file || seen.has(file)) continue;
    seen.add(file);
    if (isSensitivePath(file)) {
      excluded.sensitive += 1;
      continue;
    }
    if (GENERATED_DIRS.test(file)) {
      excluded.generated += 1;
      continue;
    }
    if (isBinaryPath(file)) {
      excluded.binary += 1;
      continue;
    }
    analyzed.push(file);
  }
  analyzed.sort();
  return { analyzed, excluded };
}

interface ModuleManifest {
  path: string;
  dir: string;
  name: string;
}

const MANIFEST_PRIORITY = [
  "package.json",
  "Cargo.toml",
  "pyproject.toml",
  "go.mod",
  "pom.xml",
  "build.gradle",
  "build.gradle.kts",
  "composer.json",
];

function manifestFiles(analyzed: string[]): ModuleManifest[] {
  const best = new Map<string, ModuleManifest>();
  for (const file of analyzed) {
    const base = baseOf(file);
    const priority = MANIFEST_PRIORITY.indexOf(base);
    if (priority === -1) continue;
    const dir = dirOf(file);
    const current = best.get(dir);
    if (current && MANIFEST_PRIORITY.indexOf(baseOf(current.path)) <= priority) continue;
    best.set(dir, { path: file, dir, name: base === "package.json" ? "" : base });
  }
  return [...best.values()].sort((left, right) => {
    if (left.dir === right.dir) return 0;
    if (left.dir === "") return -1;
    if (right.dir === "") return 1;
    return left.dir.localeCompare(right.dir);
  });
}

function moduleEntryPoints(
  dir: string,
  manifest: ModuleManifest,
  packageJson: Record<string, any> | null,
  fileSet: Set<string>,
): string[] {
  const found = new Set<string>();
  const add = (relative: string | null | undefined) => {
    if (!relative) return;
    const clean = relative.replace(/^\.\//, "");
    if (!clean || clean.startsWith("../") || clean.includes("/../")) return;
    const file = dir ? `${dir}/${clean}` : clean;
    if (fileSet.has(file)) found.add(file);
  };

  if (packageJson) {
    for (const key of ["main", "module", "browser"]) {
      if (typeof packageJson[key] === "string") add(packageJson[key]);
    }
    const bin = packageJson.bin;
    if (typeof bin === "string") add(bin);
    else if (Array.isArray(bin)) {
      for (const value of bin) if (typeof value === "string") add(value);
    } else if (bin && typeof bin === "object") {
      for (const value of Object.values(bin)) if (typeof value === "string") add(value);
    }
    const exportsValue = packageJson.exports;
    const collect = (value: unknown, depth = 0) => {
      if (depth > 3) return;
      if (typeof value === "string") add(value.startsWith("./") ? value.slice(2) : value);
      else if (Array.isArray(value)) for (const item of value) collect(item, depth + 1);
      else if (value && typeof value === "object") for (const item of Object.values(value)) collect(item, depth + 1);
    };
    collect(exportsValue);
  }

  for (const candidate of MODULE_ENTRY_CANDIDATES) {
    const file = dir ? `${dir}/${candidate}` : candidate;
    if (fileSet.has(file)) found.add(file);
  }

  // A single-package repository can use a plain root file without declaring it.
  if (dir === "" && manifest.path === "package.json" && !packageJson) {
    for (const candidate of ["index.ts", "index.js", "main.ts", "main.js"]) {
      if (fileSet.has(candidate)) found.add(candidate);
    }
  }

  return [...found].sort((left, right) => {
    const priority = (file: string) => (/(^|\/)(index|main|server|cli)\./.test(file) ? 0 : 1);
    return priority(left) - priority(right) || left.localeCompare(right);
  });
}

interface BuildInput {
  repoId: string;
  repoName: string;
  defaultBranch: string;
  commit: string;
  files: string[];
  readText: (file: string) => Promise<string | null>;
  refreshedAt?: string;
  refreshedBy?: string;
}

/**
 * Build the map from one commit's tracked paths.
 *
 * The caller has already chosen the merged base commit. This function never
 * touches git itself, which keeps the classification testable and makes it
 * impossible for a worktree path to slip in: only the supplied file list and
 * small manifest reads are used.
 */
export async function buildRepositoryModel(input: BuildInput): Promise<RepositoryModel> {
  const { analyzed, excluded } = partitionFiles(input.files);
  const fileSet = new Set(analyzed);
  const cache = new Map<string, string | null>();
  const readText = async (file: string): Promise<string | null> => {
    if (cache.has(file)) return cache.get(file) ?? null;
    let text: string | null = null;
    try {
      const value = await input.readText(file);
      text = value && value.length <= MAX_MANIFEST_BYTES ? value : null;
    } catch {
      text = null;
    }
    cache.set(file, text);
    return text;
  };

  const manifestPaths = manifestFiles(analyzed);
  const packageByDir = new Map<string, Record<string, any> | null>();
  for (const manifest of manifestPaths) {
    if (baseOf(manifest.path) !== "package.json") continue;
    packageByDir.set(manifest.dir, parseJsonObject(await readText(manifest.path)));
  }
  const rootPackage = packageByDir.get("") ?? null;
  const workspaceFile = analyzed.includes("pnpm-workspace.yaml") ? "pnpm-workspace.yaml" : null;
  const globs = workspaceFile ? workspaceGlobs(await readText(workspaceFile)) : [];
  const rootGlobs = Array.isArray(rootPackage?.workspaces)
    ? rootPackage.workspaces.filter((value: unknown): value is string => typeof value === "string")
    : [];
  const allGlobs = globs.length > 0 ? globs : rootGlobs;
  const isWorkspaceRoot = allGlobs.length > 0;

  // Layout: top-level directories and files.
  const dirCounts = new Map<string, number>();
  const topLevelFiles: string[] = [];
  for (const file of analyzed) {
    const dir = dirOf(file);
    if (!dir) {
      topLevelFiles.push(file);
      continue;
    }
    const first = dir.split("/")[0]!;
    dirCounts.set(first, (dirCounts.get(first) ?? 0) + 1);
  }
  const allRootDirectories: RepositoryRootDirectory[] = [...dirCounts.entries()]
    .map(([name, files]) => ({ path: name, files, purpose: purposeForDirectory(name) }))
    .sort((left, right) => right.files - left.files || left.path.localeCompare(right.path));
  const rootDirectories = allRootDirectories.slice(0, MAX_ROOT_DIRS);
  const trimmedTopLevel = topLevelFiles.slice(0, MAX_TOP_LEVEL_FILES);

  // Modules: one per manifest directory, with entries and tests scoped to it.
  const allModules: RepositoryModule[] = [];
  for (const manifest of manifestPaths) {
    const packageJson = baseOf(manifest.path) === "package.json" ? packageByDir.get(manifest.dir) ?? null : null;
    const entries = moduleEntryPoints(manifest.dir, manifest, packageJson, fileSet);
    const kind = moduleKind(manifest.dir, manifest.dir === "", isWorkspaceRoot);
    const prefix = manifest.dir ? `${manifest.dir}/` : "";
    const testPaths = [
      ...new Set(
        analyzed
          .filter((file) => file.startsWith(prefix) || !prefix)
          .filter((file) => isTestPath(file))
          .map((file) => dirOf(file))
          .filter(Boolean),
      ),
    ].slice(0, 5);
    const declaredName =
      packageJson && typeof packageJson.name === "string" && packageJson.name.trim()
        ? packageJson.name.trim()
        : null;
    allModules.push({
      path: manifest.dir || ".",
      name: declaredName ?? (manifest.dir ? baseOf(manifest.dir) : input.repoName),
      kind,
      manifest: manifest.path,
      entryPoints: entries.slice(0, 8),
      testPaths,
    });
  }
  const modules = allModules.slice(0, MAX_MODULES);

  // Entry points: module manifests first, then root scripts, then conventions.
  const entryByPath = new Map<string, RepositoryEntryPoint>();
  const addEntry = (entry: RepositoryEntryPoint) => {
    if (!entryByPath.has(entry.path)) entryByPath.set(entry.path, entry);
  };
  for (const module of allModules) {
    for (const file of module.entryPoints) {
      addEntry({
        path: file,
        kind: entryKind(file, module.kind),
        description: `Entry declared by \`${module.manifest}\` or a conventional module entry.`,
        modulePath: module.path === "." ? null : module.path,
      });
    }
  }
  const rootScripts =
    rootPackage?.scripts && typeof rootPackage.scripts === "object" && !Array.isArray(rootPackage.scripts)
      ? (rootPackage.scripts as Record<string, unknown>)
      : {};
  for (const name of ["dev", "start", "serve", "build", "test", "typecheck", "lint"]) {
    const command = typeof rootScripts[name] === "string" ? (rootScripts[name] as string) : "";
    for (const match of command.matchAll(/(?:^|\s)((?:\.\/)?[\w./-]+\.(?:ts|tsx|js|mjs|cjs|py|rs|go|sh|bash))/g)) {
      const candidate = (match[1] ?? "").replace(/^\.\//, "");
      if (fileSet.has(candidate)) {
        addEntry({
          path: candidate,
          kind: entryKind(candidate),
          description: `Referenced by the root \`${name}\` script.`,
          modulePath: dirOf(candidate) || null,
        });
      }
    }
  }
  for (const candidate of ["src/index.ts", "src/server.ts", "src/main.ts", "src/cli.ts", "main.ts", "index.ts", "main.py", "manage.py", "src/main.rs", "src/lib.rs"]) {
    if (!fileSet.has(candidate)) continue;
    addEntry({
      path: candidate,
      kind: entryKind(candidate),
      description: "Conventional repository entry point.",
      modulePath: dirOf(candidate) || null,
    });
  }
  const entryPoints = [...entryByPath.values()]
    .sort((left, right) => {
      const priority = (entry: RepositoryEntryPoint) =>
        entry.kind === "server" || entry.kind === "app" || entry.kind === "cli" ? 0 : entry.kind === "script" ? 2 : 1;
      return priority(left) - priority(right) || left.path.localeCompare(right.path);
    })
    .slice(0, MAX_ENTRY_POINTS);

  // Key files: manifests, workspace config, contracts, docs, CI and containers.
  const allKeyFiles: RepositoryKeyFile[] = [];
  let keyFilesTruncated = false;
  const keySeen = new Set<string>();
  const addKey = (file: string, kind: RepositoryKeyFile["kind"], reason: string) => {
    if (keySeen.has(file)) return;
    keySeen.add(file);
    allKeyFiles.push({ path: file, kind, reason });
  };
  for (const manifest of manifestPaths) {
    addKey(
      manifest.path,
      "manifest",
      manifest.dir === ""
        ? "Defines the repository's scripts, dependencies and package manager."
        : `Defines the module's scripts and dependencies.`,
    );
  }
  for (const file of analyzed) {
    const base = baseOf(file);
    const lower = file.toLowerCase();
    if (/^tsconfig(\..*)?\.json$/.test(base) || base === "jsconfig.json") {
      addKey(file, "config", "TypeScript/JavaScript compiler configuration.");
    } else if (["pnpm-lock.yaml", "package-lock.json", "yarn.lock", "bun.lockb", "Cargo.lock", "poetry.lock"].includes(base)) {
      addKey(file, "lockfile", "Pinned dependency versions; regenerate, do not hand-edit.");
    } else if (base === "pnpm-workspace.yaml" || ["lerna.json", "nx.json", "turbo.json"].includes(base)) {
      addKey(file, "workspace", "Defines the workspace layout and task orchestration.");
    } else if (["README.md", "CONTRIBUTING.md"].includes(base)) {
      addKey(file, "docs", "Repository overview and contribution conventions.");
    } else if (["AGENTS.md", "CLAUDE.md"].includes(base)) {
      addKey(file, "instruction", "Instructions for agents working in this repository.");
    } else if (/^\.github\/workflows\/.+\.ya?ml$/.test(file) || base === ".gitlab-ci.yml" || base === "Jenkinsfile") {
      addKey(file, "ci", "CI definition; shows the checks that must pass.");
    } else if (base === "Dockerfile" || base === "docker-compose.yml" || base === "compose.yml" || base === "compose.yaml") {
      addKey(file, "container", "Runtime/container topology.");
    } else if (/schema\.(ts|sql|prisma)$/.test(base) || /(^|\/)migrations?\//.test(file)) {
      addKey(file, "schema", "Schema or migration; the stored shape of state.");
    } else if (
      base === ".editorconfig" ||
      base === ".prettierrc" ||
      base.startsWith(".prettierrc.") ||
      base === "prettier.config.js" ||
      base === "prettier.config.mjs" ||
      base === "biome.json" ||
      base.startsWith("eslint.config.") ||
      base.startsWith(".eslintrc") ||
      base === "rustfmt.toml"
    ) {
      addKey(file, "config", "Formatting/lint configuration; follow it rather than inventing style.");
    } else if (base === ".nvmrc" || base === ".node-version" || base === ".tool-versions" || base === "Makefile" || base === "justfile") {
      addKey(file, "config", "Toolchain or task-runner convention.");
    } else if (lower.startsWith("docs/") && /(architecture|adr|design)/.test(lower)) {
      addKey(file, "docs", "Architecture/decision documentation.");
    }
    if (allKeyFiles.length >= MAX_KEY_FILES) {
      keyFilesTruncated = true;
      break;
    }
  }
  const keyFiles = allKeyFiles.slice(0, MAX_KEY_FILES);

  // Conventions: derived from the root manifest and the analysed tree.
  const scripts = rootScripts;
  const command = (name: string) => redactCommand(scripts[name]);
  const packageManager = (() => {
    if (rootPackage && typeof rootPackage.packageManager === "string") {
      return rootPackage.packageManager.split("@")[0] ?? null;
    }
    if (analyzed.includes("pnpm-lock.yaml")) return "pnpm";
    if (analyzed.includes("yarn.lock")) return "yarn";
    if (analyzed.includes("package-lock.json")) return "npm";
    if (analyzed.includes("bun.lockb")) return "bun";
    if (analyzed.includes("Cargo.lock")) return "cargo";
    if (analyzed.includes("poetry.lock")) return "poetry";
    return null;
  })();

  const languageCounts = new Map<string, number>();
  for (const file of analyzed) {
    const extension = extensionOf(file);
    languageCounts.set(extension, (languageCounts.get(extension) ?? 0) + 1);
  }
  const languages = [...languageCounts.entries()]
    .sort((left, right) => right[1] - left[1] || left[0].localeCompare(right[0]))
    .slice(0, MAX_LANGUAGES)
    .map(([extension, files]) => ({ extension, files }));

  const dependencyNames = new Set<string>();
  for (const packageJson of packageByDir.values()) {
    for (const key of ["dependencies", "devDependencies", "peerDependencies"]) {
      const value = packageJson?.[key];
      if (!value || typeof value !== "object" || Array.isArray(value)) continue;
      for (const name of Object.keys(value)) dependencyNames.add(name);
    }
  }
  const testCommand = command("test");
  const testFramework = (() => {
    if (testCommand && /(?:^|\s)(?:node\s+)?--test\b|\bnode:test\b/.test(testCommand)) return "node:test";
    if (testCommand && /\bcargo\s+test\b/.test(testCommand)) return "cargo test";
    if (testCommand && /\bgo\s+test\b/.test(testCommand)) return "go test";
    if (testCommand && /\bpytest\b/.test(testCommand)) return "pytest";
    if (dependencyNames.has("vitest")) return "vitest";
    if (dependencyNames.has("jest")) return "jest";
    if (dependencyNames.has("mocha")) return "mocha";
    if (dependencyNames.has("@playwright/test")) return "playwright";
    return null;
  })();
  const moduleSystem = rootPackage
    ? rootPackage.type === "module"
      ? "ESM"
      : "CommonJS"
    : analyzed.includes("Cargo.toml")
      ? "Cargo"
      : analyzed.some((file) => /\.py$/.test(file))
        ? "Python"
        : null;
  const formatting = [
    dependencyNames.has("prettier") || analyzed.some((file) => /(^|\/)(\.prettierrc|prettier\.config\.)/.test(file))
      ? "prettier"
      : null,
    dependencyNames.has("eslint") || analyzed.some((file) => /(^|\/)(eslint\.config\.|\.eslintrc)/.test(file))
      ? "eslint"
      : null,
    analyzed.includes("biome.json") ? "biome" : null,
    analyzed.includes("rustfmt.toml") ? "rustfmt" : null,
  ].filter((value): value is string => Boolean(value));

  const notes: string[] = [];
  if (allGlobs.length > 0) notes.push(`Workspace packages: ${allGlobs.join(", ")}.`);
  if (allModules.length > 0) {
    const counts = new Map<string, number>();
    for (const module of allModules) counts.set(module.kind, (counts.get(module.kind) ?? 0) + 1);
    const summary = [...counts.entries()].map(([kind, count]) => `${count} ${kind}${count === 1 ? "" : "s"}`);
    notes.push(`Workspace manifests: ${summary.join(", ")}.`);
  }
  const scriptKeys = ["dev", "start", "build", "test", "typecheck", "lint"].filter((name) => command(name));
  if (scriptKeys.length > 0) notes.push(`Root scripts: ${scriptKeys.join(", ")}.`);
  if (analyzed.some((file) => isTestPath(file))) {
    const colocated = analyzed.some((file) => /\.(test|spec)\.[^.]+$/.test(file));
    notes.push(colocated ? "Tests are colocated with source (`*.test.*` / `*.spec.*`)." : "Tests live in dedicated test directories.");
  }
  if (analyzed.some((file) => file.startsWith("docs/"))) notes.push("Documentation lives under `docs/`.");
  if (analyzed.some((file) => file.startsWith(".github/workflows/"))) {
    notes.push("CI configuration lives under `.github/workflows/`.");
  }
  if (excluded.sensitive > 0) notes.push("Environment/secret-like files are excluded from this model.");
  if (excluded.binary > 0) notes.push("Binary assets are excluded from this model.");
  if (excluded.generated > 0) notes.push("Generated/build output is excluded from this model.");

  const conventions: RepositoryConventions = {
    packageManager,
    languages,
    testCommand,
    typecheckCommand: command("typecheck"),
    lintCommand: command("lint"),
    buildCommand: command("build"),
    devCommand: command("dev"),
    testFramework,
    moduleSystem,
    formatting: formatting.length > 0 ? formatting.join(", ") : null,
    notes: [...new Set(notes)].slice(0, 10),
  };

  const warnings: string[] = [];
  if (excluded.sensitive > 0) warnings.push(`${excluded.sensitive} sensitive path(s) excluded.`);
  if (excluded.binary > 0) warnings.push(`${excluded.binary} binary path(s) excluded.`);
  if (excluded.generated > 0) warnings.push(`${excluded.generated} generated path(s) excluded.`);
  if (allModules.length > MAX_MODULES) warnings.push(`Only the first ${MAX_MODULES} modules are listed.`);
  if (entryByPath.size > MAX_ENTRY_POINTS) warnings.push(`Only the first ${MAX_ENTRY_POINTS} entry points are listed.`);
  if (keyFilesTruncated) warnings.push(`Only the first ${MAX_KEY_FILES} key files are listed.`);
  if (allRootDirectories.length > MAX_ROOT_DIRS) warnings.push(`Only the first ${MAX_ROOT_DIRS} root directories are listed.`);

  return {
    repoId: input.repoId,
    repoName: input.repoName,
    defaultBranch: input.defaultBranch,
    commit: input.commit,
    shortCommit: shortSha(input.commit),
    refreshedAt: input.refreshedAt ?? new Date().toISOString(),
    refreshedBy: input.refreshedBy ?? "merge",
    fileCount: analyzed.length,
    layout: {
      rootDirectories,
      topLevelFiles: trimmedTopLevel,
      modules,
      truncated:
        allModules.length > MAX_MODULES ||
        allRootDirectories.length > MAX_ROOT_DIRS ||
        topLevelFiles.length > MAX_TOP_LEVEL_FILES,
    },
    entryPoints,
    keyFiles,
    conventions,
    excluded,
    warnings,
  };
}

function parseStoredModel(value: unknown): RepositoryModel | null {
  if (value == null) return null;
  if (typeof value === "string") {
    try {
      return JSON.parse(value) as RepositoryModel;
    } catch {
      return null;
    }
  }
  return typeof value === "object" ? (value as RepositoryModel) : null;
}

/**
 * The read/report half of the repository map.
 *
 * Refresh always rebuilds from the mirror's base branch, so a merge is the only
 * thing that can move the modelled commit. A mismatch report records what the
 * worker saw and refreshes; it never feeds content into the model.
 */
export class RepoModelService {
  private locks = new Map<string, Promise<unknown>>();

  constructor(private db: Db, private repos: RepoManager) {}

  private withLock<T>(repoId: string, fn: () => Promise<T>): Promise<T> {
    const previous = this.locks.get(repoId) ?? Promise.resolve();
    const next = previous.then(fn, fn);
    this.locks.set(
      repoId,
      next.then(
        () => undefined,
        () => undefined,
      ),
    );
    return next;
  }

  private async repoRow(repoId: string): Promise<Row | null> {
    return this.db.one<Row>(`select * from repos where id = $1`, [repoId]);
  }

  private async modelRow(repoId: string): Promise<Row | null> {
    return this.db.one<Row>(`select * from repo_models where repo_id = $1`, [repoId]);
  }

  private async baseCommit(repo: Row): Promise<{ sha: string; ref: string } | null> {
    const mirror = typeof repo.mirror_path === "string" ? repo.mirror_path : "";
    if (!mirror) return null;
    try {
      return await this.repos.resolveBaseCommit(mirror, String(repo.default_branch ?? "main"));
    } catch {
      return null;
    }
  }

  private async recordError(repoId: string, error: string): Promise<void> {
    await this.db
      .rows(
        `update repo_models set last_error = $2, updated_at = now() where repo_id = $1`,
        [repoId, error.slice(0, 1000)],
      )
      .catch(() => undefined);
  }

  /** Current staleness of the stored model relative to the merged base branch. */
  async status(repoId: string): Promise<RepositoryModelStatus> {
    const repo = await this.repoRow(repoId);
    if (!repo) throw new Error("Unknown repository");
    const row = await this.modelRow(repoId);
    const base = await this.baseCommit(repo);
    const defaultBranch = String(repo.default_branch ?? "main");
    const currentCommit = base?.sha ?? null;

    if (!row) {
      return {
        repoId,
        state: "missing",
        commit: null,
        shortCommit: null,
        defaultBranch,
        refreshedAt: null,
        currentCommit,
        behind: null,
        staleReason: "No repository model has been built yet.",
        lastError: null,
        lastMismatchAt: null,
        lastMismatch: null,
        mismatchCount: 0,
        moduleCount: 0,
        entryPointCount: 0,
      };
    }

    const model = parseStoredModel(row.model);
    const commit = String(row.commit_sha);
    const common: RepositoryModelStatus = {
      repoId,
      state: "current",
      commit,
      shortCommit: shortSha(commit),
      defaultBranch,
      refreshedAt: toIso(row.refreshed_at),
      currentCommit,
      behind: null,
      staleReason: null,
      lastError: row.last_error == null ? null : String(row.last_error),
      lastMismatchAt: toIso(row.last_mismatch_at),
      lastMismatch:
        row.last_mismatch && typeof row.last_mismatch === "object"
          ? (row.last_mismatch as RepositoryModelMismatchReport)
          : null,
      mismatchCount: Number(row.mismatch_count ?? 0),
      moduleCount: model?.layout?.modules?.length ?? 0,
      entryPointCount: model?.entryPoints?.length ?? 0,
    };

    if (!model) {
      return {
        ...common,
        state: "unknown",
        staleReason: "The stored repository model could not be read; refresh required.",
      };
    }
    if (!currentCommit) {
      return {
        ...common,
        state: "unknown",
        staleReason: "The base branch could not be read, so staleness is unknown.",
      };
    }
    if (commit === currentCommit) return common;

    const mirror = String(repo.mirror_path ?? "");
    const ancestor = mirror ? await this.repos.isAncestor(mirror, commit, currentCommit).catch(() => false) : false;
    if (!ancestor) {
      return {
        ...common,
        state: "stale",
        staleReason: "The base branch no longer contains the modelled commit (history changed); refresh required.",
      };
    }
    const behind = mirror ? await this.repos.commitCount(mirror, commit, currentCommit) : null;
    return {
      ...common,
      state: "stale",
      behind,
      staleReason:
        behind == null
          ? "The base branch has advanced since the model was refreshed."
          : `The merged base branch has advanced by ${behind} commit${behind === 1 ? "" : "s"} since the model was refreshed.`,
    };
  }

  /** The full model plus its freshness, for a read path that needs both. */
  async get(repoId: string): Promise<{
    repo: Row;
    model: RepositoryModel | null;
    status: RepositoryModelStatus;
  }> {
    const repo = await this.repoRow(repoId);
    if (!repo) throw new Error("Unknown repository");
    const row = await this.modelRow(repoId);
    return {
      repo,
      model: row ? parseStoredModel(row.model) : null,
      status: await this.status(repoId),
    };
  }

  /**
   * Rebuild the model from the current merged base commit.
   *
   * There is deliberately no "commit" argument: even a caller that just
   * fast-forwarded the base is read back through `resolveBaseCommit`, so an
   * in-flight branch can never become the modelled commit.
   */
  async refresh(
    repoId: string,
    options: { by?: string } = {},
  ): Promise<{ refreshed: boolean; status: RepositoryModelStatus; error: string | null }> {
    return this.withLock(repoId, async () => {
      const repo = await this.repoRow(repoId);
      if (!repo) throw new Error("Unknown repository");
      const mirror = String(repo.mirror_path ?? "");
      const base = await this.baseCommit(repo);
      if (!base || !mirror) {
        const error = "The repository has no readable base branch commit to model.";
        await this.recordError(repoId, error);
        return { refreshed: false, status: await this.status(repoId), error };
      }

      try {
        const files = await this.repos.listTreeFiles(mirror, base.sha);
        const refreshedAt = new Date().toISOString();
        const model = await buildRepositoryModel({
          repoId,
          repoName: String(repo.name ?? repoId),
          defaultBranch: String(repo.default_branch ?? "main"),
          commit: base.sha,
          files,
          refreshedAt,
          refreshedBy: options.by ?? "merge",
          readText: (file) => this.repos.readFileAt(mirror, base.sha, file).catch(() => null),
        });
        const stored = JSON.stringify(model);
        await this.db.rows(
          `insert into repo_models
             (repo_id, commit_sha, default_branch, model, refreshed_at, refreshed_by, last_error, updated_at)
           values ($1,$2,$3,$4::jsonb,$5,$6,null,now())
           on conflict (repo_id) do update set
             commit_sha = excluded.commit_sha,
             default_branch = excluded.default_branch,
             model = excluded.model,
             refreshed_at = excluded.refreshed_at,
             refreshed_by = excluded.refreshed_by,
             last_error = null,
             updated_at = now()`,
          [repoId, base.sha, String(repo.default_branch ?? "main"), stored, refreshedAt, options.by ?? "merge"],
        );
        return { refreshed: true, status: await this.status(repoId), error: null };
      } catch (err) {
        const error = err instanceof Error ? err.message : String(err);
        await this.recordError(repoId, error);
        return { refreshed: false, status: await this.status(repoId), error };
      }
    });
  }

  /**
   * Refresh every missing or stale model, one repository at a time.
   *
   * This runs at boot so a merge made while the platform was down does not
   * leave the first worker of the day with a stale map. It reads the merged base
   * branch only, exactly like a post-merge refresh.
   */
  async reconcile(): Promise<{ total: number; refreshed: number; failed: number }> {
    const rows = await this.db.rows<Row>(`select id from repos order by created_at asc`);
    let refreshed = 0;
    let failed = 0;
    for (const row of rows) {
      try {
        const status = await this.status(String(row.id));
        if (status.state !== "missing" && status.state !== "stale") continue;
        const result = await this.refresh(String(row.id), { by: "boot" });
        if (result.refreshed) refreshed += 1;
        else failed += 1;
      } catch {
        failed += 1;
      }
    }
    return { total: rows.length, refreshed, failed };
  }

  /**
   * Record a worker's disagreement and refresh from the merged base.
   *
   * The report is provenance, not model input: it never changes a path in the
   * map. It is appended to the workstream event log by the command layer so the
   * disagreement is visible even when the refresh cannot fix it.
   */
  async reportMismatch(input: {
    repoId: string;
    detail: string;
    paths?: string[];
    kind?: string;
    workstreamId?: string | null;
    runId?: string | null;
    reportedBy?: string;
  }): Promise<{
    report: RepositoryModelMismatchReport;
    refreshed: boolean;
    refreshError: string | null;
    status: RepositoryModelStatus;
  }> {
    const paths = [...new Set((input.paths ?? []).map((value) => String(value).trim()).filter(Boolean))]
      .filter((value) => !value.startsWith("/") && !value.split("/").includes(".."))
      .slice(0, MAX_MISMATCH_PATHS);
    const report: RepositoryModelMismatchReport = {
      detail: String(input.detail ?? "").trim().slice(0, MAX_MISMATCH_DETAIL) || "The worker did not describe the mismatch.",
      paths,
      kind: input.kind ? String(input.kind).trim().slice(0, 80) : null,
      reportedAt: new Date().toISOString(),
      reportedBy: input.reportedBy ?? "worker",
      workstreamId: input.workstreamId ?? null,
      runId: input.runId ?? null,
    };

    const refreshed = await this.refresh(input.repoId, { by: "mismatch" });
    await this.db.rows(
      `update repo_models
          set mismatch_count = mismatch_count + 1,
              last_mismatch_at = now(),
              last_mismatch = $2::jsonb,
              updated_at = now()
        where repo_id = $1`,
      [input.repoId, JSON.stringify(report)],
    );
    return {
      report,
      refreshed: refreshed.refreshed,
      refreshError: refreshed.error,
      // Re-read after writing the report so the returned status includes it.
      status: await this.status(input.repoId),
    };
  }

  /**
   * Materialise the map read-only into a run's worktree and return its pointer.
   *
   * If no model exists yet, or the stored model is stale, this builds one from
   * the merged base first. It never reads the worker's branch.
   */
  async prepareWorkerReference(repoId: string, worktree: string | null | undefined): Promise<RepositoryModelReference | null> {
    if (!worktree || !worktree.trim()) return null;
    let loaded = await this.get(repoId);
    if (!loaded.model || loaded.status.state === "stale") {
      await this.refresh(repoId, { by: "worker" }).catch(() => undefined);
      loaded = await this.get(repoId);
    }
    if (!loaded.model) return null;

    const dir = path.join(path.resolve(worktree), ".autopilot");
    await mkdir(dir, { recursive: true });
    await excludeScratchDir(worktree);
    const file = path.join(dir, "repository-model.md");
    // A previous snapshot is untracked scratch and may be read-only.
    await rm(file, { force: true });
    await writeFile(file, renderRepositoryModelMarkdown(loaded.model, loaded.status), {
      encoding: "utf8",
      mode: 0o444,
    });
    await chmod(file, 0o444).catch(() => undefined);

    return {
      repoId,
      commit: loaded.model.commit,
      shortCommit: loaded.model.shortCommit,
      defaultBranch: loaded.model.defaultBranch,
      refreshedAt: loaded.model.refreshedAt,
      path: file,
      stale: loaded.status.state !== "current",
      staleReason: loaded.status.staleReason,
      mismatchCount: loaded.status.mismatchCount,
    };
  }
}

/** Keep repository-controlled text from breaking the Markdown structure. */
function markdownSafe(value: unknown): string {
  return String(value ?? "")
    .replace(/[\r\n]+/g, " ")
    .replace(/`/g, "'")
    .slice(0, 400);
}

/** The human/agent-readable form of the map materialised for a worker. */
export function renderRepositoryModelMarkdown(
  model: RepositoryModel,
  status: RepositoryModelStatus,
): string {
  const lines: string[] = [
    `# Repository model: ${markdownSafe(model.repoName)}`,
    "",
    "> Advisory map built from merged code. The code is authoritative.",
    "> If this disagrees with the tree, report it and continue from the code:",
    '> `autopilot repo mismatch --detail "what disagreed" --path "the/path"`',
    "",
    `- Repository: \`${markdownSafe(model.repoId)}\``,
    `- Default branch: \`${markdownSafe(model.defaultBranch)}\``,
    `- Describes commit: \`${model.shortCommit}\``,
    `- Last refreshed: ${markdownSafe(model.refreshedAt)} (${markdownSafe(model.refreshedBy)})`,
    `- Freshness: **${markdownSafe(status.state)}**${status.staleReason ? ` — ${markdownSafe(status.staleReason)}` : ""}`,
    `- Tracked files analysed: ${model.fileCount}`,
  ];
  if (status.behind != null) lines.push(`- Merged commits since refresh: ${status.behind}`);
  lines.push("", "## Layout", "");
  if (model.layout.rootDirectories.length > 0) {
    lines.push("| Directory | Files | Purpose |", "| --- | --- | --- |");
    for (const dir of model.layout.rootDirectories) {
      lines.push(`| \`${markdownSafe(dir.path)}/\` | ${dir.files} | ${markdownSafe(dir.purpose)} |`);
    }
    lines.push("");
  }
  if (model.layout.topLevelFiles.length > 0) {
    lines.push(`Top-level files: ${model.layout.topLevelFiles.map((file) => `\`${markdownSafe(file)}\``).join(", ")}`, "");
  }
  if (model.layout.modules.length > 0) {
    lines.push("### Modules", "");
    for (const module of model.layout.modules) {
      lines.push(
        `- \`${markdownSafe(module.path)}\` — ${markdownSafe(module.name)} (${markdownSafe(module.kind)})` +
          (module.manifest ? `; manifest \`${markdownSafe(module.manifest)}\`` : "") +
          (module.entryPoints.length > 0
            ? `; entries: ${module.entryPoints.map((file) => `\`${markdownSafe(file)}\``).join(", ")}`
            : "") +
          (module.testPaths.length > 0
            ? `; tests: ${module.testPaths.map((file) => `\`${markdownSafe(file)}\``).join(", ")}`
            : ""),
      );
    }
    lines.push("");
  }
  lines.push("## Entry points", "");
  if (model.entryPoints.length === 0) lines.push("No entry points were identified from manifests or conventions.", "");
  for (const entry of model.entryPoints) {
    lines.push(`- \`${markdownSafe(entry.path)}\` — ${markdownSafe(entry.kind)}: ${markdownSafe(entry.description)}`);
  }
  lines.push("", "## Key files", "");
  if (model.keyFiles.length === 0) lines.push("No key files were identified.", "");
  for (const file of model.keyFiles) {
    lines.push(`- \`${markdownSafe(file.path)}\` (${markdownSafe(file.kind)}) — ${markdownSafe(file.reason)}`);
  }
  lines.push("", "## Conventions", "");
  const conventions = model.conventions;
  if (conventions.packageManager) lines.push(`- Package manager: ${markdownSafe(conventions.packageManager)}`);
  if (conventions.moduleSystem) lines.push(`- Module system: ${markdownSafe(conventions.moduleSystem)}`);
  if (conventions.testCommand) lines.push(`- Test: \`${markdownSafe(conventions.testCommand)}\``);
  if (conventions.typecheckCommand) lines.push(`- Typecheck: \`${markdownSafe(conventions.typecheckCommand)}\``);
  if (conventions.lintCommand) lines.push(`- Lint: \`${markdownSafe(conventions.lintCommand)}\``);
  if (conventions.buildCommand) lines.push(`- Build: \`${markdownSafe(conventions.buildCommand)}\``);
  if (conventions.devCommand) lines.push(`- Dev: \`${markdownSafe(conventions.devCommand)}\``);
  if (conventions.testFramework) lines.push(`- Test framework: ${markdownSafe(conventions.testFramework)}`);
  if (conventions.formatting) lines.push(`- Formatting/lint tooling: ${markdownSafe(conventions.formatting)}`);
  if (conventions.languages.length > 0) {
    lines.push(
      `- Languages: ${conventions.languages.map((language) => `${markdownSafe(language.extension)} (${language.files})`).join(", ")}`,
    );
  }
  for (const note of conventions.notes) lines.push(`- ${markdownSafe(note)}`);
  lines.push("", "## Scope and exclusions", "");
  lines.push(
    `- Excluded: ${model.excluded.sensitive} sensitive path(s), ${model.excluded.binary} binary path(s), ${model.excluded.generated} generated path(s).`,
  );
  for (const warning of model.warnings) lines.push(`- ${markdownSafe(warning)}`);
  lines.push("", "The model stores structure and paths, not file contents, secrets or repository-excluded files.", "");
  return lines.join("\n");
}
